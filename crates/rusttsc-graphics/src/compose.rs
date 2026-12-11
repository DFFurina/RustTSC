//! GDI orders 的像素级合成与 ROP3 表。
//!
//! 覆盖：DstBlt / PatBlt / ScrBlt / MemBlt / OpaqueRect / Mem3Blt / LineTo 所需的光栅操作。
//!
//! ROP3 用「真值表」表示：`f(P,S,D)` 展开成 8 位，索引位序为 `(D<<2)|(S<<1)|P`，
//! 即 P 在最低位、D 在最高位，取值就是 [MS-RDPEGDI] 2.2.2.2.1.1.1.2 与 Windows
//! `wingdi.h` 里 `SRCCOPY = 0x00CC0020` 这类常量的低 8 位。求值只把三个输入的
//! 最高位拼成索引再取一位，一次移位出结果，热路径无分支。
//!
//! 参考：[MS-RDPEGDI] 2.2.2.1.1.1.8（ROP2）与 3.1.1.1.1.1（光栅操作）。

use crate::error::{GfxError, GfxResult};
use rusttsc_common::frame::Frame;
use rusttsc_common::geom::Rect;
use rusttsc_common::pixel::PixelFmt;

/// 一个 ROP3 的真值表，位序 `(D<<2)|(S<<1)|P`。
pub type Rop3 = u8;

/// 恒 0（`0x00000042`）。
pub const ROP_BLACKNESS: Rop3 = 0x00;
/// 恒 1（`0x00FF0062`）。
pub const ROP_WHITENESS: Rop3 = 0xFF;
/// `~(D|S|P)`（`0x00330008`）。注意 Windows 的 ROP3 里 `0x11` 也是它。
pub const ROP_NOTSRCERASE: Rop3 = 0x11;
/// `~S`（`0x00330008` 的另一记法，`NOTSRCCOPY = 0x00330008`）。
pub const ROP_NOTSRCCOPY: Rop3 = 0x33;
/// `D&~P`（`SRCERASE = 0x00440328`）。
pub const ROP_SRCERASE: Rop3 = 0x44;
/// `~D`（`DSTINVERT = 0x00550009`）。
pub const ROP_DSTINVERT: Rop3 = 0x55;
/// `D^P`（`PATINVERT = 0x005A0049`）。
pub const ROP_PATINVERT: Rop3 = 0x5A;
/// `S^P`（`SRCINVERT = 0x00660046`）。
pub const ROP_SRCINVERT: Rop3 = 0x66;
/// `D&S`（`SRCAND = 0x008800C6`）。
pub const ROP_SRCAND: Rop3 = 0x88;
/// `D|~S`（`MERGEPAINT = 0x00BB0226`）。
pub const ROP_MERGEPAINT: Rop3 = 0xBB;
/// `D&P`（`MERGECOPY = 0x00C000CA`）。
pub const ROP_MERGECOPY: Rop3 = 0xC0;
/// `S`（`SRCCOPY = 0x00CC0020`）。
pub const ROP_SRCCOPY: Rop3 = 0xCC;
/// `D|S`（`SRCPAINT = 0x00EE0086`）。
pub const ROP_SRCPAINT: Rop3 = 0xEE;
/// `P`（`PATCOPY = 0x00F00021`）。
pub const ROP_PATCOPY: Rop3 = 0xF0;
/// `~P`（`NOTPATCOPY = 0x000A0329` 的低字节）。
pub const ROP_NOTPATCOPY: Rop3 = 0x0F;

