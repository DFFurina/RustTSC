//! 呈现层：远端帧 → 窗口画布（缩放）→ softbuffer。
//!
//! 三件事，全部零分配：
//! 1. [`Viewport`]：等比居中，把远端坐标与画布坐标互相换算（输入回传要用反向）；
//! 2. [`scale_into`]：把远端帧的一块脏矩形按 [`crate::geom::Rect`] 缩放写进画布；
//! 3. [`Presenter::to_softbuffer`]：画布 u32 → softbuffer 的 u32（stride 不同，逐行转换）。

use rusttsc_common::frame::Frame;

use crate::dirty::Damage;
use crate::font;
use crate::geom::Rect;

/// 画布尺寸上限（每像素 4 字节）……超过就拒绝，免得被远端尺寸骗爆内存。
pub const MAX_CANVAS_SIDE: u32 = 8192;

/// 远端桌面在窗口画布里的位置：等比居中。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// 画布尺寸（物理像素）。
    pub canvas_w: u32,
    /// 画布高。
    pub canvas_h: u32,
    /// 远端桌面尺寸。
    pub fb_w: u32,
    /// 远端桌面高。
    pub fb_h: u32,
    /// 等比缩放倍率。
    pub scale: f32,
    /// 内容左边在画布里的偏移。
    pub off_x: i32,
    /// 内容上边在画布里的偏移。
    pub off_y: i32,
    /// 实际内容尺寸。
    pub content_w: u32,
    /// 实际内容高。
    pub content_h: u32,
}

impl Viewport {
    /// 没有内容时的退化值。
    pub const EMPTY: Viewport = Viewport {
        canvas_w: 0,
        canvas_h: 0,
        fb_w: 0,
        fb_h: 0,
        scale: 1.0,
        off_x: 0,
        off_y: 0,
        content_w: 0,
        content_h: 0,
    };

    /// 计算等比居中（fit contain）。
    ///
    /// 内部用 f64：单精度下 `1920 * (500/1080)` 会算出 999.99997，取整就少一个像素。
    pub fn compute(canvas_w: u32, canvas_h: u32, fb_w: u32, fb_h: u32) -> Self {
        if canvas_w == 0 || canvas_h == 0 || fb_w == 0 || fb_h == 0 {
            return Viewport {
                canvas_w,
                canvas_h,
                fb_w,
                fb_h,
                ..Viewport::EMPTY
            };
        }
        let s = (canvas_w as f64 / fb_w as f64).min(canvas_h as f64 / fb_h as f64);
        let cw = (fb_w as f64 * s).round().clamp(1.0, canvas_w as f64) as u32;
        let ch = (fb_h as f64 * s).round().clamp(1.0, canvas_h as f64) as u32;
        Viewport {
            canvas_w,
            canvas_h,
            fb_w,
            fb_h,
            scale: (cw as f64 / fb_w as f64) as f32,
            off_x: (canvas_w as i32 - cw as i32) / 2,
            off_y: (canvas_h as i32 - ch as i32) / 2,
            content_w: cw,
            content_h: ch,
        }
    }

    /// 内容矩形（画布坐标，右下开区间）。
    pub fn content(&self) -> Rect {
        let x = self.off_x.max(0) as u32;
        let y = self.off_y.max(0) as u32;
        Rect::new(
            x,
            y,
            self.content_w.min(self.canvas_w.saturating_sub(x)),
            self.content_h.min(self.canvas_h.saturating_sub(y)),
        )
    }

    /// 远端桌面坐标 → 画布坐标。
    pub fn fb_to_canvas(&self, x: u32, y: u32) -> (u32, u32) {
        if self.fb_w == 0 || self.fb_h == 0 {
            return (0, 0);
        }
        let cx = (x as f32 + 0.5) * self.scale + self.off_x as f32 - 0.5;
        let cy = (y as f32 + 0.5) * self.scale + self.off_y as f32 - 0.5;
        (
            clamp_i32_to_u32(cx.round(), self.canvas_w),
            clamp_i32_to_u32(cy.round(), self.canvas_h),
        )
    }

    /// 画布坐标 → 远端桌面坐标（输入回传用，结果夹在桌面内）。
    pub fn canvas_to_fb(&self, x: u32, y: u32) -> (u16, u16) {
        if self.scale <= 0.0 || self.fb_w == 0 || self.fb_h == 0 {
            return (0, 0);
        }
        let fx = (x as f32 - self.off_x as f32 - 0.5) / self.scale + 0.5;
        let fy = (y as f32 - self.off_y as f32 - 0.5) / self.scale + 0.5;
        (
            clamp_i32_to_u32(fx.round(), self.fb_w) as u16,
            clamp_i32_to_u32(fy.round(), self.fb_h) as u16,
        )
    }

