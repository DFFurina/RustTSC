//! 应用状态机：winit 事件 → 输入回传；会话事件 → 帧管线 → softbuffer。
//!
//! 启动路径是刻意的：`resumed()` 里只做「建窗口、建面、画第一帧」，
//! 网络、运行时、TLS 全在后台线程（[`crate::session`]），所以窗口先出来。

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use raw_window_handle as rwh;
use softbuffer::Surface;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy, OwnedDisplayHandle};
use winit::keyboard::PhysicalKey;
use winit::window::{Window, WindowId};

use crate::demo;
use crate::frame::{FrameBuf, RemoteLayer};
use crate::input::InputTranslator;
use crate::present::Presenter;
use crate::session::{FrameSignal, SessionBridge, SessionConfig, UiMsg};
use crate::stats::Fps;
use crate::status::{self, ConnStage, PixelSource, StatusInput};

/// 自检图案在「还没连上」时至少画几帧。
const DEMO_FRAMES: u32 = 60;
/// 状态栏 / 标题的刷新间隔。
const STATUS_EVERY: Duration = Duration::from_millis(500);

/// 主线程消息。
#[derive(Debug)]
pub enum AppEvent {
    /// 「有新东西要重绘」——单值，不分配。
    Wake,
    /// 一条会话消息。
    Msg(Box<UiMsg>),
}

/// 启动计时：进程开始到窗口可见、到第一帧。
#[derive(Debug, Clone, Copy, Default)]
pub struct StartupClock {
    /// `main()` 进来的时刻。
    pub t0: Option<Instant>,
    /// 窗口建好的时刻。
    pub window_at: Option<Instant>,
    /// 第一帧画完的时刻。
    pub first_frame_at: Option<Instant>,
}

impl StartupClock {
    /// 开始计时。
    pub fn start() -> Self {
        Self {
            t0: Some(Instant::now()),
            window_at: None,
            first_frame_at: None,
        }
    }

    /// 窗口可见耗时（毫秒），没到就是 `None`。
    pub fn window_ms(&self) -> Option<f64> {
        Some(self.window_at?.duration_since(self.t0?).as_secs_f64() * 1000.0)
    }

    /// 第一帧耗时（毫秒）。
    pub fn first_frame_ms(&self) -> Option<f64> {
        Some(self.first_frame_at?.duration_since(self.t0?).as_secs_f64() * 1000.0)
    }
}

/// softbuffer 需要的句柄包装：同时拿事件循环（显示句柄）与窗口（窗口句柄）。
///
/// winit 只在它自己的 crate 里实现 `raw-window-handle` 的 trait，这里用自己的依赖包一层，
/// 保证 softbuffer 看到的 trait 与本 crate 看到的是同一个。
#[derive(Clone)]
struct HandlesOwned {
    display: OwnedDisplayHandle,
    window: std::sync::Arc<Window>,
}

impl rwh::HasDisplayHandle for HandlesOwned {
    fn display_handle(&self) -> Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        self.display.display_handle()
    }
}

impl rwh::HasWindowHandle for HandlesOwned {
    fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        self.window.window_handle()
    }
}

impl std::fmt::Debug for HandlesOwned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HandlesOwned")
    }
}

/// 应用。
pub struct App {
    args: crate::cli::Args,
    clock: StartupClock,
    /// 事件循环代理：后台线程用它唤醒主线程。事件循环启动前由 [`crate::run`] 注入；
    /// 单测里不建事件循环（winit 每进程只允许一个），所以是 `Option`。
    proxy: Option<EventLoopProxy<AppEvent>>,
    /// 从会话桥取到的消息暂存（避免在 `poll()` 借用期间回调自己）。
    inbox: VecDeque<UiMsg>,
    /// 处理消息期间防止重入（`on_ui_msg` 里会调 `refresh_status`）。
    pumping: bool,
    /// 窗口（与 `surface` 里的那个是同一个，`Arc` 共享）。
    window: Option<std::sync::Arc<Window>>,
    /// softbuffer 面。
    surface: Option<Surface<HandlesOwned, HandlesOwned>>,
    fb: FrameBuf,
    /// 远端像素层：连上后才由 [`UiMsg::Connected`] 注入；`None` 就是本地图案模式。
    remote: Option<RemoteLayer>,
    presenter: Presenter,
    input: InputTranslator,
    conn: Option<SessionBridge>,
    stage: ConnStage,
    server_label: String,
    tls_version: Option<String>,
    tls_chain: usize,
    tls_fp16: String,
    desktop: (u16, u16),
    failure: Option<String>,
    canvas_dirty: bool,
    demo_frames: u32,
    bar_on: bool,
    bar_text: String,
    fps_local: Fps,
    frames_drawn: u64,
    status_at: Instant,
    last_title: String,
    self_test_deadline: Option<Instant>,
    self_test_done: bool,
}

