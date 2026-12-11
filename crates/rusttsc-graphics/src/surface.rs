//! Surface Commands（[MS-RDPEGFX] 2.2.3）：Create/Delete Surface、Map Surface To Output、
//! Solid Fill、Wire To Surface（Set Surface Bits / Stream Surface Bits）、Frame Marker，
//! 并做 codecId 分发到各编解码器。
//!
//! 设计：本模块不解析 EGFX 的完整命令流（那属于 core 层的 PDU 分发），
//! 而是提供「已解析好的命令字段 → 像素/表面状态」的执行层，以及一个最小的
//! 命令读取器 [`CommandReader`]，供 core 层直接喂字节。
//!
//! 表面像素缓冲按 surfaceId 复用，尺寸不变时不会重新分配。

use crate::bitmap::{BitDepth, BitmapJob, BitmapScratch};
use crate::error::{GfxError, GfxResult};
use crate::nsc::NscDecoder;
use crate::progressive::ProgressiveDecoder;
use crate::rfx::RfxDecoder;
use ironrdp_pdu::codecs::rfx::TileSetPdu;
use rusttsc_common::frame::Frame;
use rusttsc_common::geom::Rect;
use rusttsc_common::pixel::PixelFmt;

/// `RDPGFX_CMDID_*`，取值见 MS-RDPEGFX 2.2.3。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmdId {
    /// Wire To Surface，带 `RDPGFX_SURFACE_COMMAND` 头，`bitmapData` 是编码数据。
    WireToSurface1,
    /// Wire To Surface，`RDPGFX_SURFACE_COMMAND` 之后直接跟解码后的像素。
    WireToSurface2,
    /// 删除编码 context。
    DeleteEncodingContext,
    /// 纯色填充。
    SolidFill,
    /// 表面到表面拷贝。
    SurfaceToSurface,
    /// 表面进缓存。
    SurfaceToCache,
    /// 缓存到表面。
    CacheToSurface,
    /// 逐出缓存项。
    EvictCacheEntry,
    /// 建表面。
    CreateSurface,
    /// 删表面。
    DeleteSurface,
    /// 帧开始。
    StartFrame,
    /// 帧结束。
    EndFrame,
    /// 帧确认。
    FrameAcknowledge,
    /// 重置图形。
    ResetGraphics,
    /// 把表面映射到输出位置。
    MapSurfaceToOutput,
    /// QoE 帧确认。
    QoeFrameAcknowledge,
    /// 未识别。
    Unknown(u16),
}

impl CmdId {
    /// 从命令码解析。
    pub fn from_u16(v: u16) -> Self {
        match v {
            0x0001 => Self::WireToSurface1,
            0x0002 => Self::WireToSurface2,
            0x0003 => Self::DeleteEncodingContext,
            0x0004 => Self::SolidFill,
            0x0005 => Self::SurfaceToSurface,
            0x0006 => Self::SurfaceToCache,
            0x0007 => Self::CacheToSurface,
            0x0008 => Self::EvictCacheEntry,
            0x0009 => Self::CreateSurface,
            0x000A => Self::DeleteSurface,
            0x000B => Self::StartFrame,
            0x000C => Self::EndFrame,
            0x000D => Self::FrameAcknowledge,
            0x000E => Self::ResetGraphics,
            0x000F => Self::MapSurfaceToOutput,
            0x0017 => Self::QoeFrameAcknowledge,
            other => Self::Unknown(other),
        }
    }

    /// 命令码。
    pub const fn code(self) -> u16 {
        match self {
            Self::WireToSurface1 => 0x0001,
            Self::WireToSurface2 => 0x0002,
            Self::DeleteEncodingContext => 0x0003,
            Self::SolidFill => 0x0004,
            Self::SurfaceToSurface => 0x0005,
            Self::SurfaceToCache => 0x0006,
            Self::CacheToSurface => 0x0007,
            Self::EvictCacheEntry => 0x0008,
            Self::CreateSurface => 0x0009,
            Self::DeleteSurface => 0x000A,
            Self::StartFrame => 0x000B,
            Self::EndFrame => 0x000C,
            Self::FrameAcknowledge => 0x000D,
            Self::ResetGraphics => 0x000E,
            Self::MapSurfaceToOutput => 0x000F,
            Self::QoeFrameAcknowledge => 0x0017,
            Self::Unknown(other) => other,
        }
    }
}

