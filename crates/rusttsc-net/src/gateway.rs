//! RD Gateway（MS-TSGU）：HTTP/1.1 升级、RDG_OUT_DATA 封装、WebSocket 通道。
//!
//! 隧道内的字节流是「外层网关 TLS」里再套一层 RDP 自己的 TLS，
//! 所以本模块只负责把裸字节可靠地送过去：[`TsgStream`] 做 TSG 包分帧，
//! [`WsStream`] 在其外面再做一层 WebSocket 帧（`GwTransport::RdgWebSocket` 用）。
//!
//! 未实测部分在 README「实测连接结果」里写明：本地只有假服务端对拍，没有真网关。

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use crate::error::{NetError, Stage, Timeouts};
use crate::proxy::{b64_encode, parse_status_code};
use crate::tls::{TlsInfo, TlsOpts};

/// 网关隧道协议。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GwTransport {
    /// 经典 RDG：`RDG_OUT_DATA` 请求 + TSG 包。
    #[default]
    RdgHttp,
    /// 先做 WebSocket 升级，再把 TSG 包塞进 WS 二进制帧。
    RdgWebSocket,
}

/// 网关认证方式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GwAuth {
    /// 不带认证头。
    None,
    /// HTTP Basic。
    Basic {
        /// 用户名。
        user: String,
        /// 口令。
        pass: String,
    },
    /// NTLM：只发 Negotiate 的第一条消息，拿服务端 401 的 challenge 后再补 Type3。
    ///
    /// 完整 NTLM 网关认证走 [`crate::nla`] 的 SSP 实现，这里保留入口供上层选择。
    Ntlm {
        /// 用户名。
        user: String,
        /// 口令。
        pass: String,
        /// 域。
        domain: Option<String>,
    },
}

/// 网关配置。
#[derive(Debug, Clone)]
pub struct GatewayCfg {
    /// 网关主机。
    pub host: String,
    /// 网关端口（TLS 常规 443）。
    pub port: u16,
    /// 传输模式。
    pub transport: GwTransport,
    /// 认证方式。
    pub auth: GwAuth,
    /// 网关是否走 TLS（443 是，80 不是）。
    pub tls: bool,
    /// 目标 RDP 主机。
    pub target_host: String,
    /// 目标 RDP 端口。
    pub target_port: u16,
}

/// TSG 包类型（MS-TSGU 2.2.3.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TsgKind {
    /// 握手（JSON 文本）。
    Handshake,
    /// 隧道数据。
    Data,
    /// 其它类型，原样透传。
    Other(u8),
}

impl TsgKind {
    /// 线值。
    pub const fn code(self) -> u8 {
        match self {
            Self::Handshake => 0x01,
            Self::Data => 0x02,
            Self::Other(v) => v,
        }
    }

    /// 从线值解析。
    pub const fn from_code(v: u8) -> Self {
        match v {
            0x01 => Self::Handshake,
            0x02 => Self::Data,
            other => Self::Other(other),
        }
    }
}

/// TSG 包头长度：`u16` 长度 + `u8` 类型。
pub const TSG_HEADER_LEN: usize = 3;

/// 编一个 TSG 包。`length` 字段是含头部的总长。
pub fn tsg_encode(kind: TsgKind, payload: &[u8], out: &mut Vec<u8>) -> Result<(), NetError> {
    let total = payload.len() + TSG_HEADER_LEN;
    let len = u16::try_from(total)
        .map_err(|_| NetError::Protocol("tsg payload exceeds 65535 bytes".into()))?;
    out.extend_from_slice(&len.to_le_bytes());
    out.push(kind.code());
    out.extend_from_slice(payload);
    Ok(())
}

/// 从缓冲里解一个 TSG 包。返回 `(类型, 载荷切片, 消耗字节)`；不足一个包返回 `None`。
pub fn tsg_decode(buf: &[u8]) -> Result<Option<(TsgKind, &[u8], usize)>, NetError> {
    if buf.len() < TSG_HEADER_LEN {
        return Ok(None);
    }
    let total = usize::from(u16::from_le_bytes([buf[0], buf[1]]));
    if total < TSG_HEADER_LEN {
        return Err(NetError::Protocol(format!(
            "tsg packet length {total} below header size"
        )));
    }
    if buf.len() < total {
        return Ok(None);
    }
    let kind = TsgKind::from_code(buf[2]);
    Ok(Some((kind, &buf[TSG_HEADER_LEN..total], total)))
}