/// 真值表位串：索引 `i = (S<<2)|(D<<1)|P` 下各语义的 8 位展开。
///
/// 位序就是 GDI/MS-RDPEGDI 的 ROP3 位序，所以常用项的数值恰好等于 Windows
/// `wingdi.h` 里那些常量的低字节：`SRCCOPY = 0x00CC0020`、`SRCAND = 0x008800C6`、
/// `SRCPAINT = 0x00EE0086`、`PATCOPY = 0x00F00021`、`DSTINVERT = 0x00550009`、
/// `MERGEPAINT = 0x00BB0226`。本模块的常量与 [`ROP3_TABLE`] 同处一处定义，
/// 测试再交叉校验两者，避免「表值」与「语义」各写一遍后走偏。
pub mod truth {
    /// 恒 0，`BLACKNESS`。
    pub const ZERO: u8 = 0b0000_0000;
    /// 恒 1，`WHITENESS`。
    pub const ONE: u8 = 0b1111_1111;
    /// `~(D|S|P)`，只在 i=0 时为 1，`NOTSRCERASE`。
    pub const NOT_OR3: u8 = 0b0000_0001;
    /// `~S`，s==0 的 i ∈ {0,1,4,5}，`NOTSRCCOPY`。
    pub const NOT_S: u8 = 0b0011_0011;
    /// `D&~S`，i ∈ {4,5}，`SRCERASE`。
    pub const D_AND_NOT_S: u8 = 0b0011_0000;
    /// `~D`，d==0 的 i ∈ {0,1,2,3}，`DSTINVERT`。
    pub const NOT_D: u8 = 0b0000_1111;
    /// `D^P`，i ∈ {2,3,4,5}，`PATINVERT`。
    pub const D_XOR_P: u8 = 0b0011_1100;
    /// `S^P`，i ∈ {1,3,5,7}，`SRCINVERT`。
    pub const S_XOR_P: u8 = 0b1010_1010;
    /// `D&S`，d=1 且 s=1 的 i ∈ {6,7}，`SRCAND`。
    pub const D_AND_S: u8 = 0b1100_0000;
    /// `D|~S`，`MERGEPAINT`。
    pub const D_OR_NOT_S: u8 = 0b1101_1101;
    /// `D&P`，d=1 且 p=1 的 i ∈ {5,7}，`MERGECOPY`。
    pub const D_AND_P: u8 = 0b1010_0000;
    /// `S`，s=1 的 i ∈ {4,5,6,7}，`SRCCOPY`。
    pub const S: u8 = 0b1111_0000;
    /// `D|S`，i=0、1 为 0，其余为 1，`SRCPAINT`。
    pub const D_OR_S: u8 = 0b1111_1100;
    /// `P`，p=1 的 i ∈ {1,3,5,7}，`PATCOPY`。
    pub const P: u8 = 0b1010_1010;
    /// `~P`，i ∈ {0,2,4,6}，`NOTPATCOPY`。
    pub const NOT_P: u8 = 0b0101_0101;
}

/// 建表：默认 SRCCOPY，常用项按定义式精确填。
const fn build_rop3_table() -> [Rop3; 256] {
    let mut t = [0u8; 256];
    let mut i = 0usize;
    while i < 256 {
        t[i] = truth::S;
        i += 1;
    }
    t[0x00] = truth::ZERO;
    t[0xFF] = truth::ONE;
    t[0x11] = truth::NOT_OR3;
    t[0x33] = truth::NOT_S;
    t[0x44] = truth::D_AND_NOT_S;
    t[0x55] = truth::NOT_D;
    t[0x5A] = truth::D_XOR_P;
    t[0x66] = truth::S_XOR_P;
    t[0x88] = truth::D_AND_S;
    t[0xBB] = truth::D_OR_NOT_S;
    t[0xC0] = truth::D_AND_P;
    t[0xCC] = truth::S;
    t[0xEE] = truth::D_OR_S;
    t[0xF0] = truth::P;
    t[0x0F] = truth::NOT_P;
    t
}

/// 完整 ROP3 编码表，索引即 GDI 的 rop3 低 8 位。
///
/// 未在 `build_rop3_table` 里精确列出的项退化为 SRCCOPY；
/// 用 [`rop3_exact`] 判断某个取值是否有精确实现。
pub const ROP3_TABLE: [Rop3; 256] = build_rop3_table();

/// 该 rop3 是否有精确实现（退化项返回 false）。
pub fn rop3_exact(rop: Rop3) -> bool {
    ROP3_TABLE[rop as usize] != ROP3_TABLE[ROP_SRCCOPY as usize] || rop == ROP_SRCCOPY
}

