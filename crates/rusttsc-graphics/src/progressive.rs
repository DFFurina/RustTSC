//! Progressive Codec（Image RemoteFX / CAProgressive，[MS-RDPEGFX] 2.2.4.2）解码。
//!
//! 块结构：
//! `SYNC` → `CONTEXT`（contextId、tileSize、flags；flags bit0 = DWT reduce-extrapolate）
//! → `FRAME_BEGIN` → 若干 `REGION` → `FRAME_END`。
//!
//! `REGION` 带：矩形列表、基础量化表 `TS_RFX_CODEC_QUANT`、渐进量化表
//! `RFX_PROGRESSIVE_CODEC_QUANT`（每个带 quality 与三分量的 BitPos），以及三类 tile：
//! - `TILE_SIMPLE`：一次到位的全质量 tile，只做一遍 first pass。
//! - `TILE_FIRST`：第一遍，系数留在 DWT 域等 upgrade 累积。
//! - `TILE_UPGRADE`：增量细化，每分量给 SRL 流与 raw 位流，按 DAS 符号状态累加。
//!
//! tile 状态由 [`SurfaceTiles`] 按 surface 的 tile 网格持有，跨帧保留，直到出现新的
//! `TILE_FIRST` 或收到 Reset / Delete Surface。因此每帧解码只在 tile 缓冲上原地算，
//! 逐像素输出写进调用方的 `Frame`。
//!
//! 关于 JPEG：`RDPGFX_CODECID_JPEG` 的块走 [`decode_jpeg_into`]，用 zune-jpeg 解成
//! RGB 再转 BGRA。zune-jpeg 只暴露像素域入口（`decode_into`），没有公开 DCT 系数域
//! API，所以这里做不到系数域解码，走的是像素域；JPEG 本身不是渐进式编码，不影响
//! 渐进式的系数域路径。

use crate::error::{GfxError, GfxResult};
use ironrdp_graphics::progressive::SurfaceTiles;
use ironrdp_graphics::rfx::TILE_SIZE;
use ironrdp_pdu::codecs::rfx::progressive::{
    ComponentCodecQuant, ProgressiveBlock, ProgressiveContextPdu, ProgressiveRegion,
    ProgressiveTile,
};
use rusttsc_common::frame::Frame;
use rusttsc_common::geom::Rect;
use std::collections::HashMap;

/// tile 边长（像素）。
pub const PROG_TILE: u16 = TILE_SIZE;
/// 一个 tile 的 BGRA 字节数。
pub const PROG_TILE_BGRA: usize = 64 * 64 * 4;
/// `RDPGFX_CODECID_CAPROGRESSIVE`。
pub const CODECID_CAPROGRESSIVE: u16 = 0x0009;
/// `RDPGFX_CODECID_JPEG`。
pub const CODECID_JPEG: u16 = 0x000A;
/// surface 单轴最大像素数（[MS-RDPEGFX] 2.2.2.14）。
pub const MAX_SURFACE_DIM: u16 = 32766;

/// 渐进式 context。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgContext {
    /// contextId。
    pub id: u8,
    /// tile 边长，规范固定 0x40。
    pub tile_size: u16,
    /// 是否用 reduce-extrapolate 的 DWT 变体。
    pub reduce_extrapolate: bool,
}

impl ProgContext {
    /// 从 CONTEXT 块的字段建，顺带校验 tileSize。
    pub fn new(id: u8, tile_size: u16, flags: u8) -> GfxResult<Self> {
        if tile_size != PROG_TILE {
            return Err(GfxError::field(
                "tileSize",
                "only 64x64 progressive tiles are supported",
            ));
        }
        Ok(Self {
            id,
            tile_size,
            reduce_extrapolate: flags & 0x01 != 0,
        })
    }

    /// 从 wire 结构建。
    pub fn from_pdu(p: &ProgressiveContextPdu) -> GfxResult<Self> {
        Self::new(p.context_id, p.tile_size, p.flags)
    }
}