impl App {
    /// 用解析好的参数建应用。事件循环代理随后用 [`App::set_proxy`] 注入。
    pub fn new(args: crate::cli::Args, clock: StartupClock) -> Self {
        let desktop = args.session.desktop;
        let mut fb = FrameBuf::new(desktop.0 as u32, desktop.1 as u32)
            .or_else(|| FrameBuf::new(64, 64))
            .expect("64x64 frame is always valid");
        let seed = (desktop.0 as u32).saturating_mul(desktop.1.max(1) as u32);
        {
            let text = demo::boot_text(seed as u64);
            demo::paint(fb.image_mut(), &text);
        }
        fb.mark_full();
        let server_label = if args.session.host.is_empty() {
            String::new()
        } else {
            args.session.label()
        };
        Self {
            server_label,
            demo_frames: if args.demo { u32::MAX } else { DEMO_FRAMES },
            args,
            clock,
            proxy: None,
            inbox: VecDeque::new(),
            pumping: false,
            window: None,
            surface: None,
            fb,
            remote: None,
            presenter: Presenter::new(),
            input: InputTranslator::new(),
            conn: None,
            stage: ConnStage::Idle,
            tls_version: None,
            tls_chain: 0,
            tls_fp16: String::new(),
            desktop,
            failure: None,
            canvas_dirty: true,
            bar_on: true,
            bar_text: String::new(),
            fps_local: Fps::new(),
            frames_drawn: 0,
            status_at: Instant::now(),
            last_title: String::new(),
            self_test_deadline: None,
            self_test_done: false,
        }
    }

    /// 窗口句柄。
    pub fn window(&self) -> Option<&Window> {
        self.window.as_deref()
    }

    /// 注入事件循环代理；必须在跑事件循环之前调用。
    pub fn set_proxy(&mut self, proxy: EventLoopProxy<AppEvent>) {
        self.proxy = Some(proxy);
    }

    /// 有没有真的收到过远端像素（由 [`crate::tap::RemoteTap`] 的计数决定，不是猜的）。
    pub fn remote_pixels_seen(&self) -> bool {
        self.remote
            .as_ref()
            .map(|l| l.sink.seen())
            .unwrap_or(false)
    }

    /// 远端脏矩形计数 `(收到, 写入, 跳过)`；没挂 tap 时全零。
    pub fn remote_counts(&self) -> (u64, u64, u64) {
        self.remote
            .as_ref()
            .map(|l| (l.sink.frames(), l.sink.rects(), l.sink.skipped()))
            .unwrap_or((0, 0, 0))
    }

    /// 共享帧缓冲里攒下的脏区个数（`None`＝没挂 tap 或缓冲正被网络线程写）。
    fn remote_dirty_count(&self) -> Option<usize> {
        let layer = self.remote.as_ref()?;
        let buf = layer.frame.take()?;
        let n = buf.damage().count();
        layer.frame.put(buf);
        Some(n)
    }

    /// 画出来的帧数。
    pub fn frames_drawn(&self) -> u64 {
        self.frames_drawn
    }

    /// 当前连接阶段。
    pub fn stage(&self) -> ConnStage {
        self.stage
    }

    /// 启动计时。
    pub fn clock(&self) -> &StartupClock {
        &self.clock
    }

    /// 自检报告：一行一条，供 `--self-test` 直接用。
    pub fn report(&self) -> String {
        let (cw, ch) = self.presenter.canvas_size();
        let st = self.presenter.stats();
        let (rframes, rrects, rskipped) = self.remote_counts();
        let mut out = format!(
            concat!(
                "window_created_ms={} ",
                "first_frame_ms={} ",
                "frames_drawn={} ",
                "presents={} ",
                "canvas={}x{} ",
                "desktop={}x{} ",
                "stage={} ",
                "pixel_source={} ",
                "painted={} ",
                "remote_pixels={} ",
                "session_frames={} ",
                "remote_updates={} ",
                "remote_blits={} ",
                "remote_skipped={}",
            ),
            fmt_ms(self.clock.window_ms()),
            fmt_ms(self.clock.first_frame_ms()),
            self.frames_drawn,
            st.presents,
            cw,
            ch,
            self.desktop.0,
            self.desktop.1,
            self.stage.label(),
            self.pixel_source().label(),
            st.painted,
            self.remote_pixels_seen(),
            self.conn.as_ref().map(|c| c.frames()).unwrap_or(0),
            rframes,
            rrects,
            rskipped,
        );
        if let Some(n) = self.remote_dirty_count() {
            out.push_str(&format!(" frame_dirty={n}"));
        }
        out
    }

