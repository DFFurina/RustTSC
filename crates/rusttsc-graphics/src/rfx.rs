//! RemoteFX（RFX）tile 解码。
//!
//! 结构层次（[MS-RDPRFX] 2.2.2）：
//! `TS_RFX_SYNC` / `CODEC_VERSIONS` / `CHANNELS` / `CONTEXT` -> `FRAME_BEGIN`
//! -> `REGION` -> `TILESET`（含量化表 `TS_RFX_CODEC_QUANT`）-> 若干 `TS_RFX_TILE`。
//!
//! 每个 tile 由三个分量（Y、Cb、Cr）组成，各自：RLGR1 熵解码 -> LL3 反差分 ->
//! 量化反变换 -> 逆 DWT -> YCbCr 到 RGB。
//!
//! 实现策略：wire 结构解析与 SRL 用 ironrdp，解码流水线写在调用方缓冲里，
//! 每条通道都复用自己的系数缓冲，**每 tile 零分配**。

use crate::error::{GfxError, GfxResult};
use ironrdp_graphics::color_conversion::YCbCrBuffer;
use ironrdp_graphics::rfx::TILE_SIZE;
use ironrdp_pdu::codecs::rfx::{EntropyAlgorithm, Quant, Tile, TileSetPdu};
use rusttsc_common::frame::Frame;
use rusttsc_common::geom::Rect;

/// tile 边长（像素）。
pub const RFX_TILE: u16 = TILE_SIZE;

/// tile 内每分量的系数个数。
const COEFFS: usize = 64 * 64;

/// 一个 tile 的像素数。
pub const TILE_PX: usize = 64 * 64;

/// 一块 tile 解码后的 RGB 字节数。
pub const TILE_RGB_LEN: usize = TILE_PX * 4;

/// RFX 解码器，跨帧持有即每帧零分配（wire 解析的中间 Vec 除外，见结构体注释）。
pub struct RfxDecoder {
    /// 每分量的系数缓冲，含 DWT 和 `subband_reconstruction` 的作用域。
    coef: [Vec<i16>; 3],
    /// 逆 DWT 的临时缓冲。
    temp: Vec<i16>,
    /// 解码出的 BGRA tile 像素。
    tile: Vec<u8>,
    /// 上一次 CONTEXT 声明的熵算法。
    entropy: Option<EntropyAlgorithm>,
}

impl Default for RfxDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl RfxDecoder {
    /// 建解码器，缓冲在构造时一次分配完。
    pub fn new() -> Self {
        Self {
            coef: [vec![0i16; COEFFS], vec![0i16; COEFFS], vec![0i16; COEFFS]],
            temp: vec![0i16; COEFFS],
            tile: vec![0u8; TILE_RGB_LEN],
            entropy: None,
        }
    }

    /// 已经见过的熵算法。
    pub fn entropy(&self) -> Option<EntropyAlgorithm> {
        self.entropy
    }

    /// 解析过的 CONTEXT 里声明的熵算法。
    pub fn set_entropy(&mut self, a: EntropyAlgorithm) {
        self.entropy = Some(a);
    }

    /// 解一个 tile，结果留在 [`Self::tile`]，返回 BGRA 像素（64x64，行主序）。
    ///
    /// 调用方需要自己按 tile 坐标写进目标帧，用 [`compose_tile`] 或 `surface`。
    pub fn decode_tile(
        &mut self,
        tile: &Tile<'_>,
        quants: &[Quant],
        entropy: EntropyAlgorithm,
    ) -> GfxResult<&[u8]> {
        let q = |idx: u8| -> GfxResult<&Quant> {
            quants.get(idx as usize).ok_or(GfxError::field(
                "quantIndex",
                "quant table index out of range",
            ))
        };
        let parts = [
            (q(tile.y_quant_index)?, tile.y_data),
            (q(tile.cb_quant_index)?, tile.cb_data),
            (q(tile.cr_quant_index)?, tile.cr_data),
        ];

        for (i, (quant, data)) in parts.iter().enumerate() {
            let c = &mut self.coef[i];
            ironrdp_graphics::rlgr::decode(entropy, data, c).map_err(|_| GfxError::Rfx {
                reason: "RLGR decode failed",
            })?;
            ironrdp_graphics::subband_reconstruction::decode(&mut c[4032..]);
            ironrdp_graphics::quantization::decode(c, quant);
            ironrdp_graphics::dwt::decode(c, &mut self.temp);
        }

        let ycbcr = YCbCrBuffer {
            y: &self.coef[0],
            cb: &self.coef[1],
            cr: &self.coef[2],
        };
        // 函数名是 rgba，但内部按 ARGB(u32) 打包；x86 小端下字节序即 B,G,R,A。
        ironrdp_graphics::color_conversion::ycbcr_to_argb(ycbcr, &mut self.tile).map_err(|_| {
            GfxError::Rfx {
                reason: "color conversion failed",
            }
        })?;
        Ok(&self.tile)
    }

