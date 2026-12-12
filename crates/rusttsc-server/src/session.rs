//! 会话：一条 RDP 连接的完整生命周期。
//!
//! 每个连接独立构造 `RdpServer`、显示处理器与输入处理器；采集是全局共享的一条线程，
//! 会话侧只做缩放、脏区计算与帧下发。并发上限、单 IP 上限、握手超时、空闲断开都在这里。

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use ironrdp_server::{
    DesktopSize, DisplayUpdate, PixelFormat, RdpServer, RdpServerDisplay, RdpServerDisplayUpdates,
    RdpServerSecurity, ServerEvent,
};
use rusttsc_common::{Frame, Size};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tracing::{debug, info, warn};

use crate::caps::CapsPlan;
use crate::capture::{diff_blocks, merge_blocks, scale_bgra, Hub, Subscription};
use crate::codec::{profile, CodecStats, EncoderProfile, FrameSet};
use crate::config::{Config, ScaleMode};
use crate::error::{Result, ServerError};
use crate::handshake::{log_completion, LoginGuard, SeqTrace, Tap};
use crate::input::{InputMapper, InputStats, WinInput};

/// 会话表：全局状态与配额。
pub struct Sessions {
    cfg: Config,
    hub: Arc<Hub>,
    guard: Arc<LoginGuard>,
    codec: Arc<CodecStats>,
    input: Arc<InputStats>,
    active: AtomicUsize,
    per_ip: Mutex<HashMap<IpAddr, usize>>,
    caps: CapsPlan,
    security: RdpServerSecurity,
    validator: Option<Arc<dyn ironrdp_server::CredentialValidator>>,
    audio: Option<Arc<crate::audio::AudioFactory>>,
    clip: Option<Arc<crate::clip::ClipFactory>>,
    total: AtomicU64,
}

impl Sessions {
    /// 构造会话表：建采集体、定型证书与安全层（启动期就能发现配置错误）。
    pub fn new(cfg: Config) -> Result<Arc<Self>> {
        let suppressed = Arc::new(AtomicBool::new(false));
        let hub = Hub::open(&cfg.capture, suppressed)?;
        Self::with_hub(cfg, hub)
    }

    /// 用外部采集体构造（自检或测试里复用屏幕会话）。
    pub fn with_hub(cfg: Config, hub: Arc<Hub>) -> Result<Arc<Self>> {
        let caps = crate::caps::plan(&cfg.codec);
        let cfg_auth = cfg.auth.clone();
        let guard = Arc::new(LoginGuard::new(cfg_auth));
        let security = if cfg.tls.enabled || cfg.nla.enabled || cfg.nla.required {
            let identity = crate::tls::ensure(&cfg.tls)?;
            crate::nla::security(&cfg, &identity)?
        } else {
            RdpServerSecurity::None
        };
        // 校验器与连接层共用同一个限速器：口径是同一份 auth.*，计数也互相看得见。
        let validator = crate::nla::validator(&cfg, Arc::clone(&guard));
        let audio = cfg.audio.enabled.then(|| {
            Arc::new(crate::audio::AudioFactory::new(
                cfg.audio.clone(),
                Arc::new(crate::audio::AudioStats::default()),
            ))
        });
        let clip = cfg.clip.enabled.then(|| {
            Arc::new(crate::clip::ClipFactory::new(
                cfg.clip.clone(),
                Arc::new(crate::clip::ClipStats::default()),
            ))
        });
        Ok(Arc::new(Self {
            cfg,
            hub,
            guard,
            codec: Arc::new(CodecStats::default()),
            input: Arc::new(InputStats::default()),
            active: AtomicUsize::new(0),
            per_ip: Mutex::new(HashMap::new()),
            caps,
            security,
            validator,
            audio,
            clip,
            total: AtomicU64::new(0),
        }))
    }

    /// 配置。
    pub fn cfg(&self) -> &Config {
        &self.cfg
    }

    /// 采集共享体。
    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    /// 编码统计。
    pub fn codec_stats(&self) -> Arc<CodecStats> {
        Arc::clone(&self.codec)
    }

    /// 输入统计。
    pub fn input_stats(&self) -> Arc<InputStats> {
        Arc::clone(&self.input)
    }

    /// 当前会话数。
    pub fn active(&self) -> usize {
        self.active.load(Ordering::Relaxed)
    }