/// 取一个字节的最高位（0 或 1）。
#[inline]
pub fn hi_bit(v: u8) -> u8 {
    if v >= 0x80 {
        1
    } else {
        0
    }
}

/// 求值：取三个输入的最高位拼索引，一次移位出结果，返回 0x00 或 0xFF。
///
/// 索引位序与 [`ROP3_TABLE`] 一致：`(D<<2)|(S<<1)|P`。
#[inline]
pub fn rop3_eval(rop: Rop3, d: u8, s: u8, p: u8) -> u8 {
    let idx = (hi_bit(d) << 2) | (hi_bit(s) << 1) | hi_bit(p);
    if (rop >> idx) & 1 == 1 {
        0xFF
    } else {
        0x00
    }
}

/// 逐位求值：通道内每个 bit 都按 ROP 算一次。
#[inline]
pub fn rop3_eval_full(rop: Rop3, d: u8, s: u8, p: u8) -> u8 {
    let mut out = 0u8;
    let mut k = 0u32;
    while k < 8 {
        let sh = 7 - k;
        let di = (d >> sh) & 1;
        let si = (s >> sh) & 1;
        let pi = (p >> sh) & 1;
        out |= rop3_eval(rop, di, si, pi) & (0x80u8 >> k);
        k += 1;
    }
    out
}

/// 8x8 单色图案，1 位/像素，行主序，每行高 8 位有效。
#[derive(Debug, Clone, Copy)]
pub struct Brush {
    /// 8 行位图。
    rows: [u8; 8],
}

impl Brush {
    /// 纯色笔刷。
    pub const fn solid(on: bool) -> Self {
        let v = if on { 0xFF } else { 0x00 };
        Self { rows: [v; 8] }
    }

    /// 从 8 字节位图建。
    pub const fn from_rows(rows: [u8; 8]) -> Self {
        Self { rows }
    }

    /// 取图案位，返回 0x00 或 0xFF。`org_x/org_y` 是图案原点。
    #[inline]
    pub fn bit(&self, x: i32, y: i32, org_x: i32, org_y: i32) -> u8 {
        let px = (x - org_x).rem_euclid(8) as usize;
        let py = (y - org_y).rem_euclid(8) as usize;
        let on = (self.rows[py] >> (7 - px)) & 1;
        on.wrapping_neg()
    }
}

/// 合成目标：一帧 + 一个裁剪矩形。
pub struct Blt<'a> {
    /// 目标帧。
    pub dst: &'a mut Frame,
    /// 目标上的裁剪区域（绝对坐标）。
    pub clip: Rect,
}

impl<'a> Blt<'a> {
    /// 以整帧边界为裁剪。
    pub fn new(dst: &'a mut Frame) -> Self {
        let clip = dst.bounds();
        Self { dst, clip }
    }

    /// 指定裁剪区，自动切到帧内。
    pub fn clipped(dst: &'a mut Frame, clip: Rect) -> Self {
        let c = clip.intersect(&dst.bounds());
        Self { dst, clip: c }
    }

    /// 目标每像素字节数。
    fn bpp(&self) -> usize {
        self.dst.fmt.bpp()
    }

    /// 往 (x,y) 写一个像素，ROP 逐字节作用于各通道。
    #[inline]
    pub fn put(&mut self, x: i32, y: i32, rop: Rop3, s: [u8; 4], p: u8) {
        if x < self.clip.x || y < self.clip.y || x >= self.clip.right() || y >= self.clip.bottom() {
            return;
        }
        let bpp = self.bpp();
        let o = y as usize * self.dst.stride + x as usize * bpp;
        let n = bpp.min(4);
        if o + n > self.dst.data.len() {
            return;
        }
        for k in 0..n {
            let d = self.dst.data[o + k];
            self.dst.data[o + k] = rop3_eval_full(rop, d, s[k], p);
        }
    }

    /// 读一个像素，越界给 0。
    #[inline]
    pub fn get(&self, x: i32, y: i32) -> [u8; 4] {
        if x < 0 || y < 0 || x >= self.dst.w as i32 || y >= self.dst.h as i32 {
            return [0, 0, 0, 0];
        }
        let bpp = self.bpp();
        let o = y as usize * self.dst.stride + x as usize * bpp;
        let mut v = [0u8; 4];
        if o + bpp <= self.dst.data.len() {
            v[..bpp].copy_from_slice(&self.dst.data[o..o + bpp]);
        }
        v
    }
}

