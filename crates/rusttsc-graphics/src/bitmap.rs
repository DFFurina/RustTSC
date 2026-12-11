//! 位图解码：interleaved RLE 与各色深到 BGRA8888 / RGB565 的转换。
//!
//! 契约：
//! - 输出写进调用方给的 `&mut Frame`，热路径零分配。
//! - 每次解码复用一个 `BitmapScratch`（内部缓冲），跨帧持有即零分配。
//! - RLE 算法按 MS-RDPBCGR 3.1.9 的压缩指令集实现，与 FreeRDP interleaved.c 对齐。

use crate::error::{GfxError, GfxResult};
use rusttsc_common::frame::Frame;
use rusttsc_common::geom::Rect;
use rusttsc_common::pixel::{self, PixelFmt};

/// 解压后一行允许比可见宽度多出的像素数：FGBG 指令按 8 像素一组写。
const OVERRUN_PX: usize = 8;

/// 位图色深，取值与 TS_BITMAP_DATA.colorDepth 一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitDepth {
    /// 1 bpp，两位调色板。
    Bpp1,
    /// 4 bpp，16 色调色板。
    Bpp4,
    /// 8 bpp，256 色调色板（未压缩）。
    Bpp8,
    /// 15 bpp，RGB555。
    Bpp15,
    /// 16 bpp，RGB565。
    Bpp16,
    /// 20 bpp，RGB 各 5 位打包（未压缩）。
    Bpp20,
    /// 24 bpp，BGR888 紧凑。
    Bpp24,
    /// 32 bpp，BGRA/XRGB8888。
    Bpp32,
}

impl BitDepth {
    /// 解析 colorDepth 字段。
    pub fn from_u16(v: u16) -> GfxResult<Self> {
        match v {
            1 => Ok(Self::Bpp1),
            4 => Ok(Self::Bpp4),
            8 => Ok(Self::Bpp8),
            15 => Ok(Self::Bpp15),
            16 => Ok(Self::Bpp16),
            20 => Ok(Self::Bpp20),
            24 => Ok(Self::Bpp24),
            32 => Ok(Self::Bpp32),
            _ => Err(GfxError::field("colorDepth", "unsupported depth")),
        }
    }

    /// 每像素位数。
    pub const fn bits(self) -> u16 {
        match self {
            Self::Bpp1 => 1,
            Self::Bpp4 => 4,
            Self::Bpp8 => 8,
            Self::Bpp15 => 15,
            Self::Bpp16 => 16,
            Self::Bpp20 => 20,
            Self::Bpp24 => 24,
            Self::Bpp32 => 32,
        }
    }

    /// 未压缩时一行字节数（按位取整）。
    pub const fn row_bytes(self, w: u32) -> usize {
        (w as usize * self.bits() as usize).div_ceil(8)
    }

    /// 是否走 interleaved RLE。8bpp 及位打包深度只走未压缩路径。
    pub const fn is_rle_capable(self) -> bool {
        matches!(self, Self::Bpp15 | Self::Bpp16 | Self::Bpp24 | Self::Bpp32)
    }
}

/// interleaved RLE 压紧标记，与 TS_BITMAP_DATA 的 flag 一致。
pub const BITMAP_COMPRESSION: u16 = 0x0001;
/// 没有压缩头，载荷紧跟 TS_BITMAP_DATA。
pub const NO_BITMAP_COMPRESSION_HDR: u16 = 0x0400;

/// 每次解码复用的缓冲，跨帧持有即零分配。
#[derive(Debug)]
pub struct BitmapScratch {
    /// RLE 解出的一行原始像素（含溢出余量）。
    raw: Vec<u8>,
    /// 转成 BGRA 的一行（含溢出余量）。
    bgra: Vec<u8>,
    /// 调色板，256 个 BGRA 四元组。
    pal: Vec<u8>,
}

impl BitmapScratch {
    /// 按最大行宽建缓冲。
    pub fn new(max_w: u32) -> Self {
        let px = max_w as usize + OVERRUN_PX;
        Self {
            raw: vec![0u8; px * 4],
            bgra: vec![0u8; px * 4],
            pal: vec![0u8; 256 * 4],
        }
    }

    /// 当前可解的最大行宽。
    pub fn max_width(&self) -> u32 {
        (self.raw.len() / 4) as u32
    }

    /// 按需扩容（换分辨率时调用）。
    pub fn ensure_width(&mut self, max_w: u32) {
        if self.max_width() < max_w {
            *self = Self::new(max_w);
        }
    }

    /// 装调色板，`pal` 为 BGRA 四元组序列，最多 256 项。
    pub fn set_palette(&mut self, pal: &[u8]) {
        let n = pal.len().min(self.pal.len());
        self.pal[..n].copy_from_slice(&pal[..n]);
        for b in &mut self.pal[n..] {
            *b = 0;
        }
    }
}

impl Default for BitmapScratch {
    fn default() -> Self {
        Self::new(1024)
    }
}

