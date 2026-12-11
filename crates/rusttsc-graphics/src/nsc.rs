//! NSCodec（[MS-RDPNSC] 2.2.2）解压。
//!
//! 流结构：
//! `LumaPlaneByteCount(4) | OrangeChromaPlaneByteCount(4) | GreenChromaPlaneByteCount(4)`
//! `| AlphaPlaneByteCount(4) | ColorLossLevel(1) | ChromaSubsamplingLevel(1) | Reserved(2)`
//! 之后依次是四个平面，每个平面要么是原始字节，要么是 RLE（4 字节 EndData 结尾）。
//!
//! 色空间是 AYCoCg：`CO = R - B`、`CG = G - (R + B)/2`、`Y = G + (R + B)/2`，
//! 逆变换见 [MS-RDPEGDI] 3.1.9.1.2；有损档用 ColorLossLevel 补回被截掉的低位。

use crate::error::{GfxError, GfxResult};
use rusttsc_common::frame::Frame;
use rusttsc_common::geom::Rect;
use rusttsc_common::pixel::PixelFmt;

/// 头部固定长度。
pub const NSC_HEADER: usize = 20;
/// RLE 平面结尾的 EndData 长度。
pub const RLE_END_DATA: usize = 4;
/// 单轴尺寸上限，防恶意长度导致超大分配。
pub const MAX_DIM: usize = 8192;

/// 解析出来的流头。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NscHeader {
    /// 亮度平面字节数。
    pub luma_len: usize,
    /// Co 平面字节数。
    pub co_len: usize,
    /// Cg 平面字节数。
    pub cg_len: usize,
    /// Alpha 平面字节数，0 表示没有 alpha。
    pub alpha_len: usize,
    /// 1..=7，色损等级。
    pub loss: u8,
    /// 0 表示 4:4:4，1 表示 4:2:0。
    pub subsample: u8,
}

impl NscHeader {
    /// 从流头解析。
    pub fn parse(src: &[u8]) -> GfxResult<Self> {
        if src.len() < NSC_HEADER {
            return Err(GfxError::trunc(NSC_HEADER, src.len()));
        }
        let rd_u32 = |o: usize| -> usize {
            u32::from_le_bytes([src[o], src[o + 1], src[o + 2], src[o + 3]]) as usize
        };
        let h = Self {
            luma_len: rd_u32(0),
            co_len: rd_u32(4),
            cg_len: rd_u32(8),
            alpha_len: rd_u32(12),
            loss: src[16],
            subsample: src[17],
        };
        if !(1..=7).contains(&h.loss) {
            return Err(GfxError::field("colorLossLevel", "must be in 1..=7"));
        }
        if h.subsample > 1 {
            return Err(GfxError::field("chromaSubsamplingLevel", "must be 0 or 1"));
        }
        if h.luma_len == 0 || h.co_len == 0 || h.cg_len == 0 {
            return Err(GfxError::field(
                "planeByteCount",
                "luma and chroma must be present",
            ));
        }
        Ok(h)
    }

    /// 载荷总长度（不含头）。
    pub fn payload_len(&self) -> usize {
        self.luma_len + self.co_len + self.cg_len + self.alpha_len
    }
}

/// NSCodec 解码器的复用缓冲。
pub struct NscDecoder {
    /// 亮度平面。
    luma: Vec<u8>,
    /// Co 平面。
    co: Vec<u8>,
    /// Cg 平面。
    cg: Vec<u8>,
    /// Alpha 平面。
    alpha: Vec<u8>,
    /// 平面缓冲当前可容纳的样本数。
    cap: usize,
}

impl Default for NscDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl NscDecoder {
    /// 空构造，缓冲按需增长一次。
    pub fn new() -> Self {
        Self {
            luma: Vec::new(),
            co: Vec::new(),
            cg: Vec::new(),
            alpha: Vec::new(),
            cap: 0,
        }
    }

    /// 平面缓冲当前容量（样本数），测试用。
    pub fn capacity(&self) -> usize {
        self.cap
    }