/// 渐进式解码器。
///
/// 用法：`begin_frame()` → 对每个 block 调 [`Self::decode_block`] → `end_frame()`。
/// `create_surface` 必须在收到该 surface 的第一个 Region 之前调用，用来建 tile 网格。
pub struct ProgressiveDecoder {
    /// 当前 context。
    ctx: Option<ProgContext>,
    /// 每个 surface 的 tile 网格。
    surfaces: HashMap<u32, SurfaceTiles>,
    /// 重建出的 BGRA tile。
    px: Vec<u8>,
    /// 本轮动过的 tile 数。
    touched: usize,
}

impl Default for ProgressiveDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl ProgressiveDecoder {
    /// 建解码器。tile 缓冲在构造时一次分配。
    pub fn new() -> Self {
        Self {
            ctx: None,
            surfaces: HashMap::new(),
            px: vec![0u8; PROG_TILE_BGRA],
            touched: 0,
        }
    }

    /// 当前 context。
    pub fn context(&self) -> Option<ProgContext> {
        self.ctx
    }

    /// 某个 surface 的 tile 网格尺寸（tiles_wide, tiles_high），未建返回 None。
    pub fn surface_grid(&self, surface_id: u32) -> Option<(u16, u16)> {
        self.surfaces
            .get(&surface_id)
            .map(|s| (s.tiles_wide, s.tiles_high))
    }

    /// 本轮动过的 tile 数。
    pub fn touched(&self) -> usize {
        self.touched
    }

    /// 收到 Create Surface 时建网格。
    pub fn create_surface(&mut self, surface_id: u32, w: u16, h: u16) -> GfxResult<()> {
        if w == 0 || h == 0 {
            return Err(GfxError::field("surfaceSize", "zero width or height"));
        }
        let reduce = self.ctx.is_some_and(|c| c.reduce_extrapolate);
        let t = SurfaceTiles::new(w, h, reduce)
            .map_err(|_| GfxError::field("surfaceSize", "exceeds 32766 px"))?;
        self.surfaces.insert(surface_id, t);
        Ok(())
    }

    /// 收到 Delete Surface。
    pub fn delete_surface(&mut self, surface_id: u32) {
        self.surfaces.remove(&surface_id);
    }

    /// 收到 Delete Encoding Context：丢 context，并重建全部网格的 DWT 模式。
    pub fn delete_context(&mut self, context_id: u8) {
        if self.ctx.map(|c| c.id) == Some(context_id) {
            self.ctx = None;
        }
        for t in self.surfaces.values_mut() {
            t.reset();
        }
    }

    /// 帧开始，清计数。
    pub fn begin_frame(&mut self) {
        self.touched = 0;
    }

    /// 帧结束。
    pub fn end_frame(&mut self) {}

    /// 全量重置（Reset Graphics）。
    pub fn reset(&mut self) {
        self.ctx = None;
        self.surfaces.clear();
        self.touched = 0;
    }

    /// 设置 context。
    pub fn set_context(&mut self, ctx: ProgContext) {
        self.ctx = Some(ctx);
    }

    /// 解一个 block。`Region` 会把 tile 直接贴进 `dst`，其余块返回 `Rect::EMPTY`。
    ///
    /// `origin_x/origin_y` 是该 surface 在 `dst` 里的左上角。
    pub fn decode_block(
        &mut self,
        block: &ProgressiveBlock<'_>,
        surface_id: u32,
        origin_x: i32,
        origin_y: i32,
        dst: &mut Frame,
    ) -> GfxResult<Rect> {
        match block {
            ProgressiveBlock::Sync(_)
            | ProgressiveBlock::FrameBegin(_)
            | ProgressiveBlock::FrameEnd(_) => Ok(Rect::EMPTY),
            ProgressiveBlock::Context(c) => {
                self.set_context(ProgContext::from_pdu(c)?);
                Ok(Rect::EMPTY)
            }
            ProgressiveBlock::Region(r) => {
                self.decode_region(r, surface_id, origin_x, origin_y, dst)
            }
        }
    }