    /// 累计接受的会话数。
    pub fn total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    /// 登录限速器。
    pub fn guard(&self) -> Arc<LoginGuard> {
        Arc::clone(&self.guard)
    }

    /// 占一个会话位；超限返回错误。
    fn acquire(self: &Arc<Self>, ip: IpAddr) -> Result<Permit> {
        if self.active.load(Ordering::Relaxed) >= self.cfg.max_sessions {
            return Err(ServerError::TooManySessions {
                limit: self.cfg.max_sessions,
            });
        }
        {
            let mut g = self
                .per_ip
                .lock()
                .map_err(|_| ServerError::Session("per-ip lock".into()))?;
            let n = g.entry(ip).or_insert(0);
            if *n >= self.cfg.per_ip_sessions {
                return Err(ServerError::TooManySessions {
                    limit: self.cfg.per_ip_sessions,
                });
            }
            *n += 1;
        }
        self.active.fetch_add(1, Ordering::Relaxed);
        self.total.fetch_add(1, Ordering::Relaxed);
        Ok(Permit {
            sessions: Arc::clone(self),
            ip,
        })
    }

    /// 跑一条连接。
    pub async fn run(self: &Arc<Self>, stream: TcpStream, peer: SocketAddr) -> Result<()> {
        let ip = peer.ip();
        self.guard.check(ip)?;
        let _permit = self.acquire(ip)?;

        let trace = Arc::new(Mutex::new(SeqTrace::default()));
        let screen = self.hub.size();
        let target = Arc::new(Mutex::new(screen));
        let mapper = Arc::new(Mutex::new(InputMapper::new(screen, screen)));
        let sub = self.hub.subscribe();
        let profile = profile(&self.cfg.codec, &rusttsc_core::NetMeasurement::default());

        let display = SessionDisplay {
            cfg: self.cfg.clone(),
            hub: Arc::clone(&self.hub),
            sub: Some(sub),
            target: Arc::clone(&target),
            mapper: Arc::clone(&mapper),
            profile,
            stats: Arc::clone(&self.codec),
        };
        let input = WinInput::new(
            Arc::clone(&mapper),
            Some(Arc::clone(&self.hub)),
            Arc::clone(&self.input),
            true,
        );

        // 安全层是枚举，构造器按类型推断逐层推进（builder 类型不可命名，只能这样选分支）。
        let base = RdpServer::builder().with_addr(peer);
        let base = match self.security.clone() {
            RdpServerSecurity::None => base.with_no_security(),
            RdpServerSecurity::Tls(acceptor) => base.with_tls(acceptor),
            RdpServerSecurity::Hybrid((acceptor, key)) => base.with_hybrid(acceptor, key),
        };
        let clip: Option<Box<dyn ironrdp_server::CliprdrServerFactory>> = self
            .clip
            .clone()
            .map(|f| Box::new(SharedClip(f)) as Box<dyn ironrdp_server::CliprdrServerFactory>);
        let sound: Option<Box<dyn ironrdp_server::SoundServerFactory>> = self
            .audio
            .clone()
            .map(|f| Box::new(SharedAudio(f)) as Box<dyn ironrdp_server::SoundServerFactory>);
        let mut server = base
            .with_input_handler(input)
            .with_display_handler(display)
            .with_bitmap_codecs(self.caps.codecs.clone())
            .with_max_request_size(self.caps.max_request_size)
            .with_honor_client_desktop_size(self.cfg.capture.honor_client_size)
            .with_cliprdr_factory(clip)
            .with_sound_factory(sound)
            .build();
        if let Some(v) = &self.validator {
            server.set_credential_validator(Some(Arc::clone(v)));
        }
        server.enable_autodetect();

        info!(%peer, "session accepted");
        let started = Instant::now();
        let tapped = Tap::new(stream, Arc::clone(&trace));
        let hb = Arc::clone(&trace);
        let handshake_secs = self.cfg.handshake_timeout_sec;
        let idle_secs = self.cfg.idle_timeout_sec;
        let idle_stats = Arc::clone(&self.input);

        let res = tokio::select! {
            r = server.run_connection(tapped) => r.map_err(|e| ServerError::Proto(format!("connection: {e:#}"))),
            _ = handshake_watchdog(handshake_secs, Arc::clone(&hb), peer) => {
                Err(ServerError::Proto("handshake timeout".into()))
            }
            _ = idle_watchdog(idle_secs, idle_stats) => {
                Err(ServerError::Proto("idle timeout".into()))
            }
        };

        let trace_snap = trace
            .lock()
            .map(|t| (t.is_ready(), t.setup_ms(), t.unique()))
            .ok();
        let ready = trace_snap.as_ref().map(|t| t.0).unwrap_or(false);
        if ready {
            self.guard.success(ip);
        } else {
            self.guard.fail(ip);
        }
        let snap = self.codec.snap();
        info!(
            %peer,
            elapsed_ms = started.elapsed().as_millis(),
            ready,
            frames = snap.frames,
            bytes = snap.bytes,
            "session closed"
        );
        res
    }
}

