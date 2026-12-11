//! 代理：SOCKS5（无认证 / 用户口令）与 HTTP CONNECT。
//!
//! 两种代理都只做「把 TCP 连到目标」这一步，返回的 `TcpStream` 交给上层继续 TLS。

use std::net::IpAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::error::NetError;

/// 代理配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyCfg {
    /// SOCKS5（RFC 1928），可选 RFC 1929 用户口令认证。
    Socks5 {
        /// 代理主机。
        host: String,
        /// 代理端口。
        port: u16,
        /// 用户名与口令。
        user: Option<(String, String)>,
    },
    /// HTTP CONNECT 隧道，可选 Basic 认证。
    HttpConnect {
        /// 代理主机。
        host: String,
        /// 代理端口。
        port: u16,
        /// 用户名与口令。
        user: Option<(String, String)>,
    },
}

impl ProxyCfg {
    /// 代理地址。
    pub fn addr(&self) -> String {
        match self {
            Self::Socks5 { host, port, .. } | Self::HttpConnect { host, port, .. } => {
                format!("{host}:{port}")
            }
        }
    }
}

/// 经代理连到 `target_host:target_port`。
pub async fn connect(
    cfg: &ProxyCfg,
    target_host: &str,
    target_port: u16,
    timeout: Duration,
) -> Result<TcpStream, NetError> {
    let fut = async {
        let mut stream = TcpStream::connect(cfg.addr())
            .await
            .map_err(|e| NetError::io(crate::error::Stage::Proxy, e))?;
        stream.set_nodelay(true).ok();
        match cfg {
            ProxyCfg::Socks5 { user, .. } => {
                socks5_handshake(&mut stream, target_host, target_port, user.as_ref()).await?
            }
            ProxyCfg::HttpConnect { user, .. } => {
                http_connect_handshake(&mut stream, target_host, target_port, user.as_ref()).await?
            }
        }
        Ok::<_, NetError>(stream)
    };

    match tokio::time::timeout(timeout, fut).await {
        Ok(res) => res,
        Err(_) => Err(NetError::timeout(crate::error::Stage::Proxy, timeout)),
    }
}

async fn socks5_handshake(
    stream: &mut TcpStream,
    target_host: &str,
    target_port: u16,
    user: Option<&(String, String)>,
) -> Result<(), NetError> {
    let greeting: &[u8] = if user.is_some() {
        &[0x05, 0x02, 0x00, 0x02]
    } else {
        &[0x05, 0x01, 0x00]
    };
    stream
        .write_all(greeting)
        .await
        .map_err(|e| NetError::io(crate::error::Stage::Proxy, e))?;

    let mut resp = [0u8; 2];
    read_exact_proxy(stream, &mut resp).await?;
    if resp[0] != 0x05 {
        return Err(NetError::Proxy(format!(
            "unexpected socks version 0x{:02x}",
            resp[0]
        )));
    }
    match resp[1] {
        0x00 => {}
        0x02 => {
            let (u, p) = user.ok_or_else(|| {
                NetError::Proxy("proxy asked for user/password but none configured".into())
            })?;
            socks5_auth(stream, u, p).await?;
        }
        0xff => {
            return Err(NetError::Proxy(
                "no acceptable authentication method".into(),
            ))
        }
        other => {
            return Err(NetError::Proxy(format!(
                "unsupported auth method 0x{other:02x}"
            )))
        }
    }

    let mut req = vec![0x05u8, 0x01, 0x00];
    push_socks_addr(&mut req, target_host)?;
    req.extend_from_slice(&target_port.to_be_bytes());
    stream
        .write_all(&req)
        .await
        .map_err(|e| NetError::io(crate::error::Stage::Proxy, e))?;

    let mut head = [0u8; 4];
    read_exact_proxy(stream, &mut head).await?;
    if head[1] != 0x00 {
        return Err(NetError::Proxy(format!(
            "socks5 request failed: {}",
            rep_text(head[1])
        )));
    }
    // 吃掉 BND.ADDR + BND.PORT。
    let skip = match head[3] {
        0x01 => 4 + 2,
        0x04 => 16 + 2,
        0x03 => {
            let mut len = [0u8; 1];
            read_exact_proxy(stream, &mut len).await?;
            usize::from(len[0]) + 2
        }
        other => return Err(NetError::Proxy(format!("bad address type 0x{other:02x}"))),
    };
    let mut tail = vec![0u8; skip];
    read_exact_proxy(stream, &mut tail).await?;
    Ok(())
}