    /// 保证四个平面缓冲都能装下 n 个样本。
    fn reserve(&mut self, n: usize) {
        if n > self.cap {
            self.luma.resize(n, 0);
            self.co.resize(n, 0);
            self.cg.resize(n, 0);
            self.alpha.resize(n, 0);
            self.cap = n;
        }
    }

    /// 解一条 NSCodec 位图流并贴进目标帧，返回实际覆盖的矩形。
    pub fn decode(
        &mut self,
        src: &[u8],
        w: u32,
        h: u32,
        dst_x: i32,
        dst_y: i32,
        dst: &mut Frame,
    ) -> GfxResult<Rect> {
        if w == 0 || h == 0 {
            return Err(GfxError::field("dimensions", "zero width or height"));
        }
        if w as usize > MAX_DIM || h as usize > MAX_DIM {
            return Err(GfxError::field("dimensions", "exceeds decode limit"));
        }
        let head = NscHeader::parse(src)?;
        let payload = head.payload_len();
        if src.len() < NSC_HEADER + payload {
            return Err(GfxError::trunc(NSC_HEADER + payload, src.len()));
        }
        let body = &src[NSC_HEADER..NSC_HEADER + payload];

        let (luma_w, luma_h, chroma_w, chroma_h) =
            plane_dims(w as usize, h as usize, head.subsample);
        let luma_n = luma_w * luma_h;
        let chroma_n = chroma_w * chroma_h;
        let alpha_n = if head.alpha_len == 0 {
            0
        } else {
            w as usize * h as usize
        };
        self.reserve(luma_n.max(chroma_n).max(alpha_n));

        // 平面顺序固定：luma、co、cg、alpha。
        let mut o = 0usize;
        let l = &body[o..o + head.luma_len];
        o += head.luma_len;
        let c1 = &body[o..o + head.co_len];
        o += head.co_len;
        let c2 = &body[o..o + head.cg_len];
        o += head.cg_len;
        let a = &body[o..o + head.alpha_len];

        expand_plane(l, &mut self.luma[..luma_n], "lumaPlaneByteCount")?;
        expand_plane(c1, &mut self.co[..chroma_n], "orangeChromaPlaneByteCount")?;
        expand_plane(c2, &mut self.cg[..chroma_n], "greenChromaPlaneByteCount")?;
        if head.alpha_len != 0 {
            expand_plane(a, &mut self.alpha[..alpha_n], "alphaPlaneByteCount")?;
        }

        let want = Rect::new(dst_x, dst_y, w, h);
        let r = want.intersect(&dst.bounds());
        if r.is_empty() {
            return Ok(Rect::EMPTY);
        }
        let shift = (head.loss - 1) as u32;
        let sub = head.subsample == 1;
        let bpp = dst.fmt.bpp();
        for row in 0..r.h as usize {
            let sy = (r.y - dst_y) as usize + row;
            let do_row = (r.y as usize + row) * dst.stride + r.x as usize * bpp;
            for col in 0..r.w as usize {
                let sx = (r.x - dst_x) as usize + col;
                let li = sy * luma_w + sx;
                let ci = if sub {
                    (sy / 2) * chroma_w + sx / 2
                } else {
                    sy * chroma_w + sx
                };
                let lum = self.luma.get(li).copied().unwrap_or(0);
                let co = self.co.get(ci).copied().unwrap_or(0);
                let cg = self.cg.get(ci).copied().unwrap_or(0);
                let (red, green, blue) = ycocg_to_rgb(shift, lum, co, cg);
                let alpha = if head.alpha_len == 0 {
                    0xFF
                } else {
                    self.alpha
                        .get(sy * w as usize + sx)
                        .copied()
                        .unwrap_or(0xFF)
                };
                write_bgra_px(dst, do_row + col * bpp, [blue, green, red, alpha]);
            }
        }
        Ok(r)
    }
}

/// 平面尺寸：4:2:0 时亮度按 8 宽、2 高对齐，色度取一半。
fn plane_dims(w: usize, h: usize, subsample: u8) -> (usize, usize, usize, usize) {
    if subsample == 0 {
        (w, h, w, h)
    } else {
        let lw = w.div_ceil(8) * 8;
        let lh = h.div_ceil(2) * 2;
        (lw, lh, lw / 2, lh / 2)
    }
}

