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
}

impl SeqTrace {
    /// 记录一个阶段（Ready 只记一次）。
    pub fn push(&mut self, s: Stage) {
        if self.started.is_none() {
            self.started = Some(Instant::now());
        }
        if s == Stage::Ready {
            if self.ready.is_none() {
                self.ready = Some(Instant::now());
                self.stages.push(s);
            }
            return;
        }
        self.stages.push(s);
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
    if buf[0] == 0x00 {
        // FastPath 更新（首字节高 4 位是 action=0），整包长度看 flag 的 bit0。
        let len: usize = if buf[0] & 0x01 == 0 {
            2
        } else {
            // 两字节长度：高位在前，去掉最低位长度的标志。
            let l = (usize::from(buf[0]) << 8) | usize::from(buf[1]);
            (l & !0x0001).max(2)
        };
        if buf.len() < len.max(2) {
            return None;
        }
        return Some((Stage::Ready, len.max(2)));
    }
    if buf[0] != 0x03 || buf.len() < 6 {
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
    // MCS：BER tag 0x7f + 具体 PDU 编号。
    if body.len() > 3 && body[1] == 0x7f {
        match body[2] {
            0x66 => return Some((Stage::ConnectResponse, tpkt_len)),
            0x6b => return Some((Stage::AttachUserConfirm, tpkt_len)),
            0x6d => return Some((Stage::JoinConfirm, tpkt_len)),
            0x71 => {
                // Send Data Indication：2 字节 BER 长度后是 initiator(2)+channel(2)+priority(1)。
                let mut off = 3;
                if body[off] & 0x80 != 0 {
                    off += 1 + usize::from(body[off] & 0x7f);
                } else {
                    off += 1;
                }
                off += 5;
                if body.len() >= off + 6 {
                    let pdu_type = (u16::from(body[off + 2]) << 8) | u16::from(body[off + 3]);
                    match pdu_type {
                        0x0001 => return Some((Stage::DemandActive, tpkt_len)),
                        0x0006 => return Some((Stage::DeactivateAll, tpkt_len)),
                        0x0007 => {
                            // Share Data PDU：pduType2 在 Share Data Header 偏移 15。
                            if body.len() >= off + 16 && body[off + 15] == 0x1f {
                                return Some((Stage::Synchronize, tpkt_len));
                            }
                            return Some((Stage::ServerData, tpkt_len));
                        }
                        _ => return Some((Stage::ServerData, tpkt_len)),
                    }
                }
                return None;
            }
            _ => return Some((Stage::ServerData, tpkt_len)),
        }
    }
    Some((Stage::ServerData, tpkt_len))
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

    #[test]
    fn detects_x224_cc() {
        let mut body = vec![0x0d, 0xd0, 0x00, 0x00];
        body.extend_from_slice(&[0x12, 0x34, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        let p = tpkt(&body);
        assert_eq!(classify(&p), Some((Stage::X224Cc, p.len())));
    }

    #[test]
    fn detects_mcs_connect_response() {
        let p = tpkt(&[0x02, 0x7f, 0x66, 0x00, 0x01]);
        assert_eq!(classify(&p), Some((Stage::ConnectResponse, p.len())));
    }

    #[test]
    fn detects_demand_active_and_synchronize() {
        // SendDataIndication + Share Control Header(pduType=0x0001) + 若干负载。
        let mut body = vec![0x02, 0x7f, 0x71, 0x00];
        body.extend_from_slice(&[0x00, 0x00, 0x00, 0x03, 0x03, 0x00]); // initiator/channel/priority
        body.extend_from_slice(&[0x00, 0x20, 0x00, 0x01, 0x00, 0x03]); // share control header
        body.extend_from_slice(&[0u8; 16]);
        let p = tpkt(&body);
        assert_eq!(classify(&p), Some((Stage::DemandActive, p.len())));

        let mut body2 = vec![0x02, 0x7f, 0x71, 0x00];
        body2.extend_from_slice(&[0x00, 0x00, 0x00, 0x03, 0x03, 0x00]);
        body2.extend_from_slice(&[0x00, 0x20, 0x00, 0x07, 0x00, 0x03]);
        body2.extend_from_slice(&[0u8; 6]);
        body2.push(0x1f);
        body2.extend_from_slice(&[0u8; 6]);
        let p2 = tpkt(&body2);
        assert_eq!(classify(&p2), Some((Stage::Synchronize, p2.len())));
    }

    #[test]
    fn detects_fastpath_ready() {
        let p = [0x00u8, 0x40, 0xaa, 0xbb];
        assert_eq!(classify(&p), Some((Stage::Ready, 2)));
    }

    #[test]
    fn partial_packet_returns_none() {
        let p = tpkt(&[0x02, 0x7f, 0x66, 0x00, 0x01]);
        assert_eq!(classify(&p[..5]), None);
    }

    #[test]
    fn trace_records_order_and_setup_time() {
        let mut t = SeqTrace::default();
        t.push(Stage::X224Cc);
        t.push(Stage::ConnectResponse);
        t.push(Stage::DemandActive);
        t.push(Stage::Ready);
        t.push(Stage::Ready);
        assert!(t.is_ready());
        assert_eq!(t.stages.len(), 4);
        assert!(t.setup_ms().is_some());
        assert_eq!(t.unique().len(), 4);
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