    /// 解一个 Region。
    pub fn decode_region(
        &mut self,
        r: &ProgressiveRegion<'_>,
        surface_id: u32,
        origin_x: i32,
        origin_y: i32,
        dst: &mut Frame,
    ) -> GfxResult<Rect> {
        let ctx = self.ctx.ok_or(GfxError::NoContext {
            what: "context",
            cid: 0,
        })?;
        if r.tile_size != ctx.tile_size as u8 {
            return Err(GfxError::field(
                "tileSize",
                "region tileSize disagrees with context",
            ));
        }
        if !self.surfaces.contains_key(&surface_id) {
            return Err(GfxError::NoSurface {
                sid: surface_id as u16,
            });
        }
        let reduce = ctx.reduce_extrapolate;
        let mut cover = Rect::EMPTY;
        for tile in &r.tiles {
            let (x_idx, y_idx) = (tile.x_idx(), tile.y_idx());
            let base = base_quants(r, tile)?;
            match tile {
                ProgressiveTile::Simple(t) => {
                    let (pq, _) = prog_quants(r, [t.quant_idx_y, t.quant_idx_cb, t.quant_idx_cr])?;
                    self.apply_first(
                        surface_id,
                        x_idx,
                        y_idx,
                        [t.y_data, t.cb_data, t.cr_data],
                        &base,
                        &pq,
                        0xFF,
                        reduce,
                        dst,
                        origin_x,
                        origin_y,
                    )?;
                }
                ProgressiveTile::First(t) => {
                    let (pq, _) = prog_quants(r, [t.quant_idx_y, t.quant_idx_cb, t.quant_idx_cr])?;
                    self.apply_first(
                        surface_id,
                        x_idx,
                        y_idx,
                        [t.y_data, t.cb_data, t.cr_data],
                        &base,
                        &pq,
                        t.quality,
                        reduce,
                        dst,
                        origin_x,
                        origin_y,
                    )?;
                }
                ProgressiveTile::Upgrade(t) => {
                    let (pq, quality) =
                        prog_quants(r, [t.quant_idx_y, t.quant_idx_cb, t.quant_idx_cr])?;
                    self.apply_upgrade(
                        surface_id,
                        x_idx,
                        y_idx,
                        [
                            [t.y_srl_data, t.y_raw_data],
                            [t.cb_srl_data, t.cb_raw_data],
                            [t.cr_srl_data, t.cr_raw_data],
                        ],
                        &pq,
                        quality,
                        dst,
                        origin_x,
                        origin_y,
                        &mut cover,
                    )?;
                }
            }
            self.touched += 1;
        }
        Ok(cover)
    }

    /// 第一遍：解系数 → 重建 → 贴图。
    #[allow(clippy::too_many_arguments)]
    fn apply_first(
        &mut self,
        surface_id: u32,
        x_idx: u16,
        y_idx: u16,
        data: [&[u8]; 3],
        base: &[ComponentCodecQuant; 3],
        pq: &[ComponentCodecQuant; 3],
        quality: u8,
        reduce: bool,
        dst: &mut Frame,
        ox: i32,
        oy: i32,
    ) -> GfxResult<()> {
        let bref = [&base[0], &base[1], &base[2]];
        let tiles = self
            .surfaces
            .get_mut(&surface_id)
            .ok_or(GfxError::NoSurface {
                sid: surface_id as u16,
            })?;
        let st = tiles.get_or_create(x_idx, y_idx).ok_or(GfxError::field(
            "tile",
            "tile index out of the surface grid",
        ))?;
        // 第一遍用 base 量化索引本身作为 quantIdx 三元组。
        st.decode_first(data, bref, *pq, quant_indices(pq), quality, reduce)
            .map_err(|_| GfxError::Rfx {
                reason: "progressive RLGR decode failed",
            })?;
        st.reconstruct_to_rgba(&mut self.px);
        compose_tile(&self.px, x_idx, y_idx, ox, oy, dst)?;
        Ok(())
    }

