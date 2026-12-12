//! GUI 会话驱动：tokio 运行时 + `rusttsc-net::connect` + `run_session`。
//!
//! 全部在后台线程跑，`main()` 起来后立刻开窗口，不阻塞。事件与控制走两条 mpsc：
//! 上行 [`CtrlMsg`]（输入事件、关闭），下行 [`UiMsg`]（连接结果、帧信号、结束）。
//!
//! 远端像素走 `SessionIo.tap`：[`crate::tap::RemoteTap`] 实现 `rusttsc_net::session::FrameTap`，
//! 在会话循环里按脏矩形直接写进 [`crate::frame::SharedFrame`]；本文件只负责把那份共享缓冲
//! 与计数交给窗口线程（[`UiMsg::Connected`]），`SessionEvent::Graphics` 只用来唤醒重绘。
//! `--host` 为空时（`--self-test` 路径）不挂 tap，窗口画 [`crate::demo`] 的本地图案。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use rusttsc_net::session::session_io;
use rusttsc_net::{run_session, CertPolicy, ChanCfg, ConnectOpts, DisplayReq, NetMetrics, SessionEvent};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::frame::RemoteLayer;
use crate::resize::ResizeThrottle;
use crate::stats::Fps;
use crate::tap::RemoteTap;

/// 会话事件队列深度（与 rusttsc-net 的默认一致）。
pub const EVENT_QUEUE: usize = 128;
/// 输入回传队列深度。
pub const CTRL_QUEUE: usize = 64;

/// 拨号参数（由命令行/环境变量填）。
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// 目标主机。
    pub host: String,
    /// 目标端口。
    pub port: u16,
    /// 用户名。
    pub user: String,
    /// 口令。
    pub password: String,
    /// 域。
    pub domain: Option<String>,
    /// 请求的桌面尺寸。
    pub desktop: (u16, u16),
    /// 只接受 TLS 1.3。
    pub require_tls13: bool,
    /// 是否启用 NLA。
    pub nla: bool,
    /// 证书策略。
    pub cert: CertPolicy,
    /// 窗口尺寸变化时请求服务端改分辨率（`display.dynamic_resolution`）。
    pub dynamic_resolution: bool,
}

impl SessionConfig {
    /// 想连但没口令：直接不连，别让窗口被一个卡住的握手拖住。
    pub fn missing_password(&self) -> bool {
        self.password.is_empty() && !self.user.is_empty()
    }

    /// 组装 `ConnectOpts`。
    pub fn to_opts(&self) -> ConnectOpts {
        let mut o = ConnectOpts::new(self.host.clone(), self.user.clone(), self.password.clone())
            .with_port(self.port)
            .with_desktop(self.desktop.0, self.desktop.1)
            .with_domain(self.domain.clone())
            .with_cert_policy(self.cert.clone());
        o.tls.require_tls13 = self.require_tls13;
        if !self.nla {
            o = o.without_nla();
        }
        o
    }