/// 小端读游标，越界一律报错。
pub(crate) struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Rd<'a> {
    /// 包一层。
    pub(crate) fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }

    /// 剩余字节。
    pub(crate) fn rem(&self) -> usize {
        self.b.len().saturating_sub(self.p)
    }

    /// 到尾了没。
    pub(crate) fn eof(&self) -> bool {
        self.p >= self.b.len()
    }

    /// 读 u8。
    pub(crate) fn u8(&mut self) -> GfxResult<u8> {
        let v = *self.b.get(self.p).ok_or(GfxError::trunc(1, 0))?;
        self.p += 1;
        Ok(v)
    }

    /// 读 u16（小端）。
    pub(crate) fn u16(&mut self) -> GfxResult<u16> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }

    /// 读 u32（小端）。
    pub(crate) fn u32(&mut self) -> GfxResult<u32> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    /// 读 i32（小端）。
    pub(crate) fn i32(&mut self) -> GfxResult<i32> {
        Ok(self.u32()? as i32)
    }

    /// 借用 n 字节。
    pub(crate) fn take(&mut self, n: usize) -> GfxResult<&'a [u8]> {
        if self.rem() < n {
            return Err(GfxError::trunc(n, self.rem()));
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }

    /// 跳过 n 字节。
    pub(crate) fn skip(&mut self, n: usize) -> GfxResult<()> {
        self.take(n).map(|_| ())
    }

    /// 已读位置。
    pub(crate) fn pos(&self) -> usize {
        self.p
    }

    /// 剩余切片。
    pub(crate) fn rest(&self) -> &'a [u8] {
        &self.b[self.p..]
    }
}

/// 某个色深下的像素原始表示。
pub(crate) trait DepthMode: Copy {
    /// 像素类型。
    type Px: Copy + core::ops::BitXor<Output = Self::Px>;

    /// 每像素字节数。
    const BYTES: usize;
    /// 黑。
    const BLACK: Self::Px;
    /// 白：RLE 首行背景初值。
    const WHITE: Self::Px;

    /// 从流里读一个像素。
    fn read(rd: &mut Rd<'_>) -> GfxResult<Self::Px>;
    /// 往行缓冲写一个像素。
    fn write(dst: &mut [u8], pos: usize, v: Self::Px) -> GfxResult<()>;
    /// 取行缓冲里某位置的像素。
    fn at(src: &[u8], pos: usize) -> Self::Px;
    /// 把像素转成 BGRA 写进 out 的前 4 字节。
    fn blit(v: Self::Px, out: &mut [u8], pal: &[u8]);
}

/// 8bpp。
#[derive(Clone, Copy)]
pub(crate) struct M8;

impl DepthMode for M8 {
    type Px = u8;
    const BYTES: usize = 1;
    const BLACK: u8 = 0x00;
    const WHITE: u8 = 0xFF;

    fn read(rd: &mut Rd<'_>) -> GfxResult<u8> {
        rd.u8()
    }
    fn write(dst: &mut [u8], pos: usize, v: u8) -> GfxResult<()> {
        let d = dst.get_mut(pos).ok_or(GfxError::trunc(1, 0))?;
        *d = v;
        Ok(())
    }
    fn at(src: &[u8], pos: usize) -> u8 {
        src[pos]
    }
    fn blit(v: u8, out: &mut [u8], pal: &[u8]) {
        pixel::pal8_row_to_bgra(&[v], out, 1, pal);
    }
}

/// 15bpp RGB555。
#[derive(Clone, Copy)]
pub(crate) struct M15;

impl DepthMode for M15 {
    type Px = u16;
    const BYTES: usize = 2;
    const BLACK: u16 = 0x0000;
    const WHITE: u16 = 0x7FFF;

    fn read(rd: &mut Rd<'_>) -> GfxResult<u16> {
        rd.u16()
    }
    fn write(dst: &mut [u8], pos: usize, v: u16) -> GfxResult<()> {
        let d = dst.get_mut(pos..pos + 2).ok_or(GfxError::trunc(2, 0))?;
        d.copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    fn at(src: &[u8], pos: usize) -> u16 {
        u16::from_le_bytes([src[pos], src[pos + 1]])
    }
    fn blit(v: u16, out: &mut [u8], _pal: &[u8]) {
        pixel::rgb555_row_to_bgra(&v.to_le_bytes(), out, 1);
    }
}

/// 16bpp RGB565。
#[derive(Clone, Copy)]
pub(crate) struct M16;

impl DepthMode for M16 {
    type Px = u16;
    const BYTES: usize = 2;
    const BLACK: u16 = 0x0000;
    const WHITE: u16 = 0xFFFF;

    fn read(rd: &mut Rd<'_>) -> GfxResult<u16> {
        rd.u16()
    }
    fn write(dst: &mut [u8], pos: usize, v: u16) -> GfxResult<()> {
        let d = dst.get_mut(pos..pos + 2).ok_or(GfxError::trunc(2, 0))?;
        d.copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    fn at(src: &[u8], pos: usize) -> u16 {
        u16::from_le_bytes([src[pos], src[pos + 1]])
    }
    fn blit(v: u16, out: &mut [u8], _pal: &[u8]) {
        pixel::rgb565_to_bgra(&v.to_le_bytes(), out, 1);
    }
}

/// 24bpp BGR888。
#[derive(Clone, Copy)]
pub(crate) struct M24;

impl DepthMode for M24 {
    type Px = u32;
    const BYTES: usize = 3;
    const BLACK: u32 = 0x00_0000;
    const WHITE: u32 = 0xFF_FFFF;