/// 展开一个平面：字节数等于原始大小时直接拷贝，否则按 RLE 解。
fn expand_plane(src: &[u8], out: &mut [u8], field: &'static str) -> GfxResult<()> {
    let want = out.len();
    if src.len() > want {
        return Err(GfxError::field(
            field,
            "compressed plane larger than its raw size",
        ));
    }
    if src.len() == want {
        out.copy_from_slice(src);
        return Ok(());
    }
    if src.len() < RLE_END_DATA {
        return Err(GfxError::field(field, "RLE plane is missing its EndData"));
    }
    let seg_end = src.len() - RLE_END_DATA;
    let mut off = 0usize;
    let mut pos = 0usize;
    while off < seg_end {
        let value = src[off];
        off += 1;
        let run = if off < seg_end && src[off] == value {
            off += 1;
            if off == seg_end {
                return Err(GfxError::field(
                    field,
                    "RLE run is missing its length factor",
                ));
            }
            let factor = src[off];
            off += 1;
            if factor == u8::MAX {
                if seg_end - off < 4 {
                    return Err(GfxError::field(field, "long RLE run is missing its length"));
                }
                let n = u32::from_le_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]])
                    as usize;
                off += 4;
                n
            } else {
                factor as usize + 2
            }
        } else {
            1
        };
        if pos + run > want {
            return Err(GfxError::field(field, "RLE output exceeds plane size"));
        }
        out[pos..pos + run].fill(value);
        pos += run;
    }
    // EndData 之前的尾部就是原样字节。
    let tail = &src[seg_end..];
    if pos + tail.len() > want {
        return Err(GfxError::field(field, "RLE tail exceeds plane size"));
    }
    out[pos..pos + tail.len()].copy_from_slice(tail);
    pos += tail.len();
    if pos != want {
        return Err(GfxError::field(
            field,
            "RLE output does not fill plane size",
        ));
    }
    Ok(())
}

/// AYCoCg 逆变换 + 色损恢复。
#[inline]
pub fn ycocg_to_rgb(shift: u32, luma: u8, co: u8, cg: u8) -> (u8, u8, u8) {
    // 先按 u8 回绕左移补回被截掉的低位，再有符号扩展；
    // 顺序反过来（先扩展后移位）会把低位溢出成另一条通道的值。
    let co = (co.wrapping_shl(shift) as i8) as i16;
    let cg = (cg.wrapping_shl(shift) as i8) as i16;
    let luma = luma as i16;
    let t = luma - cg;
    (clamp_u8(t + co), clamp_u8(luma + cg), clamp_u8(t - co))
}

/// 夹到 u8。
#[inline]
pub fn clamp_u8(v: i16) -> u8 {
    if v < 0 {
        0
    } else if v > 255 {
        255
    } else {
        v as u8
    }
}

/// 按目标格式写一个 BGRA 像素。
#[inline]
pub fn write_bgra_px(dst: &mut Frame, off: usize, bgra: [u8; 4]) {
    match dst.fmt {
        PixelFmt::Bgra8888 => {
            if off + 4 <= dst.data.len() {
                dst.data[off..off + 4].copy_from_slice(&bgra);
            }
        }
        PixelFmt::Rgba8888 => {
            if off + 4 <= dst.data.len() {
                dst.data[off] = bgra[2];
                dst.data[off + 1] = bgra[1];
                dst.data[off + 2] = bgra[0];
                dst.data[off + 3] = bgra[3];
            }
        }
        PixelFmt::Rgb565 => {
            if off + 2 <= dst.data.len() {
                let v = (((bgra[2] as u16) >> 3) << 11)
                    | (((bgra[1] as u16) >> 2) << 5)
                    | ((bgra[0] as u16) >> 3);
                dst.data[off..off + 2].copy_from_slice(&v.to_le_bytes());
            }
        }
        PixelFmt::Bgr888 => {
            if off + 3 <= dst.data.len() {
                dst.data[off] = bgra[0];
                dst.data[off + 1] = bgra[1];
                dst.data[off + 2] = bgra[2];
            }
        }
    }
}