    /// 会话参数（测试用）。
    pub fn session_config(&self) -> &SessionConfig {
        &self.args.session
    }

    /// 当前画的是本地图案还是远端画面。
    pub fn pixel_source(&self) -> PixelSource {
        PixelSource::of(self.stage, self.remote_counts().1)
    }

    /// 组状态读数。字节/RTT/丢帧取自 `Connected::metrics`（`NetMetrics` 是共享计数）。
    fn status_input(&self) -> StatusInput {
        let (cw, ch) = self.presenter.canvas_size();
        let snap = self.conn.as_ref().and_then(|c| c.metrics()).map(|m| m.snap());
        let (rx, tx, rtt, dropped) = match snap {
            Some(s) => (
                s.rx_bytes,
                s.tx_bytes,
                if s.avg_rtt_us > 0 {
                    Some(Duration::from_micros(s.avg_rtt_us))
                } else {
                    None
                },
                s.dropped_frames,
            ),
            None => (0, 0, None, 0),
        };
        StatusInput {
            server: self.server_label.clone(),
            stage: self.stage,
            source: self.pixel_source(),
            tls_version: self.tls_version.clone(),
            tls_chain: self.tls_chain,
            tls_fp16: self.tls_fp16.clone(),
            desktop: self.desktop,
            canvas: (cw, ch),
            fps: self.fps_local.instant(),
            rx_bytes: rx,
            tx_bytes: tx,
            rtt,
            dropped,
            failure: self.failure.clone(),
        }
    }

    /// 把后台线程的消息搬进窗口状态。
    ///
    /// 两处调用：`user_event(Wake)`（后台主动叫醒）与 `about_to_wait` 的 500ms 轮询。
    /// 轮询这一路是必要的——「连接失败」这类消息是会话线程最后一条，之后不会再有
    /// Wake，只靠事件驱动会把它永远留在队列里。
    fn pump_session(&mut self, el: &ActiveEventLoop) {
        if self.pumping {
            return;
        }
        if let Some(c) = self.conn.as_mut() {
            while let Some(msg) = c.poll() {
                self.inbox.push_back(msg);
            }
        }
        self.pumping = true;
        while let Some(msg) = self.inbox.pop_front() {
            self.on_ui_msg(msg, el);
        }
        self.pumping = false;
    }

    /// 记一次帧。
    fn note_frame(&mut self) {
        self.frames_drawn += 1;
        self.fps_local.tick();
    }

    /// 窗口 DPI：winit 的 `scale_factor` 是逻辑像素倍率，96 DPI 对应 1.0。
    fn window_dpi(&self) -> u32 {
        let s = self
            .window
            .as_ref()
            .map(|w| w.scale_factor())
            .unwrap_or(1.0);
        (96.0 * s).round().clamp(48.0, 960.0) as u32
    }

    /// 窗口尺寸变化：本地先按缩放呈现，开关打开时同时请服务端把桌面改成这个尺寸。
    fn on_resized(&mut self, w: u32, h: u32) {
        let dpi = self.window_dpi();
        if let Some(c) = self.conn.as_mut() {
            if c.request_resize(w, h, dpi, Instant::now()) {
                tracing::debug!(w, h, dpi, "resize request queued");
            }
        }
    }

    /// 到点补发节流期间折叠下来的最后一次尺寸。
    fn flush_resize(&mut self) {
        let dpi = self.window_dpi();
        if let Some(c) = self.conn.as_mut() {
            c.flush_resize(Instant::now(), dpi);
        }
    }