    fn read(rd: &mut Rd<'_>) -> GfxResult<u32> {
        let s = rd.take(3)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], 0]))
    }
    fn write(dst: &mut [u8], pos: usize, v: u32) -> GfxResult<()> {
        let d = dst.get_mut(pos..pos + 3).ok_or(GfxError::trunc(3, 0))?;
        d.copy_from_slice(&v.to_le_bytes()[..3]);
        Ok(())
    }
    fn at(src: &[u8], pos: usize) -> u32 {
        u32::from_le_bytes([src[pos], src[pos + 1], src[pos + 2], 0])
    }
    fn blit(v: u32, out: &mut [u8], _pal: &[u8]) {
        pixel::bgr888_row_to_bgra(&v.to_le_bytes()[..3], out, 1);
    }
}

/// 32bpp BGRA。
#[derive(Clone, Copy)]
pub(crate) struct M32;

impl DepthMode for M32 {
    type Px = u32;
    const BYTES: usize = 4;
    const BLACK: u32 = 0x00_000000;
    const WHITE: u32 = 0xFF_FFFFFF;

    fn read(rd: &mut Rd<'_>) -> GfxResult<u32> {
        rd.u32()
    }
    fn write(dst: &mut [u8], pos: usize, v: u32) -> GfxResult<()> {
        let d = dst.get_mut(pos..pos + 4).ok_or(GfxError::trunc(4, 0))?;
        d.copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    fn at(src: &[u8], pos: usize) -> u32 {
        u32::from_le_bytes([src[pos], src[pos + 1], src[pos + 2], src[pos + 3]])
    }
    fn blit(v: u32, out: &mut [u8], _pal: &[u8]) {
        let t = v.to_le_bytes();
        out[..3].copy_from_slice(&t[..3]);
        out[3] = 0xFF;
    }
}

/// 按位深分派到底层像素模式。每个分支自带作用域，避免同名类型冲突。
macro_rules! dispatch {
    ($depth:expr, $m:ident, $body:expr) => {
        match $depth {
            BitDepth::Bpp8 => {
                type $m = M8;
                $body
            }
            BitDepth::Bpp15 => {
                type $m = M15;
                $body
            }
            BitDepth::Bpp16 => {
                type $m = M16;
                $body
            }
            BitDepth::Bpp24 => {
                type $m = M24;
                $body
            }
            BitDepth::Bpp32 => {
                type $m = M32;
                $body
            }
            other => Err(GfxError::unsup("rle colorDepth", other.bits() as u32)),
        }
    };
}

// 压缩指令代号，取值同 MS-RDPBCGR 3.1.9。
const C_REGULAR_BG_RUN: u8 = 0x00;
const C_REGULAR_FG_RUN: u8 = 0x01;
const C_REGULAR_FGBG_IMAGE: u8 = 0x02;
const C_REGULAR_COLOR_RUN: u8 = 0x03;
const C_REGULAR_COLOR_IMAGE: u8 = 0x04;
const C_LITE_SET_FG_FG_RUN: u8 = 0x0C;
const C_LITE_SET_FG_FGBG_IMAGE: u8 = 0x0D;
const C_LITE_DITHERED_RUN: u8 = 0x0E;
const C_MEGA_BG_RUN: u8 = 0xF0;
const C_MEGA_FG_RUN: u8 = 0xF1;
const C_MEGA_FGBG_IMAGE: u8 = 0xF2;
const C_MEGA_COLOR_RUN: u8 = 0xF3;
const C_MEGA_COLOR_IMAGE: u8 = 0xF4;
const C_MEGA_SET_FG_RUN: u8 = 0xF6;
const C_MEGA_SET_FGBG_IMAGE: u8 = 0xF7;
const C_MEGA_DITHERED_RUN: u8 = 0xF8;
const C_SPECIAL_FGBG_1: u8 = 0xF9;
const C_SPECIAL_FGBG_2: u8 = 0xFA;
const C_SPECIAL_WHITE: u8 = 0xFD;
const C_SPECIAL_BLACK: u8 = 0xFE;

/// 从 order header 提取指令代号。
fn order_code(h: u8) -> u8 {
    if h & 0xC0 != 0xC0 {
        h >> 5
    } else if h & 0xF0 == 0xF0 {
        h
    } else {
        h >> 4
    }
}

/// 从 order header 提取 run 长度（像素数）。
fn order_run(code: u8, h: u8, rd: &mut Rd<'_>) -> GfxResult<usize> {
    Ok(match code {
        C_REGULAR_FGBG_IMAGE | C_LITE_SET_FG_FGBG_IMAGE => {
            let mask = if code == C_REGULAR_FGBG_IMAGE {
                0x1F
            } else {
                0x0F
            };
            match h & mask {
                0 => rd.u8()? as usize + 1,
                n => n as usize * 8,
            }
        }
        C_REGULAR_BG_RUN | C_REGULAR_FG_RUN | C_REGULAR_COLOR_RUN | C_REGULAR_COLOR_IMAGE => {
            match h & 0x1F {
                0 => rd.u8()? as usize + 32,
                n => n as usize,
            }
        }
        C_LITE_SET_FG_FG_RUN | C_LITE_DITHERED_RUN => match h & 0x0F {
            0 => rd.u8()? as usize + 16,
            n => n as usize,
        },
        C_MEGA_BG_RUN
        | C_MEGA_FG_RUN
        | C_MEGA_SET_FG_RUN
        | C_MEGA_DITHERED_RUN
        | C_MEGA_COLOR_RUN
        | C_MEGA_FGBG_IMAGE
        | C_MEGA_SET_FGBG_IMAGE
        | C_MEGA_COLOR_IMAGE => {
            let n = rd.u16()? as usize;
            if n == 0 {
                return Err(GfxError::field("runLength", "mega run length is zero"));
            }
            n
        }
        _ => 0,
    })
}

/// 解 RLE 的一行，原始像素写进 `raw`（至少 `w + OVERRUN_PX` 像素空间）。
///
/// `first` 表示这是位图第一行：背景取黑而非上一行。
fn rle_row<M: DepthMode>(rd: &mut Rd<'_>, raw: &mut [u8], w: usize, first: bool) -> GfxResult<()> {
    let row_delta = w * M::BYTES;
    let mut pos = 0usize;
    let mut fg = M::WHITE;
    let mut insert_fg = false;

    while pos < row_delta {
        let header = rd.u8()?;
        let code = order_code(header);
        let mut run = order_run(code, header, rd)?;

        if code == C_REGULAR_BG_RUN || code == C_MEGA_BG_RUN {
            if first {
                if insert_fg {
                    M::write(raw, pos, fg)?;
                    pos += M::BYTES;
                    run = run.saturating_sub(1);
                }
                for _ in 0..run {
                    M::write(raw, pos, M::BLACK)?;
                    pos += M::BYTES;
                }
            } else {
                if insert_fg {
                    let above = M::at(raw, pos - row_delta);
                    M::write(raw, pos, above ^ fg)?;
                    pos += M::BYTES;
                    run = run.saturating_sub(1);
                }
                for _ in 0..run {
                    let above = M::at(raw, pos - row_delta);
                    M::write(raw, pos, above)?;
                    pos += M::BYTES;
                }
            }
            insert_fg = true;
            continue;
        }
        insert_fg = false;

        match code {
            C_REGULAR_FG_RUN | C_MEGA_FG_RUN | C_LITE_SET_FG_FG_RUN | C_MEGA_SET_FG_RUN => {
                if code == C_LITE_SET_FG_FG_RUN || code == C_MEGA_SET_FG_RUN {
                    fg = M::read(rd)?;
                }
                for _ in 0..run {
                    let v = if first {
                        fg
                    } else {
                        M::at(raw, pos - row_delta) ^ fg
                    };
                    M::write(raw, pos, v)?;
                    pos += M::BYTES;
                }
            }
            C_LITE_DITHERED_RUN | C_MEGA_DITHERED_RUN => {
                let pa = M::read(rd)?;
                let pb = M::read(rd)?;
                for _ in 0..run {
                    M::write(raw, pos, pa)?;
                    pos += M::BYTES;
                    M::write(raw, pos, pb)?;
                    pos += M::BYTES;
                }
            }
            C_REGULAR_COLOR_RUN | C_MEGA_COLOR_RUN => {
                let px = M::read(rd)?;
                for _ in 0..run {
                    M::write(raw, pos, px)?;
                    pos += M::BYTES;
                }
            }
            C_REGULAR_FGBG_IMAGE
            | C_MEGA_FGBG_IMAGE
            | C_LITE_SET_FG_FGBG_IMAGE
            | C_MEGA_SET_FGBG_IMAGE => {
                if code == C_LITE_SET_FG_FGBG_IMAGE || code == C_MEGA_SET_FGBG_IMAGE {
                    fg = M::read(rd)?;
                }
                let mut left = run;
                while left > 0 {
                    let n = left.min(8);
                    let mask = rd.u8()?;
                    for k in 0..n {
                        let v = if mask & (1u8 << k) != 0 {
                            if first {
                                fg
                            } else {
                                M::at(raw, pos - row_delta) ^ fg
                            }
                        } else if first {
                            M::BLACK
                        } else {
                            M::at(raw, pos - row_delta)
                        };
                        M::write(raw, pos, v)?;
                        pos += M::BYTES;
                    }
                    left -= n;
                }
            }
            C_REGULAR_COLOR_IMAGE | C_MEGA_COLOR_IMAGE => {
                let n = run * M::BYTES;
                let s = rd.take(n)?;
                let d = raw.get_mut(pos..pos + n).ok_or(GfxError::trunc(n, 0))?;
                d.copy_from_slice(s);
                pos += n;
            }
            C_SPECIAL_FGBG_1 | C_SPECIAL_FGBG_2 => {
                let mask = if code == C_SPECIAL_FGBG_1 {
                    0x03u8
                } else {
                    0x05u8
                };
                for k in 0..8 {
                    let v = if mask & (1u8 << k) != 0 {
                        if first {
                            fg
                        } else {
                            M::at(raw, pos - row_delta) ^ fg
                        }
                    } else if first {
                        M::BLACK
                    } else {
                        M::at(raw, pos - row_delta)
                    };
                    M::write(raw, pos, v)?;
                    pos += M::BYTES;
                }
            }
            C_SPECIAL_WHITE => {
                M::write(raw, pos, M::WHITE)?;
                pos += M::BYTES;
            }
            C_SPECIAL_BLACK => {
                M::write(raw, pos, M::BLACK)?;
                pos += M::BYTES;
            }
            _ => return Err(GfxError::BadOrderCode { code: header }),
        }
    }
    Ok(())
}

/// 把一行原始像素转成 BGRA。
fn conv_row(depth: BitDepth, raw: &[u8], out: &mut [u8], w: usize, pal: &[u8]) {
    match depth {
        BitDepth::Bpp8 => pixel::pal8_row_to_bgra(raw, out, w, pal),
        BitDepth::Bpp15 => pixel::rgb555_row_to_bgra(raw, out, w),
        BitDepth::Bpp16 => pixel::rgb565_to_bgra(raw, out, w),
        BitDepth::Bpp20 => conv_row_20(raw, out, w),
        BitDepth::Bpp24 => pixel::bgr888_row_to_bgra(raw, out, w),
        BitDepth::Bpp32 => {
            // 32bpp 原始就是 BGRA，只把 alpha 顶成不透明。
            let n = (w * 4).min(out.len()).min(raw.len());
            out[..n].copy_from_slice(&raw[..n]);
            for i in 0..n / 4 {
                out[i * 4 + 3] = 0xFF;
            }
        }
        BitDepth::Bpp1 | BitDepth::Bpp4 => {}
    }
}

/// 调色板就地展开：把 `buf` 里的 `n` 个索引换成 BGRA。仅 4bpp 使用。
fn expand_pal4(buf: &mut [u8], n: usize, pal: &[u8]) {
    // 先备份索引，避免展开时覆盖未读的半字节。
    let mut idx = [0u8; 64];
    let mut got = 0usize;
    for k in 0..n.min(idx.len()) {
        let byte = buf[k / 2];
        idx[k] = if k % 2 == 0 { byte >> 4 } else { byte & 0x0F };
        got += 1;
    }
    for k in 0..got {
        let pi = idx[k] as usize * 4;
        let d = k * 4;
        if d + 4 > buf.len() {
            break;
        }
        if pi + 3 < pal.len() {
            buf[d..d + 4].copy_from_slice(&pal[pi..pi + 4]);
        } else {
            buf[d..d + 4].copy_from_slice(&[0, 0, 0, 0xFF]);
        }
        buf[d + 3] = 0xFF;
    }
}

/// 20bpp：5 字节放 2 个像素，R5 G5 B5 X5 低位在前。
fn conv_row_20(raw: &[u8], out: &mut [u8], w: usize) {
    let mut i = 0usize;
    let mut b = 0usize;
    while i < w {
        let s = match raw.get(b..b + 5) {
            Some(s) => s,
            None => break,
        };
        let v: u64 = (s[0] as u64)
            | ((s[1] as u64) << 8)
            | ((s[2] as u64) << 16)
            | ((s[3] as u64) << 24)
            | ((s[4] as u64) << 32);
        write555(
            out,
            i * 4,
            (v & 0x1F) as u8,
            ((v >> 5) & 0x1F) as u8,
            ((v >> 10) & 0x1F) as u8,
        );
        i += 1;
        if i < w {
            write555(
                out,
                i * 4,
                ((v >> 15) & 0x1F) as u8,
                ((v >> 20) & 0x1F) as u8,
                ((v >> 25) & 0x1F) as u8,
            );
            i += 1;
        }
        b += 5;
    }
}

/// 5 位分量补低位后写 BGRA。
fn write555(out: &mut [u8], d: usize, b: u8, g: u8, r: u8) {
    if d + 4 > out.len() {
        return;
    }
    out[d] = (b << 3) | (b >> 2);
    out[d + 1] = (g << 3) | (g >> 2);
    out[d + 2] = (r << 3) | (r >> 2);
    out[d + 3] = 0xFF;
}

/// 20bpp 的取像素：从 `src` 里按像素序号取，写进 `out` 的 BGRA。
fn unpack_20(src: &[u8], start_px: usize, n: usize, out: &mut [u8]) -> usize {
    let mut got = 0usize;
    for k in 0..n {
        let bit0 = (start_px + k) * 20;
        let byte0 = bit0 / 8;
        let sh = bit0 % 8;
        if byte0 + 4 >= src.len() {
            break;
        }
        let mut t = [0u8; 8];
        t[..4].copy_from_slice(&src[byte0..byte0 + 4]);
        t[4] = src[byte0 + 4];
        let w = u64::from_le_bytes(t) >> sh;
        let v = (w & 0xFFFFF) as u32;
        write555(
            out,
            got * 4,
            (v & 0x1F) as u8,
            ((v >> 5) & 0x1F) as u8,
            ((v >> 10) & 0x1F) as u8,
        );
        got += 1;
    }
    got
}

/// 位图解码任务描述。
#[derive(Debug, Clone, Copy)]
pub struct BitmapJob {
    /// 位图宽。
    pub w: u32,
    /// 位图高。
    pub h: u32,
    /// 色深。
    pub depth: BitDepth,
    /// 是否 interleaved RLE。
    pub rle: bool,
    /// 目标左上角 x。
    pub dst_x: i32,
    /// 目标左上角 y。
    pub dst_y: i32,
    /// 额外裁剪矩形（相对目标帧）。
    pub clip: Option<Rect>,
}

impl BitmapJob {
    /// 建一个贴到 (x,y) 的任务。
    pub const fn new(w: u32, h: u32, depth: BitDepth, rle: bool, x: i32, y: i32) -> Self {
        Self {
            w,
            h,
            depth,
            rle,
            dst_x: x,
            dst_y: y,
            clip: None,
        }
    }