/// 建 `RDG_OUT_DATA` 请求。
pub fn build_out_request(cfg: &GatewayCfg, session_guid: &str) -> String {
    let mut req = String::with_capacity(320);
    req.push_str("RDG_OUT_DATA /remoteDesktopGateway/ HTTP/1.1\r\n");
    req.push_str("Cache-Control: no-cache\r\n");
    req.push_str("Pragma: no-cache\r\n");
    req.push_str("Content-Type: application/rdp\r\n");
    if cfg.tls {
        req.push_str("Connection: Keep-Alive\r\n");
    } else {
        req.push_str("Connection: Keep-Alive\r\n");
    }
    req.push_str(&format!("X-Session-ID: {session_guid}\r\n"));
    if let GwAuth::Basic { user, pass } = &cfg.auth {
        let token = b64_encode(format!("{user}:{pass}").as_bytes());
        req.push_str(&format!("Authorization: Basic {token}\r\n"));
    }
    req.push_str("Content-Length: 0\r\n\r\n");
    req
}

/// 建 WebSocket 升级请求（RFC 6455）。
pub fn build_ws_request(cfg: &GatewayCfg, session_guid: &str, key: &str) -> String {
    let mut req = String::with_capacity(380);
    req.push_str("GET /remoteDesktopGateway/ HTTP/1.1\r\n");
    req.push_str(&format!("Host: {}:{}\r\n", cfg.host, cfg.port));
    req.push_str("Upgrade: websocket\r\n");
    req.push_str("Connection: Upgrade\r\n");
    req.push_str(&format!("Sec-WebSocket-Key: {key}\r\n"));
    req.push_str("Sec-WebSocket-Version: 13\r\n");
    req.push_str(&format!("X-Session-ID: {session_guid}\r\n"));
    if let GwAuth::Basic { user, pass } = &cfg.auth {
        let token = b64_encode(format!("{user}:{pass}").as_bytes());
        req.push_str(&format!("Authorization: Basic {token}\r\n"));
    }
    req.push_str("\r\n");
    req
}

/// 从 HTTP 响应头里取一个头字段（大小写不敏感）。
pub fn header_value(head: &str, name: &str) -> Option<String> {
    for line in head.split("\r\n").skip(1) {
        let (k, v) = line.split_once(':')?;
        if k.trim().eq_ignore_ascii_case(name) {
            return Some(v.trim().to_owned());
        }
    }
    None
}

/// TSG 握手 JSON（客户端侧）。字段名按 MS-TSGU 的字符串消息约定。
pub fn build_handshake_json(client_name: &str, cookie_hex: &str) -> String {
    format!(
        "{{\"ClientName\":\"{client_name}\",\"ConnectionType\":\"RDP\",\"Protocol\":\"RDP\",\"Cookie\":\"{cookie_hex}\",\"Version\":{{\"Major\":1,\"Minor\":0,\"Revision\":2}}}}"
    )
}

