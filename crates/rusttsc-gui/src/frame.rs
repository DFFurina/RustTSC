//! 远端帧缓冲、像素源接缝与跨线程共享。
//!
//! 本 crate 持有「远端桌面像素」的唯一一份缓冲（`rusttsc_common::frame::Frame`）。
//! 脏区来自 [`rusttsc_net::SessionEvent::Graphics`]，像素由
//! `rusttsc_net::session::FrameTap` 的实现（[`crate::tap::RemoteTap`]）直接写进缓冲。
//! 网络线程与窗口线程之间用 [`SharedFrame`] 交接：写的一方加锁后按行拷脏矩形，
//! 画的一方把缓冲短暂「借出」（[`SharedFrame::take`]）再放回。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ironrdp_pdu::geometry::InclusiveRectangle;
use rusttsc_common::frame::Frame;
use rusttsc_common::pixel::PixelFmt;
use rusttsc_net::SessionEvent;

use crate::dirty::Damage;
use crate::geom::Rect;
use crate::pixfmt::SrcLayout;

/// 远端像素源：把某个非远端系统的已解码画面写进远端帧缓冲。
///
/// 实现者必须写 `dst` 里 `rect` 指定区域的**远端桌面像素**，不得写别的东西：
/// 调用方已经按 `rect` 记好脏区，写错就画错。
pub trait FrameTap {
    /// 把 `rect` 区域解码后的 BGRA 像素展开进 `dst`（远端 BGRA8888 帧）。
    fn on_frame(&mut self, image: &mut Frame, rect: InclusiveRectangle) -> bool;
}

/// 没有接入像素源的实现：什么都写。
///
/// 用它时窗口只画这个 crate 自己生成的图案（[`crate::demo::paint`]），
/// 远端画面**不会**出现，日志与状态栏都会标成「本地图案」。
#[derive(Debug, Default, Clone, Copy)]
pub struct NullTap;

impl FrameTap for NullTap {
    fn on_frame(&mut self, _image: &mut Frame, _rect: InclusiveRectangle) -> bool {
        false
    }
}

/// 源图的一个 4 字节像素 → `0x00RRGGBB`。
///
/// `swap` 表示内存里是 RGB 序，`marshalled` 表示大端排布（RDP 把像素当 u32 大端写盘，
/// 落到 x86 小端内存里就是反的）；判断见 [`crate::pixfmt::SrcLayout`]。
#[inline]
pub(crate) fn bgra_to_u32(p: &[u8]) -> u32 {
    u32::from_le_bytes([p[0], p[1], p[2], p[3]]) & 0x00ff_ffff
}

/// 一个源像素 → `0x00RRGGBB`；`swap` 表示内存里是 RGB 序，`marshalled` 表示大端排布。
#[inline]
fn px_to_u32(p: &[u8], swap: bool, marshalled: bool) -> u32 {
    let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
    let v = if marshalled { v.swap_bytes() } else { v };
    let v = if swap {
        ((v & 0x00ff_0000) >> 16) | (v & 0x0000_ff00) | ((v & 0x0000_00ff) << 16)
    } else {
        v
    };
    v & 0x00ff_ffff
}

/// 远端帧缓冲：像素 + 本帧脏区。
pub struct FrameBuf {
    img: Frame,
    dirty: Damage,
}

impl FrameBuf {
    /// 建一块 w×h 的 BGRA 帧，内容清零。
    ///
    /// 尺寸非法（0 或超出内存）返回 `None`，调用方应保持上一次的尺寸。
    pub fn new(w: u32, h: u32) -> Option<Self> {
        let img = Frame::new(w, h, PixelFmt::Bgra8888).ok()?;
        let mut dirty = Damage::new();
        dirty.set_full(w, h);
        Some(Self { img, dirty })
    }

    /// 当前尺寸 `(w, h)`。
    pub fn size(&self) -> (u32, u32) {
        (self.img.w, self.img.h)
    }

    /// 像素格式（恒为 BGRA8888）。
    pub fn pixel_format(&self) -> PixelFmt {
        self.img.fmt
    }

    /// 只读整帧，给呈现层用。
    pub fn image(&self) -> &Frame {
        &self.img
    }

    /// 可写整帧，给 [`FrameTap`] 用。
    pub fn image_mut(&mut self) -> &mut Frame {
        &mut self.img
    }

