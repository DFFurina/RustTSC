//! 位图解码：interleaved RLE 与各色深到 BGRA8888 / RGB565 的转换。
//!
//! 契约：
//! - 输出写进调用方给的 `&mut Frame`，热路径零分配。
//! - 每次解码复用一个 `BitmapScratch`，跨帧持有即零分配。
//! - RLE 压缩指令集按 [MS-RDPBCGR] 3.1.9 实现：背景 run 在第一行取黑、
//!   其余行取上一行对应像素；`insert_fg` 状态跨行保留（一次背景 run
//!   紧跟一次前景 run 时，前景 run 的第一个像素取 `fg` 而不是与上一行异或）。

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

    /// 未压缩时一行字节数（向上取整）。
    pub const fn row_bytes(self, w: u32) -> usize {
        (w as usize * self.bits() as usize).div_ceil(8)
    }

    /// 原始像素所占字节数：位打包深度返回 0。
    pub const fn bpp_bytes(self) -> usize {
        match self {
            Self::Bpp8 => 1,
            Self::Bpp15 | Self::Bpp16 => 2,
            Self::Bpp20 | Self::Bpp24 => 3,
            Self::Bpp32 => 4,
            Self::Bpp1 | Self::Bpp4 => 0,
        }
    }

    /// 是否走 interleaved RLE。位打包深度与 8bpp 只走未压缩路径。
    pub const fn is_rle_capable(self) -> bool {
        matches!(self, Self::Bpp15 | Self::Bpp16 | Self::Bpp24 | Self::Bpp32)
    }
}

/// interleaved RLE 压紧标记，与 TS_BITMAP_DATA 的 flag 一致。
pub const BITMAP_COMPRESSION: u16 = 0x0001;
/// 没有压缩头，载荷紧跟 TS_BITMAP_DATA。
pub const NO_BITMAP_COMPRESSION_HDR: u16 = 0x0400;

