//! 远端像素接入：把 `rusttsc_net` 的解码画面写进 GUI 的帧缓冲。
//!
//! [`RemoteTap`] 实现的是 `rusttsc_net::session::FrameTap`（网络层那条接缝的签名），
//! 在读循环热路径上被调用：只加锁按行拷贝脏矩形，不分配、不写盘。
//! 写进去的是 [`SharedFrame`] 里的 [`crate::frame::FrameBuf`]，窗口线程用
//! [`SharedFrame::take`] 借出来画，两边不会同时碰同一份像素。
//!
//! 本地图案模式（`--host` 为空）不走这里，走 [`crate::frame::NullTap`]。

use std::sync::Arc;

use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_session::image::DecodedImage;
use rusttsc_net::session::FrameTap as NetFrameTap;

use crate::frame::{inclusive_to_rect, RemoteLayer, SharedFrame, TapSink};
use crate::pixfmt::SrcLayout;

/// 给「解码器的像素格式」用的转换口。
///
/// `DecodedImage::pixel_format()` 返回的 `ironrdp_graphics` 的 `PixelFormat`，
/// `ironrdp-session` 没有再导出它，所以本 crate 直接依赖 `ironrdp-graphics`（同版本）。
trait LayoutOf {
    /// 这个格式在内存里怎么排。
    fn layout(self) -> SrcLayout;
}

impl LayoutOf for PixelFormat {
    fn layout(self) -> SrcLayout {
        match self {
            PixelFormat::BgrA32 | PixelFormat::BgrX32 => SrcLayout::Bgra,
            PixelFormat::RgbA32 | PixelFormat::RgbX32 => SrcLayout::Rgba,
            PixelFormat::ARgb32
            | PixelFormat::XRgb32
            | PixelFormat::ABgr32
            | PixelFormat::XBgr32 => SrcLayout::Marshalled,
        }
    }
}

/// 把远端脏矩形写进共享帧缓冲的帧钩子。
pub struct RemoteTap {
    /// 目标帧缓冲与计数。
    pub layer: RemoteLayer,
}

impl RemoteTap {
    /// 用一份共享帧缓冲建钩子。
    pub fn new(layer: RemoteLayer) -> Self {
        Self { layer }
    }

    /// 按当前尺寸建一份新的共享层（窗口线程与网络线程各持一个 `Arc`）。
    pub fn spawn(w: u32, h: u32) -> Option<Self> {
        let frame = Arc::new(SharedFrame::with_size(w, h)?);
        Some(Self {
            layer: RemoteLayer {
                frame,
                sink: Arc::new(TapSink::new()),
            },
        })
    }
}