    /// 本帧脏区。
    pub fn damage(&self) -> &Damage {
        &self.dirty
    }

    /// 尺寸不同就重建；相同则什么都不做（热路径不重分配）。
    ///
    /// 返回 `true` 表示确实换了缓冲，调用方需要整屏重绘。
    pub fn resize(&mut self, w: u32, h: u32) -> bool {
        if (self.img.w, self.img.h) == (w, h) {
            return false;
        }
        match Frame::new(w, h, PixelFmt::Bgra8888) {
            Ok(f) => {
                self.img = f;
                self.dirty.set_full(w, h);
                true
            }
            Err(e) => {
                tracing::error!(w, h, error = %e, "framebuffer resize rejected");
                false
            }
        }
    }

    /// 标记一片区域脏。
    ///
    /// 返回是否真的记下了（坐标非法时返回 `false`）。
    pub fn mark(&mut self, r: Rect) -> bool {
        if r.is_empty() {
            return false;
        }
        let (w, h) = self.size();
        let c = r.clamp(w, h);
        if c.is_empty() {
            return false;
        }
        self.dirty.add(c, w, h);
        true
    }

    /// 标记整屏脏。
    pub fn mark_full(&mut self) {
        let (w, h) = self.size();
        self.dirty.set_full(w, h);
    }

    /// 清空脏区（呈现完一帧后调用），保留容量。
    pub fn clear_damage(&mut self) {
        self.dirty.clear();
    }

    /// 取一帧会话事件；是图元更新就把对应区域标脏。
    ///
    /// 返回 `true` 表示有像素需要重绘。
    pub fn on_event(&mut self, ev: &SessionEvent) -> bool {
        match ev {
            SessionEvent::Graphics(rect) => {
                let r = inclusive_to_rect(rect);
                let fresh = self.mark(r);
                // 指针在客户端软渲染时，服务端会重复上报同一块区域，这里按 2 像素外扩，
                // 免得相邻两次只差一列时留下没刷新的一行。
                self.mark(r.inflate(2, self.img.w, self.img.h));
                fresh
            }
            SessionEvent::DeactivateAll => {
                self.mark_full();
                true
            }
            _ => false,
        }
    }