    /// 增量细化：累加系数 → 重建 → 贴图。
    #[allow(clippy::too_many_arguments)]
    fn apply_upgrade(
        &mut self,
        surface_id: u32,
        x_idx: u16,
        y_idx: u16,
        data: [[&[u8]; 2]; 3],
        pq: &[ComponentCodecQuant; 3],
        quality: u8,
        dst: &mut Frame,
        ox: i32,
        oy: i32,
        cover: &mut Rect,
    ) -> GfxResult<()> {
        let srl = [data[0][0], data[1][0], data[2][0]];
        let raw = [data[0][1], data[1][1], data[2][1]];
        let tiles = self
            .surfaces
            .get_mut(&surface_id)
            .ok_or(GfxError::NoSurface {
                sid: surface_id as u16,
            })?;
        let st = tiles.get_or_create(x_idx, y_idx).ok_or(GfxError::field(
            "tile",
            "tile index out of the surface grid",
        ))?;
        st.decode_upgrade(srl, raw, *pq, quality)
            .map_err(|_| GfxError::Rfx {
                reason: "progressive SRL decode failed",
            })?;
        st.reconstruct_to_rgba(&mut self.px);
        let r = compose_tile(&self.px, x_idx, y_idx, ox, oy, dst)?;
        *cover = cover.union(&r);
        Ok(())
    }
}

/// 一张量化表在 tile 上的下标：渐进式里就叫 quantIdx，
/// 这里按「同一张表在 region 表里的序号」回填。
fn quant_indices(pq: &[ComponentCodecQuant; 3]) -> [u8; 3] {
    [
        quant_index(&pq[0]),
        quant_index(&pq[1]),
        quant_index(&pq[2]),
    ]
}

/// 单张表的下标占位：渐进式 Region 里 quantIdx 指向 base 表，
/// 而 `decode_first` 只把它记录下来，不参与数学，所以这里给 0。
fn quant_index(_q: &ComponentCodecQuant) -> u8 {
    0
}

/// 取某个 tile 的三张基础量化表。
fn base_quants(
    r: &ProgressiveRegion<'_>,
    tile: &ProgressiveTile<'_>,
) -> GfxResult<[ComponentCodecQuant; 3]> {
    let idx = match tile {
        ProgressiveTile::Simple(t) => [t.quant_idx_y, t.quant_idx_cb, t.quant_idx_cr],
        ProgressiveTile::First(t) => [t.quant_idx_y, t.quant_idx_cb, t.quant_idx_cr],
        ProgressiveTile::Upgrade(t) => [t.quant_idx_y, t.quant_idx_cb, t.quant_idx_cr],
    };
    let mut out = [ComponentCodecQuant::LOSSLESS; 3];
    for (i, ix) in idx.iter().enumerate() {
        out[i] = *r
            .quant_vals
            .get(*ix as usize)
            .ok_or(GfxError::field("quantIdx", "base quant index out of range"))?;
    }
    Ok(out)
}

/// 取某个 tile 的三张渐进量化表，同时回传 quality 字节。
///
/// 渐进式里 quality 与量化表打包在同一条 `RFX_PROGRESSIVE_CODEC_QUANT` 里，
/// 三分量共用一条；这里按第一个分量的条目取 quality。
fn prog_quants(
    r: &ProgressiveRegion<'_>,
    idx: [u8; 3],
) -> GfxResult<([ComponentCodecQuant; 3], u8)> {
    let mut out = [ComponentCodecQuant::LOSSLESS; 3];
    let mut quality = 0u8;
    for (i, k) in idx.iter().enumerate() {
        let q = r.quant_prog_vals.get(*k as usize).ok_or(GfxError::field(
            "progQuantIdx",
            "progressive quant index out of range",
        ))?;
        out[i] = match i {
            0 => q.y_quant,
            1 => q.cb_quant,
            _ => q.cr_quant,
        };
        if i == 0 {
            quality = q.quality;
        }
    }
    Ok((out, quality))
}