/// `RDPGFX_CODECID_*`，取值见 MS-RDPEGFX 2.2.3.1。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecId {
    /// 0x0000，未压缩像素，按 `pixelFormat` 解释。
    Uncompressed,
    /// 0x0003，RemoteFX（CAVIDEO）。
    Cavideo,
    /// 0x0008，ClearCodec。
    ClearCodec,
    /// 0x0009，CAProgressive（Image RemoteFX）。
    CaProgressive,
    /// 0x000A，JPEG。
    Jpeg,
    /// 0x000B，H.264 YUV420。
    Avc420,
    /// 0x000C，Alpha。
    Alpha,
    /// 0x000E，H.264 YUV444。
    Avc444,
    /// 0x000F，H.264 YUV444v2。
    Avc444v2,
    /// 未识别。
    Unknown(u16),
}

impl CodecId {
    /// 从 codecId 解析。
    pub fn from_u16(v: u16) -> Self {
        match v {
            0x0000 => Self::Uncompressed,
            0x0003 => Self::Cavideo,
            0x0008 => Self::ClearCodec,
            0x0009 => Self::CaProgressive,
            0x000A => Self::Jpeg,
            0x000B => Self::Avc420,
            0x000C => Self::Alpha,
            0x000E => Self::Avc444,
            0x000F => Self::Avc444v2,
            other => Self::Unknown(other),
        }
    }

    /// codecId 原值。
    pub const fn code(self) -> u16 {
        match self {
            Self::Uncompressed => 0x0000,
            Self::Cavideo => 0x0003,
            Self::ClearCodec => 0x0008,
            Self::CaProgressive => 0x0009,
            Self::Jpeg => 0x000A,
            Self::Avc420 => 0x000B,
            Self::Alpha => 0x000C,
            Self::Avc444 => 0x000E,
            Self::Avc444v2 => 0x000F,
            Self::Unknown(v) => v,
        }
    }
}

/// `RDPGFX_PIXELFORMAT`（1 字节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GfxPixelFmt {
    /// 0x10，ARGB8888。
    Argb8888,
    /// 0x20，XRGB8888。
    Xrgb8888,
    /// 0x00，XRGB565。
    Xrgb565,
    /// 未识别。
    Unknown(u8),
}

impl GfxPixelFmt {
    /// 从字节解析。
    pub fn from_u8(v: u8) -> Self {
        match v {
            0x10 => Self::Argb8888,
            0x20 => Self::Xrgb8888,
            0x00 => Self::Xrgb565,
            other => Self::Unknown(other),
        }
    }

    /// 转成渲染层的像素格式。ARGB/XRGB8888 在内存里都是 BGRA 字节序。
    pub fn to_pixel_fmt(self) -> GfxResult<PixelFmt> {
        match self {
            Self::Argb8888 | Self::Xrgb8888 => Ok(PixelFmt::Bgra8888),
            Self::Xrgb565 => Ok(PixelFmt::Rgb565),
            Self::Unknown(v) => Err(GfxError::unsup("gfx pixelFormat", v as u32)),
        }
    }

    /// 每像素字节数。
    pub const fn bpp(self) -> usize {
        match self {
            Self::Argb8888 | Self::Xrgb8888 => 4,
            Self::Xrgb565 => 2,
            Self::Unknown(_) => 4,
        }
    }
}

/// 命令读取器：从 EGFX 字节流里取出一条命令的头与载荷。
pub struct CommandReader<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> CommandReader<'a> {
    /// 包一层。
    pub fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }

    /// 还剩多少字节。
    pub fn remaining(&self) -> usize {
        self.b.len().saturating_sub(self.p)
    }

    /// 取下一条命令：`(cmdId, flags, 载荷)`。
    pub fn next_cmd(&mut self) -> GfxResult<Option<(CmdId, u16, &'a [u8])>> {
        if self.remaining() < 8 {
            return Ok(None);
        }
        let id = u16::from_le_bytes([self.b[self.p], self.b[self.p + 1]]);
        let flags = u16::from_le_bytes([self.b[self.p + 2], self.b[self.p + 3]]);
        let len = u32::from_le_bytes([
            self.b[self.p + 4],
            self.b[self.p + 5],
            self.b[self.p + 6],
            self.b[self.p + 7],
        ]) as usize;
        let start = self.p + 8;
        if start + len > self.b.len() {
            return Err(GfxError::trunc(start + len, self.b.len()));
        }
        let body = &self.b[start..start + len];
        self.p = start + len;
        Ok(Some((CmdId::from_u16(id), flags, body)))
    }
}

/// 已解析的 `RDPGFX_SURFACE_COMMAND` 头。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceCommand {
    /// 目标表面。
    pub surface_id: u16,
    /// 编码方式。
    pub codec_id: u16,
    /// 像素格式。
    pub pixel_format: GfxPixelFmt,
    /// 目标矩形。
    pub dest: Rect,
    /// 数据长度。
    pub data_len: u32,
    /// 编码 context 的 id，仅 CAProgressive/AVC 有意义。
    pub context_id: u32,
}