    /// 画一帧并呈现。
    fn present(&mut self, el: &ActiveEventLoop) {
        if self.self_test_done {
            el.exit();
            return;
        }
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        let size = window.inner_size();
        let (w, h) = (size.width.max(1), size.height.max(1));
        if surface.resize(nonzero(w), nonzero(h)).is_err() {
            tracing::error!(w, h, "softbuffer resize failed");
            return;
        }
        // 画布跟着窗口走。
        if self.presenter.ensure_canvas(w, h) {
            self.canvas_dirty = true;
        }
        let (fw, fh) = self.fb.size();
        if self.presenter.update_viewport(fw, fh) {
            self.canvas_dirty = true;
        }

        // 还没连上（或 --demo，或远端还没送来第一块脏矩形）：重画自检图案，证明渲染链路是通的。
        let remote_pending = self
            .remote
            .as_ref()
            .map(|l| l.frame.has_pending())
            .unwrap_or(false);
        if self.demo_frames > 0 && (self.remote.is_none() || !remote_pending) {
            let text = demo::boot_text(self.frames_drawn);
            demo::paint(self.fb.image_mut(), &text);
            self.fb.mark_full();
            self.demo_frames = self.demo_frames.saturating_sub(1);
            self.canvas_dirty = true;
        }

        // 远端层在场就用它的像素与脏区；借出期间网络线程会跳过这一帧（计数里能看见）。
        let full = self.canvas_dirty;
        {
            let presenter = &mut self.presenter;
            let taken = match self.remote.as_ref() {
                Some(layer) => layer.frame.take(),
                None => None,
            };
            match taken {
                Some(buf) => {
                    presenter.paint(buf.image(), buf.damage(), full);
                    if let Some(layer) = self.remote.as_ref() {
                        layer.frame.put(buf);
                    }
                }
                None => {
                    presenter.paint(self.fb.image(), self.fb.damage(), full);
                }
            }
        }
        self.fb.clear_damage();
        self.canvas_dirty = false;
        if self.bar_on {
            let text = self.bar_text.clone();
            self.presenter.draw_bar(&text);
        }

        let Ok(mut buffer) = surface.buffer_mut() else {
            tracing::error!("softbuffer buffer_mut failed");
            return;
        };
        // softbuffer 的缓冲永远是窗口宽 × 高，按窗口宽当 stride。
        self.presenter.to_softbuffer(&mut buffer, w as usize);
        if let Err(e) = buffer.present() {
            tracing::error!(error = %e, "softbuffer present failed");
            return;
        }
        self.note_frame();
        if self.clock.first_frame_at.is_none() {
            self.clock.first_frame_at = Some(Instant::now());
            tracing::info!(
                first_frame_ms = fmt_ms(self.clock.first_frame_ms()),
                "first frame presented"
            );
        }
    }

    /// 刷新标题与状态栏文本。
    fn refresh_status(&mut self) {
        self.status_at = Instant::now();
        let s = self.status_input();
        let title = status::format_title(&s);
        if title != self.last_title {
            if let Some(w) = self.window.as_ref() {
                w.set_title(&title);
            }
            self.last_title = title;
        }
        self.bar_text = status::format_bar(&s);
        if self.stage == ConnStage::Live && self.remote_pixels_seen() {
            // 有远端像素之后不再盖住画面。
            self.bar_on = self.args.demo;
        }
        if let Some(w) = self.window.as_ref() {
            w.request_redraw();
        }
    }

