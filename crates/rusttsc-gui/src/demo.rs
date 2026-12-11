//! 窗口自检图案：连上之前（或 `--demo`）画的东西。
//!
//! **不是远端画面**。它的唯一作用是证明「窗口开起来了、软渲染在这台机器上真的能出像素」，
//! 顺带把缩放路径也测到。远端像素接入后这个模块只在拨号期间用。

use rusttsc_common::frame::Frame;

use crate::font;
use crate::present::{Canvas, Viewport};

/// 一条彩条的 0x00RRGGBB 颜色。
const BARS: [u32; 8] = [
    0x00ff_ffff,
    0x00ff_ff00,
    0x0000_ffff,
    0x0000_ff00,
    0x00ff_00ff,
    0x00ff_0000,
    0x0000_00ff,
    0x0020_2020,
];

/// 往远端帧缓冲里画一张自检图。
///
/// 直接写 BGRA8888 字节（和帧缓冲的约定一致），不依赖 [`Canvas`]；
/// 走的是同一套缩放/呈现路径，所以能证明渲染链路是通的。
pub fn paint(f: &mut Frame, text: &str) {
    let (w, h) = (f.w, f.h);
    if w == 0 || h == 0 {
        return;
    }
    let bar_h = (h / 8).max(1);
    let grid_step = 32u32;

    for y in 0..h {
        for x in 0..w {
            let px = if y < bar_h {
                // 上八分之一：彩条 + 竖向渐变。
                let i = (x * BARS.len() as u32 / w.max(1)) as usize;
                let base = BARS[i.min(BARS.len() - 1)];
                shade(base, (y as f32 / bar_h as f32 * 0.6 + 0.4) as f32)
            } else if y % grid_step == 0 || x % grid_step == 0 {
                shade(0x00ff_ff00, 0.35)
            } else {
                // 右下：棋盘，用来一眼看出缩放是不是最近邻。
                let c = ((x / 8) + (y / 8)) % 2;
                if c == 0 {
                    0x0010_2440
                } else {
                    0x0020_4880
                }
            };
            put(f, x, y, px);
        }
    }

    // 用自带的点阵字模在帧缓冲里写几行说明，证明字模 + 缩放一起是通的。
    let lines = [
        "RUSTTSC GUI SELF-TEST PATTERN",
        text,
        "this is local output, not a remote frame",
    ];
    let mut y = bar_h + 8;
    for line in lines {
        draw_text_frame(f, line, 8, y, 0x00ff_ffff);
        y += font::GLYPH_H * 2 + 4;
    }
}