impl SurfaceCommand {
    /// 解析固定部分（16 字节：surfaceId、codecId、pixelFormat、destRect、bitmapDataLength）。
    pub fn parse(src: &[u8]) -> GfxResult<Self> {
        const NEED: usize = 2 + 2 + 1 + 8 + 4;
        if src.len() < NEED {
            return Err(GfxError::trunc(NEED, src.len()));
        }
        let u16at = |o: usize| u16::from_le_bytes([src[o], src[o + 1]]);
        let dest = Rect::new(
            u16at(5) as i32,
            u16at(7) as i32,
            u16at(9) as u32,
            u16at(11) as u32,
        );
        Ok(Self {
            surface_id: u16at(0),
            codec_id: u16at(2),
            pixel_format: GfxPixelFmt::from_u8(src[4]),
            dest,
            data_len: u32::from_le_bytes([src[13], src[14], src[15], 0]) & 0x00FF_FFFF,
            context_id: 0,
        })
    }

    /// 固定部分长度。
    pub const fn head_len() -> usize {
        17
    }
}

/// 一个 EGFX 表面的像素缓冲。
pub struct Surface {
    /// 尺寸与像素。
    pub frame: Frame,
    /// 在输出帧里的左上角。
    pub output_x: i32,
    /// 在输出帧里的左上角。
    pub output_y: i32,
    /// 是否已经 Map Surface To Output。
    pub mapped: bool,
}

/// Surface Commands 执行层：持有所有表面与各编解码器的复用状态。
pub struct SurfaceStore {
    /// surfaceId -> 表面。
    surfaces: Vec<(u16, Surface)>,
    /// RLE 解码 scratch。
    bmp_scratch: BitmapScratch,
    /// NSCodec 解码器。
    nsc: NscDecoder,
    /// RFX 解码器。
    rfx: RfxDecoder,
    /// 渐进式解码器。
    prog: ProgressiveDecoder,
    /// JPEG scratch。
    jpeg_scratch: Vec<u8>,
}

impl Default for SurfaceStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SurfaceStore {
    /// 建空表。
    pub fn new() -> Self {
        Self {
            surfaces: Vec::new(),
            bmp_scratch: BitmapScratch::new(1920),
            nsc: NscDecoder::new(),
            rfx: RfxDecoder::new(),
            prog: ProgressiveDecoder::new(),
            jpeg_scratch: Vec::new(),
        }
    }

    /// 渐进式解码器（给 core 层直接喂 block 用）。
    pub fn progressive_mut(&mut self) -> &mut ProgressiveDecoder {
        &mut self.prog
    }

    /// RFX 解码器。
    pub fn rfx_mut(&mut self) -> &mut RfxDecoder {
        &mut self.rfx
    }

    /// NSCodec 解码器。
    pub fn nsc_mut(&mut self) -> &mut NscDecoder {
        &mut self.nsc
    }

    /// 位图 RLE scratch。
    pub fn bitmap_scratch_mut(&mut self) -> &mut BitmapScratch {
        &mut self.bmp_scratch
    }

    /// JPEG 解码 scratch，按需扩容后交给 `progressive::decode_jpeg_into`。
    pub fn jpeg_scratch_mut(&mut self, need: usize) -> &mut [u8] {
        if self.jpeg_scratch.len() < need {
            self.jpeg_scratch.resize(need, 0);
        }
        &mut self.jpeg_scratch
    }

    /// 表面数量。
    pub fn len(&self) -> usize {
        self.surfaces.len()
    }

    /// 表面表是否为空。
    pub fn is_empty(&self) -> bool {
        self.surfaces.is_empty()
    }

    /// 取某个表面。
    pub fn get(&self, id: u16) -> Option<&Surface> {
        self.surfaces.iter().find(|(k, _)| *k == id).map(|(_, s)| s)
    }

    /// 取某个表面的可变引用。
    pub fn get_mut(&mut self, id: u16) -> Option<&mut Surface> {
        self.surfaces
            .iter_mut()
            .find(|(k, _)| *k == id)
            .map(|(_, s)| s)
    }