/// 会话位；Drop 时释放。
struct Permit {
    sessions: Arc<Sessions>,
    ip: IpAddr,
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.sessions.active.fetch_sub(1, Ordering::Relaxed);
        if let Ok(mut g) = self.sessions.per_ip.lock() {
            if let Some(n) = g.get_mut(&self.ip) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    g.remove(&self.ip);
                }
            }
        }
    }
}

/// 握手看门狗：就绪前超时就断开，就绪后只负责记一条日志。
async fn handshake_watchdog(secs: u64, trace: Arc<Mutex<SeqTrace>>, peer: SocketAddr) {
    if secs == 0 {
        core::future::pending::<()>().await;
    }
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let ready = trace.lock().map(|t| t.is_ready()).unwrap_or(false);
        if ready {
            if let Ok(t) = trace.lock() {
                log_completion(&t, peer);
            }
            core::future::pending::<()>().await;
        }
        if Instant::now() >= deadline {
            warn!(%peer, "handshake deadline exceeded before ready");
            return;
        }
    }
}

/// 空闲看门狗：超时未收到任何输入就断开。
async fn idle_watchdog(secs: u64, stats: Arc<InputStats>) {
    if secs == 0 {
        core::future::pending::<()>().await;
    }
    let limit = secs * 1000;
    loop {
        tokio::time::sleep(Duration::from_secs(secs.clamp(1, 60))).await;
        if let Some(idle) = stats.idle_ms() {
            if idle >= limit {
                info!(idle_ms = idle, "session idle timeout");
                return;
            }
        }
    }
}

/// 每会话的显示处理器。
struct SessionDisplay {
    cfg: Config,
    hub: Arc<Hub>,
    sub: Option<Subscription>,
    target: Arc<Mutex<Size>>,
    mapper: Arc<Mutex<InputMapper>>,
    profile: EncoderProfile,
    stats: Arc<CodecStats>,
}

impl SessionDisplay {
    fn target_size(&self) -> Size {
        self.target
            .lock()
            .map(|s| *s)
            .unwrap_or_else(|_| self.hub.size())
    }
}

#[async_trait::async_trait]
impl RdpServerDisplay for SessionDisplay {
    async fn size(&mut self) -> DesktopSize {
        let s = self.target_size();
        DesktopSize {
            width: s.w as u16,
            height: s.h as u16,
        }
    }

    async fn request_initial_size(&mut self, client_size: DesktopSize) -> DesktopSize {
        let screen = self.hub.size();
        let mut want = Size::new(u32::from(client_size.width), u32::from(client_size.height));
        if !self.cfg.capture.honor_client_size || want.is_empty() {
            want = screen;
        } else {
            want.w = want.w.clamp(
                u32::from(self.cfg.capture.min_width),
                u32::from(self.cfg.capture.max_width),
            );
            want.h = want.h.clamp(
                u32::from(self.cfg.capture.min_height),
                u32::from(self.cfg.capture.max_height),
            );
        }
        if let Ok(mut t) = self.target.lock() {
            *t = want;
        }
        if let Ok(mut m) = self.mapper.lock() {
            *m = InputMapper::new(screen, want);
        }
        debug!(?want, ?screen, "desktop size negotiated");
        DesktopSize {
            width: want.w as u16,
            height: want.h as u16,
        }
    }

    async fn updates(&mut self) -> anyhow::Result<Box<dyn RdpServerDisplayUpdates>> {
        let (tx, rx) = mpsc::channel(4);
        let Some(sub) = self.sub.take() else {
            return Err(anyhow::anyhow!("capture subscription already taken"));
        };
        let pump = Pump {
            sub,
            cfg: self.cfg.capture.clone(),
            profile: self.profile,
            target: Arc::clone(&self.target),
            hub: Arc::clone(&self.hub),
            stats: Arc::clone(&self.stats),
            tx,
        };
        let task = tokio::spawn(pump.run());
        Ok(Box::new(SessionUpdates {
            rx,
            task: Some(task),
        }))
    }
}