    /// 设置裁剪矩形。
    pub const fn with_clip(mut self, r: Rect) -> Self {
        self.clip = Some(r);
        self
    }
}

/// 解码一张位图并贴进目标帧，返回实际覆盖的矩形。
pub fn decode_bitmap(
    src: &[u8],
    job: BitmapJob,
    sc: &mut BitmapScratch,
    dst: &mut Frame,
) -> GfxResult<Rect> {
    if job.w == 0 || job.h == 0 || job.w > u16::MAX as u32 || job.h > u16::MAX as u32 {
        return Err(GfxError::BadSize {
            w: job.w,
            h: job.h,
            max: u16::MAX as u32,
        });
    }
    if job.rle && !job.depth.is_rle_capable() {
        return Err(GfxError::unsup("rle colorDepth", job.depth.bits() as u32));
    }
    sc.ensure_width(job.w);
    let clipped = clip_rect(job, dst)?;
    if clipped.is_empty() {
        return Ok(clipped);
    }
    let x0 = clipped.x;
    let y0 = clipped.y;
    let cw = clipped.w as usize;
    let ch = clipped.h as usize;
    let bx0 = (x0 - job.dst_x) as usize;
    let by0 = (y0 - job.dst_y) as usize;
    let dst_bpp = dst.fmt.bpp();
    let mut rd = Rd::new(src);

    if job.rle {
        let full = job.w as usize;
        let need = full + OVERRUN_PX;
        // 裁掉的上边：逐行解但丢弃。
        for r in 0..by0 {
            let raw = &mut sc.raw[..need * 4];
            dispatch!(job.depth, M, rle_row::<M>(&mut rd, raw, full, r == 0))?;
        }
        for r in 0..ch {
            let bmp_row = by0 + r;
            let raw = &mut sc.raw[..need * 4];
            dispatch!(job.depth, M, rle_row::<M>(&mut rd, raw, full, bmp_row == 0))?;
            conv_row(job.depth, raw, &mut sc.bgra, full, &sc.pal);
            let out_row = y0 as usize + r;
            let off = out_row * dst.stride + x0 as usize * dst_bpp;
            copy_conv(dst, off, &sc.bgra[bx0 * 4..], cw);
        }
        return Ok(clipped);
    }

    // 未压缩：先跳掉裁掉的行，再按行取需要的列。
    let rb = job.depth.row_bytes(job.w);
    rd.skip(by0 * rb)?;
    let sc_w = sc.bgra.len();
    for r in 0..ch {
        let s = rd.take(rb)?;
        match job.depth {
            BitDepth::Bpp1 => {
                let byte_off = bx0 / 8;
                let n = cw.min(job.w as usize - bx0);
                pixel::pal1_row_to_bgra(&s[byte_off..], &mut sc.bgra, n, &sc.pal);
            }
            BitDepth::Bpp4 => {
                let byte_off = bx0 / 2;
                let n = cw.min(job.w as usize - bx0);
                let src4 = &s[byte_off..];
                if bx0 % 2 == 0 {
                    pixel::pal4_row_to_bgra(src4, &mut sc.bgra, n, &sc.pal);
                } else {
                    // 从半字节中间开始：先解 n+1 个再整体左移一个像素。
                    let m = (n + 1).min(sc_w / 4);
                    pixel::pal4_row_to_bgra(src4, &mut sc.bgra, m, &sc.pal);
                    sc.bgra.copy_within(4..4 * m, 0);
                }
            }
            BitDepth::Bpp20 => {
                let n = unpack_20(s, bx0, cw, &mut sc.bgra);
                if n < cw {
                    sc.bgra[n * 4..].fill(0);
                }
            }
            other => {
                let pb = other.bpp_bytes();
                let start = bx0 * pb;
                let end = (bx0 + cw) * pb;
                let sub = s.get(start..end).ok_or(GfxError::trunc(end, s.len()))?;
                conv_row(other, sub, &mut sc.bgra, cw, &sc.pal);
            }
        }
        let out_row = y0 as usize + r;
        let off = out_row * dst.stride + x0 as usize * dst_bpp;
        copy_conv(dst, off, &sc.bgra, cw);
    }
    Ok(clipped)
}

impl BitDepth {
    /// 原始像素字节数；位打包深度返回 0。
    pub const fn bpp_bytes(self) -> usize {
        match self {
            Self::Bpp8 => 1,
            Self::Bpp15 | Self::Bpp16 => 2,
            Self::Bpp20 => 3,
            Self::Bpp24 => 3,
            Self::Bpp32 => 4,
            Self::Bpp1 | Self::Bpp4 => 0,
        }
    }
}

/// 把 BGRA 源行写进目标帧，按目标格式必要时转换。
fn copy_conv(dst: &mut Frame, off: usize, src_bgra: &[u8], cnt: usize) {
    match dst.fmt {
        PixelFmt::Bgra8888 | PixelFmt::Rgba8888 => {
            let n = cnt * 4;
            if off + n > dst.data.len() || src_bgra.len() < n {
                return;
            }
            dst.data[off..off + n].copy_from_slice(&src_bgra[..n]);
            if dst.fmt == PixelFmt::Rgba8888 {
                pixel::bgra_to_rgba_in_place(&mut dst.data[off..off + n]);
            }
        }
        PixelFmt::Rgb565 => {
            let n = cnt * 2;
            if off + n > dst.data.len() {
                return;
            }
            pixel::bgra_to_rgb565(src_bgra, &mut dst.data[off..off + n], cnt);
        }
        PixelFmt::Bgr888 => {
            for k in 0..cnt {
                let s = k * 4;
                let d = off + k * 3;
                if d + 3 > dst.data.len() || s + 4 > src_bgra.len() {
                    break;
                }
                dst.data[d] = src_bgra[s];
                dst.data[d + 1] = src_bgra[s + 1];
                dst.data[d + 2] = src_bgra[s + 2];
            }
        }
    }
}

/// 求贴合目标帧后的矩形；完全在帧外报越界。
fn clip_rect(job: BitmapJob, dst: &Frame) -> GfxResult<Rect> {
    let want = Rect::new(job.dst_x, job.dst_y, job.w, job.h);
    let bounds = match job.clip {
        Some(c) => c.intersect(&dst.bounds()),
        None => dst.bounds(),
    };
    if !want.overlaps(&bounds) {
        return Err(GfxError::OutOfBounds {
            x: job.dst_x,
            y: job.dst_y,
            w: job.w,
            h: job.h,
            bw: dst.w,
            bh: dst.h,
        });
    }
    Ok(want.intersect(&bounds))
}

/// 便捷入口：RLE 位图贴进帧。
pub fn decode_rle(
    src: &[u8],
    job: BitmapJob,
    sc: &mut BitmapScratch,
    dst: &mut Frame,
) -> GfxResult<Rect> {
    decode_bitmap(src, job, sc, dst)
}

/// 便捷入口：未压缩位图贴进帧。
pub fn decode_raw(
    src: &[u8],
    mut job: BitmapJob,
    sc: &mut BitmapScratch,
    dst: &mut Frame,
) -> GfxResult<Rect> {
    job.rle = false;
    decode_bitmap(src, job, sc, dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 已知向量：0x22 = REGULAR_FG_RUN、run=2，首行两块白色像素。
    #[test]
    fn known_vector_16bpp_regular_fg_run() {
        let mut f = Frame::new(1, 2, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        let r = decode_rle(
            &[0x22],
            BitmapJob::new(1, 2, BitDepth::Bpp16, true, 0, 0),
            &mut sc,
            &mut f,
        )
        .unwrap();
        assert_eq!(r, Rect::new(0, 0, 1, 2));
        assert_eq!(&f.data[0..4], &[0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(&f.data[4..8], &[0xFF, 0xFF, 0xFF, 0xFF]);
    }

    /// 同内容的 RLE 与未压缩 16bpp 必须解出一样的结果。
    #[test]
    fn rle_matches_raw_for_16bpp() {
        let mut ra = Frame::new(4, 1, PixelFmt::Bgra8888).unwrap();
        let mut rb = Frame::new(4, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        let raw = [0x1Fu8, 0x00, 0xE0, 0x07, 0x00, 0xF8, 0xFF, 0xFF];
        decode_raw(
            &raw,
            BitmapJob::new(4, 1, BitDepth::Bpp16, false, 0, 0),
            &mut sc,
            &mut ra,
        )
        .unwrap();
        let mut v = [0u8; 9];
        v[0] = 0x03 | (4 << 5);
        v[1..9].copy_from_slice(&raw);
        decode_rle(
            &v,
            BitmapJob::new(4, 1, BitDepth::Bpp16, true, 0, 0),
            &mut sc,
            &mut rb,
        )
        .unwrap();
        assert_eq!(ra.data, rb.data);
    }

    /// RLE 第二行走 BG 异或路径，与已知手工结果一致。
    #[test]
    fn rle_second_row_xor_path() {
        let mut f = Frame::new(2, 2, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        let mut v = [0u8; 4];
        // 首行：FGBG image run=2、mask=0x01 -> [fg白, 黑]
        v[0] = 0x02 | (2 << 5);
        v[1] = 0x01;
        // 次行：BG run=2 -> 拷贝上一行
        v[2] = 0x02;
        decode_rle(
            &v[..3],
            BitmapJob::new(2, 2, BitDepth::Bpp16, true, 0, 0),
            &mut sc,
            &mut f,
        )
        .unwrap();
        assert_eq!(&f.data[0..4], &[0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(&f.data[4..8], &[0, 0, 0, 0]);
        assert_eq!(&f.data[8..12], &[0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(&f.data[12..16], &[0, 0, 0, 0]);
    }

    /// 24bpp 未压缩转 BGRA。
    #[test]
    fn raw_24bpp_bgr_to_bgra() {
        let mut f = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        decode_raw(
            &[1u8, 2, 3, 4, 5, 6],
            BitmapJob::new(2, 1, BitDepth::Bpp24, false, 0, 0),
            &mut sc,
            &mut f,
        )
        .unwrap();
        assert_eq!(&f.data[0..4], &[1, 2, 3, 0xFF]);
        assert_eq!(&f.data[4..8], &[4, 5, 6, 0xFF]);
    }

    /// 32bpp 未压缩直通，alpha 强制不透明。
    #[test]
    fn raw_32bpp_passthrough() {
        let mut f = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        decode_raw(
            &[9u8, 8, 7, 6, 5, 4, 3, 2],
            BitmapJob::new(2, 1, BitDepth::Bpp32, false, 0, 0),
            &mut sc,
            &mut f,
        )
        .unwrap();
        assert_eq!(&f.data[0..3], &[9, 8, 7]);
        assert_eq!(f.data[3], 0xFF);
        assert_eq!(&f.data[4..7], &[5, 4, 3]);
        assert_eq!(f.data[7], 0xFF);
    }

    /// 4bpp 调色板：索引 1、2 分别取 pal[1]、pal[2]。
    #[test]
    fn raw_4bpp_palette() {
        let mut f = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        let mut pal = [0u8; 16 * 4];
        pal[4] = 0xAA;
        pal[5] = 0x11;
        pal[8] = 0xBB;
        pal[9] = 0x22;
        sc.set_palette(&pal);
        decode_raw(
            &[0x12],
            BitmapJob::new(2, 1, BitDepth::Bpp4, false, 0, 0),
            &mut sc,
            &mut f,
        )
        .unwrap();
        assert_eq!(&f.data[0..4], &[0xAA, 0x11, 0x00, 0xFF]);
        assert_eq!(&f.data[4..8], &[0xBB, 0x22, 0x00, 0xFF]);
    }

    /// 4bpp 从半字节中间偏移裁剪也要对。
    #[test]
    fn raw_4bpp_offset_clip() {
        let mut f = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        sc.set_palette(&[0, 0, 0, 0xFF, 1, 1, 1, 0xFF]);
        // 位图 4 像素：0x01 0x23 -> 索引 0,1,2,3；只贴第 1、2 个像素
        let job =
            BitmapJob::new(4, 1, BitDepth::Bpp4, false, 0, 0).with_clip(Rect::new(1, 0, 2, 1));
        decode_raw(&[0x01, 0x23], job, &mut sc, &mut f).unwrap();
        assert_eq!(&f.data[0..4], &[0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(&f.data[4..8], &[0, 0, 0, 0xFF]);
    }

    /// 1bpp 调色板（用 pal1 直解路径验证位序）。
    #[test]
    fn raw_1bpp_bit_order() {
        let mut out = [0u8; 8];
        pixel::pal1_row_to_bgra(&[0b1000_0001], &mut out, 2, &[0, 0, 0, 255, 1, 2, 3, 255]);
        assert_eq!(&out[0..4], &[1, 2, 3, 0xFF]);
        assert_eq!(&out[4..8], &[0, 0, 0, 0xFF]);
    }

    /// RGB565 目标格式。
    #[test]
    fn rgb565_target_conversion() {
        let mut f = Frame::new(1, 1, PixelFmt::Rgb565).unwrap();
        let mut sc = BitmapScratch::new(8);
        decode_raw(
            &[0x1F, 0x00],
            BitmapJob::new(1, 1, BitDepth::Bpp16, false, 0, 0),
            &mut sc,
            &mut f,
        )
        .unwrap();
        assert_eq!(u16::from_le_bytes([f.data[0], f.data[1]]) & 0x1F, 0x1F);
    }

    /// 越界必须报错，不 panic。
    #[test]
    fn out_of_bounds_reports_error() {
        let mut f = Frame::new(4, 4, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        let e = decode_raw(
            &[0u8; 64],
            BitmapJob::new(4, 4, BitDepth::Bpp24, false, 10, 10),
            &mut sc,
            &mut f,
        );
        assert!(matches!(e, Err(GfxError::OutOfBounds { .. })));
    }

    /// 非法 order code 报错。0xB0 的高三位是 0x05，没有对应指令。
    #[test]
    fn bad_order_code() {
        let mut f = Frame::new(8, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(16);
        let e = decode_rle(
            &[0xB0],
            BitmapJob::new(8, 1, BitDepth::Bpp16, true, 0, 0),
            &mut sc,
            &mut f,
        );
        assert!(matches!(e, Err(GfxError::BadOrderCode { code: 0xB0 })));
    }

    /// 裁剪：只写裁剪区，区外保持原样。
    #[test]
    fn clip_limits_writes() {
        let mut f = Frame::new(4, 2, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        let raw = [0xFFu8; 16];
        let job =
            BitmapJob::new(4, 2, BitDepth::Bpp16, false, 0, 0).with_clip(Rect::new(1, 0, 2, 2));
        decode_raw(&raw, job, &mut sc, &mut f).unwrap();
        assert_eq!(&f.data[0..4], &[0, 0, 0, 0]);
        assert_eq!(&f.data[4..8], &[0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(&f.data[12..16], &[0, 0, 0, 0]);
    }

    /// 20bpp 两个像素。
    #[test]
    fn raw_20bpp_two_pixels() {
        let mut f = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        let v: u64 = (31u64 << 10) | (31u64 << 15);
        let b = v.to_le_bytes();
        decode_raw(
            &b[..5],
            BitmapJob::new(2, 1, BitDepth::Bpp20, false, 0, 0),
            &mut sc,
            &mut f,
        )
        .unwrap();
        assert!(f.data[2] > 240);
        assert!(f.data[4] > 240);
    }

    /// 位深解析拒绝怪值。
    #[test]
    fn depth_rejects_weird_values() {
        assert!(BitDepth::from_u16(2).is_err());
        assert!(BitDepth::from_u16(64).is_err());
        assert_eq!(BitDepth::from_u16(20).unwrap(), BitDepth::Bpp20);
        assert!(!BitDepth::Bpp8.is_rle_capable());
        assert!(BitDepth::Bpp16.is_rle_capable());
    }

    /// scratch 扩容。
    #[test]
    fn scratch_grows() {
        let mut sc = BitmapScratch::new(16);
        assert!(sc.max_width() >= 16);
        sc.ensure_width(1920);
        assert!(sc.max_width() >= 1920);
    }

    /// 截断输入报错。
    #[test]
    fn truncated_raw_errors() {
        let mut f = Frame::new(4, 4, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        let e = decode_raw(
            &[1, 2, 3],
            BitmapJob::new(4, 4, BitDepth::Bpp24, false, 0, 0),
            &mut sc,
            &mut f,
        );
        assert!(matches!(e, Err(GfxError::Truncated { .. })));
    }
}