    /// Create Surface。已存在且尺寸相同则保留原缓冲。
    pub fn create_surface(&mut self, id: u16, w: u16, h: u16) -> GfxResult<()> {
        if let Some(s) = self.get_mut(id) {
            if s.frame.w == w as u32 && s.frame.h == h as u32 {
                return Ok(());
            }
        }
        let frame = Frame::new(w as u32, h as u32, PixelFmt::Bgra8888)?;
        let surf = Surface {
            frame,
            output_x: 0,
            output_y: 0,
            mapped: false,
        };
        match self.surfaces.iter_mut().find(|(k, _)| *k == id) {
            Some((_, slot)) => *slot = surf,
            None => self.surfaces.push((id, surf)),
        }
        self.prog.create_surface(id as u32, w, h)?;
        Ok(())
    }

    /// Delete Surface。
    pub fn delete_surface(&mut self, id: u16) {
        self.surfaces.retain(|(k, _)| *k != id);
        self.prog.delete_surface(id as u32);
    }

    /// Map Surface To Output。
    pub fn map_surface_to_output(&mut self, id: u16, x: i32, y: i32) -> GfxResult<()> {
        let s = self.get_mut(id).ok_or(GfxError::NoSurface { sid: id })?;
        s.output_x = x;
        s.output_y = y;
        s.mapped = true;
        Ok(())
    }

    /// Reset Graphics：清空全部表面与解码状态。
    pub fn reset(&mut self) {
        self.surfaces.clear();
        self.prog.reset();
    }

    /// Solid Fill：用 `fill` 填 `rect`（相对表面）。
    pub fn solid_fill(&mut self, id: u16, fill: [u8; 4], rect: Rect) -> GfxResult<Rect> {
        let s = self.get_mut(id).ok_or(GfxError::NoSurface { sid: id })?;
        if s.frame.fmt != PixelFmt::Bgra8888 {
            return Err(GfxError::field("solidFill", "surface format is not BGRA"));
        }
        let r = rect.intersect(&s.frame.bounds());
        if r.is_empty() {
            return Ok(Rect::EMPTY);
        }
        for row in 0..r.h as usize {
            let o = (r.y as usize + row) * s.frame.stride + r.x as usize * 4;
            let n = r.w as usize;
            for k in 0..n {
                let d = o + k * 4;
                if d + 4 > s.frame.data.len() {
                    break;
                }
                s.frame.data[d..d + 4].copy_from_slice(&fill);
            }
        }
        s.frame.mark(r);
        Ok(r)
    }

    /// Surface To Surface：同表面内把 `src` 搬到 `dst`（重叠按方向处理）。
    pub fn surface_to_surface(&mut self, id: u16, dst: Rect, src: Rect) -> GfxResult<Rect> {
        let s = self.get_mut(id).ok_or(GfxError::NoSurface { sid: id })?;
        if s.frame.fmt != PixelFmt::Bgra8888 {
            return Err(GfxError::field(
                "surfaceToSurface",
                "surface format is not BGRA",
            ));
        }
        let target = dst.intersect(&s.frame.bounds());
        if target.is_empty() {
            return Ok(Rect::EMPTY);
        }
        let dx = src.x - dst.x;
        let dy = src.y - dst.y;
        let (w, h) = (target.w as i32, target.h as i32);
        let bpp = 4usize;
        let stride = s.frame.stride;
        // 逐行搬，行内方向跟着 dx 走。
        let y0 = target.y;
        let x0 = target.x;
        let mut row = 0i32;
        while row < h {
            let y = if dy >= 0 { row } else { h - 1 - row };
            let sy = y0 + y + dy;
            if sy < 0 || sy >= s.frame.h as i32 {
                row += 1;
                continue;
            }
            let mut col = 0i32;
            while col < w {
                let x = if dx >= 0 { col } else { w - 1 - col };
                let sx = x0 + x + dx;
                if sx >= 0 && sx < s.frame.w as i32 {
                    let so = sy as usize * stride + sx as usize * bpp;
                    let do_ = (y0 + y) as usize * stride + (x0 + x) as usize * bpp;
                    if so + bpp <= s.frame.data.len()
                        && do_ + bpp <= s.frame.data.len()
                        && (so != do_)
                    {
                        let t = [
                            s.frame.data[so],
                            s.frame.data[so + 1],
                            s.frame.data[so + 2],
                            s.frame.data[so + 3],
                        ];
                        s.frame.data[do_..do_ + 4].copy_from_slice(&t);
                    }
                }
                col += 1;
            }
            row += 1;
        }
        s.frame.mark(target);
        Ok(target)
    }