async fn socks5_auth(stream: &mut TcpStream, user: &str, pass: &str) -> Result<(), NetError> {
    if user.len() > 255 || pass.len() > 255 {
        return Err(NetError::Config(
            "socks5 credentials longer than 255 bytes".into(),
        ));
    }
    let mut buf = Vec::with_capacity(4 + user.len() + pass.len());
    buf.push(0x01);
    buf.push(user.len() as u8);
    buf.extend_from_slice(user.as_bytes());
    buf.push(pass.len() as u8);
    buf.extend_from_slice(pass.as_bytes());
    stream
        .write_all(&buf)
        .await
        .map_err(|e| NetError::io(crate::error::Stage::Proxy, e))?;

    let mut resp = [0u8; 2];
    read_exact_proxy(stream, &mut resp).await?;
    if resp[1] != 0x00 {
        return Err(NetError::Proxy("socks5 user/password rejected".into()));
    }
    Ok(())
}

fn push_socks_addr(buf: &mut Vec<u8>, host: &str) -> Result<(), NetError> {
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => {
            buf.push(0x01);
            buf.extend_from_slice(&v4.octets());
        }
        Ok(IpAddr::V6(v6)) => {
            buf.push(0x04);
            buf.extend_from_slice(&v6.octets());
        }
        Err(_) => {
            let bytes = host.as_bytes();
            if bytes.len() > 255 {
                return Err(NetError::Config("hostname longer than 255 bytes".into()));
            }
            buf.push(0x03);
            buf.push(bytes.len() as u8);
            buf.extend_from_slice(bytes);
        }
    }
    Ok(())
}

fn rep_text(rep: u8) -> &'static str {
    match rep {
        0x01 => "general failure",
        0x02 => "connection not allowed",
        0x03 => "network unreachable",
        0x04 => "host unreachable",
        0x05 => "connection refused",
        0x06 => "ttl expired",
        0x07 => "command not supported",
        0x08 => "address type not supported",
        _ => "unknown",
    }
}

async fn http_connect_handshake(
    stream: &mut TcpStream,
    target_host: &str,
    target_port: u16,
    user: Option<&(String, String)>,
) -> Result<(), NetError> {
    let authority = format!("{target_host}:{target_port}");
    let mut req = format!(
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Connection: Keep-Alive\r\n"
    );
    if let Some((u, p)) = user {
        let token = b64_encode(format!("{u}:{p}").as_bytes());
        req.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    req.push_str("\r\n");
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| NetError::io(crate::error::Stage::Proxy, e))?;

    let head = read_http_head(stream).await?;
    let status = parse_status_code(&head)?;
    match status {
        200 => Ok(()),
        407 => Err(NetError::Proxy(
            "proxy authentication required (407)".into(),
        )),
        403 => Err(NetError::Proxy("proxy refused the target (403)".into())),
        other => Err(NetError::Proxy(format!("proxy returned HTTP {other}"))),
    }
}