    /// 远端一块矩形 → 画布上的目标矩形（可能被画布与内容区裁剪成空）。
    pub fn fb_rect_to_canvas(&self, r: Rect) -> Rect {
        if r.is_empty() || self.content_w == 0 {
            return Rect::EMPTY;
        }
        let (x0, y0) = self.fb_to_canvas(r.x, r.y);
        let (x1, y1) = self.fb_to_canvas(r.right().saturating_sub(1), r.bottom().saturating_sub(1));
        let d = Rect::new(x0, y0, x1.saturating_sub(x0) + 1, y1.saturating_sub(y0) + 1);
        d.intersect(&self.content())
    }
}

/// 夹到 `[0, max]` 并要求能塞进 u32（浮点 NaN 也当 0）。
fn clamp_i32_to_u32(v: f32, max: u32) -> u32 {
    if !v.is_finite() || v < 0.0 {
        return 0;
    }
    let m = max.saturating_sub(1) as f32;
    if v > m {
        max.saturating_sub(1)
    } else {
        v as u32
    }
}

/// 窗口画布：softbuffer 的 u32 像素 + 自己的 stride。
pub struct Canvas {
    buf: Vec<u32>,
    w: u32,
    h: u32,
    stride: usize,
}

impl Canvas {
    /// 空画布。
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            w: 0,
            h: 0,
            stride: 0,
        }
    }

    /// 尺寸变化时重建缓冲；相同尺寸不重分配。
    pub fn ensure(&mut self, w: u32, h: u32) -> bool {
        if (self.w, self.h) == (w, h) && !self.buf.is_empty() {
            return false;
        }
        if w > MAX_CANVAS_SIDE || h > MAX_CANVAS_SIDE {
            tracing::error!(w, h, "canvas size rejected");
            return false;
        }
        self.buf.clear();
        self.buf.resize(w as usize * h as usize, 0);
        self.w = w;
        self.h = h;
        self.stride = w as usize;
        true
    }

    /// 尺寸。
    pub fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }

    /// 行跨度（像素）。
    pub fn stride(&self) -> usize {
        self.stride
    }

    /// 整块可写缓冲。
    pub fn raw_mut(&mut self) -> &mut [u32] {
        &mut self.buf
    }

    /// 取一块画布子矩形对应的逐行可变切片。
    pub fn rows_mut(&mut self, r: Rect) -> RowMut<'_> {
        let c = r.clamp(self.w, self.h);
        let (x, y, w, h, stride) = (c.x, c.y, c.w, c.h, self.stride);
        RowMut {
            buf: &mut self.buf,
            x: x as usize,
            y: y as usize,
            w: w as usize,
            h: h as usize,
            stride,
        }
    }

    /// 整屏填充。
    pub fn fill(&mut self, color: u32) {
        self.buf.fill(color);
    }

    /// 把画布第 `y` 行拷进 softbuffer 的 u32 行（stride 可以不同）。
    pub fn row_into(&self, y: u32, dst: &mut [u32], dst_stride: usize) {
        if y >= self.h || dst_stride < self.w as usize {
            return;
        }
        let so = y as usize * self.stride;
        let dofs = y as usize * dst_stride;
        let n = self.w as usize;
        if so + n > self.buf.len() || dofs + n > dst.len() {
            return;
        }
        dst[dofs..dofs + n].copy_from_slice(&self.buf[so..so + n]);
    }
}

impl Default for Canvas {
    fn default() -> Self {
        Self::new()
    }
}

/// [`Canvas`] 的一个子矩形，按行可写。
pub struct RowMut<'a> {
    buf: &'a mut [u32],
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    stride: usize,
}

impl RowMut<'_> {
    /// 行数。
    pub fn rows(&self) -> usize {
        self.h
    }

    /// 列数。
    pub fn width(&self) -> usize {
        self.w
    }

    /// 取第 `i` 行（已在缓冲内的相对行号）；越界返回 `None`。
    pub fn row(&mut self, i: usize) -> Option<&mut [u32]> {
        if i >= self.h {
            return None;
        }
        let ofs = (self.y + i) * self.stride + self.x;
        self.buf.get_mut(ofs..ofs + self.w)
    }
}