    /// Wire To Surface：按 codecId 分发。
    ///
    /// `data` 是 `bitmapData`。返回值是表面内被覆盖的矩形。
    pub fn wire_to_surface(
        &mut self,
        id: u16,
        codec: CodecId,
        dest: Rect,
        data: &[u8],
    ) -> GfxResult<Rect> {
        let (surf, rfx) = (
            &mut self.surfaces.iter_mut().find(|(k, _)| *k == id),
            &mut self.rfx,
        );
        let (_, s) = surf.as_mut().ok_or(GfxError::NoSurface { sid: id })?;
        match codec {
            CodecId::Uncompressed => decode_uncompressed(data, dest, &mut s.frame),
            CodecId::Cavideo => {
                let mut dec = ironrdp_graphics::rfx::MessageDecoder::new();
                let msg = dec.parse(data).map_err(|_| GfxError::Rfx {
                    reason: "RFX message parse failed",
                })?;
                let mut cover = Rect::EMPTY;
                for f in &msg.frames {
                    cover = cover.union(&decode_tileset(rfx, &f.tile_set, dest, &mut s.frame)?);
                }
                Ok(cover)
            }
            CodecId::ClearCodec => Err(GfxError::CodecStub {
                name: "ClearCodec",
                stage: "wire routing",
            }),
            CodecId::CaProgressive => {
                // 渐进式需要 context 与 region 语义，交给 core 层按 block 喂给
                // `ProgressiveDecoder`，这里不做整体解。
                Err(GfxError::CodecStub {
                    name: "CAProgressive",
                    stage: "block-by-block decode via ProgressiveDecoder",
                })
            }
            CodecId::Jpeg => {
                // JPEG 是整块图，按 dest 矩形给出宽高即可直接解进目标帧。
                let need = crate::progressive::jpeg_scratch_len(dest.w, dest.h);
                self.jpeg_scratch
                    .resize(need.max(self.jpeg_scratch.len()), 0);
                let (_, s) = self
                    .surfaces
                    .iter_mut()
                    .find(|(k, _)| *k == id)
                    .ok_or(GfxError::NoSurface { sid: id })?;
                crate::progressive::decode_jpeg_into(
                    data,
                    dest.w,
                    dest.h,
                    dest.x,
                    dest.y,
                    &mut self.jpeg_scratch,
                    &mut s.frame,
                )?;
                Ok(dest)
            }
            CodecId::Avc420 | CodecId::Avc444 | CodecId::Avc444v2 => Err(GfxError::CodecStub {
                name: "h264",
                stage: "codecId routing",
            }),
            CodecId::Alpha => Err(GfxError::CodecStub {
                name: "Alpha",
                stage: "codecId routing",
            }),
            CodecId::Unknown(v) => Err(GfxError::unsup("codecId", v as u32)),
        }
    }

    /// 把某个表面合成到输出帧（按 Map Surface To Output 的位置）。
    pub fn map_to_output(&self, id: u16, dst: &mut Frame) -> GfxResult<Rect> {
        let s = self.get(id).ok_or(GfxError::NoSurface { sid: id })?;
        let want = Rect::new(s.output_x, s.output_y, s.frame.w, s.frame.h);
        let r = want.intersect(&dst.bounds());
        if r.is_empty() {
            return Ok(Rect::EMPTY);
        }
        let bpp = dst.fmt.bpp();
        let src_bpp = s.frame.fmt.bpp();
        for row in 0..r.h as usize {
            let sy = (r.y - s.output_y) as usize + row;
            let so = sy * s.frame.stride + ((r.x - s.output_x) as usize) * src_bpp;
            let do_ = (r.y as usize + row) * dst.stride + r.x as usize * bpp;
            let n = r.w as usize;
            let src = s
                .frame
                .data
                .get(so..so + n * src_bpp)
                .ok_or(GfxError::trunc(n * src_bpp, 0))?;
            match dst.fmt {
                PixelFmt::Bgra8888 => {
                    dst.data[do_..do_ + n * 4].copy_from_slice(src);
                }
                PixelFmt::Rgba8888 => {
                    dst.data[do_..do_ + n * 4].copy_from_slice(src);
                    rusttsc_common::pixel::bgra_to_rgba_in_place(&mut dst.data[do_..do_ + n * 4]);
                }
                PixelFmt::Rgb565 => {
                    rusttsc_common::pixel::bgra_to_rgb565(src, &mut dst.data[do_..do_ + n * 2], n);
                }
                PixelFmt::Bgr888 => {
                    for k in 0..n {
                        let d = do_ + k * 3;
                        let s2 = k * 4;
                        if d + 3 > dst.data.len() || s2 + 4 > src.len() {
                            break;
                        }
                        dst.data[d] = src[s2];
                        dst.data[d + 1] = src[s2 + 1];
                        dst.data[d + 2] = src[s2 + 2];
                    }
                }
            }
        }
        Ok(r)
    }
}

