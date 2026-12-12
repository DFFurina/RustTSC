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
use ironrdp_displaycontrol::pdu::DisplayControlMonitorLayout;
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
use crate::capture::{scale_bgra, Hub, RectScratch, Subscription};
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
    // 存具体型别：会话收尾要读 `rejected()`，trait 对象上看不到这个方法。
    validator: Option<Arc<crate::auth::ServerAuth>>,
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

        // 凭据拒绝世代基线。会话收尾用它算「本会话期间有没有被拒」——
        // 差值为 0 就说明这条连接没被凭据挡住（可能是看门狗超时或协议错误）。
        let rejects_at_start = self.validator.as_ref().map(|v| v.rejects()).unwrap_or(0);

        let trace = Arc::new(Mutex::new(SeqTrace::default()));
        let screen = self.hub.size();
        let target = Arc::new(Mutex::new(screen));
        let mapper = Arc::new(Mutex::new(InputMapper::new(screen, screen)));
        let profile = profile(&self.cfg.codec, &rusttsc_core::NetMeasurement::default());

        let display = SessionDisplay {
            cfg: self.cfg.clone(),
            hub: Arc::clone(&self.hub),
            target: Arc::clone(&target),
            mapper: Arc::clone(&mapper),
            profile,
            stats: Arc::clone(&self.codec),
            trace: Arc::clone(&trace),
            up_tx: None,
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
            server.set_credential_validator(Some(
                Arc::clone(v) as Arc<dyn ironrdp_server::CredentialValidator>
            ));
        }
        // HYBRID/HYBRID_EX 的 CredSSP 要用「预置凭据」作答，这份凭据必须落在 server 上：
        // `run_connection` 内部用 `Acceptor::new(.., self.creds)` 构造 acceptor，acceptor 再
        // 把它交给 `CredSSP`，所以必须在 `run_connection` 之前设好，否则 acceptor 报
        // `no credentials while doing credssp`。走事件循环来不及（事件在 await 期间收不到）。
        let auth = crate::nla::configured_account(&self.cfg);
        server.set_credentials(auth);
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
        // 登录失败只在凭据**真的被拒**时记账。
        //
        // 看门狗超时（TLS 下嗅探看不穿造成的假未就绪）、协议错误、空闲断开都不算：
        // 实测里正常用户被掐 5 次就锁 5 分钟，而且成功也不清零。
        //
        // 判据是**世代差值**，不是「当前是否处于被拒状态」：`ServerAuth` 全体会话共享
        // 一份，用一个布尔标志的话，一个客户端的坏凭据会把别的会话也记成失败。
        // `rejects_at_start` 是本会话开始前取的基线。
        let rejected = self
            .validator
            .as_ref()
            .map(|v| v.rejected_since(rejects_at_start))
            .unwrap_or(false);
        let verdict = if rejected {
            self.guard.fail(ip);
            "rejected"
        } else if ready {
            self.guard.success(ip);
            "ok"
        } else {
            debug!(%peer, "session not ready and no credential rejection: not counted as a login failure");
            "incomplete"
        };
        let snap = self.codec.snap();
        info!(
            %peer,
            elapsed_ms = started.elapsed().as_millis(),
            ready,
            rejected,
            verdict,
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
///
/// 「就绪」有两个来源，任一成立即算：
/// 1. `SeqTrace::is_ready()` 被直接标记（服务端发出第一帧位图时，见 `next_update`）——
///    这是权威信号；
/// 2. 嗅探认出了完整的握手阶段序列——只在明文（不开 TLS）时有效，留作诊断。
///
/// 关键：**超时不等于失败**。TLS 一开，出站流上就是密文，嗅探永远看不穿，但会话可能
/// 完全健康。所以只有「嗅探没认出 + 服务端几乎没往对端写过任何东西」才算真卡住；
/// 有字节在流动就只记一条日志放行。第三方客户端实测过这条：健康会话被 15 秒看门狗
/// 杀掉，日志写的是 `ready=false`。
async fn handshake_watchdog(secs: u64, trace: Arc<Mutex<SeqTrace>>, peer: SocketAddr) {
    if secs == 0 {
        core::future::pending::<()>().await;
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (ready, bytes) = trace
            .lock()
            .map(|t| (t.is_ready(), t.bytes_seen()))
            .unwrap_or((false, 0));
        if ready {
            if let Ok(t) = trace.lock() {
                log_completion(&t, peer);
            }
            core::future::pending::<()>().await;
            return;
        }
        if Instant::now() >= deadline {
            if bytes > 0 {
                debug!(
                    %peer,
                    bytes,
                    "handshake not recognised before the deadline, but the peer has been \
                     receiving data; treating the session as live"
                );
                core::future::pending::<()>().await;
                return;
            }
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
    target: Arc<Mutex<Size>>,
    mapper: Arc<Mutex<InputMapper>>,
    profile: EncoderProfile,
    stats: Arc<CodecStats>,
    /// 握手追踪；拿到第一帧时用它标记会话可用。
    trace: Arc<Mutex<SeqTrace>>,
    /// 帧下发通道的发送端；`updates()` 建通道时填入，供 `request_layout` 推 Resize。
    up_tx: Option<mpsc::Sender<DisplayUpdate>>,
}

impl SessionDisplay {
    fn target_size(&self) -> Size {
        self.target
            .lock()
            .map(|s| *s)
            .unwrap_or_else(|_| self.hub.size())
    }
}

/// 按 `capture` 的上下限夹紧请求尺寸。
///
/// 返回 `None` 表示「不采纳这次请求，用本机尺寸」：配置里关掉了采纳客户端尺寸，
/// 或者客户端给的是 0 宽/高。夹紧规则：
/// 1. 先按 `min_width/min_height/max_width/max_height` 夹；
/// 2. 不做放大——客户端要的比本机桌面还大时按本机桌面（放大只是把同一份信息摊成更多像素，
///    见 `request_initial_size` 的说明）。
///
/// 这是尺寸协商的唯一一处夹紧逻辑，`request_initial_size` 与 `request_layout` 共用。
fn clamp_size(screen: Size, want: Size, cfg: &crate::config::CaptureCfg) -> Option<Size> {
    // 0 宽/高整条不采纳：沿用原来的行为，不在这里夹到下限（行为与改动前一致）。
    if !cfg.honor_client_size || want.is_empty() {
        return None;
    }
    let mut c = Size::new(
        want.w
            .clamp(u32::from(cfg.min_width), u32::from(cfg.max_width)),
        want.h
            .clamp(u32::from(cfg.min_height), u32::from(cfg.max_height)),
    );
    let cap_w = screen.w.max(u32::from(cfg.min_width));
    let cap_h = screen.h.max(u32::from(cfg.min_height));
    if c.w > cap_w || c.h > cap_h {
        debug!(
            wanted = format!("{}x{}", c.w, c.h),
            native = format!("{}x{}", cap_w, cap_h),
            "client asked for a larger desktop than this machine has; sending native size"
        );
        c.w = c.w.min(cap_w);
        c.h = c.h.min(cap_h);
    }
    Some(c)
}

/// 从客户端发来的布局取尺寸；只认主显示器，没有主显示器就取第一个。
///
/// 客户端一个窗口里通常只报一块主显示器，多显示器按主显示器处理。
fn layout_size(layout: &DisplayControlMonitorLayout) -> Option<Size> {
    let entry = layout
        .monitors()
        .iter()
        .find(|m| m.is_primary())
        .or_else(|| layout.monitors().first())?;
    let (w, h) = entry.dimensions();
    Some(Size::new(w, h))
}

/// 这次布局请求要不要真的换尺寸：夹紧后与当前尺寸不同才换。
///
/// 尺寸没变还发 `DisplayUpdate::Resize` 的话，客户端每次飘一点鼠标都会触发一轮
/// DeactivateAll/Reactivate，所以这个判断是必须的。
fn layout_resize(
    screen: Size,
    curr: Size,
    layout: &DisplayControlMonitorLayout,
    cfg: &crate::config::CaptureCfg,
) -> Option<Size> {
    let want = clamp_size(screen, layout_size(layout)?, cfg)?;
    (want != curr).then_some(want)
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
        let want = Size::new(u32::from(client_size.width), u32::from(client_size.height));
        // 不做放大：客户端窗口比本机桌面大时按本机桌面发。
        // 放大只是把同一份信息摊成更多像素——本机实测 540x1170 → 1920x1080 的双线性
        // 缩放是 33.171 ms/帧，与自身尺寸的 3.089 ms 差了十倍；发出去的字节数也涨到
        // 3.3 倍（见 GAPS.md 第 17 条）。客户端要更大的窗口应由客户端自己放大。
        let want = clamp_size(screen, want, &self.cfg.capture).unwrap_or(screen);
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
        // 每次重激活都会重来一遍 `client_loop`，所以这里必须能反复订阅：
        // 原来用 `sub.take()` 只够用一次，动态分辨率一改尺寸就报
        // "capture subscription already taken" 把会话掐掉。
        let sub = self.hub.subscribe();
        let pump = Pump {
            sub,
            cfg: self.cfg.capture.clone(),
            profile: self.profile,
            target: Arc::clone(&self.target),
            hub: Arc::clone(&self.hub),
            stats: Arc::clone(&self.stats),
            tx: tx.clone(),
        };
        let task = tokio::spawn(pump.run());
        // 同一个发送端留在显示处理器上：DisplayControl 的 MonitorLayout 走的是
        // `request_layout`，它在另一个任务里跑，拿不到 pump 手里的 tx。
        self.up_tx = Some(tx);
        Ok(Box::new(SessionUpdates {
            rx,
            task: Some(task),
            trace: Arc::clone(&self.trace),
        }))
    }

    /// 客户端通过 DisplayControl 请求新分辨率。
    ///
    /// 本方法是同步的，跑在 `spawn_blocking` 里（见 ironrdp-server `DisplayControlBackend`），
    /// 所以只做三件事：夹紧、跟当前尺寸比较、`try_send` 一个 `DisplayUpdate::Resize`。
    /// 尺寸没变就不发——每次发 Resize 都会走一遍 DeactivateAll/Reactivate。
    fn request_layout(&mut self, layout: DisplayControlMonitorLayout) {
        let screen = self.hub.size();
        let curr = self.target_size();
        let Some(want) = layout_resize(screen, curr, &layout, &self.cfg.capture) else {
            debug!("display layout does not change the desktop size, no resize");
            return;
        };
        if let Ok(mut t) = self.target.lock() {
            *t = want;
        }
        if let Ok(mut m) = self.mapper.lock() {
            *m = InputMapper::new(screen, want);
        }
        let update = DisplayUpdate::Resize(DesktopSize {
            width: want.w as u16,
            height: want.h as u16,
        });
        match self.up_tx.as_ref() {
            // try_send 不阻塞：通道满或多帧在飞时丢弃这次请求即可，尺寸请求幂等。
            Some(tx) => match tx.try_send(update) {
                Ok(()) => debug!(?want, ?curr, "desktop resize requested"),
                Err(e) => debug!(error = %e, "display update channel busy, resize dropped"),
            },
            None => debug!("display updates not started yet, resize dropped"),
        }
    }
}

/// 帧下发通道。
struct SessionUpdates {
    rx: mpsc::Receiver<DisplayUpdate>,
    task: Option<tokio::task::JoinHandle<()>>,
    /// 拿到第一帧就标记会话可用（见 `SeqTrace::mark_ready` 的说明）。
    trace: Arc<Mutex<SeqTrace>>,
}

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for SessionUpdates {
    async fn next_update(&mut self) -> anyhow::Result<Option<DisplayUpdate>> {
        let update = self.rx.recv().await;
        if update.is_some() {
            // 服务端已经产出第一帧，说明协商全部完成、对端在收数据。
            // 这是「会话可用」的权威信号，比嗅探出站字节可靠（TLS 下嗅探看不穿密文）。
            if let Ok(mut t) = self.trace.lock() {
                t.mark_ready();
            }
        }
        Ok(update)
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
        let mut min_gap = self.profile.send_gap();
        let mut last_sent = Instant::now() - min_gap;
        // 脏区缓冲跨帧复用：diff 与 merge 原先每次调用各建几个 `Vec`，
        // 整屏变化时每帧几百次堆分配。见 capture::RectScratch。
        let mut scratch = RectScratch::default();

        while let Some(native) = self.sub.next().await {
            let mut dst = match frames.take_dst() {
                Ok(f) => f,
                Err(e) => {
                    warn!(error = %e, "target frame pool exhausted");
                    continue;
                }
            };
            scale_bgra(&native, &mut dst, self.cfg.scale);
            scratch.diff(&prev, &dst, 16);
            if scratch.blocks().is_empty() {
                frames.give_dst(dst);
                continue;
            }
            // 脏区合并窗口：窗口内先不发，`prev` 不更新，改动会累积到下一批一起发。
            if last_sent.elapsed() < min_gap {
                self.stats.on_merge();
                frames.give_dst(dst);
                continue;
            }
            scratch.merge();
            let mut sent_bytes: u64 = 0;
            let mut cnt: u64 = 0;
            let t0 = Instant::now();
            // 载荷缓冲跨矩形复用。整屏变化时 1080p 会切出几百个 64x64 块，原先是每个
            // 矩形 `Vec::with_capacity` 新建一次，也就是每帧几百次堆分配，和「热路径
            // 零分配」的约定冲突。
            //
            // 现在整帧只分配一次：先把全部矩形的行载荷首尾相接写进 `frame_buf`，
            // 再用 `Bytes::slice` 为每个矩形切出**零拷贝**视图（`slice` 只做引用计数，
            // 不复制像素）。代价是每个矩形的载荷在内存里不再独立成块，但接收方按
            // `data` 逐矩形读，不关心它在哪个分配里。
            let mut frame_buf: Vec<u8> = Vec::new();
            let mut spans: Vec<(usize, usize, u32, u32, u32, u32)> = Vec::new();
            for r in scratch.merged() {
                let x = r.x.max(0) as u32;
                let y = r.y.max(0) as u32;
                let w = r.w.min(dst.w.saturating_sub(x));
                let h = r.h.min(dst.h.saturating_sub(y));
                if w == 0 || h == 0 {
                    continue;
                }
                let begin = frame_buf.len();
                for row in 0..h as usize {
                    let off = (y as usize + row) * dst.stride + x as usize * 4;
                    frame_buf.extend_from_slice(&dst.data[off..off + w as usize * 4]);
                }
                spans.push((begin, frame_buf.len() - begin, x, y, w, h));
            }
            if !spans.is_empty() {
                let frame_ref = Bytes::from(frame_buf);
                for (begin, len, x, y, w, h) in spans {
                    let (Some(width), Some(height)) = (
                        core::num::NonZeroU16::new(w as u16),
                        core::num::NonZeroU16::new(h as u16),
                    ) else {
                        continue;
                    };
                    sent_bytes += len as u64;
                    cnt += 1;
                    let update = DisplayUpdate::Bitmap(ironrdp_server::BitmapUpdate {
                        x: x as u16,
                        y: y as u16,
                        width,
                        height,
                        format: PixelFormat::BgrX32,
                        data: frame_ref.slice(begin..begin + len),
                        stride: core::num::NonZeroUsize::new(w as usize * 4).expect("stride"),
                    });
                    if self.tx.send(update).await.is_err() {
                        frames.give_dst(dst);
                        return;
                    }
                }
            }
            let us = t0.elapsed().as_micros() as u64;
            self.stats.on_frame(sent_bytes, cnt, cnt, us);
            last_sent = Instant::now();
            // 复用的前提是尺寸不变；客户端中途改分辨率时重开泵。
            if let Ok(t) = self.target.lock() {
                if *t != want {
                    min_gap = self.profile.send_gap();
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

    /// 显示处理器必须能反复 `updates()`：动态分辨率的 Deactivation-Reactivation
    /// 会重跑一遍 `client_loop`，第二次订阅失败就等于把会话掐掉
    /// （原来报的是 "capture subscription already taken"）。
    ///
    /// 会真的起采集线程，所以跟其它碰 Win32 全局状态的测试串行（见 `test_support`）。
    ///
    /// 用同步 `#[test]` 而不是 `#[tokio::test]`：`test_support::lock()` 给的是
    /// `std::sync::MutexGuard`，**跨 await 持有会被 clippy 拒绝**
    /// （`await_holding_lock`）。这里自己建运行时、在锁内用 `block_on` 跑完两次订阅，
    /// 这样锁的生命周期就在同步帧里，语义一点没变。
    #[test]
    fn the_display_handler_can_be_asked_for_updates_more_than_once() {
        let _g = crate::test_support::lock();
        let Ok(hub) = Hub::open(&CaptureCfg::default(), Arc::new(std::sync::atomic::AtomicBool::new(false)))
        else {
            // 非 Windows 上开不了采集，跳过。
            return;
        };
        let screen = hub.size();
        let mut display = SessionDisplay {
            cfg: Config::default(),
            hub: Arc::clone(&hub),
            target: Arc::new(Mutex::new(screen)),
            mapper: Arc::new(Mutex::new(InputMapper::new(screen, screen))),
            profile: profile(&Config::default().codec, &rusttsc_core::NetMeasurement::default()),
            stats: Arc::new(CodecStats::default()),
            trace: Arc::new(Mutex::new(SeqTrace::default())),
            up_tx: None,
        };

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let (first, second) = rt.block_on(async {
            let first = display.updates().await.is_ok();
            // 第一次取到的订阅器丢掉（对应「重激活时旧的更新流结束」）。
            let second = display.updates().await.is_ok();
            (first, second)
        });
        assert!(first, "第一次订阅就该成功");
        // 重激活之后服务端会再要一次；这里失败就是这次回归的根因。
        assert!(second, "重激活后必须还能订阅");
        hub.stop();
    }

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

    /// 夹紧：下限抬、上限压、不放大、关掉采纳时用本机尺寸。
    #[test]
    fn clamp_size_rules() {
        let cfg = CaptureCfg {
            honor_client_size: true,
            min_width: 640,
            min_height: 480,
            max_width: 4096,
            max_height: 2160,
            ..CaptureCfg::default()
        };
        let screen = Size::new(1920, 1080);

        // 小于下限 → 抬到下限。
        assert_eq!(
            clamp_size(screen, Size::new(320, 240), &cfg),
            Some(Size::new(640, 480))
        );
        // 大于上限、也比本机桌面大：先压上限，再按「不放大」收到本机桌面。
        assert_eq!(
            clamp_size(screen, Size::new(8000, 8000), &cfg),
            Some(screen)
        );
        // 本机桌面大于上限时，上限仍然生效。
        assert_eq!(
            clamp_size(Size::new(5120, 2880), Size::new(8000, 8000), &cfg),
            Some(Size::new(4096, 2160))
        );
        // 比本机桌面大 → 不放大，按本机桌面。
        assert_eq!(
            clamp_size(screen, Size::new(2560, 1440), &cfg),
            Some(screen)
        );
        // 区间内原样采纳。
        assert_eq!(
            clamp_size(screen, Size::new(1280, 720), &cfg),
            Some(Size::new(1280, 720))
        );
        // 宽高都大：两边各自压到桌面尺寸。
        assert_eq!(
            clamp_size(Size::new(2560, 1440), Size::new(3840, 2160), &cfg),
            Some(Size::new(2560, 1440))
        );
        // 长边超桌面、短边没超：按各自的界夹。
        assert_eq!(
            clamp_size(Size::new(3840, 2160), Size::new(4096, 1440), &cfg),
            Some(Size::new(3840, 1440))
        );
        // 关掉「采纳客户端尺寸」→ 不采纳。
        let off = CaptureCfg {
            honor_client_size: false,
            ..cfg.clone()
        };
        assert_eq!(clamp_size(screen, Size::new(1280, 720), &off), None);
        // 0 尺寸 → 不采纳。
        assert_eq!(clamp_size(screen, Size::new(0, 0), &cfg), None);
    }

    /// 尺寸没变时不产生 Resize；尺寸变了才换。
    #[test]
    fn layout_resize_only_on_change() {
        let cfg = CaptureCfg {
            honor_client_size: true,
            min_width: 640,
            min_height: 480,
            max_width: 4096,
            max_height: 2160,
            ..CaptureCfg::default()
        };
        let screen = Size::new(1920, 1080);
        let curr = Size::new(1280, 720);
        let layout = |w, h| {
            DisplayControlMonitorLayout::new_single_primary_monitor(w, h, None, None)
                .expect("layout")
        };

        // 与当前尺寸相同 → 不换。
        assert_eq!(layout_resize(screen, curr, &layout(1280, 720), &cfg), None);
        // 合法的不同尺寸 → 换。
        assert_eq!(
            layout_resize(screen, curr, &layout(1600, 900), &cfg),
            Some(Size::new(1600, 900))
        );
        // 夹紧后的结果正好等于当前尺寸 → 也不换（320x240 被抬到 640x480）。
        assert_eq!(
            layout_resize(screen, Size::new(640, 480), &layout(320, 240), &cfg),
            None
        );
        assert_eq!(
            layout_resize(screen, curr, &layout(320, 240), &cfg),
            Some(Size::new(640, 480))
        );
        // 关掉采纳客户端尺寸 → 无论布局如何都不换。
        let off = CaptureCfg {
            honor_client_size: false,
            ..cfg.clone()
        };
        assert_eq!(layout_resize(screen, curr, &layout(1600, 900), &off), None);
        // 比桌面大的请求按桌面尺寸，正好等于当前尺寸时不换。
        assert_eq!(
            layout_resize(screen, screen, &layout(2560, 1440), &cfg),
            None
        );
        assert_eq!(
            layout_resize(screen, curr, &layout(2560, 1440), &cfg),
            Some(screen)
        );
    }
}