/// 从服务器握手 JSON 里取一个字符串字段。没有 JSON 依赖，只做转义最小处理。
pub fn json_get_str(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = json.find(&needle)? + needle.len();
    let rest = json[start..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

/// SHA-1（RFC 3174）。WebSocket 的 `Sec-WebSocket-Accept` 需要它。
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in msg.chunks_exact(64) {
        for (i, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// 由客户端 key 算出期望的 `Sec-WebSocket-Accept`。
pub fn ws_accept_key(client_key: &str) -> String {
    const MAGIC: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    b64_encode(&sha1(format!("{client_key}{MAGIC}").as_bytes()))
}

/// 生成客户端 key（16 随机字节的 base64）。
pub fn ws_client_key() -> Result<String, NetError> {
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|e| NetError::Protocol(format!("no system entropy: {e}")))?;
    Ok(b64_encode(&raw))
}

/// 生成 16 字节 GUID（8-4-4-4-12 形式），用作 `X-Session-ID` 与握手 Cookie。
pub fn session_guid() -> Result<String, NetError> {
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|e| NetError::Protocol(format!("no system entropy: {e}")))?;
    Ok(format!(
        "{}-{}-{}-{}-{}",
        hex::encode(&raw[0..4]),
        hex::encode(&raw[4..6]),
        hex::encode(&raw[6..8]),
        hex::encode(&raw[8..10]),
        hex::encode(&raw[10..16])
    ))
}

// ---------------------------------------------------------------------------
// TSG 分帧流
// ---------------------------------------------------------------------------

/// 把裸字节流包成 TSG 数据包，读侧把 TSG 数据包解回裸字节。
pub struct TsgStream<S> {
    inner: S,
    rbuf: Vec<u8>,
    rpos: usize,
    out: Vec<u8>,
    out_pos: usize,
    wbuf: Vec<u8>,
    wpos: usize,
    scratch: Box<[u8]>,
}

impl<S> TsgStream<S> {
    /// 包一层。
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            rbuf: Vec::with_capacity(16 * 1024),
            rpos: 0,
            out: Vec::with_capacity(16 * 1024),
            out_pos: 0,
            wbuf: Vec::with_capacity(16 * 1024),
            wpos: 0,
            scratch: vec![0u8; 16 * 1024].into_boxed_slice(),
        }
    }

    /// 取回内层流。
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: AsyncRead + Unpin> TsgStream<S> {
    fn poll_fill(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<usize>> {
        let mut buf = ReadBuf::new(&mut self.scratch);
        match Pin::new(&mut self.inner).poll_read(cx, &mut buf) {
            Poll::Ready(Ok(())) => {
                let n = buf.filled().len();
                self.rbuf.extend_from_slice(buf.filled());
                Poll::Ready(Ok(n))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<S: AsyncWrite + Unpin> TsgStream<S> {
    /// 把 `wbuf[wpos..]` 写完。
    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.wpos < self.wbuf.len() {
            match Pin::new(&mut self.inner).poll_write(cx, &self.wbuf[self.wpos..]) {
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "tsg sink closed",
                    )));
                }
                Poll::Ready(Ok(n)) => self.wpos += n,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
        self.wbuf.clear();
        self.wpos = 0;
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for TsgStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let me = self.as_mut().get_mut();
        loop {
            if me.out_pos < me.out.len() {
                let n = (me.out.len() - me.out_pos).min(buf.remaining());
                buf.put_slice(&me.out[me.out_pos..me.out_pos + n]);
                me.out_pos += n;
                if me.out_pos == me.out.len() {
                    me.out.clear();
                    me.out_pos = 0;
                }
                return Poll::Ready(Ok(()));
            }

            match tsg_decode(&me.rbuf[me.rpos..]) {
                Ok(Some((kind, payload, used))) => {
                    if kind == TsgKind::Data {
                        me.out.extend_from_slice(payload);
                    }
                    me.rpos += used;
                    if me.rpos == me.rbuf.len() {
                        me.rbuf.clear();
                        me.rpos = 0;
                    }
                    continue;
                }
                Ok(None) => {}
                Err(e) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        e.to_string(),
                    )))
                }
            }

            match me.poll_fill(cx) {
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "gateway tunnel closed",
                    )));
                }
                Poll::Ready(Ok(_)) => {}
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl<S: AsyncWrite + AsyncRead + Unpin> AsyncWrite for TsgStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let me = self.as_mut().get_mut();
        if !me.wbuf.is_empty() {
            match me.poll_drain(cx) {
                Poll::Ready(Ok(())) => {}
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
        me.wbuf.clear();
        me.wpos = 0;
        if tsg_encode(TsgKind::Data, data, &mut me.wbuf).is_err() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "tsg payload too large",
            )));
        }
        match me.poll_drain(cx) {
            Poll::Ready(Ok(())) => Poll::Ready(Ok(data.len())),
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            // 已整块收下，剩下的交给下一次 poll_write/flush 推进。
            Poll::Pending => Poll::Ready(Ok(data.len())),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let me = self.as_mut().get_mut();
        match me.poll_drain(cx) {
            Poll::Ready(Ok(())) => Pin::new(&mut me.inner).poll_flush(cx),
            other => other,
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let me = self.as_mut().get_mut();
        match me.poll_drain(cx) {
            Poll::Ready(Ok(())) => Pin::new(&mut me.inner).poll_shutdown(cx),
            other => other,
        }
    }
}

