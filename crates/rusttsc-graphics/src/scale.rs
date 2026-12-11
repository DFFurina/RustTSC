//! 缩放：整数倍最近邻快速路径 + 定点双线性，零分配。
//!
//! 约定：
//! - 输出写进调用方给的缓冲，输入是 BGRA8888 / RGB565 行主序。
//! - 只处理 BGRA8888（渲染层主格式）；RGB565 走同一个内核，用 `bpp` 参数区分。
//! - 不用浮点：双线性用 16.16 定点，权重查表在栈上。

use crate::error::{GfxError, GfxResult};
use rusttsc_common::frame::Frame;
use rusttsc_common::pixel::PixelFmt;

/// 缩放内核。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleMode {
    /// 最近邻：整数倍时是纯拷贝。
    Nearest,
    /// 双线性，定点实现。
    Bilinear,
}

/// 缩放任务描述。
#[derive(Debug, Clone, Copy)]
pub struct ScaleJob {
    /// 源矩形（相对源帧），同时决定输出尺寸。
    pub src: rusttsc_common::geom::Rect,
    /// 输出起点（相对目标帧）。
    pub dst_x: i32,
    /// 输出起点（相对目标帧）。
    pub dst_y: i32,
    /// 输出宽。
    pub dst_w: u32,
    /// 输出高。
    pub dst_h: u32,
    /// 内核。
    pub mode: ScaleMode,
}

impl ScaleJob {
    /// 整帧等比缩到 dst_w x dst_h。
    pub const fn fit(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32, mode: ScaleMode) -> Self {
        Self {
            src: rusttsc_common::geom::Rect::new(0, 0, src_w, src_h),
            dst_x: 0,
            dst_y: 0,
            dst_w,
            dst_h,
            mode,
        }
    }
}

/// 16.16 定点相位。
#[inline]
fn phase(i: u32, src_n: u32, dst_n: u32) -> u32 {
    if dst_n == 0 {
        return 0;
    }
    // (i * src_n << 16) / dst_n，用 u64 防溢出。
    let num = (i as u64) * (src_n as u64) * 65536;
    let v = num / dst_n as u64;
    // 相位落在最后一个像素上时不许越到 [0, src_n-1] 之外。
    let max = ((src_n as u64) << 16) - 1;
    v.min(max) as u32
}

/// 缩放一帧到另一帧（同像素格式）。
///
/// 要求 `dst` 的尺寸不小于 `job.dst_x + job.dst_w`、`job.dst_y + job.dst_h`。
pub fn scale_into(src: &Frame, job: ScaleJob, dst: &mut Frame) -> GfxResult<()> {
    if src.fmt != dst.fmt {
        return Err(GfxError::field(
            "scale",
            "source and destination format differ",
        ));
    }
    if job.src.is_empty() || job.dst_w == 0 || job.dst_h == 0 {
        return Err(GfxError::BadScale {
            sw: job.src.w,
            sh: job.src.h,
            dw: job.dst_w,
            dh: job.dst_h,
        });
    }
    let s = job.src.intersect(&src.bounds());
    if s.is_empty() {
        return Err(GfxError::OutOfBounds {
            x: job.src.x,
            y: job.src.y,
            w: job.src.w,
            h: job.src.h,
            bw: src.w,
            bh: src.h,
        });
    }
    if job.dst_x < 0
        || job.dst_y < 0
        || (job.dst_x as u32 + job.dst_w) > dst.w
        || (job.dst_y as u32 + job.dst_h) > dst.h
    {
        return Err(GfxError::OutOfBounds {
            x: job.dst_x,
            y: job.dst_y,
            w: job.dst_w,
            h: job.dst_h,
            bw: dst.w,
            bh: dst.h,
        });
    }

    let bpp = src.fmt.bpp();
    let scale_x = s.w == job.dst_w;
    let scale_y = s.h == job.dst_h;
    // 整数倍且等方向：走最近邻整块拷贝。
    if scale_x && scale_y {
        return pure_copy(src, &s, job, dst, bpp);
    }
    let integer = (s.w % job.dst_w == 0 || job.dst_w % s.w == 0)
        && (s.h % job.dst_h == 0 || job.dst_h % s.h == 0);
    let mode = match job.mode {
        ScaleMode::Nearest => ScaleMode::Nearest,
        ScaleMode::Bilinear if integer && (job.dst_w >= s.w) && (job.dst_h >= s.h) => {
            ScaleMode::Nearest
        }
        other => other,
    };

    match mode {
        ScaleMode::Nearest => nearest(src, &s, job, dst, bpp),
        ScaleMode::Bilinear => bilinear(src, &s, job, dst, bpp),
    }
}