/// 读 HTTP 头直到空行（上限 8 KiB）。
pub(crate) async fn read_http_head(stream: &mut TcpStream) -> Result<String, NetError> {
    let mut buf = Vec::with_capacity(512);
    let mut byte = [0u8; 1];
    loop {
        let n = stream
            .read(&mut byte)
            .await
            .map_err(|e| NetError::io(crate::error::Stage::Proxy, e))?;
        if n == 0 {
            return Err(NetError::Proxy("connection closed during HTTP head".into()));
        }
        buf.push(byte[0]);
        if buf.len() > 8192 {
            return Err(NetError::Proxy("HTTP head exceeds 8 KiB".into()));
        }
        if buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    String::from_utf8(buf).map_err(|_| NetError::Protocol("HTTP head is not valid UTF-8".into()))
}

/// 取状态行里的状态码。
pub(crate) fn parse_status_code(head: &str) -> Result<u16, NetError> {
    let line = head
        .split("\r\n")
        .next()
        .ok_or_else(|| NetError::Protocol("empty HTTP response".into()))?;
    let mut parts = line.split(' ');
    let _version = parts.next();
    let code = parts
        .next()
        .ok_or_else(|| NetError::Protocol(format!("malformed status line: {line}")))?;
    code.parse::<u16>()
        .map_err(|_| NetError::Protocol(format!("bad status code: {code}")))
}

async fn read_exact_proxy(stream: &mut TcpStream, buf: &mut [u8]) -> Result<(), NetError> {
    stream
        .read_exact(buf)
        .await
        .map_err(|e| NetError::io(crate::error::Stage::Proxy, e))?;
    Ok(())
}

/// 取 IPv4/IPv6 字面量的可读形式，供日志与 SNI 判定。
pub(crate) fn literal_ip(host: &str) -> Option<IpAddr> {
    host.parse::<IpAddr>().ok()
}

/// 判断主机串是不是 IPv4/IPv6 字面量。
pub fn is_ip_literal(host: &str) -> bool {
    literal_ip(host).is_some()
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// 标准 base64 编码（带 `=` 填充），用于 Basic 认证头。
pub fn b64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(B64[(b0 >> 2) as usize] as char);
        out.push(B64[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"f"), "Zg==");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert_eq!(b64_encode(b"foo"), "Zm9v");
        assert_eq!(b64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(b64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(b64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(b64_encode(b"user:pass"), "dXNlcjpwYXNz");
    }

    #[test]
    fn status_code_parsing() {
        assert_eq!(parse_status_code("HTTP/1.1 200 OK\r\n\r\n").unwrap(), 200);
        assert_eq!(
            parse_status_code("HTTP/1.1 407 Proxy Authentication Required\r\n").unwrap(),
            407
        );
        assert!(parse_status_code("garbage").is_err());
    }

    #[test]
    fn socks_addr_encoding_covers_all_three_forms() {
        let mut buf = Vec::new();
        push_socks_addr(&mut buf, "192.0.2.7").unwrap();
        assert_eq!(buf, vec![0x01, 192, 0, 2, 7]);

        let mut buf = Vec::new();
        push_socks_addr(&mut buf, "rdp.example").unwrap();
        assert_eq!(buf[0], 0x03);
        assert_eq!(buf[1], 11);
        assert_eq!(&buf[2..], b"rdp.example");

        let mut buf = Vec::new();
        push_socks_addr(&mut buf, "::1").unwrap();
        assert_eq!(buf[0], 0x04);
        assert_eq!(buf.len(), 1 + 16);
        assert!(is_ip_literal("10.0.0.1"));
        assert!(!is_ip_literal("rdp.example"));
    }

    /// 假 SOCKS5 服务端：收问候、收请求，然后按 `rep` 回复。
    ///
    /// 返回值是服务端实际读到的请求头，供断言目标地址编码。
    async fn fake_socks5(rep: u8) -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();

            let mut greeting = [0u8; 3];
            sock.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting[0], 0x05);
            sock.write_all(&[0x05, 0x00]).await.unwrap();

            let mut head = [0u8; 4];
            sock.read_exact(&mut head).await.unwrap();
            let mut request = head.to_vec();
            let tail_len = match head[3] {
                0x01 => 4 + 2,
                0x04 => 16 + 2,
                _ => {
                    let mut len_byte = [0u8; 1];
                    sock.read_exact(&mut len_byte).await.unwrap();
                    request.push(len_byte[0]);
                    usize::from(len_byte[0]) + 2
                }
            };
            let mut tail = vec![0u8; tail_len];
            sock.read_exact(&mut tail).await.unwrap();
            request.extend_from_slice(&tail);

            sock.write_all(&[0x05, rep, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await
                .unwrap();
            request
        });
        (port, handle)
    }

    #[tokio::test]
    async fn socks5_no_auth_succeeds() {
        let (port, server) = fake_socks5(0x00).await;
        let cfg = ProxyCfg::Socks5 {
            host: "127.0.0.1".into(),
            port,
            user: None,
        };
        let stream = connect(&cfg, "rdp.example", 3389, Duration::from_secs(5))
            .await
            .expect("socks5 connect");
        assert!(stream.peer_addr().is_ok());
        let request = server.await.unwrap();
        assert_eq!(&request[0..4], &[0x05, 0x01, 0x00, 0x03]);
        let pos = request
            .windows(11)
            .position(|w| w == b"rdp.example")
            .expect("host must appear in the request");
        assert_eq!(
            request[pos - 1] as usize,
            b"rdp.example".len(),
            "domain length must precede the host; request={request:?}"
        );
        assert_eq!(&request[pos + 11..pos + 13], &3389u16.to_be_bytes());
    }

    #[tokio::test]
    async fn socks5_refusal_is_classified_as_proxy_error() {
        let (port, _server) = fake_socks5(0x05).await;
        let cfg = ProxyCfg::Socks5 {
            host: "127.0.0.1".into(),
            port,
            user: None,
        };
        let err = connect(&cfg, "10.1.2.3", 3389, Duration::from_secs(5))
            .await
            .expect_err("must be refused");
        assert!(matches!(err, NetError::Proxy(_)), "got {err:?}");
        // 目标拒绝连是按「可重试」处理的，和 TCP 建连失败同一类。
        assert!(err.retryable());
        assert_eq!(err.stage(), Some(crate::error::Stage::Proxy));
    }

    /// 假 HTTP CONNECT 服务端。
    async fn fake_http_connect(status: u16) -> (u16, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut byte = [0u8; 1];
            loop {
                sock.read_exact(&mut byte).await.unwrap();
                buf.push(byte[0]);
                if buf.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let text = String::from_utf8(buf.clone()).unwrap();
            let reply = format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\n\r\n");
            sock.write_all(reply.as_bytes()).await.unwrap();
            text
        });
        (port, handle)
    }

    #[tokio::test]
    async fn http_connect_tunnel_established() {
        let (port, server) = fake_http_connect(200).await;
        let cfg = ProxyCfg::HttpConnect {
            host: "127.0.0.1".into(),
            port,
            user: Some(("user".into(), "pass".into())),
        };
        connect(&cfg, "rdp.example", 3389, Duration::from_secs(5))
            .await
            .expect("http connect");
        let head = server.await.unwrap();
        assert!(head.starts_with("CONNECT rdp.example:3389 HTTP/1.1\r\n"));
        assert!(head.contains("Proxy-Authorization: Basic dXNlcjpwYXNz\r\n"));
    }

    #[tokio::test]
    async fn http_connect_407_is_proxy_error() {
        let (port, _server) = fake_http_connect(407).await;
        let cfg = ProxyCfg::HttpConnect {
            host: "127.0.0.1".into(),
            port,
            user: None,
        };
        let err = connect(&cfg, "rdp.example", 3389, Duration::from_secs(5))
            .await
            .expect_err("must fail");
        match err {
            NetError::Proxy(text) => assert!(text.contains("407")),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn connect_is_bounded_by_timeout() {
        // 黑洞服务端：接受连接后什么都不回。
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _keep = listener.accept().await;
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        let cfg = ProxyCfg::Socks5 {
            host: "127.0.0.1".into(),
            port,
            user: None,
        };
        let err = connect(&cfg, "rdp.example", 3389, Duration::from_millis(150))
            .await
            .expect_err("must time out");
        assert!(matches!(err, NetError::ConnectTimeout { .. }));
    }
}
