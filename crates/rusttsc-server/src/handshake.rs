//! 服务端连接序列：线路观察、阶段记录、登录限速。
//!
//! 连接序列（MS-RDPBCGR 2.2.1）由 ironrdp 的 acceptor 逐条发出，本模块只做两件事：
//! 1. 在字节流上核对服务端确实按序回复（X.224 CC → MCS Connect Response → Attach/Join 确认
//!    → Security Exchange → Demand Active → Synchronize → Ready），并记录每段耗时；
//! 2. 登录失败限速与锁定，挂在 NLA/凭据校验之前。

use std::collections::HashMap;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tracing::{debug, info, warn};

use crate::config::AuthCfg;
use crate::error::{Result, ServerError};

/// 连接序列里的一个阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// X.224 Connection Confirm（含协商结果）。
    X224Cc,
    /// MCS Connect Response（GCC 服务端数据块）。
    ConnectResponse,
    /// Attach User Confirm。
    AttachUserConfirm,
    /// Channel Join Confirm。
    JoinConfirm,
    /// 服务端 Share Control 里的 Demand Active。
    DemandActive,
    /// Deactivate All（用于分辨率重协商）。
    DeactivateAll,
    /// Server Synchronize。
    Synchronize,
    /// 其它服务端 Share Data PDU（字体表、控制应答等）。
    ServerData,
    /// 服务端 MCS 层 PDU（Connect Response / Attach / Join / 未细分）。
    ServerMcs,
    /// 第一个 FastPath 更新：会话可用。
    Ready,
}

impl Stage {
    /// 阶段名，用于日志。
    pub const fn name(self) -> &'static str {
        match self {
            Self::X224Cc => "x224-connection-confirm",
            Self::ConnectResponse => "mcs-connect-response",
            Self::AttachUserConfirm => "mcs-attach-user-confirm",
            Self::JoinConfirm => "mcs-join-confirm",
            Self::DemandActive => "demand-active",
            Self::DeactivateAll => "deactivate-all",
            Self::Synchronize => "synchronize",
            Self::ServerData => "server-data",
            Self::ServerMcs => "server-mcs",
            Self::Ready => "ready",
        }
    }
}

/// 阶段记录。
#[derive(Debug, Default)]
pub struct SeqTrace {
    /// 依次到达的阶段（含重复阶段，例如多次 Join Confirm）。
    pub stages: Vec<Stage>,
    /// 首字节到达时间。
    pub started: Option<Instant>,
    /// 进入 Ready 的时间。
    pub ready: Option<Instant>,
    /// 收到的出站字节总数。
    pub bytes: u64,
}

impl SeqTrace {
    /// 记录一个阶段（Ready 只在握手阶段都出现过之后才认）。
    pub fn push(&mut self, s: Stage) {
        if self.started.is_none() {
            self.started = Some(Instant::now());
        }
        if s == Stage::Ready {
            // 只有 TCP 协商 + 服务端 MCS/共享 PDU 都见过，FastPath 才算「会话可用」；
            // 否则 TLS 失败后的告警字节也会被当成 FastPath，日志会说谎。
            if !self.handshake_seen() {
                return;
            }
            if self.ready.is_none() {
                self.ready = Some(Instant::now());
                self.stages.push(s);
            }
            return;
        }
        self.stages.push(s);
    }

    /// 是否已看到过 TCP 协商与至少一个服务端握手 PDU。
    pub fn handshake_seen(&self) -> bool {
        let has_cc = self.stages.contains(&Stage::X224Cc);
        let has_mcs = self.stages.iter().any(|s| {
            matches!(
                s,
                Stage::ServerMcs
                    | Stage::DemandActive
                    | Stage::ServerData
                    | Stage::Synchronize
                    | Stage::DeactivateAll
            )
        });
        has_cc && has_mcs
    }

    /// 直接标记会话可用。
    ///
    /// 嗅探出站字节只能当**诊断**用：TLS 一开，这条流上就是密文，`classify` 看不到
    /// X.224/MCS，而 `handshake_seen()` 又要求先见过 X.224 CC，于是 `Ready` 永不出现、
    /// `is_ready()` 恒假，握手看门狗会在 15 秒后把一个**健康的会话**掐掉
    /// （第三方客户端实测就是这个现象）。
    ///
    /// 所以会话可用这件事改由**协议内部**告知：服务端真的把第一帧位图交给传输层时，
    /// 握手必然已经完成。调用点见 `session.rs` 的 `next_update`。
    pub fn mark_ready(&mut self) -> bool {
        if self.ready.is_some() {
            return false;
        }
        if self.started.is_none() {
            self.started = Some(Instant::now());
        }
        self.ready = Some(Instant::now());
        self.stages.push(Stage::Ready);
        true
    }

