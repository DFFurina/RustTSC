//! 像素格式与批量转换。
//!
//! 渲染层只接受两种格式：BGRA8888 与 RGB565。其余深度（24/15/8/4/1bpp）
//! 在解码出口就转好，避免渲染路径上再判断格式。
//!
//! 转换函数都是「写进调用方缓冲」的形态，热路径零分配。

use core::fmt;

/// 像素格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum PixelFmt {
    /// 32 位，字节序 B G R A。
    #[default]
    Bgra8888,
    /// 16 位，5-6-5。
    Rgb565,
    /// 32 位，字节序 R G B A。
    Rgba8888,
    /// 24 位紧凑 RGB。
    Bgr888,
}

impl PixelFmt {
    /// 每像素字节数。
    pub const fn bpp(self) -> usize {
        match self {
            PixelFmt::Bgra8888 | PixelFmt::Rgba8888 => 4,
            PixelFmt::Rgb565 => 2,
            PixelFmt::Bgr888 => 3,
        }
    }

    /// 名字，用于日志与错误。
    pub const fn name(self) -> &'static str {
        match self {
            PixelFmt::Bgra8888 => "BGRA8888",
            PixelFmt::Rgb565 => "RGB565",
            PixelFmt::Rgba8888 => "RGBA8888",
            PixelFmt::Bgr888 => "BGR888",
        }
    }

    /// 把 width 像素对齐后的一行字节数。
    pub const fn stride_for(self, w: u32) -> usize {
        w as usize * self.bpp()
    }
}

impl fmt::Display for PixelFmt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// BGRA8888 → RGB565 批量转换。
///
/// 输入长度必须是 4 的倍数，输出长度必须是 2 的倍数，`n` 为像素数。
pub fn bgra_to_rgb565(src: &[u8], dst: &mut [u8], n: usize) {
    let cnt = n.min(src.len() / 4).min(dst.len() / 2);
    for i in 0..cnt {
        let s = i * 4;
        let b = src[s] as u16;
        let g = src[s + 1] as u16;
        let r = src[s + 2] as u16;
        // 高位截断，比除法快且与 mstsc 的取整一致。
        let v = ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3);
        let d = i * 2;
        dst[d] = (v & 0xff) as u8;
        dst[d + 1] = (v >> 8) as u8;
    }
}

/// RGB565 → BGRA8888 批量转换，alpha 固定 0xff。
pub fn rgb565_to_bgra(src: &[u8], dst: &mut [u8], n: usize) {
    let cnt = n.min(src.len() / 2).min(dst.len() / 4);
    for i in 0..cnt {
        let s = i * 2;
        let v = (src[s] as u16) | ((src[s + 1] as u16) << 8);
        let r = ((v >> 11) & 0x1f) as u8;
        let g = ((v >> 5) & 0x3f) as u8;
        let b = (v & 0x1f) as u8;
        let d = i * 4;
        // 位复制补齐低位，避免出现灰阶台阶。
        dst[d] = (b << 3) | (b >> 2);
        dst[d + 1] = (g << 2) | (g >> 4);
        dst[d + 2] = (r << 3) | (r >> 2);
        dst[d + 3] = 0xff;
    }
}

/// BGRA8888 → RGBA8888 的就地字节交换。
pub fn bgra_to_rgba_in_place(buf: &mut [u8]) {
    let cnt = buf.len() / 4;
    for i in 0..cnt {
        buf.swap(i * 4, i * 4 + 2);
    }
}

/// 把一行 BGR888 展开成 BGRA8888。
pub fn bgr888_row_to_bgra(src: &[u8], dst: &mut [u8], w: usize) {
    let cnt = w.min(src.len() / 3).min(dst.len() / 4);
    for i in 0..cnt {
        let s = i * 3;
        let d = i * 4;
        dst[d] = src[s];
        dst[d + 1] = src[s + 1];
        dst[d + 2] = src[s + 2];
        dst[d + 3] = 0xff;
    }
}

/// 把一行 16bpp 的 RGB555 展开成 BGRA8888。
pub fn rgb555_row_to_bgra(src: &[u8], dst: &mut [u8], w: usize) {
    let cnt = w.min(src.len() / 2).min(dst.len() / 4);
    for i in 0..cnt {
        let s = i * 2;
        let v = (src[s] as u16) | ((src[s + 1] as u16) << 8);
        let r = ((v >> 10) & 0x1f) as u8;
        let g = ((v >> 5) & 0x1f) as u8;
        let b = (v & 0x1f) as u8;
        let d = i * 4;
        dst[d] = (b << 3) | (b >> 2);
        dst[d + 1] = (g << 3) | (g >> 2);
        dst[d + 2] = (r << 3) | (r >> 2);
        dst[d + 3] = 0xff;
    }
}