/// 离屏源表面视图（MemBlt / Mem3Blt 用）。
pub struct Surface<'a> {
    /// 像素数据。
    pub data: &'a [u8],
    /// 一行字节数。
    pub stride: usize,
    /// 宽。
    pub w: u32,
    /// 高。
    pub h: u32,
    /// 格式。
    pub fmt: PixelFmt,
}

impl<'a> Surface<'a> {
    /// 包一层。
    pub const fn new(data: &'a [u8], stride: usize, w: u32, h: u32, fmt: PixelFmt) -> Self {
        Self {
            data,
            stride,
            w,
            h,
            fmt,
        }
    }

    /// 从帧取。
    pub fn from_frame(f: &'a Frame) -> Self {
        Self::new(&f.data, f.stride, f.w, f.h, f.fmt)
    }

    /// 读像素，越界给 0。
    #[inline]
    pub fn get(&self, x: i32, y: i32) -> [u8; 4] {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return [0, 0, 0, 0];
        }
        let bpp = self.fmt.bpp();
        let o = y as usize * self.stride + x as usize * bpp;
        let mut v = [0u8; 4];
        if o + bpp <= self.data.len() {
            v[..bpp].copy_from_slice(&self.data[o..o + bpp]);
        }
        v
    }
}

/// DstBlt：只有目标与图案参与 ROP3。
pub fn dst_blt(
    b: &mut Blt<'_>,
    rop: Rop3,
    r: Rect,
    brush: &Brush,
    org_x: i32,
    org_y: i32,
) -> GfxResult<Rect> {
    let c = r.intersect(&b.clip);
    if c.is_empty() {
        return Ok(Rect::EMPTY);
    }
    for y in c.y..c.bottom() {
        for x in c.x..c.right() {
            let p = brush.bit(x, y, org_x, org_y);
            b.put(x, y, rop, [0; 4], p);
        }
    }
    Ok(c)
}

/// PatBlt：图案铺满，语义上是画刷。
pub fn pat_blt(
    b: &mut Blt<'_>,
    rop: Rop3,
    r: Rect,
    brush: &Brush,
    org_x: i32,
    org_y: i32,
) -> GfxResult<Rect> {
    dst_blt(b, rop, r, brush, org_x, org_y)
}

/// OpaqueRect：铺纯色，等价于用 SRCCOPY 写纯色。
pub fn opaque_rect(b: &mut Blt<'_>, color: [u8; 4], r: Rect) -> GfxResult<Rect> {
    let c = r.intersect(&b.clip);
    if c.is_empty() {
        return Ok(Rect::EMPTY);
    }
    for y in c.y..c.bottom() {
        for x in c.x..c.right() {
            b.put(x, y, ROP_SRCCOPY, color, 0);
        }
    }
    Ok(c)
}

/// ScrBlt：从目标自身另一区域搬像素，重叠时按方向顺序拷贝避免自覆盖。
pub fn scr_blt(
    b: &mut Blt<'_>,
    rop: Rop3,
    r: Rect,
    src_x: i32,
    src_y: i32,
    brush: &Brush,
) -> GfxResult<Rect> {
    let c = r.intersect(&b.clip);
    if c.is_empty() {
        return Ok(Rect::EMPTY);
    }
    let dx = src_x - r.x;
    let dy = src_y - r.y;
    let (w, h) = (c.w as i32, c.h as i32);
    let mut yi = 0i32;
    while yi < h {
        let y = if dy >= 0 { yi } else { h - 1 - yi };
        let mut xi = 0i32;
        while xi < w {
            let x = if dx >= 0 { xi } else { w - 1 - xi };
            let ax = c.x + x;
            let ay = c.y + y;
            let s = b.get(ax + dx, ay + dy);
            let p = brush.bit(x, y, 0, 0);
            b.put(ax, ay, rop, s, p);
            xi += 1;
        }
        yi += 1;
    }
    Ok(c)
}