/// 解一段未压缩的表面像素。
pub fn decode_uncompressed(data: &[u8], dest: Rect, frame: &mut Frame) -> GfxResult<Rect> {
    let bpp = frame.fmt.bpp();
    let row = dest.w as usize * bpp;
    let need = row * dest.h as usize;
    if data.len() < need {
        return Err(GfxError::trunc(need, data.len()));
    }
    let r = dest.intersect(&frame.bounds());
    if r.is_empty() {
        return Ok(Rect::EMPTY);
    }
    let off_x = (r.x - dest.x) as usize;
    let off_y = (r.y - dest.y) as usize;
    for row_i in 0..r.h as usize {
        let so = (off_y + row_i) * row + off_x * bpp;
        let do_ = (r.y as usize + row_i) * frame.stride + r.x as usize * bpp;
        let n = r.w as usize * bpp;
        frame.data[do_..do_ + n].copy_from_slice(&data[so..so + n]);
    }
    Ok(r)
}

/// 解一个 RFX tileset 到表面。`origin` 是 tileset 相对表面的左上角。
pub fn decode_tileset(
    rfx: &mut RfxDecoder,
    ts: &TileSetPdu<'_>,
    origin: Rect,
    frame: &mut Frame,
) -> GfxResult<Rect> {
    rfx.decode_tileset(ts, origin.x, origin.y, frame)
}