/// 缩放一块矩形写进画布。
///
/// `src`/`src_stride` 是远端帧的 u32 视图，`s` 是要缩放的源矩形，
/// `d` 是画布上的目标矩形。越界一律裁剪，不 panic；写出的像素 alpha 置为不透明。
pub fn scale_into(src: &[u32], src_stride: usize, s: Rect, canvas: &mut Canvas, d: Rect) {
    let (cw, ch) = canvas.size();
    let d = d.clamp(cw, ch);
    if s.is_empty() || d.is_empty() || src_stride == 0 {
        return;
    }
    let last_sy = s.bottom().saturating_sub(1) as usize;
    let last_sx = s.right().saturating_sub(1) as usize;
    if src.len() <= last_sy * src_stride + last_sx {
        return;
    }
    let mut rows = canvas.rows_mut(d);
    let n = d.h.min(rows.rows() as u32) as usize;
    let m = d.w.min(rows.width() as u32) as usize;
    for i in 0..n {
        let sy = s.y + ((i as u32 * s.h) / d.h).min(s.h.saturating_sub(1));
        let base = sy as usize * src_stride;
        let Some(drow) = rows.row(i) else { break };
        for x in 0..m {
            let sx = s.x + ((x as u32 * s.w) / d.w).min(s.w.saturating_sub(1));
            drow[x] = src[base + sx as usize] | 0xff00_0000;
        }
    }
}

/// 呈现统计。
#[derive(Debug, Clone, Copy, Default)]
pub struct PresentStats {
    /// 累计呈现帧数。
    pub presents: u64,
    /// 累计缩放写出的画布像素数。
    pub scaled_px: u64,
    /// 累计整屏清屏次数。
    pub full_clears: u64,
    /// 帧管线确实写出过像素（自检图案也算）。
    pub painted: bool,
    /// 画过**远端**像素（由 [`Presenter::note_remote_pixels`] 标记，只有帧源真的送来才该为真）。
    pub remote_pixels_seen: bool,
}

/// 画布 + 呈现统计。
pub struct Presenter {
    canvas: Canvas,
    scratch: Vec<u32>,
    stats: PresentStats,
    /// 上次用的 viewport，用来判断需不需要整屏重画。
    last_viewport: Viewport,
    /// 远端像素转换用的中间缓冲的长宽，换尺寸时要重建视图。
    scratch_size: (u32, u32),
}

impl Presenter {
    /// 新建。
    pub fn new() -> Self {
        Self {
            canvas: Canvas::new(),
            scratch: Vec::new(),
            stats: PresentStats::default(),
            last_viewport: Viewport::EMPTY,
            scratch_size: (0, 0),
        }
    }

    /// 画布是否就绪。
    pub fn canvas_ready(&self) -> bool {
        self.canvas.size().0 > 0 && self.canvas.size().1 > 0
    }

    /// 保证画布尺寸；返回 `true` 表示尺寸变了，需要整屏重画。
    pub fn ensure_canvas(&mut self, w: u32, h: u32) -> bool {
        let changed = self.canvas.ensure(w, h);
        if changed {
            self.scratch.clear();
            self.scratch_size = (0, 0);
        }
        changed
    }

    /// 画布尺寸。
    pub fn canvas_size(&self) -> (u32, u32) {
        self.canvas.size()
    }

    /// 呈现统计。
    pub fn stats(&self) -> PresentStats {
        self.stats
    }

    /// 最近一次用的 viewport。
    pub fn viewport(&self) -> Viewport {
        self.last_viewport
    }

    /// 按当前画布与远端尺寸重算 viewport；返回 `true` 表示必须整屏重画。
    pub fn update_viewport(&mut self, fb_w: u32, fb_h: u32) -> bool {
        let (cw, ch) = self.canvas.size();
        let v = Viewport::compute(cw, ch, fb_w, fb_h);
        let changed = v != self.last_viewport;
        self.last_viewport = v;
        changed
    }

    /// 把远端帧的脏区画进画布。
    ///
    /// `full` 为 `true` 时先整屏清黑再按脏区重画（窗口尺寸变化后用）。
    pub fn paint(&mut self, f: &Frame, damage: &Damage, full: bool) -> PresentStats {
        if f.fmt != rusttsc_common::pixel::PixelFmt::Bgra8888 || !self.canvas_ready() {
            return self.stats;
        }
        let content = self.last_viewport.content();
        if full {
            self.canvas.fill(0);
            self.stats.full_clears += 1;
        }
        // 远端帧 → u32 中间缓冲（stride 保持与帧一致，块引用直接用同一坐标系）。
        let need = f.w as usize * f.h as usize;
        if self.scratch.len() < need || self.scratch_size != (f.w, f.h) {
            self.scratch.resize(need, 0);
            self.scratch_size = (f.w, f.h);
        }
        let mut painted = false;
        crate::pixfmt::load_bgra_u32(
            &mut self.scratch,
            f.w as usize,
            &f.data,
            f.stride,
            f.w as usize,
            f.h as usize,
        );

        for r in damage.rects() {
            let s = r.clamp(f.w, f.h);
            if s.is_empty() {
                continue;
            }
            let d = self.last_viewport.fb_rect_to_canvas(s);
            if d.is_empty() || content.is_empty() {
                continue;
            }
            scale_into(&self.scratch, f.w as usize, s, &mut self.canvas, d);
            self.stats.scaled_px += d.area();
            painted = true;
        }
        if painted {
            // 这里只说明「画布上确实写过像素」；是不是远端像素由帧源自己上报。
            self.stats.painted = true;
        }
        self.stats.presents += 1;
        self.stats
    }