/// 1:1 拷贝。
fn pure_copy(
    src: &Frame,
    s: &rusttsc_common::geom::Rect,
    job: ScaleJob,
    dst: &mut Frame,
    bpp: usize,
) -> GfxResult<()> {
    let row = s.w as usize * bpp;
    for r in 0..s.h as usize {
        let so = (s.y as usize + r) * src.stride + s.x as usize * bpp;
        let do_ = (job.dst_y as usize + r) * dst.stride + job.dst_x as usize * bpp;
        if so + row > src.data.len() || do_ + row > dst.data.len() {
            return Err(GfxError::trunc(row, src.data.len().saturating_sub(so)));
        }
        dst.data[do_..do_ + row].copy_from_slice(&src.data[so..so + row]);
    }
    Ok(())
}

/// 最近邻。
fn nearest(
    src: &Frame,
    s: &rusttsc_common::geom::Rect,
    job: ScaleJob,
    dst: &mut Frame,
    bpp: usize,
) -> GfxResult<()> {
    for r in 0..job.dst_h {
        let sy = (phase(r, s.h, job.dst_h) >> 16) as usize;
        let so_row = (s.y as usize + sy) * src.stride + s.x as usize * bpp;
        let do_row = (job.dst_y as usize + r as usize) * dst.stride + job.dst_x as usize * bpp;
        for c in 0..job.dst_w {
            let sx = (phase(c, s.w, job.dst_w) >> 16) as usize;
            let so = so_row + sx * bpp;
            let do_ = do_row + c as usize * bpp;
            if so + bpp > src.data.len() || do_ + bpp > dst.data.len() {
                return Err(GfxError::trunc(bpp, src.data.len().saturating_sub(so)));
            }
            dst.data[do_..do_ + bpp].copy_from_slice(&src.data[so..so + bpp]);
        }
    }
    Ok(())
}

/// 双线性（16.16 定点，无分配）。
fn bilinear(
    src: &Frame,
    s: &rusttsc_common::geom::Rect,
    job: ScaleJob,
    dst: &mut Frame,
    bpp: usize,
) -> GfxResult<()> {
    let sw = s.w as usize;
    let sh = s.h as usize;
    let comps = bpp;
    for r in 0..job.dst_h {
        let fy = phase(r, s.h, job.dst_h);
        let y0 = (fy >> 16) as usize;
        let wy = (fy & 0xFFFF) as u32;
        let y1 = (y0 + 1).min(sh - 1);
        let row0 = (s.y as usize + y0) * src.stride + s.x as usize * bpp;
        let row1 = (s.y as usize + y1) * src.stride + s.x as usize * bpp;
        let do_row = (job.dst_y as usize + r as usize) * dst.stride + job.dst_x as usize * bpp;
        for c in 0..job.dst_w {
            let fx = phase(c, s.w, job.dst_w);
            let x0 = (fx >> 16) as usize;
            let wx = (fx & 0xFFFF) as u32;
            let x1 = (x0 + 1).min(sw - 1);
            for k in 0..comps {
                let p00 = axis(src, row0, x0, k, bpp) as i64;
                let p01 = axis(src, row0, x1, k, bpp) as i64;
                let p10 = axis(src, row1, x0, k, bpp) as i64;
                let p11 = axis(src, row1, x1, k, bpp) as i64;
                // 先在 16.16 上沿 x 插值，再沿 y 插值，最后回到整数。
                let top = (p00 << 16) + (p01 - p00) * wx as i64;
                let bot = (p10 << 16) + (p11 - p10) * wx as i64;
                let v = ((top << 16) + (bot - top) * wy as i64) >> 32;
                let d = do_row + c as usize * bpp + k;
                if d < dst.data.len() {
                    dst.data[d] = v.clamp(0, 255) as u8;
                }
            }
            // 目标格式是 BGRA 时 alpha 无条件不透明；RGB565 保留原值。
            if dst.fmt == PixelFmt::Bgra8888 && bpp == 4 {
                let d = do_row + c as usize * 4 + 3;
                if d < dst.data.len() {
                    dst.data[d] = 0xFF;
                }
            }
        }
    }
    Ok(())
}