    /// `host:port`。
    pub fn label(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// 上行控制消息。
#[derive(Debug)]
pub enum CtrlMsg {
    /// 一批输入事件。
    Input(Vec<FastPathInputEvent>),
    /// 请求把远端桌面改成这个尺寸；由 [`SessionBridge::request_resize`] 节流后才会发。
    Resize {
        /// 目标宽，物理像素。
        width: u32,
        /// 目标高，物理像素。
        height: u32,
        /// 折算物理尺寸用的 DPI。
        dpi: u32,
    },
    /// 结束会话。
    Shutdown,
}

/// 下行 UI 消息。
#[derive(Debug)]
pub enum UiMsg {
    /// 连接建立。
    Connected {
        /// 实际连上的主机。
        server: String,
        /// TLS 版本。
        tls_version: Option<String>,
        /// 证书链长度。
        chain: usize,
        /// 证书指纹前 16 个十六进制字符。
        fingerprint16: String,
        /// 服务端协商出来的桌面尺寸。
        desktop: (u16, u16),
        /// 是否走了 NLA。
        nla: bool,
        /// 远端像素层（共享帧缓冲 + 计数）；没挂 tap 时为 `None`（本地图案模式）。
        layer: Option<RemoteLayer>,
    },
    /// 有新的像素/脏区需要重绘（真实场景由 [`FrameSignal`] 发）。
    Frame,
    /// 重激活之后服务端最终采纳的桌面尺寸；窗口按新尺寸整屏重画。
    Desktop {
        /// 新宽。
        width: u16,
        /// 新高。
        height: u16,
    },
    /// 连接或会话失败。
    Failed(String),
    /// 会话结束。
    Closed(String),
}

/// 唤醒窗口的信号源：只发单位消息，避免每帧分配。
///
/// 没有事件循环时用 [`FrameSignal::detached`]，`notify` 变成空操作
/// （单测里不建 winit 事件循环）。
#[derive(Clone)]
pub struct FrameSignal {
    proxy: Option<winit::event_loop::EventLoopProxy<crate::app::AppEvent>>,
}

impl FrameSignal {
    /// 用 winit 的 proxy 建信号源。
    pub fn new(proxy: winit::event_loop::EventLoopProxy<crate::app::AppEvent>) -> Self {
        Self { proxy: Some(proxy) }
    }

    /// 不接事件循环的信号源。
    pub fn detached() -> Self {
        Self { proxy: None }
    }

    /// 通知主线程「有新帧」。
    pub fn notify(&self) {
        if let Some(p) = &self.proxy {
            let _ = p.send_event(crate::app::AppEvent::Wake);
        }
    }

    /// 转发一条 UI 消息。
    pub fn send(&self, msg: UiMsg) {
        if let Some(p) = &self.proxy {
            let _ = p.send_event(crate::app::AppEvent::Msg(Box::new(msg)));
        }
    }
}

/// 会话桥：持有后台线程的把手。
pub struct SessionBridge {
    tx: mpsc::Sender<CtrlMsg>,
    rx: std::sync::mpsc::Receiver<UiMsg>,
    cancel: CancellationToken,
    join: Option<std::thread::JoinHandle<()>>,
    /// 后台线程推帧信号用的把手。
    pub signal: FrameSignal,
    /// 连接指标槽：后台线程连上后填进来，主线程只读。
    ///
    /// 用 `Mutex<Option<_>>` 而不是一次性 channel：`spawn()` 是**不阻塞**的，
    /// 主线程绝不会为了等指标卡住（每 500ms 读一次，代价可以忽略）。
    metrics: Arc<Mutex<Option<NetMetrics>>>,
    /// 已收到的帧数（由 [`SessionBridge::poll`] 累加）。
    frames: u64,
    /// 帧率。
    pub fps: Fps,
    /// 窗口尺寸变化的节流器：拖动期间的请求折叠成少数几次。
    throttle: ResizeThrottle,
    /// `display.dynamic_resolution`：关掉就完全不发尺寸请求。
    dyn_res: bool,
}

impl SessionBridge {
    /// 起一个后台线程跑会话。**不阻塞**：指标是后台填的。
    pub fn spawn(cfg: SessionConfig, signal: FrameSignal) -> Self {
        let (ctrl_tx, ctrl_rx) = mpsc::channel(CTRL_QUEUE);
        let (ui_tx, ui_rx) = std::sync::mpsc::channel();
        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        let worker_signal = signal.clone();
        let metrics = Arc::new(Mutex::new(None));
        let worker_metrics = Arc::clone(&metrics);
        let dyn_res = cfg.dynamic_resolution;
        let join = match std::thread::Builder::new()
            .name("rusttsc-session".into())
            .spawn(move || run_worker(cfg, ctrl_rx, ui_tx, worker_cancel, worker_signal, worker_metrics))
        {
            Ok(h) => Some(h),
            Err(e) => {
                tracing::error!(error = %e, "session thread did not start");
                None
            }
        };
        Self {
            tx: ctrl_tx,
            rx: ui_rx,
            cancel,
            join,
            signal,
            metrics,
            frames: 0,
            fps: Fps::new(),
            throttle: ResizeThrottle::new(),
            dyn_res,
        }
    }

    /// 只建端点、不起后台线程的实例：单测里观察控制队列用。
    #[cfg(test)]
    pub fn for_test(dyn_res: bool) -> (Self, mpsc::Receiver<CtrlMsg>) {
        let (tx, rx) = mpsc::channel(CTRL_QUEUE);
        let (_ui_tx, ui_rx) = std::sync::mpsc::channel();
        let bridge = Self {
            tx,
            rx: ui_rx,
            cancel: CancellationToken::new(),
            join: None,
            signal: FrameSignal::detached(),
            metrics: Arc::new(Mutex::new(None)),
            frames: 0,
            fps: Fps::new(),
            throttle: ResizeThrottle::new(),
            dyn_res,
        };
        (bridge, rx)
    }

    /// 窗口尺寸变化：节流后推一条改分辨率请求；返回 `true` 表示这一条真的发出去了。
    ///
    /// `now` 由调用方给，便于单测构造一段拖动序列。
    pub fn request_resize(&mut self, w: u32, h: u32, dpi: u32, now: Instant) -> bool {
        if !self.dyn_res {
            return false;
        }
        match self.throttle.offer(w, h, now) {
            Some(size) => self.push_resize(size, dpi),
            None => false,
        }
    }

    /// 到点后补发节流期间折叠下来的最后一次尺寸。
    pub fn flush_resize(&mut self, now: Instant, dpi: u32) -> bool {
        if !self.dyn_res {
            return false;
        }
        match self.throttle.poll(now) {
            Some(size) => self.push_resize(size, dpi),
            None => false,
        }
    }

    /// 节流窗口与最后一次尺寸都记在结构体里，这里不重建。
    fn push_resize(&self, (width, height): (u32, u32), dpi: u32) -> bool {
        let req = CtrlMsg::Resize {
            width,
            height,
            dpi,
        };
        if self.tx.try_send(req).is_err() {
            tracing::debug!(width, height, "resize request dropped, control queue is full");
            return false;
        }
        tracing::debug!(width, height, dpi, "requesting a new desktop size");
        true
    }

    /// 后台线程是否真的起来了。
    pub fn thread_running(&self) -> bool {
        self.join.is_some()
    }

    /// 会话指标句柄（`Connected::metrics` 的那一份，克隆共享计数）。还没连上时是 `None`。
    pub fn metrics(&self) -> Option<NetMetrics> {
        self.metrics.lock().ok().and_then(|g| g.clone())
    }

    /// 非阻塞取一条 UI 消息。
    pub fn poll(&mut self) -> Option<UiMsg> {
        match self.rx.try_recv() {
            Ok(UiMsg::Frame) => {
                self.frames += 1;
                self.fps.tick();
                Some(UiMsg::Frame)
            }
            Ok(other) => Some(other),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
        }
    }

    /// 累计帧数。
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// 发一批输入事件；队列满返回 `false`（丢掉这一批，不阻塞 UI 线程）。
    pub fn send_input(&self, evs: Vec<FastPathInputEvent>) -> bool {
        if evs.is_empty() {
            return true;
        }
        self.tx.try_send(CtrlMsg::Input(evs)).is_ok()
    }

    /// 结束会话并等后台线程退出。
    pub fn shutdown(&mut self) {
        let _ = self.tx.try_send(CtrlMsg::Shutdown);
        self.cancel.cancel();
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for SessionBridge {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// 后台线程主体：起运行时，连，跑会话循环。
fn run_worker(
    cfg: SessionConfig,
    mut ctrl: mpsc::Receiver<CtrlMsg>,
    ui: std::sync::mpsc::Sender<UiMsg>,
    cancel: CancellationToken,
    signal: FrameSignal,
    metrics_slot: Arc<Mutex<Option<NetMetrics>>>,
) {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("rusttsc-net")
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = ui.send(UiMsg::Failed(format!("runtime: {e}")));
            signal.notify();
            return;
        }
    };
    rt.block_on(async move {
        let t0 = Instant::now();
        // 先占一个指标槽：连接失败也要给状态栏一个句柄。
        let mut metrics = NetMetrics::new();
        set_metrics(&metrics_slot, &metrics);
        let connected = match rusttsc_net::connect(cfg.to_opts()).await {
            Ok(c) => c,
            Err(e) => {
                let _ = ui.send(UiMsg::Failed(describe(&e)));
                // 主线程可能在 WaitUntil 睡着，必须显式唤醒它去取这条失败消息。
                signal.notify();
                return;
            }
        };
        metrics = connected.metrics.clone();
        set_metrics(&metrics_slot, &metrics);
        tracing::info!(            server = %connected.server,
            connect_ms = t0.elapsed().as_secs_f64() * 1000.0,
            "connection established"
        );
        let desktop = (
            connected.result.desktop_size.width,
            connected.result.desktop_size.height,
        );
        // 远端像素层：窗口线程拿这一份，网络线程拿 tap 里那一份。
        let tap = RemoteTap::spawn(u32::from(desktop.0), u32::from(desktop.1));
        let layer = tap.as_ref().map(|t| t.layer.clone());
        signal.notify();
        let _ = ui.send(UiMsg::Connected {
            server: connected.server.clone(),
            tls_version: connected.tls.version.clone(),
            chain: connected.tls.chain_len,
            fingerprint16: connected.tls.fingerprint.chars().take(16).collect(),
            desktop,
            nla: connected.nla.is_some(),
            layer: layer.clone(),
        });

        let metrics = connected.metrics.clone();
        let (hub, _ends, out_rx) = connected.channels(ChanCfg::default());
        let session_cancel = CancellationToken::new();
        let cfg_session = connected.session_cfg();
        let (mut handle, mut io) = session_io(&cfg_session, metrics.clone(), session_cancel.clone());
        // DisplayControl 的通道号只有服务端发 Create 时才定下来，会话循环要拿这一份。
        io.display_chan = connected.display.clone();

        // 有远端像素层就挂上去（`--host` 路径）；没有则留 `None`，窗口画本地图案。
        match tap {
            Some(t) => {
                io.tap = Some(Box::new(t));
                tracing::info!(desktop = %format!("{}x{}", desktop.0, desktop.1), "remote pixel tap attached");
            }
            None => tracing::info!("no remote pixel layer; window keeps the local test pattern"),
        }
        let runner = run_session(
            connected.framed,
            connected.result,
            cfg_session,
            hub,
            out_rx,
            io,
            metrics.clone(),
            session_cancel.clone(),
        );
        let mut task = tokio::spawn(runner);

        let mut stat_tick = tokio::time::interval(Duration::from_millis(500));
        stat_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let reason = loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break "local shutdown".to_string(),
                cmd = ctrl.recv() => match cmd {
                    Some(CtrlMsg::Input(evs)) => {
                        if handle.input.send(evs).await.is_err() {
                            break "session input closed".to_string();
                        }
                    }
                    Some(CtrlMsg::Resize { width, height, dpi }) => {
                        // 会话循环自己会查通道有没有协商出来，这里只负责投递。
                        if let Err(e) = handle.display.try_send(DisplayReq { width, height, dpi }) {
                            tracing::debug!(error = %e, "display request dropped");
                        }
                    }
                    Some(CtrlMsg::Shutdown) | None => {
                        session_cancel.cancel();
                        break "local shutdown".to_string();
                    }
                },
                ev = handle.events.recv() => match ev {
                    Some(SessionEvent::Graphics(_rect)) => {
                        // 像素由 `RemoteTap` 写进共享帧缓冲，这里只唤醒窗口重绘。
                        signal.notify();
                    }
                    Some(SessionEvent::Terminate(msg)) => break format!("server terminated: {msg}"),
                    Some(SessionEvent::DeactivateAll) => signal.notify(),
                    Some(SessionEvent::Resized { width, height }) => {
                        let _ = ui.send(UiMsg::Desktop { width, height });
                        signal.notify();
                    }
                    Some(_) => {}
                    None => break "session event stream closed".to_string(),
                },
                _ = stat_tick.tick() => {
                    tracing::debug!(metrics = %metrics.snap().one_line(), "session metrics");
                }
                r = &mut task => {
                    match r {
                        Ok(Ok(())) => break "session finished".to_string(),
                        Ok(Err(e)) => break describe(&e),
                        Err(e) => break format!("session task: {e}"),
                    }
                }
            }
        };
        session_cancel.cancel();
        let _ = ui.send(UiMsg::Closed(reason));
        // 会话自己结束（服务端断开/协议错）时也要叫醒主线程。
        notify_ui(&signal);
    });
}

/// 写指标槽；锁中毒时放弃（指标只是 HUD）。
fn set_metrics(slot: &Arc<Mutex<Option<NetMetrics>>>, m: &NetMetrics) {
    if let Ok(mut g) = slot.lock() {
        *g = Some(m.clone());
    }
}

/// 叫醒主线程；`signal.notify` 已经处理了没有 proxy 的情况。
fn notify_ui(signal: &FrameSignal) {
    signal.notify();
}

/// 网络错误压成一行（保留阶段与分类）。
fn describe(e: &rusttsc_net::NetError) -> String {
    let kind = if e.is_security() {
        "security"
    } else if e.is_credential() {
        "credential"
    } else if e.retryable() {
        "retryable"
    } else {
        "fatal"
    };
    let stage = e.stage().map(|s| s.as_str()).unwrap_or("unknown");
    format!("[{kind}/{stage}] {e}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> SessionConfig {
        SessionConfig {
            host: "10.0.0.5".into(),
            port: 3389,
            user: "bee".into(),
            password: "s3cret".into(),
            domain: Some("RUSTTSC".into()),
            desktop: (1280, 800),
            require_tls13: false,
            nla: true,
            cert: CertPolicy::Strict,
            dynamic_resolution: true,
        }
    }

    #[test]
    fn config_maps_onto_connect_opts() {
        let o = cfg().to_opts();
        assert_eq!(o.dial.host, "10.0.0.5");
        assert_eq!(o.dial.port, 3389);
        assert_eq!(o.user, "bee");
        assert_eq!(o.password_str(), "s3cret");
        assert_eq!(o.desktop, (1280, 800));
        assert_eq!(o.domain.as_deref(), Some("RUSTTSC"));
        assert!(o.enable_credssp);
        assert_eq!(o.tls.policy, CertPolicy::Strict);
    }

    #[test]
    fn nla_off_flips_to_tls_logon() {
        let mut c = cfg();
        c.nla = false;
        let o = c.to_opts();
        assert!(!o.enable_credssp);
        assert!(o.enable_tls);
    }

    #[test]
    fn tls13_requirement_is_passed_through() {
        let mut c = cfg();
        c.require_tls13 = true;
        assert!(c.to_opts().tls.require_tls13);
    }

    #[test]
    fn missing_password_is_detected() {
        let mut c = cfg();
        c.password.clear();
        assert!(c.missing_password());
        c.user.clear();
        assert!(!c.missing_password(), "anonymous has nothing to send");
    }

    #[test]
    fn label_is_host_port() {
        assert_eq!(cfg().label(), "10.0.0.5:3389");
    }

    #[test]
    fn net_errors_keep_their_stage_and_class() {
        let e = rusttsc_net::NetError::NlaCredential("bad password".into());
        let d = describe(&e);
        assert!(d.contains("credential"), "{d}");
        assert!(d.starts_with('['), "{d}");
    }

    /// 连上之后窗口线程拿到的层与网络线程挂上去的是同一份像素与计数。
    #[test]
    fn the_connected_layer_shares_one_frame_with_the_tap() {        let tap = RemoteTap::spawn(64, 32).expect("layer");
        let layer = tap.layer.clone();
        assert!(Arc::ptr_eq(&layer.frame, &tap.layer.frame));
        assert!(Arc::ptr_eq(&layer.sink, &tap.layer.sink));
        assert_eq!(layer.frame.size(), Some((64, 32)));
        assert_eq!(layer.sink.frames(), 0);
    }

    /// 颜色深、只挂到 `SessionIo.tap` 上就不怕类型不匹配。
    #[test]
    fn the_tap_is_a_boxed_net_frame_tap() {
        let tap = RemoteTap::spawn(8, 8).expect("layer");
        let boxed: Box<dyn rusttsc_net::session::FrameTap + Send> = Box::new(tap);
        let io = rusttsc_net::session::SessionIo {
            tap: Some(boxed),
            ..Default::default()
        };
        assert!(io.tap.is_some());
    }

    /// 一段 90 次 Resized 的拖动（约 1.4 秒）经节流后只推少数几条请求进会话。
    #[test]
    fn a_window_drag_is_throttled_before_reaching_the_session() {
        let (mut b, mut rx) = SessionBridge::for_test(true);
        let t0 = Instant::now();
        let mut pushed = 0;
        for i in 0..90u32 {
            let now = t0 + Duration::from_millis(u64::from(i) * 16);
            if b.request_resize(900 + i, 600, 96, now) {
                pushed += 1;
            }
            if b.flush_resize(now, 96) {
                pushed += 1;
            }
        }
        assert!(
            (4..=8).contains(&pushed),
            "90 次 Resized 只该产生个位数请求，实际 {pushed}"
        );

        let mut got = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            got.push(msg);
        }
        assert_eq!(got.len(), pushed, "发出去几条，控制队列里就该有几条");
        match &got[0] {
            CtrlMsg::Resize {
                width,
                height,
                dpi,
            } => assert_eq!((*width, *height, *dpi), (900, 600, 96), "第一次必须立刻发"),
            other => panic!("unexpected {other:?}"),
        }

        // 松手后还能补发一次最后一次尺寸。
        let after = t0 + Duration::from_secs(10);
        assert!(b.flush_resize(after, 96));
        let last = rx.try_recv().unwrap();
        match last {
            CtrlMsg::Resize { width, height, .. } => assert_eq!((width, height), (989, 600)),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// `display.dynamic_resolution` 关掉时一条尺寸请求都不发。
    #[test]
    fn dynamic_resolution_off_sends_nothing() {
        let (mut b, mut rx) = SessionBridge::for_test(false);
        let t0 = Instant::now();
        for i in 0..60u32 {
            let now = t0 + Duration::from_millis(u64::from(i) * 16);
            assert!(!b.request_resize(900 + i, 600, 96, now));
            assert!(!b.flush_resize(now, 96));
        }
        assert!(rx.try_recv().is_err(), "关掉开关不许发尺寸请求");
    }

    /// 尺寸没变就不重复发，省得服务端被同一尺寸刷。
    #[test]
    fn the_same_size_is_never_pushed_twice() {
        let (mut b, mut rx) = SessionBridge::for_test(true);
        let t0 = Instant::now();
        assert!(b.request_resize(1280, 800, 96, t0));
        for i in 1..20u64 {
            assert!(!b.request_resize(1280, 800, 96, t0 + Duration::from_millis(i * 50)));
        }
        assert!(!b.flush_resize(t0 + Duration::from_secs(5), 96));
        assert!(matches!(
            rx.try_recv().unwrap(),
            CtrlMsg::Resize {
                width: 1280,
                height: 800,
                ..
            }
        ));
        assert!(rx.try_recv().is_err());
    }
}