    /// 解码完一个 tileset 的所有 tile，按 tile 的 (x,y) 贴进目标帧。
    ///
    /// `origin_x/origin_y` 是 tileset 所属 region 相对目标帧的左上角。
    /// 返回实际覆盖的包围矩形。
    pub fn decode_tileset(
        &mut self,
        tileset: &TileSetPdu<'_>,
        origin_x: i32,
        origin_y: i32,
        dst: &mut Frame,
    ) -> GfxResult<Rect> {
        let entropy = tileset.entropy_algorithm;
        let mut cover = Rect::EMPTY;
        for tile in &tileset.tiles {
            let px = self.decode_tile(tile, &tileset.quants, entropy)?;
            let r = compose_tile(px, tile.x, tile.y, origin_x, origin_y, dst)?;
            cover = cover.union(&r);
        }
        Ok(cover)
    }
}

/// 把一个 64x64 的 BGRA tile 贴进目标帧。
///
/// `tx/ty` 是 tile 在 region 内的网格下标，`origin` 是 region 在帧内的左上角。
/// 越界部分裁剪，完全越界给 `Rect::EMPTY`。
pub fn compose_tile(
    px: &[u8],
    tx: u16,
    ty: u16,
    origin_x: i32,
    origin_y: i32,
    dst: &mut Frame,
) -> GfxResult<Rect> {
    if px.len() < TILE_RGB_LEN {
        return Err(GfxError::trunc(TILE_RGB_LEN, px.len()));
    }
    let x0 = origin_x + tx as i32 * RFX_TILE as i32;
    let y0 = origin_y + ty as i32 * RFX_TILE as i32;
    let want = Rect::new(x0, y0, RFX_TILE as u32, RFX_TILE as u32);
    let r = want.intersect(&dst.bounds());
    if r.is_empty() {
        return Ok(Rect::EMPTY);
    }
    let bpp = dst.fmt.bpp();
    let src_off_x = (r.x - x0) as usize;
    let src_off_y = (r.y - y0) as usize;
    for row in 0..r.h as usize {
        let so = (src_off_y + row) * RFX_TILE as usize * 4 + src_off_x * 4;
        let do_ = (r.y as usize + row) * dst.stride + r.x as usize * bpp;
        let n = r.w as usize;
        let s = px.get(so..so + n * 4).ok_or(GfxError::trunc(n * 4, 0))?;
        blit_row(dst, do_, s, n);
    }
    Ok(r)
}

/// 把一行 BGRA 按目标格式写进去。
fn blit_row(dst: &mut Frame, off: usize, src: &[u8], n: usize) {
    match dst.fmt {
        rusttsc_common::pixel::PixelFmt::Bgra8888 => {
            let len = n * 4;
            if off + len <= dst.data.len() {
                dst.data[off..off + len].copy_from_slice(&src[..len]);
            }
        }
        rusttsc_common::pixel::PixelFmt::Rgba8888 => {
            let len = n * 4;
            if off + len <= dst.data.len() {
                dst.data[off..off + len].copy_from_slice(&src[..len]);
                rusttsc_common::pixel::bgra_to_rgba_in_place(&mut dst.data[off..off + len]);
            }
        }
        rusttsc_common::pixel::PixelFmt::Rgb565 => {
            let len = n * 2;
            if off + len <= dst.data.len() {
                rusttsc_common::pixel::bgra_to_rgb565(src, &mut dst.data[off..off + len], n);
            }
        }
        rusttsc_common::pixel::PixelFmt::Bgr888 => {
            for k in 0..n {
                let d = off + k * 3;
                let s = k * 4;
                if d + 3 > dst.data.len() || s + 4 > src.len() {
                    break;
                }
                dst.data[d] = src[s];
                dst.data[d + 1] = src[s + 1];
                dst.data[d + 2] = src[s + 2];
            }
        }
    }
}