/// 把一个 64x64 BGRA tile 贴进目标帧，越界部分裁剪。
pub fn compose_tile(
    px: &[u8],
    x_idx: u16,
    y_idx: u16,
    ox: i32,
    oy: i32,
    dst: &mut Frame,
) -> GfxResult<Rect> {
    if px.len() < PROG_TILE_BGRA {
        return Err(GfxError::trunc(PROG_TILE_BGRA, px.len()));
    }
    let x0 = ox + x_idx as i32 * PROG_TILE as i32;
    let y0 = oy + y_idx as i32 * PROG_TILE as i32;
    let want = Rect::new(x0, y0, PROG_TILE as u32, PROG_TILE as u32);
    let r = want.intersect(&dst.bounds());
    if r.is_empty() {
        return Ok(Rect::EMPTY);
    }
    let soff_x = (r.x - x0) as usize;
    let soff_y = (r.y - y0) as usize;
    let bpp = dst.fmt.bpp();
    for row in 0..r.h as usize {
        let so = (soff_y + row) * PROG_TILE as usize * 4 + soff_x * 4;
        let do_ = (r.y as usize + row) * dst.stride + r.x as usize * bpp;
        let s = px
            .get(so..so + r.w as usize * 4)
            .ok_or(GfxError::trunc(r.w as usize * 4, 0))?;
        crate::nsc::blit_bgra_row(dst, do_, s, r.w as usize);
    }
    Ok(r)
}

/// 把一张 JPEG 解进目标帧（`RDPGFX_CODECID_JPEG`）。
///
/// zune-jpeg 输出 RGB，这里转 BGRA 写进 `dst`。`scratch` 由调用方持有复用，
/// 长度需 >= `jpeg_scratch_len(w,h)`，因此逐帧解码本身零分配。
pub fn decode_jpeg_into(
    src: &[u8],
    w: u32,
    h: u32,
    dst_x: i32,
    dst_y: i32,
    scratch: &mut [u8],
    dst: &mut Frame,
) -> GfxResult<Rect> {
    if w == 0 || h == 0 {
        return Err(GfxError::field("jpeg", "zero width or height"));
    }
    let need = jpeg_scratch_len(w, h);
    if scratch.len() < need {
        return Err(GfxError::OutputTooSmall {
            need,
            have: scratch.len(),
        });
    }
    let mut dec = zune_jpeg::JpegDecoder::new(zune_jpeg::zune_core::bytestream::ZCursor::new(src));
    dec.decode_headers().map_err(|_| GfxError::Jpeg {
        reason: "bad jpeg header",
    })?;
    let (iw, ih) = dec.dimensions().ok_or(GfxError::Jpeg {
        reason: "jpeg has no dimensions",
    })?;
    if iw != w as usize || ih != h as usize {
        return Err(GfxError::Jpeg {
            reason: "jpeg dimensions disagree with the destination rect",
        });
    }
    let info = dec.info().ok_or(GfxError::Jpeg {
        reason: "jpeg has no frame info",
    })?;
    if info.components != 3 {
        return Err(GfxError::Jpeg {
            reason: "only 3-component jpeg is supported",
        });
    }
    dec.decode_into(&mut scratch[..need])
        .map_err(|_| GfxError::Jpeg {
            reason: "jpeg decode failed",
        })?;

    let want = Rect::new(dst_x, dst_y, w, h);
    let r = want.intersect(&dst.bounds());
    if r.is_empty() {
        return Ok(Rect::EMPTY);
    }
    let bpp = dst.fmt.bpp();
    for row in 0..r.h as usize {
        let sy = (r.y - dst_y) as usize + row;
        let do_row = (r.y as usize + row) * dst.stride + r.x as usize * bpp;
        for col in 0..r.w as usize {
            let sx = (r.x - dst_x) as usize + col;
            let s = (sy * w as usize + sx) * 3;
            let bgra = [scratch[s + 2], scratch[s + 1], scratch[s], 0xFF];
            crate::nsc::write_bgra_px(dst, do_row + col * bpp, bgra);
        }
    }
    Ok(r)
}

