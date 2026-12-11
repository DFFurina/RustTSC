//! 远端帧缓冲与像素源接缝。
//!
//! 本 crate 持有「远端桌面像素」的唯一一份缓冲（`rusttsc_common::frame::Frame`）。
//! 脏区来自 [`rusttsc_net::SessionEvent::Graphics`]，只给出矩形；像素按 [`FrameTap`]
//! 契约写进缓冲——这是与网络层之间唯一的接缝，见 `TODO(link)`。

use ironrdp_pdu::geometry::InclusiveRectangle;
use rusttsc_common::frame::Frame;
use rusttsc_common::pixel::PixelFmt;
use rusttsc_net::SessionEvent;

use crate::dirty::Damage;
use crate::geom::Rect;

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
/// 用它时窗口只画这个 crate 自己生成的图案（`present::demo::paint`），
/// 远端画面**不会**出现，日志里也会明说。
#[derive(Debug, Default, Clone, Copy)]
pub struct NullTap;

impl FrameTap for NullTap {
    fn on_frame(&mut self, _image: &mut Frame, _rect: InclusiveRectangle) -> bool {
        false
    }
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
                d.copy_from_slice(
                    &(u32::from_le_bytes([s[0], s[1], s[2], s[3]]) & 0x00ff_ffff).to_le_bytes(),
                );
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
        let mut put = |s: &mut [u8], x: usize, y: usize, px: [u8; 4]| {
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
        assert_eq!(&f.image().data[f.image().stride..f.image().stride + 4], &[0, 0, 0, 0]);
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
}