    /// 收到的出站字节总数；用于区分「真卡住」和「嗅探看不穿」。
    pub fn bytes_seen(&self) -> u64 {
        self.bytes
    }

    /// 记一次出站字节。
    pub fn note_bytes(&mut self, n: usize) {
        self.bytes = self.bytes.saturating_add(n as u64);
    }

    /// 是否已经到 Ready。
    pub fn is_ready(&self) -> bool {
        self.ready.is_some()
    }

    /// 从开始到 Ready 的毫秒数。
    pub fn setup_ms(&self) -> Option<u128> {
        match (self.started, self.ready) {
            (Some(a), Some(b)) => Some(b.duration_since(a).as_millis()),
            _ => None,
        }
    }

    /// 触发过的阶段集合（去重、保序）。
    pub fn unique(&self) -> Vec<Stage> {
        let mut out = Vec::new();
        for s in &self.stages {
            if !out.contains(s) {
                out.push(*s);
            }
        }
        out
    }
}

/// 观察服务端出站字节流，识别连接序列阶段。
///
/// 只解析出站方向；客户端来的字节原样透传，不做任何改动。
pub struct Tap<S> {
    inner: S,
    trace: Arc<Mutex<SeqTrace>>,
    buf: Vec<u8>,
}

impl<S> Tap<S> {
    /// 包一层流。
    pub fn new(inner: S, trace: Arc<Mutex<SeqTrace>>) -> Self {
        Self {
            inner,
            trace,
            buf: Vec::with_capacity(8 * 1024),
        }
    }

    /// 阶段记录句柄。
    pub fn trace(&self) -> Arc<Mutex<SeqTrace>> {
        Arc::clone(&self.trace)
    }

    /// 解析一段出站字节，识别并记录阶段。
    pub fn observe(&mut self, data: &[u8], trace: &Arc<Mutex<SeqTrace>>) {
        // 会话可用之后不再解析：FastPath 是持续数据流，继续解析只会白烧 CPU。
        if trace.lock().map(|t| t.is_ready()).unwrap_or(true) {
            self.buf.clear();
            return;
        }
        self.buf.extend_from_slice(data);
        let mut consumed = 0;
        while let Some((stage, len)) = classify(&self.buf[consumed..]) {
            consumed += len;
            if let Ok(mut t) = trace.lock() {
                t.push(stage);
            }
        }
        if consumed > 0 {
            self.buf.drain(..consumed);
        }
        // 残包不无限增长：超过一帧上限就丢最老的字节。
        if self.buf.len() > 64 * 1024 {
            self.buf.drain(..self.buf.len() - 4096);
        }
    }
}

/// 识别一个出站 PDU，返回阶段与消耗字节数。
///
/// 返回 `None` 表示还不够一个完整 PDU。
pub fn classify(buf: &[u8]) -> Option<(Stage, usize)> {
    if buf.is_empty() {
        return None;
    }
    if buf[0] != 0x03 {
        // FastPath 输出：首字节是 action/flags，不是 TPKT 的 0x03。
        let len: usize = if buf[0] & 0x02 == 0 {
            2
        } else {
            let l = (usize::from(buf[0]) << 8) | usize::from(buf[1]);
            (l & !0x0003).max(2)
        };
        if buf.len() < len {
            return None;
        }
        return Some((Stage::Ready, len));
    }
    if buf.len() < 6 {
        return None;
    }
    let tpkt_len = (usize::from(buf[2]) << 8) | usize::from(buf[3]);
    if tpkt_len < 6 || buf.len() < tpkt_len {
        return None;
    }
    let body = &buf[4..tpkt_len];
    // X.224 Connection Confirm：LI 之后是 0xd0。
    if body.len() > 1 && body[1] == 0xd0 {
        return Some((Stage::X224Cc, tpkt_len));
    }
    if let Some(i) = find_share_pdu(body) {
        let kind = body[i + 3];
        let stage = match kind {
            0x01 => Stage::DemandActive,
            0x06 => Stage::DeactivateAll,
            0x07 => {
                if body.len() > i + 14 && body[i + 14] == 0x1f {
                    Stage::Synchronize
                } else {
                    Stage::ServerData
                }
            }
            _ => Stage::ServerData,
        };
        return Some((stage, tpkt_len));
    }
    Some((Stage::ServerMcs, tpkt_len))
}