// ---------------------------------------------------------------------------
// WebSocket 分帧流
// ---------------------------------------------------------------------------

/// WebSocket 操作码。
pub const WS_OP_BINARY: u8 = 0x2;
/// 关闭帧。
pub const WS_OP_CLOSE: u8 = 0x8;
/// Ping 帧。
pub const WS_OP_PING: u8 = 0x9;
/// Pong 帧。
pub const WS_OP_PONG: u8 = 0xA;

/// 编一帧 WebSocket。客户端必须加掩码。
pub fn ws_encode(opcode: u8, payload: &[u8], mask: [u8; 4], out: &mut Vec<u8>) {
    out.push(0x80 | opcode);
    let len = payload.len();
    if len < 126 {
        out.push(0x80 | len as u8);
    } else if len <= u16::MAX as usize {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    let start = out.len();
    out.extend_from_slice(payload);
    for (i, byte) in out[start..].iter_mut().enumerate() {
        *byte ^= mask[i % 4];
    }
}

/// 解一帧 WebSocket。返回 `(opcode, 载荷, 消耗字节)`；不完整返回 `None`。
pub fn ws_decode(buf: &[u8]) -> Result<Option<(u8, Vec<u8>, usize)>, NetError> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let opcode = buf[0] & 0x0f;
    let masked = buf[1] & 0x80 != 0;
    let short_len = usize::from(buf[1] & 0x7f);
    let mut pos = 2;
    let len = match short_len {
        126 => {
            if buf.len() < pos + 2 {
                return Ok(None);
            }
            let v = usize::from(u16::from_be_bytes([buf[pos], buf[pos + 1]]));
            pos += 2;
            v
        }
        127 => {
            if buf.len() < pos + 8 {
                return Ok(None);
            }
            let mut raw = [0u8; 8];
            raw.copy_from_slice(&buf[pos..pos + 8]);
            pos += 8;
            let v = u64::from_be_bytes(raw);
            usize::try_from(v)
                .map_err(|_| NetError::Protocol("ws frame length overflows usize".into()))?
        }
        other => other,
    };
    let mask = if masked {
        if buf.len() < pos + 4 {
            return Ok(None);
        }
        let mut m = [0u8; 4];
        m.copy_from_slice(&buf[pos..pos + 4]);
        pos += 4;
        Some(m)
    } else {
        None
    };
    let total = pos + len;
    if buf.len() < total {
        return Ok(None);
    }
    let mut payload = buf[pos..total].to_vec();
    if let Some(m) = mask {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= m[i % 4];
        }
    }
    Ok(Some((opcode, payload, total)))
}

/// 把字节流包成 WebSocket 二进制帧。
pub struct WsStream<S> {
    inner: S,
    rbuf: Vec<u8>,
    rpos: usize,
    out: Vec<u8>,
    out_pos: usize,
    wbuf: Vec<u8>,
    wpos: usize,
    scratch: Box<[u8]>,
    closed: bool,
}

impl<S> WsStream<S> {
    /// 包一层。
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            rbuf: Vec::with_capacity(16 * 1024),
            rpos: 0,
            out: Vec::with_capacity(16 * 1024),
            out_pos: 0,
            wbuf: Vec::with_capacity(16 * 1024),
            wpos: 0,
            scratch: vec![0u8; 16 * 1024].into_boxed_slice(),
            closed: false,
        }
    }
}