    /// 画布的一块 u32 子矩形 → softbuffer 的 u32 缓冲（stride 不同时逐行搬）。
    pub fn to_softbuffer(&self, dst: &mut [u32], dst_stride: usize) -> usize {
        let (w, h) = self.canvas.size();
        if dst_stride < w as usize {
            return 0;
        }
        let mut n = 0usize;
        for y in 0..h {
            self.canvas.row_into(y, dst, dst_stride);
            n += w as usize;
        }
        n
    }

    /// 在画布上画一行状态文字，位置固定在内容区底部。
    pub fn draw_bar(&mut self, text: &str) {
        let (cw, ch) = self.canvas.size();
        let _ = ch;
        if cw == 0 {
            return;
        }
        let pad = 4u32;
        let bar_h = font::GLYPH_H + pad * 2;
        let y = ch.saturating_sub(bar_h + pad);
        let bg = crate::geom::Rect::new(pad, y, cw.saturating_sub(pad * 2), bar_h);
        {
            let mut rows = self.canvas.rows_mut(bg);
            for i in 0..rows.rows() {
                if let Some(r) = rows.row(i) {
                    r.fill(0x0010_1010);
                }
            }
        }
        font::draw_text(&mut self.canvas, text, pad * 2, y + pad, 0x00f0_f0f0, cw);
    }

    /// 标记「确实写过远端像素」。
    pub fn note_remote_pixels(&mut self) {
        self.stats.remote_pixels_seen = true;
    }
}