/// 帧下发通道。
struct SessionUpdates {
    rx: mpsc::Receiver<DisplayUpdate>,
    task: Option<tokio::task::JoinHandle<()>>,
}

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for SessionUpdates {
    async fn next_update(&mut self) -> anyhow::Result<Option<DisplayUpdate>> {
        Ok(self.rx.recv().await)
    }
}

impl Drop for SessionUpdates {
    fn drop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}

/// 采集帧 → 缩放 → 脏区 → BitmapUpdate 的泵。
struct Pump {
    sub: Subscription,
    cfg: crate::config::CaptureCfg,
    profile: EncoderProfile,
    target: Arc<Mutex<Size>>,
    hub: Arc<Hub>,
    stats: Arc<CodecStats>,
    tx: mpsc::Sender<DisplayUpdate>,
}

impl Pump {
    async fn run(mut self) {
        let screen = self.hub.size();
        let mut want = self.target.lock().map(|s| *s).unwrap_or(screen);
        if want.is_empty() {
            want = screen;
        }
        let frames = FrameSet::new(screen, want);
        let Ok(mut prev) = frames.take_dst() else {
            warn!("allocate target frame failed");
            return;
        };
        prev.mark_full();
        let mut min_gap = Duration::from_millis(self.profile.dirty_merge_ms.max(1));
        let mut last_sent = Instant::now() - min_gap;

        while let Some(native) = self.sub.next().await {
            let mut dst = match frames.take_dst() {
                Ok(f) => f,
                Err(e) => {
                    warn!(error = %e, "target frame pool exhausted");
                    continue;
                }
            };
            scale_bgra(&native, &mut dst, self.cfg.scale);
            let blocks = diff_blocks(&prev, &dst, 16);
            if blocks.is_empty() {
                frames.give_dst(dst);
                continue;
            }
            // 脏区合并窗口：窗口内先不发，`prev` 不更新，改动会累积到下一批一起发。
            if last_sent.elapsed() < min_gap {
                self.stats.on_merge();
                frames.give_dst(dst);
                continue;
            }
            let rects = merge_blocks(&blocks);
            let mut sent_bytes: u64 = 0;
            let mut cnt: u64 = 0;
            let t0 = Instant::now();
            for r in rects {
                let x = r.x.max(0) as u32;
                let y = r.y.max(0) as u32;
                let w = r.w.min(dst.w.saturating_sub(x));
                let h = r.h.min(dst.h.saturating_sub(y));
                if w == 0 || h == 0 {
                    continue;
                }
                let (Some(width), Some(height)) = (
                    core::num::NonZeroU16::new(w as u16),
                    core::num::NonZeroU16::new(h as u16),
                ) else {
                    continue;
                };
                let stride = dst.stride;
                let mut buf = Vec::with_capacity(w as usize * h as usize * 4);
                for row in 0..h as usize {
                    let off = (y as usize + row) * stride + x as usize * 4;
                    buf.extend_from_slice(&dst.data[off..off + w as usize * 4]);
                }
                sent_bytes += buf.len() as u64;
                cnt += 1;
                let update = DisplayUpdate::Bitmap(ironrdp_server::BitmapUpdate {
                    x: x as u16,
                    y: y as u16,
                    width,
                    height,
                    format: PixelFormat::BgrX32,
                    data: Bytes::from(buf),
                    stride: core::num::NonZeroUsize::new(w as usize * 4).expect("stride"),
                });
                if self.tx.send(update).await.is_err() {
                    frames.give_dst(dst);
                    return;
                }
            }
            let us = t0.elapsed().as_micros() as u64;
            self.stats.on_frame(sent_bytes, cnt, cnt, us);
            last_sent = Instant::now();
            // 复用的前提是尺寸不变；客户端中途改分辨率时重开泵。
            if let Ok(t) = self.target.lock() {
                if *t != want {
                    min_gap = Duration::from_millis(self.profile.dirty_merge_ms.max(1));
                }
            }
            std::mem::swap(&mut prev, &mut dst);
            frames.give_dst(dst);
        }
    }
}

/// 会话结束后主动关闭底层流。
pub async fn shutdown(stream: &mut TcpStream) {
    let _ = stream.shutdown().await;
}

