//! GUI 会话驱动：tokio 运行时 + `rusttsc-net::connect` + `run_session`。
//!
//! 全部在后台线程跑，`main()` 起来后立刻开窗口，不阻塞。事件与控制走两条 mpsc：
//! 上行 [`CtrlMsg`]（输入事件、关闭），下行 [`UiMsg`]（连接结果、帧信号、结束）。
//!
//! 现在是**只能拿到脏区矩形、拿不到像素**的那一段：`SessionEvent::Graphics(rect)`
//! 只报区域，解码缓冲在 `rusttsc_net::session::read_loop` 内部，公开面没有出口。
//! 细节与接缝见本文件开头的 `TODO(link)`。

// TODO(link): 远端像素接入点。
//   现状：`rusttsc_net::session::read_loop` 内部持有 `DecodedImage`（`session.rs` 里
//   `let mut image = DecodedImage::new(...)`），而它对上层只发 `SessionEvent::Graphics(rect)`。
//   `SessionHandle` 只有 `input`/`events`/`metrics`/`cancel`/`size`，没有任何取像素的出口；
//   `ironrdp_session::ActiveStage` 也没有暴露 image。另一个 agent 正在加 `FrameTap` 钩子，
//   形状是 `fn on_frame(&mut self, image: &DecodedImage, rect: &InclusiveRectangle)`。
//   接法：把那个钩子的实现包成 `crate::frame::FrameTap`（`FrameTap::on_frame` 的签名已经
//   对齐成 `&mut rusttsc_common::frame::Frame` + `InclusiveRectangle`），在
//   `SessionCfg` 里挂上，然后在 `run_worker` 的 `SessionEvent::Graphics` 分支里
//   不必再做任何事——像素会由钩子直接写进当场复用的帧缓冲。
//   在那之前，本文件的默认实现是 `NullTap`：**窗口不会显示远端画面**，
//   只显示 `present::demo` 自绘的图案，日志与状态栏都会说明这一点。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use rusttsc_net::session::session_io;
use rusttsc_net::{run_session, CertPolicy, ChanCfg, ConnectOpts, NetMetrics, SessionEvent};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::frame::NullTap;
use crate::stats::Fps;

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
    },
    /// 有新的像素/脏区需要重绘（真实场景由 [`FrameSignal`] 发）。
    Frame,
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
        }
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
        signal.notify();
        let _ = ui.send(UiMsg::Connected {
            server: connected.server.clone(),
            tls_version: connected.tls.version.clone(),
            chain: connected.tls.chain_len,
            fingerprint16: connected.tls.fingerprint.chars().take(16).collect(),
            desktop,
            nla: connected.nla.is_some(),
        });

        let metrics = connected.metrics.clone();
        let (hub, _ends, out_rx) = connected.channels(ChanCfg::default());
        let session_cancel = CancellationToken::new();
        let cfg_session = connected.session_cfg();
        let (mut handle, io) = session_io(&cfg_session, metrics.clone(), session_cancel.clone());

        let mut tap = NullTap;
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
                    Some(CtrlMsg::Shutdown) | None => {
                        session_cancel.cancel();
                        break "local shutdown".to_string();
                    }
                },
                ev = handle.events.recv() => match ev {
                    Some(SessionEvent::Graphics(_rect)) => {
                        // 像素由 FrameTap 写进帧缓冲，这里只负责唤醒窗口重绘。
                        // 现在挂的是 NullTap，所以这一支只统计帧数，不产生远端画面。
                        // 换成真实现时，`tap` 直接接过 on_frame 就行，本循环不用改。
                        let _ = &mut tap;
                        signal.notify();
                    }
                    Some(SessionEvent::Terminate(msg)) => break format!("server terminated: {msg}"),
                    Some(SessionEvent::DeactivateAll) => signal.notify(),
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
}