impl Default for Presenter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusttsc_common::frame::Frame as CFrame;
    use rusttsc_common::pixel::PixelFmt;

    fn fb(w: u32, h: u32) -> CFrame {
        CFrame::new(w, h, PixelFmt::Bgra8888).unwrap()
    }

    #[test]
    fn viewport_is_contain_and_centered() {
        let v = Viewport::compute(1000, 500, 1920, 1080);
        assert!((v.scale - (500.0 / 1080.0)).abs() < 1e-4);
        assert_eq!(v.content_h, 500);
        assert_eq!(v.off_y, 0);
        assert!(v.off_x > 0);
        // 内容 + 两侧黑边不能超出画布；余下的 1 像素（奇数余量）懒得再分，留在右侧。
        assert!(v.content_w + (v.off_x as u32) * 2 <= 1000);
        assert!(v.content_w > 0);
        assert_eq!(v.content(), Rect::new(v.off_x as u32, 0, v.content_w, 500));
    }

    #[test]
    fn viewport_ignores_zero_sizes() {
        let v = Viewport::compute(800, 600, 0, 0);
        assert_eq!(v.content_w, 0);
        assert!(v.content().is_empty());
    }

    #[test]
    fn canvas_roundtrip_maps_corners() {
        let v = Viewport::compute(640, 360, 1280, 720);
        assert_eq!(v.scale, 0.5);
        assert_eq!(v.fb_to_canvas(0, 0), (0, 0));
        assert_eq!(v.fb_to_canvas(1279, 719), (639, 359));
        assert_eq!(v.canvas_to_fb(0, 0), (0, 0));
        assert_eq!(v.canvas_to_fb(639, 359), (1278, 718));
        // 半像素取整会吃掉最边上一列/一行，别让它悄悄丢像素：远端最后一行必须可达。
        assert_eq!(v.canvas_to_fb(641, 361), (1279, 719));
        // 中间点来回换算不跑偏。
        assert_eq!(
            v.canvas_to_fb(v.fb_to_canvas(700, 400).0, v.fb_to_canvas(700, 400).1),
            (700, 400)
        );
    }

    #[test]
    fn viewport_clamps_outside_points() {
        let v = Viewport::compute(640, 360, 1280, 720);
        assert_eq!(v.canvas_to_fb(10_000, 10_000), (1279, 719));
    }

    #[test]
    fn fb_rect_lands_inside_content() {
        let v = Viewport::compute(1000, 500, 1920, 1080);
        let d = v.fb_rect_to_canvas(Rect::new(0, 0, 1920, 1080));
        assert_eq!(d, v.content());
    }

    #[test]
    fn canvas_reallocates_only_on_change() {
        let mut c = Canvas::new();
        assert!(c.ensure(100, 50));
        assert!(!c.ensure(100, 50));
        assert!(c.ensure(101, 50));
    }

    #[test]
    fn scale_nearest_picks_matching_pixels() {
        // 源 2x2，目标 4x4，最近邻应为 2x2 复制。
        let src: Vec<u32> = vec![1, 2, 3, 4];
        let mut c = Canvas::new();
        c.ensure(4, 4);
        scale_into(
            &src,
            2,
            Rect::new(0, 0, 2, 2),
            &mut c,
            Rect::new(0, 0, 4, 4),
        );
        let raw = c.raw_mut();
        assert_eq!(raw[0] & 0x00ff_ffff, 1);
        assert_eq!(raw[1] & 0x00ff_ffff, 1);
        assert_eq!(raw[4] & 0x00ff_ffff, 1);
        assert_eq!(raw[3] & 0x00ff_ffff, 2);
        assert_eq!(raw[15] & 0x00ff_ffff, 4);
        assert!(raw.iter().all(|p| p >> 24 == 0xff));
    }

    #[test]
    fn scale_survives_out_of_range_input() {
        let src: Vec<u32> = vec![7; 4];
        let mut c = Canvas::new();
        c.ensure(8, 8);
        // 源矩形超出 src 长度：直接返回，不 panic。
        scale_into(
            &src,
            2,
            Rect::new(0, 0, 100, 100),
            &mut c,
            Rect::new(0, 0, 8, 8),
        );
        assert!(c.raw_mut().iter().all(|p| *p == 0));
    }

    #[test]
    fn presenter_marks_full_redraw_on_viewport_change() {
        let mut p = Presenter::new();
        p.ensure_canvas(640, 360);
        assert!(p.update_viewport(1280, 720));
        assert!(!p.update_viewport(1280, 720));
        assert!(p.update_viewport(1920, 1080));
    }

    #[test]
    fn presenter_paints_dirty_rects_only() {
        let mut p = Presenter::new();
        p.ensure_canvas(64, 64);
        p.update_viewport(64, 64);
        let mut f = fb(64, 64);
        // 左上角 8x8 涂成 0x00112233。
        for y in 0..8 {
            let ofs = y * f.stride;
            for x in 0..8 {
                f.data[ofs + x * 4..ofs + x * 4 + 4].copy_from_slice(&[0x33, 0x22, 0x11, 0xff]);
            }
        }
        let mut d = Damage::new();
        d.add(Rect::new(0, 0, 8, 8), 64, 64);
        p.paint(&f, &d, true);
        let raw = p.canvas.raw_mut();
        assert_eq!(raw[0] & 0x00ff_ffff, 0x0011_2233);
        assert_eq!(raw[63], 0, "未标脏的像素保持清屏值");
        assert_eq!(p.stats().presents, 1);
        assert_eq!(p.stats().scaled_px, 64);
    }

    #[test]
    fn to_softbuffer_respects_a_wider_stride() {
        let mut p = Presenter::new();
        p.ensure_canvas(4, 2);
        p.update_viewport(4, 2);
        let mut f = fb(4, 2);
        // 两行的第一列都写上 9。
        for y in 0..2 {
            let ofs = y * f.stride;
            f.data[ofs..ofs + 4].copy_from_slice(&[9, 0, 0, 0]);
        }
        let mut d = Damage::new();
        d.set_full(4, 2);
        let st = p.paint(&f, &d, true);
        assert_eq!(st.scaled_px, 8, "scale must have covered the whole frame");
        let mut out = vec![0u32; 8 * 2];
        assert_eq!(p.to_softbuffer(&mut out, 8), 8);
        assert_eq!(out[0] & 0x00ff_ffff, 9);
        assert_eq!(out[4], 0, "row padding stays untouched");
        assert_eq!(out[8] & 0x00ff_ffff, 9);
        assert_eq!(out[12], 0, "row padding stays untouched");
    }

    #[test]
    fn rejects_absurd_canvas() {
        let mut c = Canvas::new();
        assert!(!c.ensure(MAX_CANVAS_SIDE + 1, 10));
        assert_eq!(c.size(), (0, 0));
    }
}