    /// 把一块 BGRA8888 子矩形写进帧。
    ///
    /// 越界返回 `false` 且不写任何像素。
    pub fn blit_bgra(&mut self, src: &[u8], sstride: usize, r: Rect) -> bool {
        if src.is_empty() || sstride == 0 {
            return false;
        }
        let (w, h) = self.size();
        let c = r.clamp(w, h);
        if c.is_empty() || c != r {
            return false;
        }
        // 源里必须真有这么多行、每行真有这么多像素。
        let need = (c.y + c.h - 1) as usize * sstride + (c.x + c.w) as usize * 4;
        if src.len() < need {
            return false;
        }
        let dstride = self.img.stride;
        for i in 0..c.h {
            let so = (c.y + i) as usize * sstride + c.x as usize * 4;
            let dofs = (c.y + i) as usize * dstride + c.x as usize * 4;
            let row = &src[so..so + c.w as usize * 4];
            let dst = &mut self.img.data[dofs..dofs + c.w as usize * 4];
            // 逐像素摊成 0x00RRGGBB：BGRA 字节序在 u32 里就是 B,G,R,A，
            // 只把 alpha 清成 0（softbuffer 要求高 8 位为 0）。
            for (d, s) in dst.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
                d.copy_from_slice(&bgra_to_u32(s).to_le_bytes());
            }
        }
        true
    }

    /// 把 `DecodedImage` 的某个矩形写进帧：源与目标一起夹紧，只拷相交部分。
    ///
    /// 源行偏移用 `sstride`，目标行偏移用本帧的 stride，两者可以不同；
    /// 矩形越界只裁不 panic，裁剪后为空（或源缓冲区装不下这块矩形）返回 `false` 且不写像素。
    /// `sfmt` 说明源像素的排布（见 [`crate::pixfmt::SrcLayout`]）。
    pub fn blit_clamped(
        &mut self,
        src: &[u8],
        sstride: usize,
        sfmt: SrcLayout,
        r: Rect,
    ) -> bool {
        if src.is_empty() || sstride == 0 || r.is_empty() {
            return false;
        }
        let (w, h) = self.size();
        let d = r.clamp(w, h);
        if d.is_empty() {
            return false;
        }
        // 源缓冲区至少要装得下裁剪后矩形右下角那一个像素。
        //
        // 偏移用**相对** src 起点的量：`so` 就是按这个算的，用绝对画布坐标去比会把
        // 已裁剪的合法矩形判成「源不够」。末尾像素的起点是 (rel_y+h-1) 行、
        // (rel_x+w-1)*4 列，所以要按「少一个像素」算，不能按 rel+w*4。
        let rel_x = (d.x - r.x) as usize;
        let rel_y = (d.y - r.y) as usize;
        let last_y = rel_y.saturating_add(d.h.saturating_sub(1) as usize);
        let need = last_y
            .saturating_mul(sstride)
            .saturating_add(rel_x.saturating_add(d.w.saturating_sub(1) as usize) * 4)
            .saturating_add(4);
        if src.len() < need {
            return false;
        }
        let (swap, marshalled) = sfmt.flags();
        let dstride = self.img.stride;
        // 源是 BGRA 序时整行可以按 u32 掩码搬，比逐字节解释快。
        let fast = !swap && !marshalled;
        for i in 0..d.h {
            let so = (d.y + i) as usize * sstride + d.x as usize * 4;
            let dofs = (d.y + i) as usize * dstride + d.x as usize * 4;
            let n = d.w as usize * 4;
            let row = &src[so..so + n];
            let dst = &mut self.img.data[dofs..dofs + n];
            if fast {
                for (d4, s4) in dst.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
                    d4.copy_from_slice(&bgra_to_u32(s4).to_le_bytes());
                }
            } else {
                for (d4, s4) in dst.chunks_exact_mut(4).zip(row.chunks_exact(4)) {
                    d4.copy_from_slice(&px_to_u32(s4, swap, marshalled).to_le_bytes());
                }
            }
        }
        true
    }

    /// 整屏填充一个 u32 颜色，用于「还没连上」的自绘画面之外的底色。
    pub fn fill(&mut self, color: u32) {
        let px = color & 0x00ff_ffff;
        for v in self.img.data.chunks_exact_mut(4) {
            v.copy_from_slice(&px.to_le_bytes());
        }
        self.mark_full();
    }
}

/// 跨线程共享的远端帧缓冲：网络线程写，窗口线程画。
///
/// 写的一方用互斥锁短临界区（只拷脏矩形），画的一方用 [`Self::take`] 先借出再画，
/// 避免整帧拷贝与长时间持锁。
pub struct SharedFrame {
    inner: Mutex<FrameBuf>,
}

impl SharedFrame {
    /// 用一块已建好的帧缓冲包一层。
    pub fn new(buf: FrameBuf) -> Self {
        Self {
            inner: Mutex::new(buf),
        }
    }

    /// 建一块 w×h 的共享帧。
    pub fn with_size(w: u32, h: u32) -> Option<Self> {
        FrameBuf::new(w, h).map(Self::new)
    }

    /// 借出缓冲；被借走、锁忙或中毒时返回 `None`。
    ///
    /// 借出期间缓冲位置放一个 1×1 的占位，[`Self::has_pending`] 与 [`Self::size`] 都能看出「没在手上」。
    pub fn take(&self) -> Option<FrameBuf> {
        let mut g = self.inner.lock().ok()?;
        if g.size() == (1, 1) {
            return None;
        }
        let placeholder = FrameBuf::new(1, 1)?;
        Some(std::mem::replace(&mut *g, placeholder))
    }

    /// 把借出的缓冲放回；占位帧不会被放回，免得顶掉真缓冲。
    pub fn put(&self, buf: FrameBuf) {
        if buf.size() == (1, 1) {
            return;
        }
        match self.inner.lock() {
            Ok(mut g) => *g = buf,
            Err(_) => tracing::error!("shared frame lock poisoned"),
        }
    }

    /// 是否正有人在用这块缓冲（呈现线程在画）。
    pub fn is_taken(&self) -> bool {
        match self.inner.try_lock() {
            Ok(g) => g.size() == (1, 1),
            Err(_) => true,
        }
    }

    /// 有没有现成的远端像素可画。
    pub fn has_pending(&self) -> bool {
        match self.inner.try_lock() {
            Ok(g) => g.size() != (1, 1),
            Err(_) => true,
        }
    }