/// 解一段 interleaved RLE 位图到表面。
pub fn wire_bitmap(
    data: &[u8],
    depth: BitDepth,
    w: u32,
    h: u32,
    dest: Rect,
    sc: &mut BitmapScratch,
    frame: &mut Frame,
) -> GfxResult<Rect> {
    let job = BitmapJob::new(w, h, depth, true, dest.x, dest.y);
    crate::bitmap::decode_rle(data, job, sc, frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with_surface() -> SurfaceStore {
        let mut s = SurfaceStore::new();
        s.create_surface(1, 16, 16).unwrap();
        s
    }

    /// Solid Fill 填指定矩形。
    #[test]
    fn solid_fill_rect() {
        let mut s = store_with_surface();
        let r = s
            .solid_fill(1, [1, 2, 3, 0xFF], Rect::new(2, 2, 4, 4))
            .unwrap();
        assert_eq!(r, Rect::new(2, 2, 4, 4));
        let f = &s.get(1).unwrap().frame;
        let o = 2 * f.stride + 8;
        assert_eq!(&f.data[o..o + 4], &[1, 2, 3, 0xFF]);
        let o0 = 0usize;
        assert_eq!(&f.data[o0..o0 + 4], &[0, 0, 0, 0]);
    }

    /// Solid Fill 越界裁剪。
    #[test]
    fn solid_fill_clips() {
        let mut s = store_with_surface();
        let r = s
            .solid_fill(1, [9, 9, 9, 0xFF], Rect::new(-4, -4, 100, 100))
            .unwrap();
        assert_eq!(r, Rect::new(0, 0, 16, 16));
    }

    /// 未建表面报错。
    #[test]
    fn missing_surface_errors() {
        let mut s = SurfaceStore::new();
        assert!(matches!(
            s.solid_fill(9, [0; 4], Rect::new(0, 0, 1, 1)),
            Err(GfxError::NoSurface { .. })
        ));
    }

    /// Surface To Surface 重叠拷贝。
    #[test]
    fn surface_to_surface_overlap() {
        let mut s = store_with_surface();
        {
            let f = &mut s.get_mut(1).unwrap().frame;
            for x in 0..4usize {
                f.data[x * 4] = (x + 1) as u8;
            }
        }
        s.surface_to_surface(1, Rect::new(1, 0, 4, 1), Rect::new(0, 0, 4, 1))
            .unwrap();
        let f = &s.get(1).unwrap().frame;
        assert_eq!(f.data[4], 1);
        assert_eq!(f.data[8], 2);
        assert_eq!(f.data[12], 3);
        assert_eq!(f.data[16], 4);
    }

    /// Map Surface To Output 后合成到输出帧。
    #[test]
    fn map_surface_to_output_composites() {
        let mut s = store_with_surface();
        s.solid_fill(1, [7, 7, 7, 0xFF], Rect::new(0, 0, 16, 16))
            .unwrap();
        s.map_surface_to_output(1, 4, 4).unwrap();
        let mut out = Frame::new(32, 32, PixelFmt::Bgra8888).unwrap();
        let r = s.map_to_output(1, &mut out).unwrap();
        assert_eq!(r, Rect::new(4, 4, 16, 16));
        let o = 4 * out.stride + 16;
        assert_eq!(&out.data[o..o + 4], &[7, 7, 7, 0xFF]);
    }

    /// Map Surface To Output 越界裁剪。
    #[test]
    fn map_surface_to_output_clips() {
        let mut s = store_with_surface();
        s.map_surface_to_output(1, 8, 8).unwrap();
        let mut out = Frame::new(16, 16, PixelFmt::Bgra8888).unwrap();
        let r = s.map_to_output(1, &mut out).unwrap();
        assert_eq!(r, Rect::new(8, 8, 8, 8));
    }

    /// 未压缩像素直通。
    #[test]
    fn uncompressed_wire_2() {
        let mut s = store_with_surface();
        let data: Vec<u8> = (0..16 * 16 * 4).map(|v| v as u8).collect();
        let r = s
            .wire_to_surface(1, CodecId::Uncompressed, Rect::new(0, 0, 16, 16), &data)
            .unwrap();
        assert_eq!(r, Rect::new(0, 0, 16, 16));
        assert_eq!(&s.get(1).unwrap().frame.data[0..4], &[0, 1, 2, 3]);
    }

    /// 未压缩数据不足报错。
    #[test]
    fn uncompressed_truncated_errors() {
        let mut s = store_with_surface();
        let e = s.wire_to_surface(1, CodecId::Uncompressed, Rect::new(0, 0, 16, 16), &[0u8; 8]);
        assert!(matches!(e, Err(GfxError::Truncated { .. })));
    }

    /// 未接的 codec 明确报 stub。
    #[test]
    fn unimplemented_codecs_report_stub() {
        let mut s = store_with_surface();
        for c in [CodecId::ClearCodec, CodecId::Avc420, CodecId::Alpha] {
            let e = s.wire_to_surface(1, c, Rect::new(0, 0, 4, 4), &[0u8; 64]);
            assert!(matches!(e, Err(GfxError::CodecStub { .. })), "{c:?}");
        }
    }

    /// codecId 0x000A 走 JPEG 解码；喂垃圾数据要报错而不是 panic。
    #[test]
    fn jpeg_codec_routes_to_decoder() {
        let mut s = store_with_surface();
        assert_eq!(CodecId::from_u16(0x000A), CodecId::Jpeg);
        let e = s.wire_to_surface(1, CodecId::Jpeg, Rect::new(0, 0, 16, 16), &[0xFFu8; 8]);
        assert!(e.is_err(), "{e:?}");
        assert!(
            !matches!(e, Err(GfxError::CodecStub { .. })),
            "JPEG 不该再报 stub"
        );
    }

    /// 未知 codecId 报 Unsupported。
    #[test]
    fn unknown_codec_reports_unsupported() {
        let mut s = store_with_surface();
        let e = s.wire_to_surface(1, CodecId::Unknown(0x77), Rect::new(0, 0, 4, 4), &[0u8; 64]);
        assert!(matches!(e, Err(GfxError::Unsupported { .. })));
    }

    /// CmdId 往返。
    #[test]
    fn cmd_id_round_trip() {
        for c in [
            CmdId::WireToSurface1,
            CmdId::WireToSurface2,
            CmdId::DeleteEncodingContext,
            CmdId::SolidFill,
            CmdId::SurfaceToSurface,
            CmdId::CreateSurface,
            CmdId::DeleteSurface,
            CmdId::StartFrame,
            CmdId::EndFrame,
            CmdId::FrameAcknowledge,
            CmdId::ResetGraphics,
            CmdId::MapSurfaceToOutput,
        ] {
            assert_eq!(CmdId::from_u16(c.code()), c);
        }
        assert_eq!(CmdId::from_u16(0x1234), CmdId::Unknown(0x1234));
    }

    /// codecId 往返。
    #[test]
    fn codec_id_round_trip() {
        for c in [
            CodecId::Uncompressed,
            CodecId::Cavideo,
            CodecId::ClearCodec,
            CodecId::CaProgressive,
            CodecId::Jpeg,
            CodecId::Avc420,
            CodecId::Alpha,
            CodecId::Avc444,
            CodecId::Avc444v2,
        ] {
            assert_eq!(CodecId::from_u16(c.code()), c);
        }
        assert_eq!(CodecId::from_u16(0x77), CodecId::Unknown(0x77));
        // 规范里 0x000A 是 JPEG。
        assert_eq!(CodecId::from_u16(0x000A), CodecId::Jpeg);
    }

    /// 像素格式映射。
    #[test]
    fn pixel_format_mapping() {
        assert_eq!(
            GfxPixelFmt::from_u8(0x20).to_pixel_fmt().unwrap(),
            PixelFmt::Bgra8888
        );
        assert_eq!(
            GfxPixelFmt::from_u8(0x10).to_pixel_fmt().unwrap(),
            PixelFmt::Bgra8888
        );
        assert_eq!(
            GfxPixelFmt::from_u8(0x00).to_pixel_fmt().unwrap(),
            PixelFmt::Rgb565
        );
        assert!(GfxPixelFmt::from_u8(0x33).to_pixel_fmt().is_err());
    }

    /// CommandReader 取命令。
    #[test]
    fn command_reader_iterates() {
        let mut b = Vec::new();
        b.extend_from_slice(&0x000Bu16.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&4u32.to_le_bytes());
        b.extend_from_slice(&[1, 2, 3, 4]);
        b.extend_from_slice(&0x000Cu16.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        let mut rd = CommandReader::new(&b);
        let (id, _, body) = rd.next_cmd().unwrap().unwrap();
        assert_eq!(id, CmdId::StartFrame);
        assert_eq!(body, &[1, 2, 3, 4]);
        let (id2, _, body2) = rd.next_cmd().unwrap().unwrap();
        assert_eq!(id2, CmdId::EndFrame);
        assert!(body2.is_empty());
        assert!(rd.next_cmd().unwrap().is_none());
    }

    /// CommandReader 遇到截断载荷报错。
    #[test]
    fn command_reader_rejects_truncated_body() {
        let mut b = Vec::new();
        b.extend_from_slice(&0x000Bu16.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&100u32.to_le_bytes());
        b.extend_from_slice(&[1, 2, 3]);
        let mut rd = CommandReader::new(&b);
        assert!(rd.next_cmd().is_err());
    }

    /// SurfaceCommand 解析。
    #[test]
    fn surface_command_parse() {
        let mut b = vec![0u8; 32];
        b[0..2].copy_from_slice(&3u16.to_le_bytes());
        b[2..4].copy_from_slice(&0x0003u16.to_le_bytes());
        b[4] = 0x20;
        b[5..7].copy_from_slice(&8u16.to_le_bytes());
        b[7..9].copy_from_slice(&16u16.to_le_bytes());
        b[9..11].copy_from_slice(&64u16.to_le_bytes());
        b[11..13].copy_from_slice(&32u16.to_le_bytes());
        b[13] = 0x40;
        let c = SurfaceCommand::parse(&b).unwrap();
        assert_eq!(c.surface_id, 3);
        assert_eq!(c.codec_id, 0x0003);
        assert_eq!(c.pixel_format, GfxPixelFmt::Xrgb8888);
        assert_eq!(c.dest, Rect::new(8, 16, 64, 32));
        assert_eq!(c.data_len, 0x40);
    }

    /// SurfaceCommand 头不足报错。
    #[test]
    fn surface_command_truncated() {
        assert!(SurfaceCommand::parse(&[0u8; 4]).is_err());
    }

    /// Create Surface 同尺寸复用，不重复分配。
    #[test]
    fn create_surface_reuses_buffer() {
        let mut s = SurfaceStore::new();
        s.create_surface(1, 16, 16).unwrap();
        let p0 = s.get(1).unwrap().frame.data.as_ptr();
        s.create_surface(1, 16, 16).unwrap();
        let p1 = s.get(1).unwrap().frame.data.as_ptr();
        assert_eq!(p0, p1);
        // 换尺寸必须换缓冲
        s.create_surface(1, 32, 32).unwrap();
        assert_eq!(s.get(1).unwrap().frame.w, 32);
    }

    /// Delete Surface 清掉状态。
    #[test]
    fn delete_surface_removes() {
        let mut s = store_with_surface();
        s.delete_surface(1);
        assert!(s.get(1).is_none());
        assert!(s.is_empty());
    }

    /// Reset Graphics 清空全部。
    #[test]
    fn reset_clears_surfaces() {
        let mut s = store_with_surface();
        s.reset();
        assert!(s.is_empty());
    }

    /// 映射到 RGB565 输出。
    #[test]
    fn map_to_rgb565_output() {
        let mut s = store_with_surface();
        s.solid_fill(1, [0, 0, 0xFF, 0xFF], Rect::new(0, 0, 16, 16))
            .unwrap();
        let mut out = Frame::new(16, 16, PixelFmt::Rgb565).unwrap();
        s.map_to_output(1, &mut out).unwrap();
        // 纯红在 565 里是 0xF800
        assert_eq!(u16::from_le_bytes([out.data[0], out.data[1]]), 0xF800);
    }
}