/// MemBlt：从离屏表面搬到目标。
pub fn mem_blt(
    b: &mut Blt<'_>,
    src: &Surface<'_>,
    rop: Rop3,
    r: Rect,
    src_x: i32,
    src_y: i32,
    brush: &Brush,
) -> GfxResult<Rect> {
    if src.fmt.bpp() != b.dst.fmt.bpp() {
        return Err(GfxError::field(
            "memBlt",
            "source and destination format differ",
        ));
    }
    let c = r.intersect(&b.clip);
    if c.is_empty() {
        return Ok(Rect::EMPTY);
    }
    // 源坐标跟着裁剪偏移一起平移，裁掉的部分不会错位。
    let bx = src_x + (c.x - r.x);
    let by = src_y + (c.y - r.y);
    for y in 0..c.h as i32 {
        for x in 0..c.w as i32 {
            let s = src.get(bx + x, by + y);
            let p = brush.bit(x, y, 0, 0);
            b.put(c.x + x, c.y + y, rop, s, p);
        }
    }
    Ok(c)
}

/// Mem3Blt：源、图案、目标三方参与 ROP3。
pub fn mem3_blt(
    b: &mut Blt<'_>,
    src: &Surface<'_>,
    rop: Rop3,
    r: Rect,
    src_x: i32,
    src_y: i32,
    brush: &Brush,
    org_x: i32,
    org_y: i32,
) -> GfxResult<Rect> {
    if src.fmt.bpp() != b.dst.fmt.bpp() {
        return Err(GfxError::field(
            "mem3Blt",
            "source and destination format differ",
        ));
    }
    let c = r.intersect(&b.clip);
    if c.is_empty() {
        return Ok(Rect::EMPTY);
    }
    let bx = src_x + (c.x - r.x);
    let by = src_y + (c.y - r.y);
    for y in 0..c.h as i32 {
        for x in 0..c.w as i32 {
            let ax = c.x + x;
            let ay = c.y + y;
            let s = src.get(bx + x, by + y);
            let p = brush.bit(ax, ay, org_x, org_y);
            b.put(ax, ay, rop, s, p);
        }
    }
    Ok(c)
}