/// 在 TPKT 体里定位共享 PDU 起点。
///
/// 判据：Share Control Header 的 totalLength（小端 u16）恰好等于它之后的剩余字节数，
/// 且 pduType 的高位字节是已知取值。这样不依赖 MCS 头的具体长度（BER 长度可变）。
fn find_share_pdu(body: &[u8]) -> Option<usize> {
    const KNOWN: [u8; 5] = [0x01, 0x03, 0x06, 0x07, 0x0a];
    let max = body.len().saturating_sub(18).min(48);
    for i in 4..max {
        let total = usize::from(body[i]) | (usize::from(body[i + 1]) << 8);
        if total != body.len() - i {
            continue;
        }
        if KNOWN.contains(&body[i + 3]) {
            return Some(i);
        }
    }
    None
}

impl<S: AsyncRead + Unpin> AsyncRead for Tap<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Tap<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let me = &mut *self;
        let trace = Arc::clone(&me.trace);
        let n = match Pin::new(&mut me.inner).poll_write(cx, data) {
            Poll::Ready(Ok(n)) => n,
            other => return other,
        };
        me.observe(&data[..n], &trace);
        if let Ok(mut t) = trace.lock() {
            t.note_bytes(n);
        }
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// 记录序列完成情况。
pub fn log_completion(trace: &SeqTrace, peer: std::net::SocketAddr) {
    let stages: Vec<&str> = trace.unique().iter().map(|s| s.name()).collect();
    match trace.setup_ms() {
        Some(ms) => info!(%peer, stages = ?stages, setup_ms = ms, "connection sequence ready"),
        None => debug!(%peer, stages = ?stages, "connection sequence incomplete"),
    }
}

/// 按来源 IP 的登录失败计数。
#[derive(Debug, Default)]
struct FailRec {
    count: u32,
    first_ms: u64,
    locked_until_ms: u64,
}

/// 登录限速器。
#[derive(Debug)]
pub struct LoginGuard {
    cfg: AuthCfg,
    map: Mutex<HashMap<IpAddr, FailRec>>,
}

impl LoginGuard {
    /// 新建。
    pub fn new(cfg: AuthCfg) -> Self {
        Self {
            cfg,
            map: Mutex::new(HashMap::new()),
        }
    }

    /// 校验前先查锁定状态。
    pub fn check(&self, ip: IpAddr) -> Result<()> {
        let now = now_ms();
        let Ok(mut g) = self.map.lock() else {
            return Ok(());
        };
        let Some(rec) = g.get_mut(&ip) else {
            return Ok(());
        };
        if rec.locked_until_ms > now {
            let secs = (rec.locked_until_ms - now) / 1000 + 1;
            return Err(ServerError::LoginLocked { secs });
        }
        // 窗口过期，计数清零。
        if now.saturating_sub(rec.first_ms) > self.cfg.fail_window_sec * 1000 {
            g.remove(&ip);
        }
        Ok(())
    }

    /// 记一次失败。
    pub fn fail(&self, ip: IpAddr) {
        let now = now_ms();
        let Ok(mut g) = self.map.lock() else { return };
        let rec = g.entry(ip).or_insert(FailRec {
            count: 0,
            first_ms: now,
            locked_until_ms: 0,
        });
        if now.saturating_sub(rec.first_ms) > self.cfg.fail_window_sec * 1000 {
            rec.count = 0;
            rec.first_ms = now;
        }
        rec.count += 1;
        if rec.count >= self.cfg.max_fails && self.cfg.max_fails > 0 {
            rec.locked_until_ms = now + self.cfg.lock_sec * 1000;
            warn!(%ip, fails = rec.count, lock_sec = self.cfg.lock_sec, "login locked");
        }
    }

    /// 登录成功后清计数。
    pub fn success(&self, ip: IpAddr) {
        if let Ok(mut g) = self.map.lock() {
            g.remove(&ip);
        }
    }

    /// 只读：该来源当前的失败计数，不新建记录、不清窗口。
    ///
    /// 会话结束时用它判断「这一条连接是否被凭据校验记过失败」。
    pub fn fails(&self, ip: IpAddr) -> u32 {
        let Ok(g) = self.map.lock() else { return 0 };
        g.get(&ip).map(|r| r.count).unwrap_or(0)
    }

    /// 只读：该来源是否正处在锁定窗口内。
    pub fn is_locked(&self, ip: IpAddr) -> bool {
        let Ok(g) = self.map.lock() else { return false };
        g.get(&ip)
            .map(|r| r.locked_until_ms > now_ms())
            .unwrap_or(false)
    }
}

/// 当前毫秒时间戳。
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 序列总超时预算，用于握手超时日志。
pub const HANDSHAKE_BUDGET: Duration = Duration::from_secs(15);

#[cfg(test)]
mod tests {
    use super::*;

    fn tpkt(body: &[u8]) -> Vec<u8> {
        let mut v = vec![0x03, 0x00];
        let len = (body.len() + 4) as u16;
        v.extend_from_slice(&len.to_be_bytes());
        v.extend_from_slice(body);
        v
    }