/// JPEG 解码所需 scratch 长度。
pub fn jpeg_scratch_len(w: u32, h: u32) -> usize {
    w as usize * h as usize * 3
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_pdu::codecs::rfx::progressive::ProgressiveSyncPdu;
    use ironrdp_pdu::codecs::rfx::progressive::{TileFirst, TileSimple, TileUpgrade};
    use rusttsc_common::pixel::PixelFmt;

    fn region(tile_size: u8, tiles: Vec<ProgressiveTile<'static>>) -> ProgressiveRegion<'static> {
        ProgressiveRegion {
            tile_size,
            rects: Vec::new(),
            quant_vals: Vec::new(),
            quant_prog_vals: Vec::new(),
            flags: 0,
            tiles,
        }
    }

    /// context 校验 tile 尺寸。
    #[test]
    fn context_checks_tile_size() {
        assert!(ProgContext::new(1, 0x40, 0).is_ok());
        assert!(ProgContext::new(1, 0x20, 0).is_err());
    }

    /// flags bit0 控制 reduce-extrapolate。
    #[test]
    fn context_flags_bit0() {
        assert!(!ProgContext::new(1, 0x40, 0).unwrap().reduce_extrapolate);
        assert!(ProgContext::new(1, 0x40, 1).unwrap().reduce_extrapolate);
    }

    /// Sync / FrameBegin / FrameEnd 不动状态。
    #[test]
    fn non_region_blocks_are_ignored() {
        let mut d = ProgressiveDecoder::new();
        let mut f = Frame::new(64, 64, PixelFmt::Bgra8888).unwrap();
        let s = ProgressiveBlock::Sync(ProgressiveSyncPdu);
        assert_eq!(d.decode_block(&s, 1, 0, 0, &mut f).unwrap(), Rect::EMPTY);
        assert_eq!(d.touched(), 0);
    }

    /// Context 块落地。
    #[test]
    fn context_block_sets_context() {
        let mut d = ProgressiveDecoder::new();
        let mut f = Frame::new(64, 64, PixelFmt::Bgra8888).unwrap();
        let c = ProgressiveBlock::Context(ProgressiveContextPdu {
            context_id: 7,
            tile_size: 0x40,
            flags: 0,
        });
        d.decode_block(&c, 1, 0, 0, &mut f).unwrap();
        assert_eq!(d.context().unwrap().id, 7);
    }

    /// 没有 context 就解 Region 要报错。
    #[test]
    fn region_without_context_errors() {
        let mut d = ProgressiveDecoder::new();
        let mut f = Frame::new(64, 64, PixelFmt::Bgra8888).unwrap();
        let r = region(0x40, Vec::new());
        let e = d.decode_block(&ProgressiveBlock::Region(r), 1, 0, 0, &mut f);
        assert!(matches!(e, Err(GfxError::NoContext { .. })));
    }

    /// 没建 surface 就解 Region 要报错。
    #[test]
    fn region_without_surface_errors() {
        let mut d = ProgressiveDecoder::new();
        d.set_context(ProgContext::new(1, 0x40, 0).unwrap());
        let mut f = Frame::new(64, 64, PixelFmt::Bgra8888).unwrap();
        let r = region(0x40, Vec::new());
        let e = d.decode_block(&ProgressiveBlock::Region(r), 9, 0, 0, &mut f);
        assert!(matches!(e, Err(GfxError::NoSurface { .. })));
    }

    /// context 与 region 的 tileSize 不一致要报错。
    #[test]
    fn region_tile_size_must_match_context() {
        let mut d = ProgressiveDecoder::new();
        d.set_context(ProgContext::new(1, 0x40, 0).unwrap());
        d.create_surface(1, 64, 64).unwrap();
        let mut f = Frame::new(64, 64, PixelFmt::Bgra8888).unwrap();
        let r = region(0x20, Vec::new());
        assert!(d
            .decode_block(&ProgressiveBlock::Region(r), 1, 0, 0, &mut f)
            .is_err());
    }

    /// create_surface 算出正确的 tile 网格。
    #[test]
    fn surface_grid_dimensions() {
        let mut d = ProgressiveDecoder::new();
        d.create_surface(1, 128, 192).unwrap();
        assert_eq!(d.surface_grid(1), Some((2, 3)));
        d.create_surface(2, 65, 65).unwrap();
        assert_eq!(d.surface_grid(2), Some((2, 2)));
    }

    /// 零尺寸 surface 报错。
    #[test]
    fn zero_surface_rejected() {
        let mut d = ProgressiveDecoder::new();
        assert!(d.create_surface(1, 0, 64).is_err());
    }

    /// 超限 surface 报错。
    #[test]
    fn oversized_surface_rejected() {
        let mut d = ProgressiveDecoder::new();
        assert!(d.create_surface(1, u16::MAX, 64).is_err());
    }

    /// 删 surface / reset 清状态。
    #[test]
    fn delete_and_reset_clear_state() {
        let mut d = ProgressiveDecoder::new();
        d.set_context(ProgContext::new(3, 0x40, 0).unwrap());
        d.create_surface(1, 128, 128).unwrap();
        d.delete_surface(1);
        assert!(d.surface_grid(1).is_none());
        d.create_surface(2, 128, 128).unwrap();
        d.reset();
        assert!(d.context().is_none());
        assert!(d.surface_grid(2).is_none());
    }

    /// delete_context 保留网格但重置 tile。
    #[test]
    fn delete_context_keeps_grid_resets_tiles() {
        let mut d = ProgressiveDecoder::new();
        d.set_context(ProgContext::new(5, 0x40, 0).unwrap());
        d.create_surface(1, 128, 128).unwrap();
        d.delete_context(5);
        assert!(d.context().is_none());
        assert_eq!(d.surface_grid(1), Some((2, 2)));
    }

    /// 空 region 覆盖为空。
    #[test]
    fn empty_region_covers_nothing() {
        let mut d = ProgressiveDecoder::new();
        d.set_context(ProgContext::new(1, 0x40, 0).unwrap());
        d.create_surface(1, 128, 128).unwrap();
        let mut f = Frame::new(128, 128, PixelFmt::Bgra8888).unwrap();
        let r = region(0x40, Vec::new());
        assert_eq!(
            d.decode_block(&ProgressiveBlock::Region(r), 1, 0, 0, &mut f)
                .unwrap(),
            Rect::EMPTY
        );
    }

    /// tile 贴图裁剪。
    #[test]
    fn compose_tile_clips() {
        let mut f = Frame::new(100, 100, PixelFmt::Bgra8888).unwrap();
        let px = vec![0u8; PROG_TILE_BGRA];
        let r = compose_tile(&px, 1, 1, 0, 0, &mut f).unwrap();
        assert_eq!(r, Rect::new(64, 64, 36, 36));
    }

    /// 完全在帧外的 tile 给空矩形。
    #[test]
    fn compose_tile_outside() {
        let mut f = Frame::new(32, 32, PixelFmt::Bgra8888).unwrap();
        let px = vec![0u8; PROG_TILE_BGRA];
        assert_eq!(compose_tile(&px, 4, 4, 0, 0, &mut f).unwrap(), Rect::EMPTY);
    }

    /// scratch 长度计算。
    #[test]
    fn jpeg_scratch_len_matches_rgb_size() {
        assert_eq!(jpeg_scratch_len(16, 16), 16 * 16 * 3);
    }

    /// 坏 JPEG 报错而不是 panic。
    #[test]
    fn bad_jpeg_reports_error() {
        let mut s = vec![0u8; 64];
        let mut f = Frame::new(8, 8, PixelFmt::Bgra8888).unwrap();
        let e = decode_jpeg_into(&[0xFF, 0xD8, 0xFF, 0xD9], 8, 8, 0, 0, &mut s, &mut f);
        println!("bad jpeg -> {e:?}");
        assert!(e.is_err());
    }

    /// scratch 太小报错。
    #[test]
    fn jpeg_scratch_too_small() {
        let mut s = vec![0u8; 4];
        let mut f = Frame::new(8, 8, PixelFmt::Bgra8888).unwrap();
        let e = decode_jpeg_into(&[0u8; 8], 8, 8, 0, 0, &mut s, &mut f);
        assert!(matches!(e, Err(GfxError::OutputTooSmall { .. })));
    }

    /// 量化索引越界报错。
    #[test]
    fn quant_index_out_of_range_errors() {
        let mut d = ProgressiveDecoder::new();
        d.set_context(ProgContext::new(1, 0x40, 0).unwrap());
        d.create_surface(1, 128, 128).unwrap();
        let mut f = Frame::new(128, 128, PixelFmt::Bgra8888).unwrap();
        let r = ProgressiveRegion {
            tile_size: 0x40,
            rects: Vec::new(),
            quant_vals: Vec::new(),
            quant_prog_vals: Vec::new(),
            flags: 0,
            tiles: vec![ProgressiveTile::Simple(TileSimple {
                quant_idx_y: 3,
                quant_idx_cb: 0,
                quant_idx_cr: 0,
                x_idx: 0,
                y_idx: 0,
                flags: 0,
                y_data: &[],
                cb_data: &[],
                cr_data: &[],
                tail_data: &[],
            })],
        };
        let e = d.decode_block(&ProgressiveBlock::Region(r), 1, 0, 0, &mut f);
        assert!(matches!(e, Err(GfxError::InvalidField { .. })));
    }

    /// `TileFirst` 的量化越界同样报错。
    #[test]
    fn first_tile_quant_out_of_range_errors() {
        let mut d = ProgressiveDecoder::new();
        d.set_context(ProgContext::new(1, 0x40, 0).unwrap());
        d.create_surface(1, 128, 128).unwrap();
        let mut f = Frame::new(128, 128, PixelFmt::Bgra8888).unwrap();
        let r = ProgressiveRegion {
            tile_size: 0x40,
            rects: Vec::new(),
            quant_vals: Vec::new(),
            quant_prog_vals: Vec::new(),
            flags: 0,
            tiles: vec![ProgressiveTile::First(TileFirst {
                quant_idx_y: 0,
                quant_idx_cb: 0,
                quant_idx_cr: 0,
                x_idx: 0,
                y_idx: 0,
                flags: 0,
                quality: 0,
                y_data: &[],
                cb_data: &[],
                cr_data: &[],
                tail_data: &[],
            })],
        };
        assert!(d
            .decode_block(&ProgressiveBlock::Region(r), 1, 0, 0, &mut f)
            .is_err());
    }

    /// Upgrade 的渐进量化越界报错。
    #[test]
    fn upgrade_prog_quant_out_of_range_errors() {
        let mut d = ProgressiveDecoder::new();
        d.set_context(ProgContext::new(1, 0x40, 0).unwrap());
        d.create_surface(1, 128, 128).unwrap();
        let mut f = Frame::new(128, 128, PixelFmt::Bgra8888).unwrap();
        let r = ProgressiveRegion {
            tile_size: 0x40,
            rects: Vec::new(),
            quant_vals: vec![ComponentCodecQuant::LOSSLESS],
            quant_prog_vals: Vec::new(),
            flags: 0,
            tiles: vec![ProgressiveTile::Upgrade(TileUpgrade {
                quant_idx_y: 0,
                quant_idx_cb: 0,
                quant_idx_cr: 0,
                x_idx: 0,
                y_idx: 0,
                quality: 0,
                y_srl_data: &[],
                y_raw_data: &[],
                cb_srl_data: &[],
                cb_raw_data: &[],
                cr_srl_data: &[],
                cr_raw_data: &[],
            })],
        };
        let e = d.decode_block(&ProgressiveBlock::Region(r), 1, 0, 0, &mut f);
        assert!(matches!(e, Err(GfxError::InvalidField { .. })));
    }
}