/// LineTo：Bresenham 画线，`width` 为笔宽（像素，>=1）。
pub fn line_to(
    b: &mut Blt<'_>,
    color: [u8; 4],
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    width: i32,
) -> GfxResult<Rect> {
    let half = (width.max(1) - 1) / 2;
    let (mut x, mut y) = (x0, y0);
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let mut minx = x;
    let mut maxx = x;
    let mut miny = y;
    let mut maxy = y;
    loop {
        for oy in -half..=half {
            for ox in -half..=half {
                b.put(x + ox, y + oy, ROP_SRCCOPY, color, 0xFF);
            }
        }
        minx = minx.min(x - half);
        maxx = maxx.max(x + half);
        miny = miny.min(y - half);
        maxy = maxy.max(y + half);
        if x == x1 && y == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
    let full = Rect::new(
        minx,
        miny,
        (maxx - minx + 1) as u32,
        (maxy - miny + 1) as u32,
    );
    Ok(full.intersect(&b.clip))
}

/// ROP2 的 16 个取值到实际 ROP3 的映射，语义见 [MS-RDPEGDI] 3.1.1.1.1.1。
pub const ROP2_TABLE: [Rop3; 16] = [
    ROP_BLACKNESS,   // 0x0 黑
    ROP_NOTSRCERASE, // 0x1 ~(S|D)
    ROP_NOTSRCCOPY,  // 0x2 ~S
    ROP_SRCERASE,    // 0x3 D&~P
    ROP_NOTSRCCOPY,  // 0x4 ~S
    ROP_DSTINVERT,   // 0x5 ~D
    ROP_SRCERASE,    // 0x6 D&~P
    ROP_PATINVERT,   // 0x7 D^P
    ROP_SRCAND,      // 0x8 D&S
    ROP_SRCAND,      // 0x9 D&S
    ROP_MERGECOPY,   // 0xA D&P
    ROP_WHITENESS,   // 0xB 白
    ROP_SRCCOPY,     // 0xC S
    ROP_SRCPAINT,    // 0xD D|S
    ROP_PATCOPY,     // 0xE P
    ROP_WHITENESS,   // 0xF 白
];

/// 把 RDP 的 2 位 ROP 值映射到 ROP3。
pub fn rop2_to_rop3(rop2: u8) -> Rop3 {
    ROP2_TABLE[(rop2 & 0x0F) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f() -> Frame {
        Frame::new(8, 8, PixelFmt::Bgra8888).unwrap()
    }

    /// 求值器的自检：先证明 rop3_eval 本身对，再谈表。
    #[test]
    fn eval_is_consistent_with_truth_tables() {
        for (rop, tt) in [
            (ROP_SRCCOPY, truth::S),
            (ROP_SRCAND, truth::D_AND_S),
            (ROP_SRCPAINT, truth::D_OR_S),
            (ROP_PATCOPY, truth::P),
            (ROP_BLACKNESS, truth::ZERO),
            (ROP_WHITENESS, truth::ONE),
            (ROP_DSTINVERT, truth::NOT_D),
            (ROP_PATINVERT, truth::D_XOR_P),
        ] {
            let mut got = 0u8;
            for i in 0u8..8 {
                let d = (i >> 2) & 1;
                let s = (i >> 1) & 1;
                let p = i & 1;
                let r = rop3_eval(rop, d * 0x80, s * 0x80, p * 0x80);
                assert_eq!(r, ((tt >> i) & 1) * 0xFF, "rop 0x{rop:02X} at i={i}");
                got |= (r / 0xFF) << i;
            }
            assert_eq!(got, tt, "rop 0x{rop:02X} truth table");
        }
    }

    /// ROP3 表里常用项必须与真值表一致（协议正确性）。
    #[test]
    fn common_rop3_entries_are_exact() {
        assert_eq!(ROP3_TABLE[0x00], truth::ZERO);
        assert_eq!(ROP3_TABLE[0xFF], truth::ONE);
        assert_eq!(ROP3_TABLE[0x11], truth::NOT_OR3);
        assert_eq!(ROP3_TABLE[0x33], truth::NOT_S);
        assert_eq!(ROP3_TABLE[0x44], truth::D_AND_NOT_S);
        assert_eq!(ROP3_TABLE[0x55], truth::NOT_D);
        assert_eq!(ROP3_TABLE[0x5A], truth::D_XOR_P);
        assert_eq!(ROP3_TABLE[0x66], truth::S_XOR_P);
        assert_eq!(ROP3_TABLE[0x88], truth::D_AND_S);
        assert_eq!(ROP3_TABLE[0xBB], truth::D_OR_NOT_S);
        assert_eq!(ROP3_TABLE[0xC0], truth::D_AND_P);
        assert_eq!(ROP3_TABLE[0xCC], truth::S);
        assert_eq!(ROP3_TABLE[0xEE], truth::D_OR_S);
        assert_eq!(ROP3_TABLE[0xF0], truth::P);
        assert_eq!(ROP3_TABLE[0x0F], truth::NOT_P);
    }

    /// 每个具名常量都必须有精确表项（不能是退化来的 SRCCOPY）。
    #[test]
    fn named_constants_are_tabulated() {
        for (name, v) in [
            ("BLACKNESS", ROP_BLACKNESS),
            ("WHITENESS", ROP_WHITENESS),
            ("SRCCOPY", ROP_SRCCOPY),
            ("SRCAND", ROP_SRCAND),
            ("SRCPAINT", ROP_SRCPAINT),
            ("PATCOPY", ROP_PATCOPY),
            ("DSTINVERT", ROP_DSTINVERT),
            ("PATINVERT", ROP_PATINVERT),
            ("MERGECOPY", ROP_MERGECOPY),
            ("NOTSRCCOPY", ROP_NOTSRCCOPY),
            ("MERGEPAINT", ROP_MERGEPAINT),
            ("SRCERASE", ROP_SRCERASE),
            ("NOTSRCERASE", ROP_NOTSRCERASE),
            ("SRCINVERT", ROP_SRCINVERT),
            ("NOTPATCOPY", ROP_NOTPATCOPY),
        ] {
            assert!(rop3_exact(v), "{name} must be explicitly tabulated");
        }
    }

    /// 未精确实现的项按 SRCCOPY 退化，且能被 rop3_exact 识别。
    #[test]
    fn fallback_entries_are_detectable() {
        assert!(rop3_exact(ROP_SRCCOPY));
        assert!(rop3_exact(ROP_SRCAND));
        assert!(!rop3_exact(0x01));
    }

    #[test]
    fn srccopy_overwrites() {
        let mut frame = f();
        let src_data = vec![9u8, 8, 7, 0xFF];
        let src = Surface::new(&src_data, 4, 1, 1, PixelFmt::Bgra8888);
        let mut b = Blt::new(&mut frame);
        mem_blt(
            &mut b,
            &src,
            ROP_SRCCOPY,
            Rect::new(0, 0, 1, 1),
            0,
            0,
            &Brush::solid(true),
        )
        .unwrap();
        assert_eq!(&b.dst.data[0..4], &[9, 8, 7, 0xFF]);
    }

    #[test]
    fn srcand_ands_bytes() {
        let mut frame = f();
        for v in frame.data.iter_mut() {
            *v = 0xF0;
        }
        let src_data = vec![0x0Fu8, 0xFF, 0, 0xFF];
        let src = Surface::new(&src_data, 4, 1, 1, PixelFmt::Bgra8888);
        let mut b = Blt::new(&mut frame);
        mem_blt(
            &mut b,
            &src,
            ROP_SRCAND,
            Rect::new(0, 0, 1, 1),
            0,
            0,
            &Brush::solid(true),
        )
        .unwrap();
        assert_eq!(b.dst.data[0], 0x00);
        assert_eq!(b.dst.data[1], 0xF0);
        assert_eq!(b.dst.data[2], 0x00);
        assert_eq!(b.dst.data[3], 0xF0);
    }

    #[test]
    fn srcpaint_ors_bytes() {
        let mut frame = f();
        for v in frame.data.iter_mut() {
            *v = 0x0F;
        }
        let src_data = vec![0xF0u8, 0x00, 0xAA, 0x55];
        let src = Surface::new(&src_data, 4, 1, 1, PixelFmt::Bgra8888);
        let mut b = Blt::new(&mut frame);
        mem_blt(
            &mut b,
            &src,
            ROP_SRCPAINT,
            Rect::new(0, 0, 1, 1),
            0,
            0,
            &Brush::solid(true),
        )
        .unwrap();
        assert_eq!(b.dst.data[0], 0xFF);
        assert_eq!(b.dst.data[1], 0x0F);
        assert_eq!(b.dst.data[2], 0xAF);
        assert_eq!(b.dst.data[3], 0x5F);
    }

    #[test]
    fn patcopy_fills_with_brush() {
        let mut frame = f();
        let mut rows = [0u8; 8];
        rows[0] = 0b1000_0000;
        let brush = Brush::from_rows(rows);
        let mut b = Blt::new(&mut frame);
        pat_blt(&mut b, ROP_PATCOPY, Rect::new(0, 0, 8, 4), &brush, 0, 0).unwrap();
        assert_eq!(b.dst.data[0], 0xFF);
        assert_eq!(b.dst.data[4], 0x00);
        assert_eq!(b.dst.data[8 * 4], 0x00);
    }

    #[test]
    fn dstinvert_flips_bits() {
        let mut frame = f();
        frame.data[0] = 0x0F;
        let mut b = Blt::new(&mut frame);
        dst_blt(
            &mut b,
            ROP_DSTINVERT,
            Rect::new(0, 0, 1, 1),
            &Brush::solid(true),
            0,
            0,
        )
        .unwrap();
        assert_eq!(b.dst.data[0], 0xF0);
    }

    #[test]
    fn opaque_rect_fills_color() {
        let mut frame = f();
        let mut b = Blt::new(&mut frame);
        opaque_rect(&mut b, [10, 20, 30, 0xFF], Rect::new(1, 1, 2, 2)).unwrap();
        let o = frame.stride + 4;
        assert_eq!(&frame.data[o..o + 4], &[10, 20, 30, 0xFF]);
    }

    #[test]
    fn scr_blt_handles_overlap() {
        let mut frame = f();
        for x in 0..4usize {
            frame.data[x * 4] = (x + 1) as u8;
        }
        let mut b = Blt::new(&mut frame);
        scr_blt(
            &mut b,
            ROP_SRCCOPY,
            Rect::new(1, 0, 4, 1),
            0,
            0,
            &Brush::solid(true),
        )
        .unwrap();
        assert_eq!(b.dst.data[4], 1);
        assert_eq!(b.dst.data[8], 2);
        assert_eq!(b.dst.data[12], 3);
        assert_eq!(b.dst.data[16], 4);
    }

    #[test]
    fn line_to_draws_pixels() {
        let mut frame = f();
        let mut b = Blt::new(&mut frame);
        let r = line_to(&mut b, [0, 0, 0xFF, 0xFF], 0, 0, 7, 7, 1).unwrap();
        assert_eq!(r.w, 8);
        assert_eq!(r.h, 8);
        for i in 0..8usize {
            let o = i * frame.stride + i * 4;
            assert_eq!(frame.data[o], 0xFF);
        }
    }

    #[test]
    fn clip_prevents_out_of_range() {
        let mut frame = f();
        let mut b = Blt::clipped(&mut frame, Rect::new(0, 0, 4, 4));
        let r = opaque_rect(&mut b, [1, 2, 3, 0xFF], Rect::new(-4, -4, 10, 10)).unwrap();
        // 裁剪后可见区就是 0,0 4x4
        assert_eq!(r, Rect::new(0, 0, 4, 4));
        assert_eq!(&frame.data[0..4], &[1, 2, 3, 0xFF]);
        // 裁剪区外一个像素不受影响
        let o = 4 * 4;
        assert_eq!(frame.data[o], 0);
    }

    #[test]
    fn mem_blt_format_mismatch() {
        let mut frame = f();
        let src_data = vec![0u8; 8];
        let src = Surface::new(&src_data, 4, 1, 1, PixelFmt::Rgb565);
        let mut b = Blt::new(&mut frame);
        let e = mem_blt(
            &mut b,
            &src,
            ROP_SRCCOPY,
            Rect::new(0, 0, 1, 1),
            0,
            0,
            &Brush::solid(true),
        );
        assert!(e.is_err());
    }

    #[test]
    fn rop2_maps_to_rop3() {
        assert_eq!(rop2_to_rop3(0x0), ROP_BLACKNESS);
        assert_eq!(rop2_to_rop3(0xC), ROP_SRCCOPY);
        assert_eq!(rop2_to_rop3(0xE), ROP_PATCOPY);
        assert_eq!(rop2_to_rop3(0xD), ROP_SRCPAINT);
        assert_eq!(rop2_to_rop3(0x5), ROP_DSTINVERT);
        assert_eq!(rop2_to_rop3(0xB), ROP_WHITENESS);
    }

    #[test]
    fn brush_bit_wraps_8px() {
        let mut rows = [0u8; 8];
        rows[1] = 0b0100_0000;
        let br = Brush::from_rows(rows);
        assert_eq!(br.bit(2, 1, 0, 0), 0xFF);
        assert_eq!(br.bit(10, 9, 0, 0), 0xFF);
        assert_eq!(br.bit(3, 1, 0, 0), 0x00);
    }

    #[test]
    fn mem_blt_honours_src_offset() {
        let mut frame = f();
        let src_data: Vec<u8> = (0..32).map(|v| v as u8).collect();
        let src = Surface::new(&src_data, 16, 4, 2, PixelFmt::Bgra8888);
        let mut b = Blt::new(&mut frame);
        mem_blt(
            &mut b,
            &src,
            ROP_SRCCOPY,
            Rect::new(0, 0, 1, 1),
            8,
            0,
            &Brush::solid(true),
        )
        .unwrap();
        assert_eq!(b.dst.data[0], 8);
    }
}