    /// 尺寸；被借走或锁忙时返回 `None`。
    pub fn size(&self) -> Option<(u32, u32)> {
        let g = self.inner.lock().ok()?;
        let s = g.size();
        if s == (1, 1) {
            None
        } else {
            Some(s)
        }
    }
}

impl std::fmt::Debug for SharedFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedFrame")
    }
}

/// 远端像素成败计数：由 [`crate::tap::RemoteTap`] 累加，窗口线程只读。
///
/// 用原子而不是锁：写发生在网络线程热路径上，读只为了状态栏与自检报告。
#[derive(Debug, Default)]
pub struct TapSink {
    frames: AtomicU64,
    rects: AtomicU64,
    skipped: AtomicU64,
}

impl TapSink {
    /// 新建全零计数。
    pub fn new() -> Self {
        Self::default()
    }

    /// 一次 `on_frame` 调用（＝一个远端脏矩形）。
    pub(crate) fn note_frame(&self, ok: bool) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        if ok {
            self.rects.fetch_add(1, Ordering::Relaxed);
        } else {
            self.skipped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 收到过多少个远端脏矩形。
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    /// 其中真正写进帧缓冲的个数。
    pub fn rects(&self) -> u64 {
        self.rects.load(Ordering::Relaxed)
    }

    /// 被跳过（缓冲被占用/中毒/矩形不在源里）的个数。
    pub fn skipped(&self) -> u64 {
        self.skipped.load(Ordering::Relaxed)
    }

    /// 是否已经写进过远端像素。
    pub fn seen(&self) -> bool {
        self.frames() > 0
    }
}

/// 共享缓冲 + 远端计数：窗口线程与网络线程之间传递的那一个把手。
#[derive(Clone, Debug)]
pub struct RemoteLayer {
    /// 跨线程共享的远端帧缓冲。
    pub frame: Arc<SharedFrame>,
    /// 远端像素计数。
    pub sink: Arc<TapSink>,
}

/// `InclusiveRectangle`（右下闭区间）→ 本 crate 的 [`Rect`]（右下开区间）。
pub fn inclusive_to_rect(r: &InclusiveRectangle) -> Rect {
    Rect::new(
        r.left as u32,
        r.top as u32,
        (r.right as u32).saturating_sub(r.left as u32) + 1,
        (r.bottom as u32).saturating_sub(r.top as u32) + 1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tap_rect(l: u16, t: u16, r: u16, b: u16) -> InclusiveRectangle {
        InclusiveRectangle {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    /// 一张宽 8 高 4 的 BgrA32 源图，每行行尾多 8 字节填充（stride 40）。
    fn padded_src() -> Vec<u8> {
        let mut v = vec![0u8; 40 * 4];
        let (x, y, px_) = (0usize, 0usize, [1u8, 2, 3, 0xff]);
        v[y * 40 + x * 4..y * 40 + x * 4 + 4].copy_from_slice(&px_);
        let (x, y, px_) = (7usize, 3usize, [10u8, 11, 12, 0xff]);
        v[y * 40 + x * 4..y * 40 + x * 4 + 4].copy_from_slice(&px_);
        v
    }

    fn px(f: &FrameBuf, x: u32, y: u32) -> [u8; 4] {
        let o = y as usize * f.image().stride + x as usize * 4;
        let d = &f.image().data;
        [d[o], d[o + 1], d[o + 2], d[o + 3]]
    }

    #[test]
    fn inclusive_rect_is_inclusive_on_both_ends() {
        // 0..0 是 1 像素宽。
        assert_eq!(
            inclusive_to_rect(&tap_rect(0, 0, 0, 0)),
            Rect::new(0, 0, 1, 1)
        );
        assert_eq!(
            inclusive_to_rect(&tap_rect(3, 4, 9, 10)),
            Rect::new(3, 4, 7, 7)
        );
    }

    #[test]
    fn graphics_event_marks_the_area() {
        let mut f = FrameBuf::new(64, 32).unwrap();
        f.clear_damage();
        assert!(f.on_event(&SessionEvent::Graphics(tap_rect(8, 8, 15, 15))));
        assert!(!f.damage().is_empty());
        // 外扩 2 像素后至少覆盖原矩形。
        assert!(f.damage().rects().iter().any(|r| r.has(8, 8)));
    }

    #[test]
    fn deactivate_marks_full() {
        let mut f = FrameBuf::new(20, 10).unwrap();
        f.clear_damage();
        assert!(f.on_event(&SessionEvent::DeactivateAll));
        assert!(f.damage().is_full());
    }

    #[test]
    fn resize_only_reallocates_on_size_change() {
        let mut f = FrameBuf::new(16, 16).unwrap();
        assert!(!f.resize(16, 16));
        assert!(f.resize(32, 16));
        assert_eq!(f.size(), (32, 16));
        assert!(f.damage().is_full());
    }

    #[test]
    fn zero_size_frame_is_rejected() {
        assert!(FrameBuf::new(0, 10).is_none());
    }

    #[test]
    fn blit_writes_body_pixels_and_keeps_alpha_zero() {
        let mut f = FrameBuf::new(4, 2).unwrap();
        f.clear_damage();
        // 2x1 的 BGRA 源，alpha 故意非零。
        let src = [1u8, 2, 3, 0xff, 4, 5, 6, 0xff];
        assert!(f.blit_bgra(&src, 8, Rect::new(0, 0, 2, 1)));
        let d = &f.image().data;
        assert_eq!(&d[0..4], &[1, 2, 3, 0]);
        assert_eq!(&d[4..8], &[4, 5, 6, 0]);
        // 没写的像素保持 0。
        assert_eq!(&d[8..12], &[0, 0, 0, 0]);
    }

    #[test]
    fn blit_honours_source_stride_and_offset() {
        let mut f = FrameBuf::new(8, 2).unwrap();
        // 8 像素宽、行距 40（每行右边 8 字节填充）的源。
        let mut src = vec![0u8; 40 * 2];
        let put = |s: &mut [u8], x: usize, y: usize, px: [u8; 4]| {
            let ofs = y * 40 + x * 4;
            s[ofs..ofs + 4].copy_from_slice(&px);
        };
        put(&mut src, 0, 0, [1, 2, 3, 0xff]);
        put(&mut src, 5, 1, [10, 11, 12, 0xff]);

        assert!(f.blit_bgra(&src, 40, Rect::new(5, 1, 1, 1)));
        let ofs = f.image().stride + 5 * 4;
        assert_eq!(&f.image().data[ofs..ofs + 4], &[10, 11, 12, 0]);
        // 填充区不该被搬进来。
        assert_eq!(&f.image().data[0..4], &[0, 0, 0, 0]);
        assert_eq!(
            &f.image().data[f.image().stride..f.image().stride + 4],
            &[0, 0, 0, 0]
        );
    }

    #[test]
    fn blit_rejects_out_of_bounds() {
        let mut f = FrameBuf::new(4, 4).unwrap();
        let src = vec![0u8; 4 * 4 * 4];
        assert!(!f.blit_bgra(&src, 16, Rect::new(3, 3, 2, 1)));
        assert!(!f.blit_bgra(&[], 16, Rect::new(0, 0, 1, 1)));
        assert!(!f.blit_bgra(&src, 16, Rect::EMPTY));
        // 源缓冲比声明的区域小：必须拒绝，不能越界读。
        assert!(!f.blit_bgra(&src[..12], 16, Rect::new(0, 0, 2, 2)));
    }

    #[test]
    fn clamped_blit_only_writes_the_intersection() {
        let mut f = FrameBuf::new(4, 4).unwrap();
        f.clear_damage();
        let src = vec![0xab; 8 * 4 * 4];
        // 6x4 的矩形只有右下角 2x1 落在目标里。
        assert!(f.blit_clamped(&src, 32, SrcLayout::Bgra, Rect::new(2, 3, 6, 4)));
        assert_eq!(px(&f, 2, 3), [0xab, 0xab, 0xab, 0x00]);
        assert_eq!(px(&f, 3, 3), [0xab, 0xab, 0xab, 0x00]);
        // 越界的那些列没被写。
        assert_eq!(px(&f, 1, 3), [0, 0, 0, 0]);
        assert_eq!(px(&f, 0, 0), [0, 0, 0, 0]);
    }

    #[test]
    fn clamped_blit_survives_a_rect_beyond_both_buffers() {
        let mut f = FrameBuf::new(4, 4).unwrap();
        let src = vec![0u8; 16];
        assert!(!f.blit_clamped(&src, 8, SrcLayout::Bgra, Rect::new(9, 9, 2, 3)));
        assert!(f.image().data.iter().all(|b| *b == 0));
    }

    #[test]
    fn clamped_blit_takes_the_source_stride_not_the_frame_stride() {
        let mut f = FrameBuf::new(8, 4).unwrap();
        let src = padded_src();
        // 源行距 40、目标行距 32，只拷 (7,3) 一个像素。
        assert!(f.blit_clamped(&src, 40, SrcLayout::Bgra, Rect::new(7, 3, 1, 1)));
        assert_eq!(px(&f, 7, 3), [10, 11, 12, 0x00]);
        assert_eq!(px(&f, 0, 0), [0, 0, 0, 0]);
        assert_eq!(px(&f, 0, 3), [0, 0, 0, 0], "row padding must not land in the frame");
    }

    #[test]
    fn clamped_blit_swaps_channels_for_rgb_sources() {
        let mut f = FrameBuf::new(2, 1).unwrap();
        // RgbA32：内存里是 R,G,B,A，写进帧后应是 0x00RRGGBB 的小端字节序。
        let src = [0x11u8, 0x22, 0x33, 0xff];
        assert!(f.blit_clamped(&src, 4, SrcLayout::Rgba, Rect::new(0, 0, 1, 1)));
        assert_eq!(px(&f, 0, 0), [0x33, 0x22, 0x11, 0x00]);
    }

    #[test]
    fn clamped_blit_rejects_a_short_source() {
        let mut f = FrameBuf::new(4, 4).unwrap();
        let src = vec![0u8; 8];
        // 声明的矩形比源缓冲大：拒绝，不能越界读。
        assert!(!f.blit_clamped(&src, 16, SrcLayout::Bgra, Rect::new(0, 0, 3, 3)));
        assert!(f.image().data.iter().all(|b| *b == 0));
    }

    #[test]
    fn clamped_blit_rejects_empty_input() {
        let mut f = FrameBuf::new(4, 4).unwrap();
        assert!(!f.blit_clamped(&[], 16, SrcLayout::Bgra, Rect::new(0, 0, 1, 1)));
        assert!(!f.blit_clamped(&[0; 16], 0, SrcLayout::Bgra, Rect::new(0, 0, 1, 1)));
        assert!(!f.blit_clamped(&[0; 16], 16, SrcLayout::Bgra, Rect::EMPTY));
    }

    #[test]
    fn mark_clamps_and_rejects_outside() {
        let mut f = FrameBuf::new(8, 8).unwrap();
        f.clear_damage();
        assert!(!f.mark(Rect::new(20, 20, 4, 4)));
        assert!(f.mark(Rect::new(6, 6, 4, 4)));
        assert!(f.damage().rects().iter().all(|r| r.right() <= 8));
    }

    #[test]
    fn fill_paints_every_pixel() {
        let mut f = FrameBuf::new(3, 3).unwrap();
        f.fill(0x0011_2233);
        for v in f.image().data.chunks_exact(4) {
            assert_eq!(v, &[0x33, 0x22, 0x11, 0x00]);
        }
    }

    #[test]
    fn null_tap_never_writes() {
        let mut f = FrameBuf::new(4, 4).unwrap();
        let mut tap = NullTap;
        assert!(!tap.on_frame(f.image_mut(), tap_rect(0, 0, 3, 3)));
        assert!(f.image().data.iter().all(|b| *b == 0));
    }

    #[test]
    fn shared_frame_can_be_taken_and_put_back() {
        let sh = SharedFrame::with_size(4, 4).expect("frame");
        assert!(sh.has_pending());
        let mut b = sh.take().expect("borrowed buffer");
        assert_eq!(b.size(), (4, 4));
        assert!(sh.is_taken());
        assert!(!sh.has_pending());
        // 被借走时不能再借，也不能报有没有像素。
        assert!(sh.take().is_none());
        b.fill(0x0000_00ff);
        sh.put(b);
        assert!(sh.has_pending());
        assert_eq!(sh.size(), Some((4, 4)));
    }

    #[test]
    fn tap_sink_counts_attempts_and_rejections() {
        let s = TapSink::new();
        assert!(!s.seen());
        s.note_frame(true);
        s.note_frame(true);
        s.note_frame(false);
        assert_eq!((s.frames(), s.rects(), s.skipped()), (3, 2, 1));
        assert!(s.seen());
    }
}