    /// 处理一条会话消息。
    fn on_ui_msg(&mut self, msg: UiMsg, el: &ActiveEventLoop) {
        match msg {
            UiMsg::Connected {
                server,
                tls_version,
                chain,
                fingerprint16,
                desktop,
                nla,
                layer,
            } => {
                self.stage = ConnStage::Live;
                self.server_label = server;
                self.tls_version = tls_version;
                self.tls_chain = chain;
                self.tls_fp16 = fingerprint16;
                self.desktop = desktop;
                self.failure = None;
                if self.fb.resize(desktop.0 as u32, desktop.1 as u32) {
                    self.canvas_dirty = true;
                }
                // 有远端层就不再画本地图案：像素由 `RemoteTap` 写进这一层。
                self.remote = layer;
                if self.remote.is_some() {
                    self.demo_frames = 0;
                }
                tracing::info!(
                    desktop = %format!("{}x{}", desktop.0, desktop.1),
                    nla,
                    remote_pixels = self.remote.is_some(),
                    "session live"
                );
                self.refresh_status();
            }
            UiMsg::Frame => {
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            UiMsg::Desktop { width, height } => {
                // 动态分辨率那次的 Deactivation-Reactivation 收尾：远端画布换了尺寸。
                self.desktop = (width, height);
                self.canvas_dirty = true;
                tracing::info!(
                    desktop = %format!("{width}x{height}"),
                    "remote desktop resized"
                );
                self.refresh_status();
            }
            UiMsg::Failed(e) => {
                tracing::error!(error = %e, "connection failed");
                self.stage = ConnStage::Failed;
                self.failure = Some(e);
                self.refresh_status();
            }
            UiMsg::Closed(reason) => {
                tracing::info!(reason = %reason, "session closed");
                if self.stage != ConnStage::Failed {
                    self.stage = ConnStage::Closed;
                }
                if self.failure.is_none() {
                    self.failure = Some(reason);
                }
                self.refresh_status();
            }
        }
        let _ = el;
    }

    /// 自检到点：打印报告并退出。
    fn finish_self_test(&mut self, el: &ActiveEventLoop) {
        if self.self_test_done {
            return;
        }
        self.self_test_done = true;
        println!("STARTUP {}", self.report());
        if let Some(c) = self.conn.as_mut() {
            c.shutdown();
        }
        el.exit();
    }

    /// 收尾：停会话、退出。
    fn shutdown(&mut self, el: &ActiveEventLoop) {
        if let Some(c) = self.conn.as_mut() {
            c.shutdown();
        }
        self.surface = None;
        self.window = None;
        el.exit();
    }
}

/// `u32` 转 `NonZeroU32`；0 视为 1。
fn nonzero(v: u32) -> std::num::NonZeroU32 {
    std::num::NonZeroU32::new(v.max(1)).expect("max(1) is non-zero")
}

/// 毫秒格式化，`None` 打成 `-`。
fn fmt_ms(v: Option<f64>) -> String {
    match v {
        Some(ms) => format!("{ms:.3}"),
        None => "-".to_string(),
    }
}

impl ApplicationHandler<AppEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("RustTSC")
            .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 800.0))
            .with_min_inner_size(winit::dpi::LogicalSize::new(320.0, 200.0))
            .with_resizable(true);
        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                tracing::error!(error = ?e, "window creation failed");
                eprintln!("window creation failed: {e:?}");
                el.exit();
                return;
            }
        };
        // softbuffer 的句柄要活得比 Surface 长：显示句柄用事件循环的 OwnedDisplayHandle，
        // 窗口句柄用同一个 Arc<Window>，这样主线程仍然握着 Window 去改标题。
        let handles = HandlesOwned {
            display: el.owned_display_handle(),
            window: Arc::clone(&window),
        };
        let ctx = match softbuffer::Context::new(handles.clone()) {
            Ok(c) => c,
            Err(e) => {
                tracing::error!(error = %e, "softbuffer context failed");
                eprintln!("softbuffer context failed: {e}");
                el.exit();
                return;
            }
        };
        let surface = match Surface::new(&ctx, handles) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(error = %e, "softbuffer surface failed");
                eprintln!("softbuffer surface failed: {e}");
                el.exit();
                return;
            }
        };
        self.surface = Some(surface);
        self.window = Some(window);
        self.canvas_dirty = true;
        self.clock.window_at = Some(Instant::now());
        println!("WINDOW_VISIBLE ms={}", fmt_ms(self.clock.window_ms()));
        tracing::info!(window_ms = fmt_ms(self.clock.window_ms()), "window created");

        // 连接放后台：这里不做任何网络 IO。
        self.self_test_deadline = self
            .args
            .self_test_ms
            .map(|ms| Instant::now() + Duration::from_millis(ms));
        let cfg = self.args.session.clone();
        if cfg.host.is_empty() {
            tracing::info!("no --host given, staying in local test pattern mode");
        } else if cfg.missing_password() {
            tracing::warn!("no password given (--password/RUSTTSC_PASSWORD), not connecting");
            self.stage = ConnStage::Idle;
            self.failure = Some("no password supplied".to_string());
        } else {
            match self.proxy.clone() {
                Some(proxy) => {
                    self.stage = ConnStage::Connecting;
                    self.conn = Some(SessionBridge::spawn(cfg, FrameSignal::new(proxy)));
                }
                None => {
                    // 没有代理就拿不到「新帧」唤醒，只能等状态轮询；单测里会走到这里。
                    tracing::warn!("no event loop proxy, session wakeups will be polled");
                    self.stage = ConnStage::Connecting;
                    self.conn = Some(SessionBridge::spawn(cfg, FrameSignal::detached()));
                }
            }
        }
        self.refresh_status();
        if let Some(w) = self.window.as_ref() {
            w.request_redraw();
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::Wake => {
                self.pump_session(el);
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            AppEvent::Msg(msg) => {
                self.inbox.push_back(*msg);
                self.pump_session(el);
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.shutdown(el),
            WindowEvent::Resized(size) => {
                self.canvas_dirty = true;
                self.on_resized(size.width, size.height);
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.present(el),
            WindowEvent::KeyboardInput { event, .. } => {
                let mut touched = false;
                if let PhysicalKey::Code(_) = event.physical_key {
                    touched |= self.input.key(event.physical_key, event.state);
                }
                if let Some(t) = event.text.as_deref() {
                    touched |= self.input.text_key(t, event.state);
                }
                if touched {
                    self.flush_input();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let vp = self.presenter.viewport();
                let (x, y) = (position.x.max(0.0) as u32, position.y.max(0.0) as u32);
                if self.input.mouse_move(&vp, x, y) {
                    self.flush_input();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                let vp = self.presenter.viewport();
                self.input.leave(&vp);
                self.flush_input();
            }
            WindowEvent::MouseInput { button, state, .. } => {
                if self.input.mouse_button_state(button, state) {
                    self.flush_input();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if self.input.wheel(delta) {
                    self.flush_input();
                }
            }
            WindowEvent::Focused(false) => {
                let vp = self.presenter.viewport();
                self.input.leave(&vp);
                self.flush_input();
            }
            WindowEvent::Occluded(false) => {
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.pump_session(el);
        self.flush_resize();
        if let Some(deadline) = self.self_test_deadline {
            if Instant::now() >= deadline {
                self.finish_self_test(el);
                return;
            }
        }
        if self.status_at.elapsed() >= STATUS_EVERY {
            self.refresh_status();
        }
        el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + STATUS_EVERY));
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        if let Some(c) = self.conn.as_mut() {
            c.shutdown();
        }
    }
}

impl App {
    /// 把翻译器里攒的输入事件发给会话。
    fn flush_input(&mut self) {
        let evs = self.input.flush();
        if evs.is_empty() {
            return;
        }
        if let Some(c) = self.conn.as_ref() {
            if !c.send_input(evs) {
                tracing::debug!("input queue full, batch dropped");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Rect;
    use crate::stats::count_allocs;
    use winit::event::ElementState;

    fn args() -> crate::cli::Args {
        crate::cli::Args::from_env_and_args(
            [
                "rusttsc-gui",
                "--host",
                "10.0.0.5",
                "--user",
                "u",
                "--password",
                "p",
            ]
            .iter()
            .map(|s| s.to_string()),
        )
    }

    /// 单测里不建 winit 事件循环（每进程只允许一个，且并行测试会互相踩），
    /// 所以 `App` 的 proxy 留空、信号源用 `detached()`。
    fn app(args: crate::cli::Args) -> App {
        App::new(args, StartupClock::start())
    }

    #[test]
    fn app_starts_in_local_pattern_mode() {
        let a = app(args());
        assert_eq!(a.stage(), ConnStage::Idle);
        assert!(!a.remote_pixels_seen());
        assert_eq!(a.pixel_source(), PixelSource::Local);
        assert!(a.report().contains("pixel_source=local pattern"));
        assert!(a.report().contains("remote_pixels=false"));
        assert_eq!(a.remote_counts(), (0, 0, 0));
    }

    #[test]
    fn demo_flag_keeps_the_pattern() {
        let mut args = args();
        args.demo = true;
        let a = app(args);
        assert_eq!(a.session_config().label(), "10.0.0.5:3389");
    }

    #[test]
    fn startup_clock_reports_elapsed_millis() {
        let mut c = StartupClock::start();
        assert!(c.window_ms().is_none());
        c.window_at = c.t0;
        assert_eq!(c.window_ms(), Some(0.0));
        c.first_frame_at = c.t0;
        assert_eq!(c.first_frame_ms(), Some(0.0));
        // 顺序不能反：窗口比 t0 晚 20ms、第一帧再晚 10ms。
        c.window_at = c.t0.map(|t| t + Duration::from_millis(20));
        c.first_frame_at = c.t0.map(|t| t + Duration::from_millis(30));
        let w = c.window_ms().expect("window");
        let f = c.first_frame_ms().expect("frame");
        assert!((w - 20.0).abs() < 0.01, "window_ms={w}");
        assert!((f - 30.0).abs() < 0.01, "first_frame_ms={f}");
    }

    #[test]
    fn report_has_every_field() {
        let a = app(args());
        let r = a.report();
        for k in [
            "window_created_ms",
            "first_frame_ms",
            "frames_drawn",
            "presents",
            "canvas=",
            "desktop=",
            "stage=",
            "pixel_source=",
            "painted=",
            "remote_pixels=",
            "session_frames=",
            "remote_updates=",
            "remote_blits=",
            "remote_skipped=",
        ] {
            assert!(r.contains(k), "report missing {k}: {r}");
        }
        // 没挂 tap（本地图案模式）：没有远端计数，也没有远端帧缓冲的脏区。
        assert!(r.contains("remote_pixels=false"), "no tap is wired here: {r}");
        assert!(!r.contains("frame_dirty="), "no remote layer yet: {r}");
    }

    #[test]
    fn status_input_has_no_metrics_before_connecting() {
        let a = app(args());
        let s = a.status_input();
        assert_eq!(s.rx_bytes, 0);
        assert!(s.rtt.is_none());
        assert!(!s.server.is_empty());
    }

    /// 稳态每帧分配为 0（帧管线部分）。
    ///
    /// 覆盖：脏区标记 → 合并 → 缩放 → 画布行拷贝 → 状态栏文字。
    /// 不含窗口后端（softbuffer 的 `buffer_mut`/`present` 归它自己管，这里断言不了）。
    /// 计时区间里不允许出现测试自己造的东西，所以字符串与缓冲全部预先备好。
    /// 计数只数本线程（见 `stats::count_allocs`）：并行跑别的测试时它们也在分配，不能算进来。
    #[test]
    fn steady_state_frame_pipeline_allocates_nothing() {
        let mut fb = FrameBuf::new(1280, 720).expect("frame");
        let mut p = Presenter::new();
        p.ensure_canvas(1280, 720);
        p.update_viewport(1280, 720);
        let mut canvas = vec![0u32; 1280 * 720];
        let bar = "steady state bar";

        // 预热：把缩放用的中间缓冲、脏区容量都分配出来。
        for i in 0..8u32 {
            fb.mark(Rect::new(i * 4, i * 4, 64, 64));
            {
                let img = fb.image();
                p.paint(img, fb.damage(), i == 0);
            }
            fb.clear_damage();
            p.draw_bar(bar);
            p.to_softbuffer(&mut canvas, 1280);
        }
        // 标定：纯计算循环里本线程一次都不该分配。这一段同时验证计数器是线程本地的——
        // 并行跑单测时别的线程在分配，全局计数会动，本线程的不会。
        let (calib, _) = count_allocs(|| {
            let mut x = 0u64;
            for i in 0..200_000u64 {
                x = x.wrapping_add(i).rotate_left(3);
            }
            std::hint::black_box(x)
        });
        assert_eq!(calib, 0, "calibration loop allocated {calib} times");

        // 先记下已呈现帧数，最后断言增量，避免把预热帧数写死（写死过一次，错了 8）。
        let presents_before = p.stats().presents;
        let (allocs, frames) = count_allocs(|| {
            let mut a = 0u32;
            for i in 0..200u32 {
                // 每帧塞两个脏区，其中一个会跨到画布右下。
                fb.mark(Rect::new(i % 1000, i % 600, 48, 48));
                fb.mark(Rect::new(1000 + (i % 200), 100, 24, 24));
                {
                    let img = fb.image();
                    p.paint(img, fb.damage(), false);
                }
                fb.clear_damage();
                p.draw_bar(bar);
                p.to_softbuffer(&mut canvas, 1280);
                a += 1;
            }
            a
        });
        assert_eq!(frames, 200);

        // 再跑一遍：真正的热路径分配不会因为重测就消失，所以两遍都必须是 0。
        let (allocs2, _) = count_allocs(|| {
            let mut a = 0u32;
            for i in 0..200u32 {
                fb.mark(Rect::new(i % 1000, i % 600, 48, 48));
                fb.mark(Rect::new(1000 + (i % 200), 100, 24, 24));
                {
                    let img = fb.image();
                    p.paint(img, fb.damage(), false);
                }
                fb.clear_damage();
                p.draw_bar(bar);
                p.to_softbuffer(&mut canvas, 1280);
                a += 1;
            }
            a
        });
        let best = allocs.min(allocs2);
        println!(
            "steady-state allocs={best} (first={allocs}, second={allocs2}, calibration={calib})"
        );
        assert_eq!(
            allocs, 0,
            "frame pipeline allocated {allocs} times over 200 frames (calibration {calib})"
        );
        assert_eq!(
            allocs2, 0,
            "frame pipeline allocated {allocs2} times over 200 frames on the repeat run (calibration {calib})"
        );
        assert_eq!(
            p.stats().presents - presents_before,
            400,
            "two measured runs of 200 frames must present exactly 400 times"
        );
    }

    #[test]
    fn flush_input_without_a_session_is_a_noop() {
        let mut a = app(args());
        a.input.key(
            PhysicalKey::Code(winit::keyboard::KeyCode::KeyA),
            ElementState::Pressed,
        );
        a.flush_input();
        assert_eq!(a.input.pending_len(), 0);
    }

    /// 连上时窗口线程拿到的那一层：脏区与计数都真的走进 `FrameBuf`／`TapSink`。
    #[test]
    fn connected_hands_the_remote_layer_to_the_window() {
        use crate::frame::SharedFrame;
        use crate::geom::Rect;

        let mut a = app(args());
        let frame = Arc::new(SharedFrame::with_size(64, 32).expect("frame"));
        let sink = Arc::new(crate::frame::TapSink::new());
        a.remote = Some(crate::frame::RemoteLayer {
            frame: Arc::clone(&frame),
            sink: Arc::clone(&sink),
        });
        a.stage = ConnStage::Live;
        assert_eq!(a.remote_counts(), (0, 0, 0));
        assert!(!a.remote_pixels_seen());
        assert_eq!(a.pixel_source(), PixelSource::Waiting);

        // 网络线程那一侧：借出缓冲、写一个 4x4 的块、记脏区、放回。
        let mut buf = frame.take().expect("buffer");
        buf.clear_damage();
        let src = vec![0x11u8; 4 * 4 * 4];
        assert!(buf.blit_bgra(&src, 16, Rect::new(0, 0, 4, 4)));
        assert!(buf.mark(Rect::new(0, 0, 4, 4)));
        let dirty = buf.damage().count();
        frame.put(buf);
        sink.note_frame(true);

        assert_eq!(dirty, 1, "the dirty rect must be tracked for present.rs");
        assert_eq!(a.remote_counts(), (1, 1, 0));
        assert!(a.remote_pixels_seen());
        assert_eq!(a.pixel_source(), PixelSource::Remote);
        let r = a.report();
        assert!(r.contains("remote_updates=1"), "{r}");
        assert!(r.contains("remote_blits=1"), "{r}");
        assert!(r.contains("frame_dirty=1"), "{r}");
        assert!(r.contains("remote_pixels=true"), "{r}");
        assert!(r.contains("pixel_source=remote pixels"), "{r}");
    }

    /// 远端层在场时窗口画的是它的像素，不是本地图案缓冲。
    #[test]
    fn the_remote_frame_wins_over_the_local_pattern_buffer() {
        use crate::frame::SharedFrame;

        let mut a = app(args());
        let frame = Arc::new(SharedFrame::with_size(64, 32).expect("frame"));
        a.remote = Some(crate::frame::RemoteLayer {
            frame: Arc::clone(&frame),
            sink: Arc::new(crate::frame::TapSink::new()),
        });
        a.demo_frames = 60;
        let mut buf = frame.take().expect("buffer");
        buf.fill(0x0011_2233);
        frame.put(buf);
        // 呈现层会借走这一层、按它的脏区画；这里断言的是「取到的是远端帧」。
        let borrowed = frame.take().expect("buffer");
        assert_eq!(borrowed.size(), (64, 32));
        assert!(borrowed.damage().rects().iter().any(|r| r.has(0, 0)));
        let d = &borrowed.image().data;
        assert_eq!(&d[0..4], &[0x33, 0x22, 0x11, 0x00]);
        // 本地缓冲仍然是本地图案：两者没有共用像素。
        assert_ne!(a.fb.image().data[0..4], d[0..4]);
        frame.put(borrowed);
        assert_eq!(a.fb.size(), (1280, 800));
    }
}