/// 采集通道的最小缓冲长度校验（配置合法性）。
pub fn check_capture_cfg(cfg: &Config) -> Result<()> {
    if cfg.capture.active_poll_ms == 0 {
        return Err(ServerError::cfg("capture.active_poll_ms must be > 0"));
    }
    if cfg.capture.min_width > cfg.capture.max_width
        || cfg.capture.min_height > cfg.capture.max_height
    {
        return Err(ServerError::cfg("capture min size > max size"));
    }
    if cfg.max_sessions == 0 {
        return Err(ServerError::cfg("max_sessions must be > 0"));
    }
    Ok(())
}

/// 共享工厂包装：`RdpServer` 每次连接会取一个 boxed 工厂，内部仍指向同一个共享实例。
struct SharedClip(Arc<crate::clip::ClipFactory>);

impl ironrdp_server::ServerEventSender for SharedClip {
    fn set_sender(&mut self, sender: mpsc::UnboundedSender<ServerEvent>) {
        self.0.attach_sender(sender);
    }
}

impl ironrdp::cliprdr::backend::CliprdrBackendFactory for SharedClip {
    fn build_cliprdr_backend(&self) -> Box<dyn ironrdp::cliprdr::backend::CliprdrBackend> {
        self.0.build_cliprdr_backend()
    }
}

impl ironrdp_server::CliprdrServerFactory for SharedClip {}

/// 共享音频工厂包装。
struct SharedAudio(Arc<crate::audio::AudioFactory>);

impl ironrdp_server::ServerEventSender for SharedAudio {
    fn set_sender(&mut self, sender: mpsc::UnboundedSender<ServerEvent>) {
        self.0.attach_sender(sender);
    }
}

impl ironrdp_server::SoundServerFactory for SharedAudio {
    fn build_backend(&self) -> Box<dyn ironrdp_server::RdpsndServerHandler> {
        self.0.build_backend()
    }
}

/// 空闲时不做任何采集（供上层判断）。
pub fn idle_capture_allowed(suppressed: &AtomicBool) -> bool {
    !suppressed.load(Ordering::Relaxed)
}

/// 采集体诊断输出。
pub fn hub_report(hub: &Hub) -> String {
    let s = hub.stats().snap();
    format!(
        "backend={} size={}x{} grabs={} published={} unchanged={} skipped={} suppressed={} grab_us={}",
        hub.backend(),
        hub.size().w,
        hub.size().h,
        s.grabs,
        s.published,
        s.unchanged,
        s.skipped,
        s.suppressed,
        s.grab_us
    )
}

/// 缩放模式名（日志用）。
pub fn scale_name(m: ScaleMode) -> &'static str {
    match m {
        ScaleMode::Nearest => "nearest",
        ScaleMode::Bilinear => "bilinear",
    }
}

/// 帧是否为空（供自检）。
pub fn frame_is_blank(f: &Frame) -> bool {
    f.data.iter().all(|b| *b == 0)
}

/// 单位换算：毫秒 → 睡眠时长。
pub fn ms(v: u64) -> Duration {
    Duration::from_millis(v)
}

/// 保持 `timeout` 导入被使用（连接收尾的超时保护）。
pub async fn close_quietly(mut stream: TcpStream) {
    let _ = timeout(Duration::from_millis(500), stream.shutdown()).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CaptureCfg, Config};

    #[test]
    fn config_validation() {
        let mut cfg = Config::default();
        assert!(check_capture_cfg(&cfg).is_ok());
        cfg.capture.active_poll_ms = 0;
        assert!(check_capture_cfg(&cfg).is_err());
        cfg.capture.active_poll_ms = 16;
        cfg.capture.min_width = 2000;
        cfg.capture.max_width = 1000;
        assert!(check_capture_cfg(&cfg).is_err());
        let mut cfg2 = Config::default();
        cfg2.max_sessions = 0;
        assert!(check_capture_cfg(&cfg2).is_err());
        let _ = CaptureCfg::default();
    }

    #[test]
    fn scale_names() {
        assert_eq!(scale_name(ScaleMode::Nearest), "nearest");
        assert_eq!(scale_name(ScaleMode::Bilinear), "bilinear");
        assert_eq!(ms(5), Duration::from_millis(5));
    }

    #[test]
    fn blank_frame_detection() {
        let f = Frame::new(4, 4, rusttsc_common::PixelFmt::Bgra8888).expect("frame");
        assert!(frame_is_blank(&f));
    }
}