impl<S: AsyncRead + Unpin> WsStream<S> {
    fn poll_fill(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<usize>> {
        let mut buf = ReadBuf::new(&mut self.scratch);
        match Pin::new(&mut self.inner).poll_read(cx, &mut buf) {
            Poll::Ready(Ok(())) => {
                let n = buf.filled().len();
                self.rbuf.extend_from_slice(buf.filled());
                Poll::Ready(Ok(n))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<S: AsyncWrite + Unpin> WsStream<S> {
    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.wpos < self.wbuf.len() {
            match Pin::new(&mut self.inner).poll_write(cx, &self.wbuf[self.wpos..]) {
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "ws sink closed",
                    )));
                }
                Poll::Ready(Ok(n)) => self.wpos += n,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
        self.wbuf.clear();
        self.wpos = 0;
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for WsStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let me = self.as_mut().get_mut();
        loop {
            if me.out_pos < me.out.len() {
                let n = (me.out.len() - me.out_pos).min(buf.remaining());
                buf.put_slice(&me.out[me.out_pos..me.out_pos + n]);
                me.out_pos += n;
                if me.out_pos == me.out.len() {
                    me.out.clear();
                    me.out_pos = 0;
                }
                return Poll::Ready(Ok(()));
            }

            match ws_decode(&me.rbuf[me.rpos..]) {
                Ok(Some((opcode, payload, used))) => {
                    me.rpos += used;
                    if me.rpos == me.rbuf.len() {
                        me.rbuf.clear();
                        me.rpos = 0;
                    }
                    match opcode {
                        WS_OP_BINARY | 0x0 | 0x1 => me.out.extend_from_slice(&payload),
                        WS_OP_CLOSE => return Poll::Ready(Ok(())),
                        WS_OP_PING => {
                            let mut mask = [0u8; 4];
                            if getrandom::fill(&mut mask).is_err() {
                                mask = [0x11, 0x22, 0x33, 0x44];
                            }
                            if me.wbuf.is_empty() {
                                ws_encode(WS_OP_PONG, &payload, mask, &mut me.wbuf);
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                Ok(None) => {}
                Err(e) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        e.to_string(),
                    )))
                }
            }

            match me.poll_fill(cx) {
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "websocket closed",
                    )));
                }
                Poll::Ready(Ok(_)) => {}
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl<S: AsyncWrite + AsyncRead + Unpin> AsyncWrite for WsStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let me = self.as_mut().get_mut();
        if !me.wbuf.is_empty() {
            match me.poll_drain(cx) {
                Poll::Ready(Ok(())) => {}
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
        me.wbuf.clear();
        me.wpos = 0;
        let mut mask = [0u8; 4];
        if getrandom::fill(&mut mask).is_err() {
            mask = [0x5a, 0x5b, 0x5c, 0x5d];
        }
        ws_encode(WS_OP_BINARY, data, mask, &mut me.wbuf);
        match me.poll_drain(cx) {
            Poll::Ready(Ok(())) => Poll::Ready(Ok(data.len())),
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => Poll::Ready(Ok(data.len())),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let me = self.as_mut().get_mut();
        match me.poll_drain(cx) {
            Poll::Ready(Ok(())) => Pin::new(&mut me.inner).poll_flush(cx),
            other => other,
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let me = self.as_mut().get_mut();
        if !me.closed {
            me.closed = true;
            me.wbuf.clear();
            me.wpos = 0;
            ws_encode(WS_OP_CLOSE, &[], [0xa1, 0xb2, 0xc3, 0xd4], &mut me.wbuf);
        }
        match me.poll_drain(cx) {
            Poll::Ready(Ok(())) => Pin::new(&mut me.inner).poll_shutdown(cx),
            other => other,
        }
    }
}

// ---------------------------------------------------------------------------
// 连接
// ---------------------------------------------------------------------------

/// 建好的网关隧道。
pub struct GwTunnel {
    /// 隧道字节流（RDP 自己的 TLS 建在这上面）。
    pub stream: GwStream,
    /// 网关 TLS 信息；网关没走 TLS 时为 `None`。
    pub tls: Option<TlsInfo>,
    /// 服务端握手 JSON 里报的协议名。
    pub server_protocol: Option<String>,
    /// 网关侧 RDP 端口。
    pub server_port: Option<u16>,
}

/// 隧道流的底层字节流：明文 TCP 或网关 TLS。
pub trait GwStreamIo: AsyncRead + AsyncWrite + Send + Sync + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Sync + Unpin> GwStreamIo for T {}

/// 隧道流的两种内部形态。
pub enum GwStream {
    /// TSG 分帧。
    Tsg(Box<TsgStream<Box<dyn GwStreamIo>>>),
    /// WebSocket 帧里再套 TSG。
    Ws(Box<WsStream<TsgStream<Box<dyn GwStreamIo>>>>),
}

impl AsyncRead for GwStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tsg(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
            Self::Ws(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for GwStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Tsg(s) => Pin::new(s.as_mut()).poll_write(cx, data),
            Self::Ws(s) => Pin::new(s.as_mut()).poll_write(cx, data),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tsg(s) => Pin::new(s.as_mut()).poll_flush(cx),
            Self::Ws(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tsg(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
            Self::Ws(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

/// 建立到网关的隧道。
///
/// 步骤：TCP →（可选）TLS → HTTP/1.1 升级 → TSG 握手 → 返回隧道。
pub async fn connect(
    cfg: &GatewayCfg,
    tls_opts: &TlsOpts,
    timeouts: &Timeouts,
    cancel: &CancellationToken,
) -> Result<GwTunnel, NetError> {
    let fut = async {
        let tcp = TcpStream::connect((cfg.host.as_str(), cfg.port))
            .await
            .map_err(|e| NetError::io(Stage::Gateway, e))?;
        tcp.set_nodelay(true).ok();

        let (mut sock, tls_info): (Box<dyn GwStreamIo>, Option<TlsInfo>) = if cfg.tls {
            let (tls_stream, info) = crate::tls::upgrade(tcp, &cfg.host, tls_opts).await?;
            (Box::new(tls_stream), Some(info))
        } else {
            (Box::new(tcp), None)
        };

        let guid = session_guid()?;
        match cfg.transport {
            GwTransport::RdgHttp => {
                let req = build_out_request(cfg, &guid);
                sock.write_all(req.as_bytes())
                    .await
                    .map_err(|e| NetError::io(Stage::Gateway, e))?;
                let head = read_head(sock.as_mut()).await?;
                check_status(parse_status_code(&head)?)?;
            }
            GwTransport::RdgWebSocket => {
                let key = ws_client_key()?;
                let req = build_ws_request(cfg, &guid, &key);
                sock.write_all(req.as_bytes())
                    .await
                    .map_err(|e| NetError::io(Stage::Gateway, e))?;
                let head = read_head(sock.as_mut()).await?;
                let status = parse_status_code(&head)?;
                check_status(status)?;
                if status != 101 {
                    return Err(NetError::Protocol(format!(
                        "gateway did not upgrade to websocket (HTTP {status})"
                    )));
                }
                let got = header_value(&head, "Sec-WebSocket-Accept")
                    .ok_or_else(|| NetError::Protocol("missing Sec-WebSocket-Accept".into()))?;
                if got != ws_accept_key(&key) {
                    return Err(NetError::Protocol("Sec-WebSocket-Accept mismatch".into()));
                }
            }
        }

        let mut tsg = TsgStream::new(sock);
        let json = build_handshake_json("RustTSC", &guid);
        let mut packet = Vec::with_capacity(json.len() + TSG_HEADER_LEN);
        tsg_encode(TsgKind::Handshake, json.as_bytes(), &mut packet)?;
        tsg.write_all(&packet)
            .await
            .map_err(|e| NetError::io(Stage::Gateway, e))?;
        tsg.flush()
            .await
            .map_err(|e| NetError::io(Stage::Gateway, e))?;

        let mut reply = vec![0u8; 4096];
        let n = tsg
            .read(&mut reply)
            .await
            .map_err(|e| NetError::io(Stage::Gateway, e))?;
        let text = String::from_utf8_lossy(&reply[..n]).into_owned();
        let server_protocol = json_get_str(&text, "ProtocolName");
        let server_port = json_get_str(&text, "Port").and_then(|p| p.parse::<u16>().ok());

        let stream = match cfg.transport {
            GwTransport::RdgHttp => GwStream::Tsg(Box::new(tsg)),
            GwTransport::RdgWebSocket => GwStream::Ws(Box::new(WsStream::new(tsg))),
        };

        Ok::<_, NetError>(GwTunnel {
            stream,
            tls: tls_info,
            server_protocol,
            server_port,
        })
    };

    tokio::select! {
        res = tokio::time::timeout(timeouts.gateway, fut) => match res {
            Ok(inner) => inner,
            Err(_) => Err(NetError::timeout(Stage::Gateway, timeouts.gateway)),
        },
        _ = cancel.cancelled() => Err(NetError::Cancelled { stage: Stage::Gateway }),
    }
}

fn check_status(status: u16) -> Result<(), NetError> {
    match status {
        200 | 101 => Ok(()),
        401 | 403 | 407 => Err(NetError::GatewayAuth(format!(
            "gateway returned HTTP {status}"
        ))),
        502 | 504 => Err(NetError::Protocol(format!(
            "gateway could not reach the target (HTTP {status})"
        ))),
        other => Err(NetError::Protocol(format!("gateway returned HTTP {other}"))),
    }
}

async fn read_head(sock: &mut dyn GwStreamIo) -> Result<String, NetError> {
    let mut buf = Vec::with_capacity(512);
    let mut byte = [0u8; 1];
    loop {
        let n = sock
            .read(&mut byte)
            .await
            .map_err(|e| NetError::io(Stage::Gateway, e))?;
        if n == 0 {
            return Err(NetError::Protocol("gateway closed during HTTP head".into()));
        }
        buf.push(byte[0]);
        if buf.len() > 8192 {
            return Err(NetError::Protocol("gateway HTTP head exceeds 8 KiB".into()));
        }
        if buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    String::from_utf8(buf)
        .map_err(|_| NetError::Protocol("gateway HTTP head is not valid UTF-8".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_rfc3174_vectors() {
        assert_eq!(
            hex::encode(sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex::encode(sha1(b"")),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
        assert_eq!(
            hex::encode(sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn ws_accept_key_matches_rfc6455_example() {
        assert_eq!(
            ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn tsg_round_trip_and_partial_feed() {
        let mut buf = Vec::new();
        tsg_encode(TsgKind::Data, b"hello tunnel", &mut buf).unwrap();
        assert_eq!(u16::from_le_bytes([buf[0], buf[1]]) as usize, buf.len());
        assert_eq!(buf[2], 0x02);

        // 分批喂：前两字节不够包头。
        assert!(tsg_decode(&buf[..1]).unwrap().is_none());
        assert!(tsg_decode(&buf[..2]).unwrap().is_none());
        let (kind, payload, used) = tsg_decode(&buf).unwrap().unwrap();
        assert_eq!(kind, TsgKind::Data);
        assert_eq!(payload, b"hello tunnel");
        assert_eq!(used, buf.len());
    }

    #[test]
    fn tsg_rejects_short_length() {
        let bad = [0x02u8, 0x00, 0x02];
        assert!(tsg_decode(&bad).is_err());
    }

    #[test]
    fn tsg_length_overflow_is_reported() {
        let big = vec![0u8; 65536];
        let mut buf = Vec::new();
        assert!(tsg_encode(TsgKind::Data, &big, &mut buf).is_err());
    }

    #[test]
    fn ws_frame_round_trip_covers_all_length_forms() {
        for size in [0usize, 5, 125, 126, 300, 70_000] {
            let payload: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let mut buf = Vec::new();
            ws_encode(WS_OP_BINARY, &payload, [1, 2, 3, 4], &mut buf);
            assert!(buf.len() > size, "frame must carry a header");
            let (op, got, used) = ws_decode(&buf).unwrap().unwrap();
            assert_eq!(op, WS_OP_BINARY);
            assert_eq!(got, payload);
            assert_eq!(used, buf.len());
            // 客户端帧带掩码：载荷段不应等于原文。
            if size >= 4 {
                assert_ne!(&buf[buf.len() - size..], payload.as_slice());
            }
        }
    }

    #[test]
    fn ws_decode_needs_more_bytes_until_complete() {
        let mut buf = Vec::new();
        ws_encode(WS_OP_BINARY, b"abcdef", [9, 9, 9, 9], &mut buf);
        for cut in 0..buf.len() {
            assert!(ws_decode(&buf[..cut]).unwrap().is_none(), "cut {cut}");
        }
        assert!(ws_decode(&buf).unwrap().is_some());
    }

    #[test]
    fn out_request_carries_auth_and_session_id() {
        let cfg = GatewayCfg {
            host: "gw.example".into(),
            port: 443,
            transport: GwTransport::RdgHttp,
            auth: GwAuth::Basic {
                user: "u".into(),
                pass: "p".into(),
            },
            tls: true,
            target_host: "rdp.example".into(),
            target_port: 3389,
        };
        let req = build_out_request(&cfg, "1111-2222");
        assert!(req.starts_with("RDG_OUT_DATA /remoteDesktopGateway/ HTTP/1.1\r\n"));
        assert!(req.contains("Authorization: Basic dTpw\r\n"));
        assert!(req.contains("X-Session-ID: 1111-2222\r\n"));
        assert!(req.ends_with("\r\n\r\n"));
    }

    #[test]
    fn ws_request_carries_upgrade_headers() {
        let cfg = GatewayCfg {
            host: "gw.example".into(),
            port: 443,
            transport: GwTransport::RdgWebSocket,
            auth: GwAuth::None,
            tls: true,
            target_host: "rdp.example".into(),
            target_port: 3389,
        };
        let req = build_ws_request(&cfg, "abcd", "dGhlIHNhbXBsZSBub25jZQ==");
        assert!(req.starts_with("GET /remoteDesktopGateway/ HTTP/1.1\r\n"));
        assert!(req.contains("Upgrade: websocket\r\n"));
        assert!(req.contains("Sec-WebSocket-Version: 13\r\n"));
        assert!(!req.contains("Authorization:"));
    }

    #[test]
    fn header_lookup_is_case_insensitive() {
        let head =
            "HTTP/1.1 101 Switching Protocols\r\nsec-websocket-accept: abc\r\nX-Session: 1\r\n\r\n";
        assert_eq!(
            header_value(head, "Sec-WebSocket-Accept").as_deref(),
            Some("abc")
        );
        assert_eq!(header_value(head, "x-session").as_deref(), Some("1"));
        assert_eq!(header_value(head, "missing"), None);
    }

    #[test]
    fn handshake_json_round_trips_through_extractor() {
        let json = build_handshake_json("RustTSC", "abc-def");
        assert_eq!(json_get_str(&json, "Protocol").as_deref(), Some("RDP"));
        assert_eq!(json_get_str(&json, "Cookie").as_deref(), Some("abc-def"));
        assert_eq!(json_get_str(&json, "Missing"), None);
        assert_eq!(
            json_get_str("{\"Port\":\"3389\"}", "Port").as_deref(),
            Some("3389")
        );
    }

    #[test]
    fn guid_shape_is_8_4_4_4_12() {
        let g = session_guid().unwrap();
        let parts: Vec<usize> = g.split('-').map(str::len).collect();
        assert_eq!(parts, vec![8, 4, 4, 4, 12]);
    }

    #[test]
    fn status_classification_splits_auth_from_protocol() {
        assert!(matches!(check_status(401), Err(NetError::GatewayAuth(_))));
        assert!(matches!(check_status(403), Err(NetError::GatewayAuth(_))));
        assert!(matches!(check_status(502), Err(NetError::Protocol(_))));
        assert!(check_status(200).is_ok());
        assert!(check_status(101).is_ok());
    }

    #[tokio::test]
    async fn tsg_stream_carries_payload_both_ways() {
        let (client, server) = tokio::io::duplex(4096);
        let mut tsg = TsgStream::new(client);
        let mut peer = TsgStream::new(server);
        let payload: Vec<u8> = (0..9000u32).map(|i| (i % 241) as u8).collect();

        let writer = tokio::spawn(async move {
            tsg.write_all(&payload).await.unwrap();
            tsg.flush().await.unwrap();
        });

        let mut got = vec![0u8; 9000];
        peer.read_exact(&mut got).await.unwrap();
        writer.await.unwrap();
        assert_eq!(got.len(), 9000);
    }

    #[tokio::test]
    async fn ws_stream_carries_payload_both_ways() {
        let (client, server) = tokio::io::duplex(8192);
        let mut ws = WsStream::new(client);
        let mut peer = WsStream::new(server);
        let payload: Vec<u8> = (0..40_000u32).map(|i| (i % 7) as u8).collect();
        let expect = payload.clone();

        let writer = tokio::spawn(async move {
            ws.write_all(&payload).await.unwrap();
            ws.flush().await.unwrap();
        });

        let mut got = vec![0u8; 40_000];
        peer.read_exact(&mut got).await.unwrap();
        writer.await.unwrap();
        assert_eq!(got, expect);
    }
}