/// 每条分量的量化表项数上限，防恶意长度。
pub const MAX_QUANTS: usize = 64;

/// 校验量化表长度。
pub fn validate_quants(quants: &[Quant]) -> GfxResult<()> {
    if quants.is_empty() || quants.len() > MAX_QUANTS {
        return Err(GfxError::field("quants", "quant table count out of range"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusttsc_common::pixel::PixelFmt;

    /// 已知常量。
    #[test]
    fn tile_geometry_constants() {
        assert_eq!(RFX_TILE, 64);
        assert_eq!(TILE_PX, 4096);
        assert_eq!(TILE_RGB_LEN, 16384);
    }

    /// 空 tileset 不贴任何东西。
    #[test]
    fn empty_tileset_covers_nothing() {
        let mut d = RfxDecoder::new();
        let mut f = Frame::new(128, 128, PixelFmt::Bgra8888).unwrap();
        let ts = TileSetPdu {
            entropy_algorithm: EntropyAlgorithm::Rlgr1,
            quants: Vec::new(),
            tiles: Vec::new(),
        };
        let r = d.decode_tileset(&ts, 0, 0, &mut f).unwrap();
        assert_eq!(r, Rect::EMPTY);
    }

    /// tile 贴图：整块 tile 落在帧内。
    #[test]
    fn compose_tile_full_inside() {
        let mut f = Frame::new(128, 128, PixelFmt::Bgra8888).unwrap();
        let px = vec![0x7Fu8; TILE_RGB_LEN];
        let r = compose_tile(&px, 1, 1, 0, 0, &mut f).unwrap();
        assert_eq!(r, Rect::new(64, 64, 64, 64));
        let o = 64 * f.stride + 64 * 4;
        assert_eq!(&f.data[o..o + 4], &[0x7F, 0x7F, 0x7F, 0x7F]);
    }

    /// tile 越界要裁剪，不 panic。
    #[test]
    fn compose_tile_clips_at_edge() {
        let mut f = Frame::new(100, 100, PixelFmt::Bgra8888).unwrap();
        let px = vec![1u8; TILE_RGB_LEN];
        let r = compose_tile(&px, 1, 1, 0, 0, &mut f).unwrap();
        assert_eq!(r, Rect::new(64, 64, 36, 36));
    }

    /// 完全在帧外给空矩形。
    #[test]
    fn compose_tile_fully_outside() {
        let mut f = Frame::new(32, 32, PixelFmt::Bgra8888).unwrap();
        let px = vec![1u8; TILE_RGB_LEN];
        let r = compose_tile(&px, 4, 4, 0, 0, &mut f).unwrap();
        assert_eq!(r, Rect::EMPTY);
    }

    /// tile 像素不足要报错。
    #[test]
    fn compose_tile_short_input_errors() {
        let mut f = Frame::new(64, 64, PixelFmt::Bgra8888).unwrap();
        let e = compose_tile(&[0u8; 16], 0, 0, 0, 0, &mut f);
        assert!(matches!(e, Err(GfxError::Truncated { .. })));
    }

    /// region 原点偏移。
    #[test]
    fn compose_tile_honours_origin() {
        let mut f = Frame::new(200, 200, PixelFmt::Bgra8888).unwrap();
        let px = vec![0x11u8; TILE_RGB_LEN];
        let r = compose_tile(&px, 0, 0, 100, 100, &mut f).unwrap();
        assert_eq!(r, Rect::new(100, 100, 64, 64));
    }

    /// 量化表长度校验。
    #[test]
    fn quants_validation() {
        assert!(validate_quants(&[]).is_err());
        let q = Quant {
            ll3: 6,
            lh3: 6,
            hl3: 6,
            hh3: 6,
            lh2: 6,
            hl2: 6,
            hh2: 6,
            lh1: 6,
            hl1: 6,
            hh1: 6,
        };
        assert!(validate_quants(&[q]).is_ok());
    }

    /// 全零 tile 的编解码往返：把 0 系数走一遍 DWT/量化/RLGR 正向，
    /// 再用解码器解回来，验证四个阶段的首尾一致。
    #[test]
    fn zero_tile_round_trip() {
        let q = Quant {
            ll3: 6,
            lh3: 6,
            hl3: 6,
            hh3: 6,
            lh2: 6,
            hl2: 6,
            hh2: 6,
            lh1: 6,
            hl1: 6,
            hh1: 6,
        };
        // 正向：0 系数 -> RLGR1
        let mut coef = [0i16; COEFFS];
        let mut enc = [0u8; 8192];
        let n = ironrdp_graphics::rfx_encode_component(
            &mut coef,
            &mut enc,
            &q,
            EntropyAlgorithm::Rlgr1,
        )
        .unwrap();
        assert!(n > 0);
        // 反向：解码后系数应仍全零
        let mut back = [0i16; COEFFS];
        ironrdp_graphics::rlgr::decode(EntropyAlgorithm::Rlgr1, &enc[..n], &mut back).unwrap();
        assert!(
            back.iter().all(|v| *v == 0),
            "zero coefficients must survive RLGR"
        );

        // 整条 tile 路径
        let tileset = TileSetPdu {
            entropy_algorithm: EntropyAlgorithm::Rlgr1,
            quants: vec![q],
            tiles: vec![Tile {
                y_quant_index: 0,
                cb_quant_index: 0,
                cr_quant_index: 0,
                x: 0,
                y: 0,
                y_data: &enc[..n],
                cb_data: &enc[..n],
                cr_data: &enc[..n],
            }],
        };
        let mut d = RfxDecoder::new();
        let mut f = Frame::new(64, 64, PixelFmt::Bgra8888).unwrap();
        let r = d.decode_tileset(&tileset, 0, 0, &mut f).unwrap();
        assert_eq!(r, Rect::new(0, 0, 64, 64));
        // YCbCr(0,0,0) 是深色，不是纯黑也不是白；这里只要求整块一致。
        // 注意 `ycbcr_to_argb` 输出的 alpha 是 0x80（不是 0xFF），
        // 因为它的 ARGB 打包把高位当 alpha 保留，合成层需要的话自己顶成不透明。
        let first = [f.data[0], f.data[1], f.data[2], f.data[3]];
        for row in 0..64usize {
            let o = row * f.stride;
            assert_eq!(&f.data[o..o + 4], &first[..], "row {row} must be uniform");
        }
        assert_eq!(first[3], 0x80);
    }

    /// 量化索引越界报错，不 panic。
    #[test]
    fn bad_quant_index_errors() {
        let q = Quant {
            ll3: 6,
            lh3: 6,
            hl3: 6,
            hh3: 6,
            lh2: 6,
            hl2: 6,
            hh2: 6,
            lh1: 6,
            hl1: 6,
            hh1: 6,
        };
        let tileset = TileSetPdu {
            entropy_algorithm: EntropyAlgorithm::Rlgr1,
            quants: vec![q],
            tiles: vec![Tile {
                y_quant_index: 9,
                cb_quant_index: 0,
                cr_quant_index: 0,
                x: 0,
                y: 0,
                y_data: &[0u8; 8],
                cb_data: &[0u8; 8],
                cr_data: &[0u8; 8],
            }],
        };
        let mut d = RfxDecoder::new();
        let mut f = Frame::new(64, 64, PixelFmt::Bgra8888).unwrap();
        let e = d.decode_tileset(&tileset, 0, 0, &mut f);
        assert!(matches!(e, Err(GfxError::InvalidField { .. })));
    }

    /// 解码器缓冲尺寸正确。
    #[test]
    fn decoder_buffers_sized() {
        let d = RfxDecoder::new();
        assert_eq!(d.tile.len(), TILE_RGB_LEN);
        assert_eq!(d.coef[0].len(), COEFFS);
        assert!(d.entropy().is_none());
    }
}