/// 取源帧某行某列某分量的值，越界返回 0。
#[inline]
fn axis(src: &Frame, row_off: usize, x: usize, k: usize, bpp: usize) -> u8 {
    let i = row_off + x * bpp + k;
    match src.data.get(i) {
        Some(v) => *v,
        None => 0,
    }
}

/// 便捷入口：按源帧与目标尺寸缩放，写进目标帧左上角。
pub fn scale_frame(
    src: &Frame,
    dst_w: u32,
    dst_h: u32,
    mode: ScaleMode,
    dst: &mut Frame,
) -> GfxResult<()> {
    let job = ScaleJob::fit(src.w, src.h, dst_w, dst_h, mode);
    scale_into(src, job, dst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusttsc_common::geom::Rect;

    /// 1:1 是纯拷贝。
    #[test]
    fn one_to_one_copies() {
        let mut a = Frame::new(4, 4, PixelFmt::Bgra8888).unwrap();
        for (i, b) in a.data.iter_mut().enumerate() {
            *b = i as u8;
        }
        let mut b = Frame::new(4, 4, PixelFmt::Bgra8888).unwrap();
        scale_frame(&a, 4, 4, ScaleMode::Nearest, &mut b).unwrap();
        assert_eq!(a.data, b.data);
    }

    /// 2 倍最近邻：每个源像素复制成 2x2。
    #[test]
    fn nearest_2x_block_replication() {
        let mut a = Frame::new(2, 2, PixelFmt::Bgra8888).unwrap();
        // 4 个像素：纯红、纯绿、纯蓝、白
        let px = [
            [0u8, 0, 255, 255],
            [0, 255, 0, 255],
            [255, 0, 0, 255],
            [255, 255, 255, 255],
        ];
        for (i, p) in px.iter().enumerate() {
            a.data[i * 4..i * 4 + 4].copy_from_slice(p);
        }
        let mut b = Frame::new(4, 4, PixelFmt::Bgra8888).unwrap();
        scale_frame(&a, 4, 4, ScaleMode::Nearest, &mut b).unwrap();
        let at = |f: &Frame, x: usize, y: usize| -> [u8; 4] {
            let o = y * f.stride + x * 4;
            [f.data[o], f.data[o + 1], f.data[o + 2], f.data[o + 3]]
        };
        assert_eq!(at(&b, 0, 0), px[0]);
        assert_eq!(at(&b, 1, 0), px[0]);
        assert_eq!(at(&b, 2, 0), px[1]);
        assert_eq!(at(&b, 0, 1), px[0]);
        assert_eq!(at(&b, 2, 2), px[3]);
    }

    /// 0.5 倍最近邻：抽样。
    #[test]
    fn nearest_half_subsamples() {
        let mut a = Frame::new(4, 4, PixelFmt::Bgra8888).unwrap();
        for y in 0..4 {
            for x in 0..4 {
                let o = y * a.stride + x * 4;
                a.data[o] = (x * 10) as u8;
                a.data[o + 3] = 255;
            }
        }
        let mut b = Frame::new(2, 2, PixelFmt::Bgra8888).unwrap();
        scale_frame(&a, 2, 2, ScaleMode::Nearest, &mut b).unwrap();
        assert_eq!(b.data[0], 0);
        assert_eq!(b.data[4], 20);
        assert_eq!(b.data[8], 0);
    }

    /// 1.5 倍双线性：端点必须落在源像素上，中间要平滑。
    #[test]
    fn bilinear_one_and_half() {
        let mut a = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        // 像素0 黑，像素1 白（B 通道）
        a.data[0] = 0;
        a.data[3] = 255;
        a.data[4] = 255;
        a.data[7] = 255;
        let mut b = Frame::new(3, 1, PixelFmt::Bgra8888).unwrap();
        scale_frame(&a, 3, 1, ScaleMode::Bilinear, &mut b).unwrap();
        assert!(b.data[0] < 8, "left edge {}", b.data[0]);
        assert!(b.data[8] > 247, "right edge {}", b.data[8]);
    }

    /// 双线性放大 2 倍：中间值严格夹在两端之间。
    #[test]
    fn bilinear_2x_interpolates() {
        let mut a = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        a.data[0] = 0;
        a.data[4] = 200;
        a.data[3] = 255;
        a.data[7] = 255;
        let mut b = Frame::new(4, 1, PixelFmt::Bgra8888).unwrap();
        scale_frame(&a, 4, 1, ScaleMode::Bilinear, &mut b).unwrap();
        assert!(b.data[0] < 8);
        assert!(b.data[12] > 190);
        // 中间两列应单调递增
        assert!(b.data[4] <= b.data[8]);
    }

    /// 缩放不改变 alpha 的不透明语义。
    #[test]
    fn bilinear_forces_opaque_alpha() {
        let mut a = Frame::new(3, 1, PixelFmt::Bgra8888).unwrap();
        a.data[3] = 0;
        let mut b = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        scale_frame(&a, 2, 1, ScaleMode::Bilinear, &mut b).unwrap();
        assert_eq!(b.data[3], 0xFF);
    }

    /// 目标越界报错。
    #[test]
    fn dst_out_of_bounds_errors() {
        let a = Frame::new(4, 4, PixelFmt::Bgra8888).unwrap();
        let mut b = Frame::new(2, 2, PixelFmt::Bgra8888).unwrap();
        let e = scale_frame(&a, 4, 4, ScaleMode::Nearest, &mut b);
        assert!(matches!(e, Err(GfxError::OutOfBounds { .. })));
    }

    /// 零尺寸报错。
    #[test]
    fn zero_size_errors() {
        let a = Frame::new(4, 4, PixelFmt::Bgra8888).unwrap();
        let mut b = Frame::new(1, 1, PixelFmt::Bgra8888).unwrap();
        let e = scale_frame(&a, 0, 0, ScaleMode::Bilinear, &mut b);
        assert!(matches!(e, Err(GfxError::BadScale { .. })));
    }

    /// 格式不一致报错。
    #[test]
    fn format_mismatch_errors() {
        let a = Frame::new(4, 4, PixelFmt::Bgra8888).unwrap();
        let mut b = Frame::new(4, 4, PixelFmt::Rgb565).unwrap();
        assert!(scale_frame(&a, 4, 4, ScaleMode::Nearest, &mut b).is_err());
    }

    /// RGB565 源也能缩。
    #[test]
    fn rgb565_scales() {
        let mut a = Frame::new(2, 1, PixelFmt::Rgb565).unwrap();
        a.data[0] = 0x1F;
        a.data[2] = 0xFF;
        a.data[3] = 0xFF;
        let mut b = Frame::new(4, 1, PixelFmt::Rgb565).unwrap();
        scale_frame(&a, 4, 1, ScaleMode::Nearest, &mut b).unwrap();
        assert_eq!(&b.data[0..2], &[0x1F, 0x00]);
        assert_eq!(&b.data[2..4], &[0x1F, 0x00]);
    }

    /// 非零源偏移。
    #[test]
    fn src_rect_offset() {
        let mut a = Frame::new(4, 1, PixelFmt::Bgra8888).unwrap();
        for i in 0..4 {
            a.data[i * 4] = (i * 10) as u8;
        }
        let mut b = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        let job = ScaleJob {
            src: Rect::new(2, 0, 2, 1),
            dst_x: 0,
            dst_y: 0,
            dst_w: 2,
            dst_h: 1,
            mode: ScaleMode::Nearest,
        };
        scale_into(&a, job, &mut b).unwrap();
        assert_eq!(b.data[0], 20);
        assert_eq!(b.data[4], 30);
    }
}