/// 乘一个亮度系数（0.0..=1.0），保持 0x00RRGGBB。
fn shade(c: u32, k: f32) -> u32 {
    let k = k.clamp(0.0, 1.0);
    let r = ((c >> 16) & 0xff) as f32 * k;
    let g = ((c >> 8) & 0xff) as f32 * k;
    let b = (c & 0xff) as f32 * k;
    ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

/// 写一个像素（BGRA8888，alpha 清 0）。
fn put(f: &mut Frame, x: u32, y: u32, color: u32) {
    let ofs = y as usize * f.stride + x as usize * 4;
    if ofs + 4 > f.data.len() {
        return;
    }
    f.data[ofs..ofs + 4].copy_from_slice(&(color & 0x00ff_ffff).to_le_bytes());
}

/// 直接在帧缓冲上写文字（自带字模，不走画布）。
fn draw_text_frame(f: &mut Frame, text: &str, x: u32, y: u32, color: u32) {
    let px = color & 0x00ff_ffff;
    let bytes = px.to_le_bytes();
    let mut cx = x;
    for ch in text.chars() {
        let bits = font::glyph(ch);
        for (row, b) in bits.iter().enumerate() {
            for col in 0..font::GLYPH_W {
                if b & (1 << (font::GLYPH_W as usize - 1 - col as usize)) == 0 {
                    continue;
                }
                let (px_x, px_y) = (cx + col, y + row as u32);
                if px_x >= f.w || px_y >= f.h {
                    continue;
                }
                let ofs = px_y as usize * f.stride + px_x as usize * 4;
                if ofs + 4 <= f.data.len() {
                    f.data[ofs..ofs + 4].copy_from_slice(&bytes);
                }
            }
        }
        cx += font::GLYPH_W + font::GLYPH_GAP;
    }
}

/// 连上之前窗口里显示的一行提示。
pub fn boot_text(seed: u64) -> String {
    format!("local test pattern, frame {seed}")
}

/// 把自检图案画进画布（自检路径，不经过远端帧）。
pub fn paint_canvas(c: &mut Canvas, vp: &Viewport, text: &str) {
    let (w, h) = c.size();
    if w == 0 || h == 0 {
        return;
    }
    let content = vp.content();
    if content.is_empty() {
        return;
    }
    for y in content.y..content.bottom() {
        for x in content.x..content.right() {
            let k = ((x - content.x) as f32 / content.w.max(1) as f32) * 0.7 + 0.3;
            let c0 = shade(BARS[((x / 32) % BARS.len() as u32) as usize], k);
            if let Some(row) = row_of(c, y) {
                if (x as usize) < row.len() {
                    row[x as usize] = c0;
                }
            }
        }
    }
    let tx = content.x + 8;
    let ty = content.y + 8;
    font::draw_text(c, text, tx, ty, 0x00ff_ffff, content.w.saturating_sub(16));
}

/// 借第 `y` 行的可变切片。
fn row_of(c: &mut Canvas, y: u32) -> Option<&mut [u32]> {
    let (w, h) = c.size();
    if y >= h {
        return None;
    }
    let stride = c.stride();
    let raw = c.raw_mut();
    raw.get_mut(y as usize * stride..y as usize * stride + w as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusttsc_common::pixel::PixelFmt;

    fn frame(w: u32, h: u32) -> Frame {
        Frame::new(w, h, PixelFmt::Bgra8888).unwrap()
    }

    #[test]
    fn pattern_fills_the_whole_frame_without_touching_alpha() {
        let mut f = frame(64, 48);
        paint(&mut f, "64x48");
        // 每个像素都被写过：alpha 字节必须是 0。
        for p in f.data.chunks_exact(4) {
            assert_eq!(p[3], 0);
        }
        // 彩条区不该是纯黑。
        assert!(f.data[0..3].iter().any(|b| *b != 0));
    }

    #[test]
    fn pattern_is_deterministic() {
        let mut a = frame(32, 32);
        let mut b = frame(32, 32);
        paint(&mut a, "x");
        paint(&mut b, "x");
        assert_eq!(a.data, b.data);
    }

    #[test]
    fn zero_size_frame_is_a_noop() {
        // Frame::new 拒绝 0 尺寸，这里手工造一个空帧。
        let mut f = frame(4, 4);
        f.w = 0;
        f.h = 0;
        paint(&mut f, "x");
        assert!(f.data.iter().all(|b| *b == 0));
    }

    #[test]
    fn text_reaches_the_frame() {
        let mut f = frame(256, 96);
        paint(&mut f, "hello");
        // 文字是白色的，应该有纯白像素。
        let white = f
            .data
            .chunks_exact(4)
            .filter(|p| p[0] == 0xff && p[1] == 0xff && p[2] == 0xff)
            .count();
        assert!(white > 0, "no white text pixels");
    }

    #[test]
    fn canvas_pattern_stays_inside_the_content() {
        let mut c = Canvas::new();
        c.ensure(120, 60);
        let vp = Viewport::compute(120, 60, 240, 120);
        paint_canvas(&mut c, &vp, "t");
        let content = vp.content();
        for y in 0..60u32 {
            for x in 0..120u32 {
                let inside = content.has(x, y);
                let p = c.raw_mut()[y as usize * 120 + x as usize];
                if !inside {
                    assert_eq!(p, 0, "pixel outside content at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn boot_text_is_stable() {
        assert!(boot_text(7).contains('7'));
    }

    #[test]
    fn shade_keeps_channels_in_range() {
        let s = shade(0x00ff_ffff, 0.5);
        assert_eq!(s, 0x007f_7f7f);
        assert_eq!(shade(0x0011_2233, 1.5), 0x0011_2233, "clamped");
    }
}