/// 把一行 8bpp 的调色板索引展开成 BGRA8888，palette 为 256 个 BGRA 四元组。
pub fn pal8_row_to_bgra(src: &[u8], dst: &mut [u8], w: usize, palette: &[u8]) {
    let cnt = w.min(src.len()).min(dst.len() / 4);
    for i in 0..cnt {
        let idx = src[i] as usize * 4;
        let d = i * 4;
        if idx + 3 < palette.len() {
            dst[d..d + 4].copy_from_slice(&palette[idx..idx + 4]);
            dst[d + 3] = 0xff;
        } else {
            dst[d..d + 4].copy_from_slice(&[0, 0, 0, 0xff]);
        }
    }
}

/// 按二位一组的调色板索引展开一行 4bpp 数据。
pub fn pal4_row_to_bgra(src: &[u8], dst: &mut [u8], w: usize, palette: &[u8]) {
    let cnt = w.min(dst.len() / 4);
    for i in 0..cnt {
        let byte = src[i / 2];
        let idx = if i % 2 == 0 {
            (byte >> 4) as usize
        } else {
            (byte & 0x0f) as usize
        };
        let pi = idx * 4;
        let d = i * 4;
        if pi + 3 < palette.len() {
            dst[d..d + 4].copy_from_slice(&palette[pi..pi + 4]);
        } else {
            dst[d..d + 4].fill(0);
        }
        dst[d + 3] = 0xff;
    }
}

/// 按位展开一行 1bpp 数据，bit 为 1 取 palette[1]，否则 palette[0]。
pub fn pal1_row_to_bgra(src: &[u8], dst: &mut [u8], w: usize, palette: &[u8]) {
    let cnt = w.min(dst.len() / 4);
    for i in 0..cnt {
        let byte = src[i / 8];
        let bit = (byte >> (7 - (i % 8))) & 1;
        let pi = bit as usize * 4;
        let d = i * 4;
        if pi + 3 < palette.len() {
            dst[d..d + 4].copy_from_slice(&palette[pi..pi + 4]);
        } else {
            let v = if bit == 1 { 0xff } else { 0x00 };
            dst[d..d + 3].fill(v);
        }
        dst[d + 3] = 0xff;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bpp_and_stride() {
        assert_eq!(PixelFmt::Bgra8888.bpp(), 4);
        assert_eq!(PixelFmt::Rgb565.bpp(), 2);
        assert_eq!(PixelFmt::Bgra8888.stride_for(1920), 7680);
    }

    #[test]
    fn bgra_rgb565_round_trip_is_close() {
        let src = [
            0u8, 0, 0, 0xff, 0xff, 0, 0, 0xff, 0, 0xff, 0, 0xff, 0xff, 0xff, 0xff, 0xff,
        ];
        let mut mid = [0u8; 8];
        bgra_to_rgb565(&src, &mut mid, 4);
        let mut back = [0u8; 16];
        rgb565_to_bgra(&mid, &mut back, 4);
        // 红绿蓝白四色往返后仍应接近原值。
        assert_eq!(back[0], 0);
        assert!(back[4] > 240);
        assert!(back[9] > 240);
        assert_eq!(back[15], 0xff);
    }

    #[test]
    fn in_place_swap_only_touches_r_and_b() {
        let mut b = [1u8, 2, 3, 4];
        bgra_to_rgba_in_place(&mut b);
        assert_eq!(b, [3, 2, 1, 4]);
    }

    #[test]
    fn bgr888_row_expands_with_opaque_alpha() {
        let src = [10u8, 20, 30];
        let mut dst = [0u8; 4];
        bgr888_row_to_bgra(&src, &mut dst, 1);
        assert_eq!(dst, [10, 20, 30, 0xff]);
    }

    #[test]
    fn pal8_uses_palette_and_forces_alpha() {
        let mut palette = [0u8; 256 * 4];
        palette[4] = 9;
        palette[5] = 8;
        palette[6] = 7;
        palette[7] = 0;
        let mut dst = [0u8; 4];
        pal8_row_to_bgra(&[1], &mut dst, 1, &palette);
        assert_eq!(dst, [9, 8, 7, 0xff]);
    }

    #[test]
    fn pal1_picks_bit_order() {
        let palette = [0u8, 0, 0, 0, 1, 2, 3, 4];
        let mut dst = [0u8; 8];
        pal1_row_to_bgra(&[0b1000_0001], &mut dst, 2, &palette);
        assert_eq!(&dst[0..4], &[1, 2, 3, 0xff]);
        assert_eq!(&dst[4..8], &[0, 0, 0, 0xff]);
    }

    #[test]
    fn pal4_high_nibble_first() {
        let mut palette = [0u8; 16 * 4];
        palette[4] = 0xaa;
        palette[8] = 0xbb;
        let mut dst = [0u8; 8];
        pal4_row_to_bgra(&[0x12], &mut dst, 2, &palette);
        assert_eq!(dst[0], 0xaa);
        assert_eq!(dst[4], 0xbb);
    }

    #[test]
    fn conversions_clamp_to_smaller_buffer() {
        let src = [0u8; 40];
        let mut dst = [0u8; 4];
        bgra_to_rgb565(&src, &mut dst, 10);
        let mut dst2 = [0u8; 8];
        rgb555_row_to_bgra(&[0u8; 40], &mut dst2, 100);
        assert_eq!(dst2.len(), 8);
    }
}
