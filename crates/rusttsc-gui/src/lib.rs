//! 跨平台图形客户端：窗口 + 软渲染 + 会话接线。
//!
//! 模块分工：
//! - [`dirty`] / [`geom`] / [`pixfmt`] / [`simd`]：渲染底座（脏区、几何、像素格式、SSE2 内核）；
//! - [`frame`]：远端帧缓冲、跨线程共享与像素源接缝 [`frame::FrameTap`]；
//! - [`tap`]：把 `rusttsc-net` 的解码画面写进帧缓冲的真实现（[`tap::RemoteTap`]）；
//! - [`present`]：具等比缩放、画布、softbuffer 搬运，热路径零分配；
//! - [`font`] / [`demo`]：内置 5x7 点阵字模、连上之前的自检图案；
//! - [`input`]：winit 事件 → `FastPathInputEvent`，鼠标坐标按缩放换算回远端；
//! - [`session`]：tokio 后台线程里的 `connect` + `run_session`；
//! - [`app`]：winit 事件循环与状态机；[`cli`]：参数。
//!
//! 像素来源有两条：连上服务端时走 [`tap::RemoteTap`]（真实远端画面，脏矩形直接进
//! [`frame::FrameBuf`]）；`--host` 为空（`--self-test` 路径）时挂 [`frame::NullTap`]，
//! 窗口画 [`demo`] 的本地图案。当前是哪一条，看状态栏与自检报告的 `pixel_source`。

pub mod app;
pub mod cli;
pub mod demo;
pub mod dirty;
pub mod font;
pub mod frame;
pub mod geom;
pub mod input;
pub mod pixfmt;
pub mod present;
pub mod resize;
pub mod session;
pub mod simd;
pub mod stats;
pub mod status;
pub mod tap;

#[cfg(test)]
pub mod alloc_probe;

/// 测试期挂上计数分配器，让「稳态每帧分配为 0」这条断言有据可依。
#[cfg(test)]
#[global_allocator]
pub static COUNTING_ALLOC: alloc_probe::CountingAlloc = alloc_probe::CountingAlloc;

pub use dirty::{Damage, MAX_RECTS};
pub use frame::{FrameBuf, FrameTap, NullTap, RemoteLayer, SharedFrame, TapSink};
pub use geom::Rect;
pub use input::{scancode_of, InputTranslator};
pub use pixfmt::{load_bgra_u32, rgb565_to_u32, store_bgra_u32, u32_to_rgb565, SrcLayout};
pub use present::{Canvas, PresentStats, Presenter, Viewport};
pub use resize::{ResizeThrottle, MIN_INTERVAL};
pub use session::{SessionBridge, SessionConfig, UiMsg};
pub use simd::masked_row_copy;
pub use status::{ConnStage, PixelSource, StatusInput};
pub use tap::RemoteTap;

/// 日志初始化。正文一律英文；默认 `info`，`--trace` 或 `RUSTTSC_LOG` 可以调。
pub fn tracing_init() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_env("RUSTTSC_LOG")
        .unwrap_or_else(|_| EnvFilter::new("rusttsc_gui=info,rusttsc_net=info,warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init();
}

/// 建事件循环并跑到底。
///
/// 返回 `Err` 是启动期的硬错误（没有可用显示后端等），此时 `main` 打印原文并退出。
pub fn run(args: cli::Args) -> Result<(), String> {
    rusttsc_platform::init_dpi_awareness();
    let event_loop = winit::event_loop::EventLoop::<app::AppEvent>::with_user_event()
        .build()
        .map_err(|e| format!("event loop unavailable: {e}"))?;
    let clock = app::StartupClock::start();
    let mut app = app::App::new(args, clock);
    // proxy 要在事件循环启动前建好：后台线程用它唤醒主线程。
    app.set_proxy(event_loop.create_proxy());
    event_loop
        .run_app(&mut app)
        .map_err(|e| format!("event loop failed: {e}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn crate_surface_is_reachable() {
        let _ = crate::Damage::new();
        let _ = crate::Rect::EMPTY;
        let _ = crate::FrameBuf::new(8, 8).expect("frame");
        let mut p = crate::Presenter::new();
        assert!(p.ensure_canvas(32, 32));
        assert!(crate::scancode_of(winit::keyboard::KeyCode::KeyA).is_some());
        assert_eq!(crate::font::GLYPH_H, 7);
    }

    #[test]
    fn legacy_render_base_still_exported() {
        // 旧底座不能被新模块挤掉：cli/其它 crate 还在按老名字用。
        let mut dst = [0u32; 4];
        let src = [0u8; 16];
        crate::load_bgra_u32(&mut dst, 4, &src, 16, 4, 1);
        assert_eq!(crate::MAX_RECTS, 64);
        let mut a = [0u32; 2];
        let b = [0xff00_0000u32, 0x0011_2233];
        crate::masked_row_copy(&mut a, &b, 2);
        assert_eq!(a, [0, 0x0011_2233]);
    }
}