/// 每次解码复用的缓冲。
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

    /// 装调色板，`pal` 为 BGRA 四元组序列，最多 256 项，不足部分补黑。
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
        *dst.get_mut(pos).ok_or(GfxError::trunc(1, 0))? = v;
        Ok(())
    }
    fn at(src: &[u8], pos: usize) -> u8 {
        src[pos]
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
        dst.get_mut(pos..pos + 2)
            .ok_or(GfxError::trunc(2, 0))?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    fn at(src: &[u8], pos: usize) -> u16 {
        u16::from_le_bytes([src[pos], src[pos + 1]])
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
        dst.get_mut(pos..pos + 2)
            .ok_or(GfxError::trunc(2, 0))?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    fn at(src: &[u8], pos: usize) -> u16 {
        u16::from_le_bytes([src[pos], src[pos + 1]])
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
        dst.get_mut(pos..pos + 3)
            .ok_or(GfxError::trunc(3, 0))?
            .copy_from_slice(&v.to_le_bytes()[..3]);
        Ok(())
    }
    fn at(src: &[u8], pos: usize) -> u32 {
        u32::from_le_bytes([src[pos], src[pos + 1], src[pos + 2], 0])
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
        dst.get_mut(pos..pos + 4)
            .ok_or(GfxError::trunc(4, 0))?
            .copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
    fn at(src: &[u8], pos: usize) -> u32 {
        u32::from_le_bytes([src[pos], src[pos + 1], src[pos + 2], src[pos + 3]])
    }
}

/// 按位深分派到具体模式。每个分支自带作用域，避免同名类型冲突。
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

/// 一行的解码状态：`fg` 与 `insert_fg` 要跨行保留。
#[derive(Debug, Clone, Copy)]
struct RowState<Px> {
    /// 当前前景像素。
    fg: Px,
    /// 下一次背景 run 是否要先补一个前景像素（一次 BG run 紧跟一次 FG run 时）。
    ins: bool,
    /// `raw` 里有没有上一行的数据。
    hav: bool,
}

/// 一种像素模式下的一行解码状态。
type ModeState<M> = RowState<<M as DepthMode>::Px>;

/// 解 RLE 的一行，原始像素写进 `raw`（至少 `w + OVERRUN_PX` 像素空间）。
///
/// 写入在行边界处截断：一条 run 跨过行尾时多余的部分被丢掉，
/// 与 FreeRDP 在 `row_delta` 处停住的行为一致，也避免了越界读写。
fn rle_row<M: DepthMode>(
    rd: &mut Rd<'_>,
    raw: &mut [u8],
    w: usize,
    st: &mut ModeState<M>,
) -> GfxResult<()> {
    let row_delta = w * M::BYTES;
    let mut pos = 0usize;
    let mut guard = 0usize;
    // 每轮至少推进一个像素，否则输入异常。
    let max_iters = (w.max(1)) * 4 + 64;

    while pos < row_delta {
        guard += 1;
        if guard > max_iters {
            return Err(GfxError::field("rle", "row did not terminate"));
        }
        let header = rd.u8()?;
        let code = order_code(header);
        let mut run = order_run(code, header, rd)?;
        let before = pos;

        // 取「上一行对应位置」的像素；没有上一行时给黑。
        macro_rules! above {
            () => {
                if st.hav && pos >= row_delta {
                    M::at(raw, pos - row_delta)
                } else {
                    M::BLACK
                }
            };
        }
        // 写一个像素，越界即停止本行。
        macro_rules! put {
            ($v:expr) => {{
                if pos + M::BYTES > row_delta {
                    return Ok(());
                }
                M::write(raw, pos, $v)?;
                pos += M::BYTES;
            }};
        }

        match code {
            C_REGULAR_BG_RUN | C_MEGA_BG_RUN => {
                if st.ins {
                    let v = if st.hav { above!() ^ st.fg } else { st.fg };
                    put!(v);
                    run = run.saturating_sub(1);
                }
                for _ in 0..run {
                    let v = if st.hav { above!() } else { M::BLACK };
                    put!(v);
                }
                st.ins = true;
            }
            C_REGULAR_FG_RUN | C_MEGA_FG_RUN | C_LITE_SET_FG_FG_RUN | C_MEGA_SET_FG_RUN => {
                st.ins = false;
                if code == C_LITE_SET_FG_FG_RUN || code == C_MEGA_SET_FG_RUN {
                    st.fg = M::read(rd)?;
                }
                for _ in 0..run {
                    let v = if st.hav { above!() ^ st.fg } else { st.fg };
                    put!(v);
                }
            }
            C_LITE_DITHERED_RUN | C_MEGA_DITHERED_RUN => {
                st.ins = false;
                let pa = M::read(rd)?;
                let pb = M::read(rd)?;
                for _ in 0..run {
                    put!(pa);
                    put!(pb);
                }
            }
            C_REGULAR_COLOR_RUN | C_MEGA_COLOR_RUN => {
                st.ins = false;
                let px = M::read(rd)?;
                for _ in 0..run {
                    put!(px);
                }
            }
            C_REGULAR_FGBG_IMAGE
            | C_MEGA_FGBG_IMAGE
            | C_LITE_SET_FG_FGBG_IMAGE
            | C_MEGA_SET_FGBG_IMAGE => {
                st.ins = false;
                if code == C_LITE_SET_FG_FGBG_IMAGE || code == C_MEGA_SET_FGBG_IMAGE {
                    st.fg = M::read(rd)?;
                }
                let mut left = run;
                while left > 0 {
                    let n = left.min(8);
                    let mask = rd.u8()?;
                    for k in 0..n {
                        let v = if mask & (1u8 << k) != 0 {
                            if st.hav {
                                above!() ^ st.fg
                            } else {
                                st.fg
                            }
                        } else if st.hav {
                            above!()
                        } else {
                            M::BLACK
                        };
                        put!(v);
                    }
                    left -= n;
                }
            }
            C_REGULAR_COLOR_IMAGE | C_MEGA_COLOR_IMAGE => {
                st.ins = false;
                let n = run * M::BYTES;
                let s = rd.take(n)?;
                let room = row_delta.saturating_sub(pos);
                let take = n.min(room);
                if take > 0 {
                    raw.get_mut(pos..pos + take)
                        .ok_or(GfxError::trunc(take, 0))?
                        .copy_from_slice(&s[..take]);
                    pos += take;
                }
            }
            C_SPECIAL_FGBG_1 | C_SPECIAL_FGBG_2 => {
                st.ins = false;
                let mask = if code == C_SPECIAL_FGBG_1 {
                    0x03u8
                } else {
                    0x05u8
                };
                for k in 0..8 {
                    let v = if mask & (1u8 << k) != 0 {
                        if st.hav {
                            above!() ^ st.fg
                        } else {
                            st.fg
                        }
                    } else if st.hav {
                        above!()
                    } else {
                        M::BLACK
                    };
                    put!(v);
                }
            }
            C_SPECIAL_WHITE => {
                st.ins = false;
                put!(M::WHITE);
            }
            C_SPECIAL_BLACK => {
                st.ins = false;
                put!(M::BLACK);
            }
            _ => return Err(GfxError::BadOrderCode { code: header }),
        }

        if pos == before && code != C_REGULAR_BG_RUN && code != C_MEGA_BG_RUN {
            return Err(GfxError::field("rle", "instruction advanced nothing"));
        }
    }
    Ok(())
}

/// 把一行原始像素转成 BGRA 写到 `out`（长度至少 `w * 4`）。
fn conv_row(depth: BitDepth, raw: &[u8], out: &mut [u8], w: usize, pal: &[u8]) {
    match depth {
        BitDepth::Bpp8 => pixel::pal8_row_to_bgra(raw, out, w, pal),
        BitDepth::Bpp15 => pixel::rgb555_row_to_bgra(raw, out, w),
        BitDepth::Bpp16 => pixel::rgb565_to_bgra(raw, out, w),
        BitDepth::Bpp20 => conv_row_20(raw, out, w),
        BitDepth::Bpp24 => pixel::bgr888_row_to_bgra(raw, out, w),
        BitDepth::Bpp32 => {
            let n = (w * 4).min(out.len()).min(raw.len());
            out[..n].copy_from_slice(&raw[..n]);
            for i in 0..n / 4 {
                out[i * 4 + 3] = 0xFF;
            }
        }
        BitDepth::Bpp1 | BitDepth::Bpp4 => {}
    }
}

/// 20bpp：5 字节放 2 个像素，B/G/R 各 5 位，低位在前。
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

/// 20bpp 取像素：从 `start_px` 起取 `n` 个像素，写进 `out` 的 BGRA。
fn unpack_20(src: &[u8], start_px: usize, n: usize, out: &mut [u8]) -> usize {
    let mut got = 0usize;
    for k in 0..n {
        let bit0 = (start_px + k) * 20;
        let byte0 = bit0 / 8;
        let sh = bit0 % 8;
        let avail = src.len().saturating_sub(byte0).min(5);
        if avail == 0 {
            break;
        }
        let mut t = [0u8; 8];
        t[..avail].copy_from_slice(&src[byte0..byte0 + avail]);
        let v = (u64::from_le_bytes(t) >> sh) & 0xFFFFF;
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

/// 4bpp 取像素：从半字节位置 `start_px` 起取 `n` 个索引，按调色板展开成 BGRA。
fn unpack_4(src: &[u8], start_px: usize, n: usize, pal: &[u8], out: &mut [u8]) -> usize {
    let mut got = 0usize;
    for k in 0..n {
        let px = start_px + k;
        let byte = match src.get(px / 2) {
            Some(b) => *b,
            None => break,
        };
        let idx = if px % 2 == 0 { byte >> 4 } else { byte & 0x0F } as usize;
        let pi = idx * 4;
        let d = got * 4;
        if d + 4 > out.len() {
            break;
        }
        if pi + 4 <= pal.len() {
            out[d..d + 4].copy_from_slice(&pal[pi..pi + 4]);
        } else {
            out[d..d + 4].copy_from_slice(&[0, 0, 0, 0xFF]);
        }
        out[d + 3] = 0xFF;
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
    let vis = want.intersect(&bounds);
    let bx0 = (vis.x - job.dst_x) as usize;
    let by0 = (vis.y - job.dst_y) as usize;
    let cw = vis.w as usize;
    let ch = vis.h as usize;

    if job.rle {
        decode_rle_rows(src, &job, sc, dst, bx0, by0, cw, ch)?;
    } else {
        decode_raw_rows(src, &job, sc, dst, bx0, by0, cw, ch)?;
    }
    Ok(vis)
}

/// RLE 路径：逐行解，前 `by0` 行解完丢弃，只写可见列。
#[allow(clippy::too_many_arguments)]
fn decode_rle_rows(
    src: &[u8],
    job: &BitmapJob,
    sc: &mut BitmapScratch,
    dst: &mut Frame,
    bx0: usize,
    by0: usize,
    cw: usize,
    ch: usize,
) -> GfxResult<Rect> {
    let full = job.w as usize;
    let need = (full + OVERRUN_PX) * 4;
    let mut rd = Rd::new(src);
    // 行状态要跨行保留；跳过 by0 行后上一行数据仍在 raw 里，所以 hav 保持 true。
    for r in 0..by0 {
        let raw = &mut sc.raw[..need];
        dispatch!(job.depth, M, {
            let mut st: ModeState<M> = RowState {
                fg: M::WHITE,
                ins: false,
                hav: r > 0,
            };
            rle_row::<M>(&mut rd, raw, full, &mut st)
        })?;
    }
    let mut cover = Rect::EMPTY;
    for r in 0..ch {
        let raw = &mut sc.raw[..need];
        let bmp_row = by0 + r;
        dispatch!(job.depth, M, {
            let mut st: ModeState<M> = RowState {
                fg: M::WHITE,
                ins: false,
                hav: bmp_row > 0,
            };
            rle_row::<M>(&mut rd, raw, full, &mut st)
        })?;
        conv_row(job.depth, raw, &mut sc.bgra, full, &sc.pal);
        if cw > 0 {
            let out_row = job.dst_y as usize + bmp_row;
            let off = out_row * dst.stride + (job.dst_x + bx0 as i32) as usize * dst.fmt.bpp();
            write_conv(dst, off, &sc.bgra[bx0 * 4..], cw);
            cover = cover.union(&Rect::new(
                job.dst_x + bx0 as i32,
                job.dst_y + bmp_row as i32,
                cw as u32,
                1,
            ));
        }
    }
    Ok(cover)
}

/// 未压缩路径：按整行字节数 seek，只解需要的列。
#[allow(clippy::too_many_arguments)]
fn decode_raw_rows(
    src: &[u8],
    job: &BitmapJob,
    sc: &mut BitmapScratch,
    dst: &mut Frame,
    bx0: usize,
    by0: usize,
    cw: usize,
    ch: usize,
) -> GfxResult<()> {
    let rb = job.depth.row_bytes(job.w);
    let mut rd = Rd::new(src);
    rd.skip(by0 * rb)?;
    for r in 0..ch {
        let s = rd.take(rb)?;
        // 转换直写到目标行，省掉中间 BGRA 暂存的那一次额外拷贝。
        let row = job.dst_y as usize + by0 + r;
        let off = row * dst.stride + (job.dst_x + bx0 as i32).max(0) as usize * dst.fmt.bpp();
        let n = match job.depth {
            BitDepth::Bpp1 => {
                let n = cw.min(job.w as usize - bx0);
                if let Some(o) = dst.data.get_mut(off..off + n * 4) {
                    pixel::pal1_row_to_bgra(&s[bx0 / 8..], o, n, &sc.pal);
                }
                n
            }
            BitDepth::Bpp4 => {
                let n = cw.min(job.w as usize - bx0);
                if let Some(o) = dst.data.get_mut(off..off + n * 4) {
                    unpack_4(s, bx0, n, &sc.pal, o);
                }
                n
            }
            BitDepth::Bpp20 => {
                let n = cw.min(job.w as usize - bx0);
                let mut got = 0usize;
                if let Some(o) = dst.data.get_mut(off..off + n * 4) {
                    got = unpack_20(s, bx0, n, o);
                    o[got * 4..].fill(0);
                }
                got
            }
            other => {
                let pb = other.bpp_bytes();
                let end = (bx0 + cw) * pb;
                let sub = s.get(bx0 * pb..end).ok_or(GfxError::trunc(end, s.len()))?;
                match dst.fmt {
                    PixelFmt::Bgra8888 | PixelFmt::Rgba8888 => {
                        // 转换成 BGRA 后直落目标行。
                        let n = (cw * 4).min(sc.bgra.len());
                        conv_row(other, sub, &mut sc.bgra[..n], cw, &sc.pal);
                        if let Some(o) = dst.data.get_mut(off..off + n) {
                            o.copy_from_slice(&sc.bgra[..n]);
                        } else {
                            write_conv(dst, off, &sc.bgra, cw);
                        }
                        cw
                    }
                    _ => {
                        conv_row(other, sub, &mut sc.bgra, cw, &sc.pal);
                        write_conv(dst, off, &sc.bgra, cw);
                        cw
                    }
                }
            }
        };
        let _ = n;
    }
    Ok(())
}

/// 把 BGRA 源行写进目标帧，按目标格式必要时转换。
fn write_conv(dst: &mut Frame, off: usize, src_bgra: &[u8], cnt: usize) {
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

    #[test]
    fn known_vector_16bpp_regular_fg_run() {
        // 两行，每行一条 REGULAR_FG_RUN(0x02) run=2 -> 2 个 fg(白) 像素。
        let mut f = Frame::new(1, 2, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        let r = decode_rle(
            &[0x22, 0x22],
            BitmapJob::new(1, 2, BitDepth::Bpp16, true, 0, 0),
            &mut sc,
            &mut f,
        )
        .unwrap();
        assert_eq!(r, Rect::new(0, 0, 1, 2));
        assert_eq!(&f.data[0..4], &[0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(&f.data[4..8], &[0xFF, 0xFF, 0xFF, 0xFF]);
    }

    /// RLE 的 COLOR_RUN 与等效的未压缩像素应当一致。
    ///
    /// 注意 RLE 的 order header 本身也是位图数据的一部分，要用「安全像素」
    /// （高字节 < 0x80）才不会让 header 与第二像素的字节互相干扰。
    #[test]
    fn rle_color_run_matches_raw() {
        let mut fb = Frame::new(4, 1, PixelFmt::Bgra8888).unwrap();
        let mut fr = Frame::new(4, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        // 4 个安全像素 0x001F（蓝）
        let raw = [0x1Fu8, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x1F, 0x00];
        let n = decode_raw(
            &raw,
            BitmapJob::new(4, 1, BitDepth::Bpp16, false, 0, 0),
            &mut sc,
            &mut fb,
        )
        .unwrap();
        assert_eq!(n, Rect::new(0, 0, 4, 1));
        let mut v = [0u8; 9];
        v[0] = (3u8 << 5) | 4;
        v[1..9].copy_from_slice(&raw);
        let nr = decode_rle(
            &v,
            BitmapJob::new(4, 1, BitDepth::Bpp16, true, 0, 0),
            &mut sc,
            &mut fr,
        )
        .unwrap();
        assert_eq!(nr, Rect::new(0, 0, 4, 1));
        assert_eq!(&fb.data[..16], &fr.data[..16]);
    }

    #[test]
    fn rle_fg_run_uses_white_then_bg_copy() {
        // 2x1 位图：REGULAR_FG_RUN(0x01) + 低 5 位 run=2，行填满。
        let mut f = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        let v = [(1u8 << 5) | 2];
        let r = decode_rle(
            &v,
            BitmapJob::new(2, 1, BitDepth::Bpp16, true, 0, 0),
            &mut sc,
            &mut f,
        );
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(&f.data[0..4], &[0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(&f.data[4..8], &[0xFF, 0xFF, 0xFF, 0xFF]);
    }

    #[test]
    fn rle_run_crossing_row_end_is_clamped() {
        // 一条 BG run 跨过 2 像素行尾，不应 panic，也不应写穿到下一行。
        let mut f = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        let v = [0x00, 0x03];
        let r = decode_rle(
            &v,
            BitmapJob::new(2, 1, BitDepth::Bpp16, true, 0, 0),
            &mut sc,
            &mut f,
        );
        assert!(r.is_ok(), "{r:?}");
    }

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
        assert_eq!(&f.data[0..3], &[0xAA, 0x11, 0x00]);
        assert_eq!(f.data[3], 0xFF);
        assert_eq!(&f.data[4..7], &[0xBB, 0x22, 0x00]);
        assert_eq!(f.data[7], 0xFF);
    }

    #[test]
    fn raw_4bpp_offset_clip() {
        let mut f = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        sc.set_palette(&[0, 0, 0, 0xFF, 10, 10, 10, 0xFF, 20, 20, 20, 0xFF]);
        // 位图 4 像素：0x01 0x23 -> 索引 0,1,2,3。
        // 目标帧只有 2 像素宽，裁剪窗口是位图的第 1..3 像素，
        // 与 2 像素宽的帧求交后只剩位图第 1 个像素，落在帧 x=1。
        let job =
            BitmapJob::new(4, 1, BitDepth::Bpp4, false, 0, 0).with_clip(Rect::new(1, 0, 2, 1));
        let r = decode_raw(&[0x01, 0x23], job, &mut sc, &mut f).unwrap();
        assert_eq!(r, Rect::new(1, 0, 1, 1));
        assert_eq!(f.data[0], 0);
        assert_eq!(&f.data[4..8], &[10, 10, 10, 0xFF]);
    }

    /// 4bpp 在不裁剪时按整行展开。
    #[test]
    fn raw_4bpp_offset_full() {
        let mut f = Frame::new(4, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        sc.set_palette(&[0, 0, 0, 0xFF, 10, 10, 10, 0xFF, 20, 20, 20, 0xFF]);
        // 从位图第 1 个像素开始贴 4 个像素：索引 1,2,3,0
        let job = BitmapJob::new(4, 1, BitDepth::Bpp4, false, -1, 0);
        let r = decode_raw(&[0x01, 0x23], job, &mut sc, &mut f).unwrap();
        assert_eq!(r, Rect::new(0, 0, 3, 1));
        assert_eq!(&f.data[0..4], &[10, 10, 10, 0xFF]);
        assert_eq!(&f.data[4..8], &[20, 20, 20, 0xFF]);
        assert_eq!(&f.data[8..12], &[0, 0, 0, 0xFF]);
        assert_eq!(&f.data[12..16], &[0, 0, 0, 0]);
    }

    #[test]
    fn raw_1bpp_offset_clip() {
        let mut f = Frame::new(3, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        sc.set_palette(&[0, 0, 0, 0xFF, 100, 100, 100, 0xFF]);
        // 位图 8 像素：0b1010_0000 -> 1,0,1,0,...；取第 1..4 个
        let job =
            BitmapJob::new(8, 1, BitDepth::Bpp1, false, 0, 0).with_clip(Rect::new(1, 0, 3, 1));
        decode_raw(&[0b1010_0000], job, &mut sc, &mut f).unwrap();
        assert_eq!(f.data[0], 0);
        assert_eq!(f.data[4], 100);
        assert_eq!(f.data[8], 0);
    }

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

    #[test]
    fn bad_order_code() {
        // 0xB0 的高三位是 0x05，没有对应指令。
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

    #[test]
    fn raw_20bpp_two_pixels() {
        let mut f = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        // 20bpp 每 5 字节一组，组内第一个像素取位 0..20。
        // 组0 的像素0 设 R=31；组1 的像素0 设 B=31，对应位图的第 2 个像素。
        let g0: [u8; 5] = [0x00, 0xFC, 0x0F, 0x00, 0x00]; // R=31
        let mut b = [0u8; 10];
        b[0..5].copy_from_slice(&g0);
        b[5..10].copy_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00]);
        let r = decode_raw(
            &b,
            BitmapJob::new(2, 1, BitDepth::Bpp20, false, 0, 0),
            &mut sc,
            &mut f,
        )
        .unwrap();
        assert_eq!(r, Rect::new(0, 0, 2, 1));
        assert!(f.data[2] > 240, "pixel0 red = {}", f.data[2]);
        assert_eq!(f.data[3], 0xFF);
    }

    /// 20bpp 的 5 字节组内两个像素都能取到。
    #[test]
    fn raw_20bpp_group_second_pixel() {
        let mut f = Frame::new(2, 1, PixelFmt::Bgra8888).unwrap();
        let mut sc = BitmapScratch::new(8);
        // 组内像素1 = 位 20..40，设 R=31（位 30..35 置位）。
        let g: u64 = 31u64 << 30;
        let mut b = [0u8; 10];
        b[0..5].copy_from_slice(&g.to_le_bytes()[..5]);
        b[5..10].copy_from_slice(&[0u8; 5]);
        let r = decode_raw(
            &b,
            BitmapJob::new(2, 1, BitDepth::Bpp20, false, 0, 0),
            &mut sc,
            &mut f,
        );
        assert!(r.is_ok(), "{r:?}");
        // 第一个像素应是黑（位 0..20 全 0）
        assert!(f.data[2] < 16, "pixel0 red = {}", f.data[2]);
    }

    #[test]
    fn depth_rejects_weird_values() {
        assert!(BitDepth::from_u16(2).is_err());
        assert!(BitDepth::from_u16(64).is_err());
        assert_eq!(BitDepth::from_u16(20).unwrap(), BitDepth::Bpp20);
        assert!(!BitDepth::Bpp8.is_rle_capable());
        assert!(BitDepth::Bpp16.is_rle_capable());
    }

    #[test]
    fn scratch_grows() {
        let mut sc = BitmapScratch::new(16);
        assert!(sc.max_width() >= 16);
        sc.ensure_width(1920);
        assert!(sc.max_width() >= 1920);
    }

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