    /// 组装一个服务端 Send Data Indication：X.224(3) + MCS 头 + Share Control Header + 负载。
    fn send_data(pdu_type: u8, pdu_type2: u8, payload: &[u8]) -> Vec<u8> {
        let mut share = Vec::new();
        let total = 18 + payload.len();
        share.extend_from_slice(&(total as u16).to_le_bytes()); // totalLength
        share.extend_from_slice(&(0x10u16 | (u16::from(pdu_type) << 8)).to_le_bytes()); // pduType
        share.extend_from_slice(&0x03EAu16.to_le_bytes()); // pduSource
        share.extend_from_slice(&0u32.to_le_bytes()); // shareId
        share.push(0); // pad1
        share.push(3); // streamId
        share.extend_from_slice(&(payload.len() as u16).to_le_bytes()); // uncompressedLength
        share.push(pdu_type2);
        share.push(0);
        share.extend_from_slice(&0u16.to_le_bytes());
        share.extend_from_slice(payload);
        assert_eq!(share.len(), total);

        let mut body = vec![0x02, 0xf0, 0x80];
        body.extend_from_slice(&[0x7f, 0x71, 0x00, 0x00, 0x00, 0x03, 0x03, 0xea, 0x70, 0x1c]);
        body.extend_from_slice(&share);
        tpkt(&body)
    }

    #[test]
    fn detects_x224_cc() {
        let mut body = vec![0x0d, 0xd0, 0x00, 0x00];
        body.extend_from_slice(&[0x12, 0x34, 0x00, 0x02, 0x00, 0x08, 0x00, 0x00, 0x00]);
        let p = tpkt(&body);
        assert_eq!(classify(&p), Some((Stage::X224Cc, p.len())));
    }

    #[test]
    fn detects_mcs_connect_response() {
        let mut body = vec![
            0x02, 0xf0, 0x80, 0x7f, 0x66, 0x00, 0x04, 0x01, 0x02, 0x03, 0x04,
        ];
        body.extend_from_slice(&[0u8; 4]);
        let p = tpkt(&body);
        assert_eq!(classify(&p), Some((Stage::ServerMcs, p.len())));
    }

    #[test]
    fn detects_demand_active() {
        let p = send_data(0x01, 0x00, &[0u8; 32]);
        assert_eq!(classify(&p), Some((Stage::DemandActive, p.len())));
    }

    #[test]
    fn detects_synchronize() {
        let p = send_data(0x07, 0x1f, &[0u8; 8]);
        assert_eq!(classify(&p), Some((Stage::Synchronize, p.len())));
    }

    #[test]
    fn detects_deactivate_all() {
        let p = send_data(0x06, 0x00, &[0u8; 4]);
        assert_eq!(classify(&p), Some((Stage::DeactivateAll, p.len())));
    }

    #[test]
    fn detects_fastpath_ready() {
        let p = [0x00u8, 0x40, 0xaa, 0xbb];
        assert_eq!(classify(&p), Some((Stage::Ready, 2)));
    }

    #[test]
    fn partial_packet_returns_none() {
        let p = send_data(0x01, 0x00, &[0u8; 32]);
        assert_eq!(classify(&p[..5]), None);
    }

    #[test]
    fn trace_records_order_and_setup_time() {
        let mut t = SeqTrace::default();
        t.push(Stage::X224Cc);
        t.push(Stage::ServerMcs);
        t.push(Stage::DemandActive);
        t.push(Stage::Ready);
        t.push(Stage::Ready);
        assert!(t.is_ready());
        assert_eq!(t.stages.len(), 4);
        assert!(t.setup_ms().is_some());
        assert_eq!(t.unique().len(), 4);
    }

    #[test]
    fn ready_needs_handshake_marker() {
        let mut t = SeqTrace::default();
        t.push(Stage::Ready);
        assert!(!t.is_ready());
        t.push(Stage::X224Cc);
        t.push(Stage::Ready);
        assert!(!t.is_ready());
        t.push(Stage::ServerMcs);
        t.push(Stage::Ready);
        assert!(t.is_ready());
    }

    #[test]
    fn login_guard_locks_after_max_fails() {
        let cfg = AuthCfg {
            max_fails: 2,
            lock_sec: 60,
            ..AuthCfg::default()
        };
        let g = LoginGuard::new(cfg);
        let ip: IpAddr = "10.0.0.9".parse().expect("ip");
        assert!(g.check(ip).is_ok());
        g.fail(ip);
        assert!(g.check(ip).is_ok());
        g.fail(ip);
        assert!(matches!(g.check(ip), Err(ServerError::LoginLocked { .. })));
        g.success(ip);
        assert!(g.check(ip).is_ok());
    }
}