/// 把一行 BGRA 按目标格式（BGRA/RGBA/565/BGR888）写进帧，各 codec 共用。
pub fn blit_bgra_row(dst: &mut Frame, off: usize, src: &[u8], n: usize) {
    let bpp = dst.fmt.bpp();
    for k in 0..n {
        let s = k * 4;
        if s + 4 > src.len() {
            break;
        }
        write_bgra_px(
            dst,
            off + k * bpp,
            [src[s], src[s + 1], src[s + 2], src[s + 3]],
        );
    }
}

/// 便捷入口：解一条流并贴到帧左上角。
pub fn decode_nsc(
    src: &[u8],
    w: u32,
    h: u32,
    dec: &mut NscDecoder,
    dst: &mut Frame,
) -> GfxResult<Rect> {
    dec.decode(src, w, h, 0, 0, dst)
}

/// 按 NSCodec 规则拼一条流，仅测试用。
#[cfg(test)]
fn build_stream(luma: &[u8], co: &[u8], cg: &[u8], alpha: &[u8], loss: u8, sub: u8) -> Vec<u8> {
    let mut v = Vec::with_capacity(NSC_HEADER + luma.len() + co.len() + cg.len() + alpha.len());
    for p in [luma, co, cg, alpha] {
        v.extend_from_slice(&(p.len() as u32).to_le_bytes());
    }
    v.extend_from_slice(&[loss, sub, 0, 0]);
    v.extend_from_slice(luma);
    v.extend_from_slice(co);
    v.extend_from_slice(cg);
    v.extend_from_slice(alpha);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 已知向量：单像素黑。
    #[test]
    fn known_vector_single_black_pixel() {
        let data = build_stream(&[0], &[0], &[0], &[0xFF], 3, 0);
        let mut d = NscDecoder::new();
        let mut f = Frame::new(1, 1, PixelFmt::Bgra8888).unwrap();
        let r = decode_nsc(&data, 1, 1, &mut d, &mut f).unwrap();
        assert_eq!(r, Rect::new(0, 0, 1, 1));
        assert_eq!(&f.data[0..4], &[0, 0, 0, 0xFF]);
    }

    /// 已知向量：通道顺序是 B,G,R。
    #[test]
    fn known_vector_channel_order() {
        let data = build_stream(&[100], &[10], &[0], &[], 1, 0);
        let mut d = NscDecoder::new();
        let mut f = Frame::new(1, 1, PixelFmt::Bgra8888).unwrap();
        decode_nsc(&data, 1, 1, &mut d, &mut f).unwrap();
        assert_eq!(&f.data[0..4], &[90, 100, 110, 0xFF]);
    }

    /// 已知向量：色损恢复走有符号回绕。
    #[test]
    fn known_vector_wrapping_chroma() {
        let data = build_stream(&[93], &[40], &[63], &[], 3, 0);
        let mut d = NscDecoder::new();
        let mut f = Frame::new(1, 1, PixelFmt::Bgra8888).unwrap();
        decode_nsc(&data, 1, 1, &mut d, &mut f).unwrap();
        assert_eq!(&f.data[0..4], &[193, 89, 1, 0xFF]);
    }

    /// RLE 短 run。
    #[test]
    fn rle_short_run_plane() {
        let mut out = [0u8; 8];
        expand_plane(&[0x33, 0x33, 0x02, 1, 2, 3, 4], &mut out, "t").unwrap();
        assert_eq!(out, [0x33, 0x33, 0x33, 0x33, 1, 2, 3, 4]);
    }

    /// RLE 长 run（factor 0xFF）。
    #[test]
    fn rle_long_run_plane() {
        let mut c = vec![0x55u8, 0x55, 0xFF];
        c.extend_from_slice(&296u32.to_le_bytes());
        c.extend_from_slice(&[1, 2, 3, 4]);
        let mut out = vec![0u8; 300];
        expand_plane(&c, &mut out, "t").unwrap();
        assert!(out[..296].iter().all(|v| *v == 0x55));
        assert_eq!(&out[296..], &[1, 2, 3, 4]);
    }

    /// RLE 越界报错。
    #[test]
    fn rle_overrun_errors() {
        let mut out = [0u8; 9];
        assert!(expand_plane(&[0x33, 0x33, 0x04, 1, 2, 3, 4], &mut out, "t").is_err());
    }

    /// 4:2:0 子采样：色度按 2x2 复制，只寻址原图区域。
    #[test]
    fn subsampled_planes_expand() {
        let data = build_stream(&[100; 32], &[0; 8], &[0; 8], &[0xFF; 9], 3, 1);
        let mut d = NscDecoder::new();
        let mut f = Frame::new(3, 3, PixelFmt::Bgra8888).unwrap();
        decode_nsc(&data, 3, 3, &mut d, &mut f).unwrap();
        for i in 0..9 {
            assert_eq!(f.data[i * 4], f.data[0], "pixel {i}");
        }
    }

    /// 色损等级非法。
    #[test]
    fn rejects_bad_loss_level() {
        let data = build_stream(&[0], &[0], &[0], &[], 0, 0);
        assert!(NscHeader::parse(&data).is_err());
    }

    /// 子采样等级非法。
    #[test]
    fn rejects_bad_subsample() {
        let data = build_stream(&[0], &[0], &[0], &[], 1, 2);
        assert!(NscHeader::parse(&data).is_err());
    }

    /// 载荷被截断。
    #[test]
    fn rejects_truncated_payload() {
        let mut data = build_stream(&[0], &[0], &[0], &[], 1, 0);
        data.pop();
        let mut d = NscDecoder::new();
        let mut f = Frame::new(1, 1, PixelFmt::Bgra8888).unwrap();
        assert!(decode_nsc(&data, 1, 1, &mut d, &mut f).is_err());
    }

    /// 零尺寸。
    #[test]
    fn rejects_zero_size() {
        let data = build_stream(&[0], &[0], &[0], &[], 1, 0);
        let mut d = NscDecoder::new();
        let mut f = Frame::new(1, 1, PixelFmt::Bgra8888).unwrap();
        assert!(decode_nsc(&data, 0, 1, &mut d, &mut f).is_err());
    }

    /// RGB565 目标。
    #[test]
    fn rgb565_target() {
        let data = build_stream(&[0], &[0], &[0], &[], 1, 0);
        let mut d = NscDecoder::new();
        let mut f = Frame::new(1, 1, PixelFmt::Rgb565).unwrap();
        decode_nsc(&data, 1, 1, &mut d, &mut f).unwrap();
        assert_eq!(u16::from_le_bytes([f.data[0], f.data[1]]), 0);
    }

    /// 贴到帧内偏移 + 完全越界给空矩形。
    #[test]
    fn blit_offset_and_clip() {
        let data = build_stream(&[0], &[0], &[0], &[0xFF], 1, 0);
        let mut d = NscDecoder::new();
        let mut f = Frame::new(4, 4, PixelFmt::Bgra8888).unwrap();
        assert_eq!(d.decode(&data, 1, 1, 4, 4, &mut f).unwrap(), Rect::EMPTY);
        let r2 = d.decode(&data, 1, 1, 2, 2, &mut f).unwrap();
        assert_eq!(r2, Rect::new(2, 2, 1, 1));
        let o = 2 * f.stride + 8;
        assert_eq!(f.data[o + 3], 0xFF);
    }

    /// 缓冲跨帧复用，容量只增一次。
    #[test]
    fn buffers_are_reused() {
        let mut d = NscDecoder::new();
        let mut f = Frame::new(16, 16, PixelFmt::Bgra8888).unwrap();
        let data = build_stream(&[0; 256], &[0; 256], &[0; 256], &[], 1, 0);
        decode_nsc(&data, 16, 16, &mut d, &mut f).unwrap();
        let cap1 = d.capacity();
        decode_nsc(&data, 16, 16, &mut d, &mut f).unwrap();
        assert_eq!(d.capacity(), cap1);
    }
}