impl NetFrameTap for RemoteTap {
    fn on_frame(&mut self, image: &DecodedImage, rect: &InclusiveRectangle) {
        let sink = Arc::clone(&self.layer.sink);
        let frame = Arc::clone(&self.layer.frame);
        let r = inclusive_to_rect(rect);
        let (w, h) = (u32::from(image.width()), u32::from(image.height()));
        // 锁只包住拷贝：呈现线程借走缓冲的瞬间会把子矩形拷到它自己那边的帧上。
        let ok = match frame.take() {
            Some(mut buf) => {
                // 协商尺寸变了（例如服务端改了桌面）：重建后再整屏重画。
                if buf.size() != (w, h) && !buf.resize(w, h) {
                    sink.note_frame(false);
                    return;
                }
                let copied = buf.blit_clamped(
                    image.data(),
                    image.stride(),
                    image.pixel_format().layout(),
                    r,
                );
                if copied {
                    // 脏区跟着像素一起记，呈现层只重画这块。
                    buf.mark(r);
                }
                frame.put(buf);
                copied
            }
            None => false,
        };
        sink.note_frame(ok);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Rect;

    fn rect(l: u16, t: u16, r: u16, b: u16) -> InclusiveRectangle {
        InclusiveRectangle {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    fn tap(w: u16, h: u16) -> RemoteTap {
        RemoteTap::spawn(w as u32, h as u32).expect("shared frame")
    }

    fn px(buf: &crate::frame::FrameBuf, x: u32, y: u32) -> [u8; 4] {
        let o = y as usize * buf.image().stride + x as usize * 4;
        let d = &buf.image().data;
        [d[o], d[o + 1], d[o + 2], d[o + 3]]
    }

    #[test]
    fn a_graphics_rect_lands_in_the_frame_with_its_damage() {
        let mut t = tap(8, 4);
        // 源图 8x4（内容由解码器写，这里只考拷贝边界与脏区）。
        let img = DecodedImage::new(PixelFormat::BgrA32, 8, 4);
        // 画布准备好后先清掉启动时的整屏脏区，只看这次更新记了什么。
        {
            let mut b = t.layer.frame.take().expect("buffer");
            b.clear_damage();
            t.layer.frame.put(b);
        }
        t.on_frame(&img, &rect(1, 1, 2, 2));

        let b = t.layer.frame.take().expect("buffer");
        // 矩形内写的是源像素（全零），alpha 一律清成 0。
        assert_eq!(px(&b, 1, 1), [0, 0, 0, 0]);
        assert_eq!(px(&b, 2, 2), [0, 0, 0, 0]);
        // 脏区就是那个矩形。
        assert_eq!(b.damage().count(), 1);
        assert_eq!(b.damage().rects()[0], Rect::new(1, 1, 2, 2));
        t.layer.frame.put(b);

        assert_eq!(t.layer.sink.frames(), 1);
        assert_eq!(t.layer.sink.rects(), 1);
        assert_eq!(t.layer.sink.skipped(), 0);
        assert!(t.layer.sink.seen());
    }

    #[test]
    fn a_rect_beyond_the_canvas_is_clamped_not_panicking() {
        let mut t = tap(4, 4);
        let img = DecodedImage::new(PixelFormat::BgrA32, 4, 4);
        // 新建的帧缓冲自带整屏脏区（第一帧必须全画），先清掉只看这次更新记了什么。
        {
            let mut b = t.layer.frame.take().expect("buffer");
            b.clear_damage();
            t.layer.frame.put(b);
        }
        // 右下角越界的矩形：夹紧后仍有 2x2 可写。
        t.on_frame(&img, &rect(2, 2, 10, 10));
        let b = t.layer.frame.take().expect("buffer");
        assert_eq!(b.damage().count(), 1);
        assert_eq!(b.damage().rects()[0], Rect::new(2, 2, 2, 2));
        t.layer.frame.put(b);
        assert_eq!(t.layer.sink.rects(), 1);
    }

    #[test]
    fn a_fully_outside_rect_writes_nothing_but_is_counted() {
        let mut t = tap(4, 4);
        let img = DecodedImage::new(PixelFormat::BgrA32, 4, 4);
        t.on_frame(&img, &rect(9, 9, 10, 10));
        assert_eq!(t.layer.sink.frames(), 1);
        assert_eq!(t.layer.sink.rects(), 0, "nothing was blitted");
        assert_eq!(t.layer.sink.skipped(), 1);
    }

    #[test]
    fn a_locked_frame_skips_the_update_without_panicking() {
        let mut t = tap(4, 4);
        let img = DecodedImage::new(PixelFormat::BgrA32, 4, 4);
        // 窗口线程正借走缓冲：这一帧只能跳过，不能让网络线程崩掉。
        let held = t.layer.frame.take().expect("buffer");
        t.on_frame(&img, &rect(0, 0, 1, 1));
        assert_eq!(t.layer.sink.skipped(), 1);
        t.layer.frame.put(held);
        t.on_frame(&img, &rect(0, 0, 1, 1));
        assert_eq!(t.layer.sink.rects(), 1, "the next update still lands");
    }

    #[test]
    fn a_canvas_size_change_resizes_the_frame_and_marks_it_full() {
        let mut t = tap(4, 4);
        let img = DecodedImage::new(PixelFormat::BgrA32, 6, 2);
        t.on_frame(&img, &rect(0, 0, 5, 1));
        let b = t.layer.frame.take().expect("buffer");
        assert_eq!(b.size(), (6, 2));
        assert!(b.damage().is_full(), "a resize needs a full repaint");
        t.layer.frame.put(b);
    }

    #[test]
    fn spawn_uses_the_requested_size() {
        let t = RemoteTap::spawn(1920, 1080).expect("shared frame");
        assert_eq!(t.layer.frame.size(), Some((1920, 1080)));
        assert!(RemoteTap::spawn(0, 0).is_none());
    }

    #[test]
    fn pixel_layouts_cover_both_byte_orders() {
        assert_eq!(PixelFormat::BgrA32.layout(), SrcLayout::Bgra);
        assert_eq!(PixelFormat::BgrX32.layout(), SrcLayout::Bgra);
        assert_eq!(PixelFormat::RgbA32.layout(), SrcLayout::Rgba);
        assert_eq!(PixelFormat::RgbX32.layout(), SrcLayout::Rgba);
        assert_eq!(PixelFormat::ARgb32.layout(), SrcLayout::Marshalled);
        assert_eq!(PixelFormat::XRgb32.layout(), SrcLayout::Marshalled);
        assert_eq!(PixelFormat::ABgr32.layout(), SrcLayout::Marshalled);
        assert_eq!(PixelFormat::XBgr32.layout(), SrcLayout::Marshalled);
    }
}
