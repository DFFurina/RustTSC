//! 标准库 TCP 传输实现。
//!
//! 不依赖 tokio：阻塞 socket + 读超时。GUI 的后台线程与 CLI 都用它，
//! 也方便在没有 async 运行时的情况下做最小可用连接。
//!
//! `rusttsc-net` 之后会提供 async + TLS + 网关 + 代理的完整实现，
//! 两者实现同一个 [`Transport`] trait，上层不用改。

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crate::transport::{poll_order, ConnectParams, Transport};

/// 一次拨号的结果。
#[derive(Debug, Clone)]
pub struct DialOutcome {
    /// 解析到的地址。
    pub addr: String,
    /// DNS 解析耗时。
    pub resolve: Duration,
    /// TCP 连接耗时。
    pub connect: Duration,
}

/// 阻塞式 TCP 传输。
pub struct TcpTransport {
    sock: TcpStream,
    /// 单次 poll 的等待上限；避免 GUI/CLI 卡死。
    read_timeout: Duration,
    /// 累计读入字节，用于指标。
    bytes_read: u64,
    /// 累计写出字节。
    bytes_written: u64,
}

impl TcpTransport {
    /// 拨号并设置超时。`nodelay` 打开可显著降低输入回显延迟。
    pub fn dial(
        params: &ConnectParams,
        timeout: Duration,
        read_timeout: Duration,
    ) -> Result<(Self, DialOutcome), std::io::Error> {
        let t0 = Instant::now();
        let addrs = (params.host.as_str(), params.port).to_socket_addrs()?;
        let addr = addrs
            .into_iter()
            .next()
            .ok_or_else(|| std::io::Error::new(ErrorKind::NotFound, "no address resolved"))?;
        let resolve = t0.elapsed();

        let t1 = Instant::now();
        let sock = TcpStream::connect_timeout(&addr, timeout)?;
        sock.set_read_timeout(Some(read_timeout))?;
        sock.set_write_timeout(Some(timeout))?;
        // 交互式远程桌面必须关掉 Nagle，否则按键会攒包。
        sock.set_nodelay(true)?;
        let connect = t1.elapsed();

        Ok((
            Self {
                sock,
                read_timeout,
                bytes_read: 0,
                bytes_written: 0,
            },
            DialOutcome {
                addr: addr.to_string(),
                resolve,
                connect,
            },
        ))
    }

    /// 累计读入字节。
    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }

    /// 累计写出字节。
    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    /// 读超时设置。
    pub fn read_timeout(&self) -> Duration {
        self.read_timeout
    }

    /// 取底层 socket 的只读引用，供 TLS 包装等场景使用。
    pub fn stream(&self) -> &TcpStream {
        &self.sock
    }
}

impl Transport for TcpTransport {
    const POLL_ORDER: u8 = poll_order::LATENCY;

    fn send(&mut self, bytes: &[u8]) -> Result<(), std::io::Error> {
        // write_all 保证完整写出；部分写由标准库内部循环处理。
        self.sock.write_all(bytes)?;
        self.bytes_written += bytes.len() as u64;
        Ok(())
    }

    fn poll_into(&mut self, out: &mut Vec<u8>, _order: u8) -> Result<usize, std::io::Error> {
        // 一次读最多 64 KB；读超时视为「暂无数据」而不是错误，
        // 这样上层可以用轮询节拍驱动，不需要为超时写特例。
        let mut chunk = [0u8; 64 * 1024];
        match self.sock.read(&mut chunk) {
            Ok(0) => Ok(0),
            Ok(n) => {
                out.extend_from_slice(&chunk[..n]);
                self.bytes_read += n as u64;
                Ok(n)
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(0),
            Err(e) => Err(e),
        }
    }

    fn close(&mut self) -> Result<(), std::io::Error> {
        // shutdown 比 drop 更明确：让对端立刻看到 FIN。
        let _ = self.sock.shutdown(std::net::Shutdown::Both);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn dial_reports_resolve_and_connect() {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = l.local_addr().unwrap().port();
        let accept = std::thread::spawn(move || {
            let _ = l.accept();
        });
        let p = ConnectParams {
            host: "127.0.0.1".into(),
            port,
            ..Default::default()
        };
        let (t, o) = TcpTransport::dial(&p, Duration::from_secs(2), Duration::from_millis(200))
            .expect("dial");
        assert!(o.addr.contains("127.0.0.1"));
        assert!(o.connect < Duration::from_secs(2));
        let _ = accept.join();
        drop(t);
    }

    #[test]
    fn send_and_receive_round_trip() {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().expect("accept");
            let mut buf = [0u8; 8];
            let n = s.read(&mut buf).expect("read");
            s.write_all(&buf[..n]).expect("write");
            n
        });
        let p = ConnectParams {
            host: "127.0.0.1".into(),
            port,
            ..Default::default()
        };
        let (mut t, _) = TcpTransport::dial(&p, Duration::from_secs(2), Duration::from_millis(500))
            .expect("dial");
        t.send(b"PING").expect("send");
        assert_eq!(t.bytes_written(), 4);
        let mut out = Vec::new();
        let n = t.poll_into(&mut out, poll_order::LATENCY).expect("poll");
        assert_eq!(n, 4);
        assert_eq!(&out[..4], b"PING");
        assert_eq!(t.bytes_read(), 4);
        assert_eq!(h.join().unwrap(), 4);
    }

    #[test]
    fn read_timeout_is_not_an_error() {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let (s, _) = l.accept().expect("accept");
            std::thread::sleep(Duration::from_millis(400));
            drop(s);
        });
        let p = ConnectParams {
            host: "127.0.0.1".into(),
            port,
            ..Default::default()
        };
        let (mut t, _) = TcpTransport::dial(&p, Duration::from_secs(2), Duration::from_millis(80))
            .expect("dial");
        let mut out = Vec::new();
        let n = t
            .poll_into(&mut out, poll_order::LATENCY)
            .expect("timeout must be Ok");
        assert_eq!(n, 0);
        let _ = h.join();
    }

    #[test]
    fn close_shuts_down_stream() {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().expect("accept");
            let mut buf = [0u8; 4];
            let _ = s.read(&mut buf);
        });
        let p = ConnectParams {
            host: "127.0.0.1".into(),
            port,
            ..Default::default()
        };
        let (mut t, _) = TcpTransport::dial(&p, Duration::from_secs(2), Duration::from_millis(200))
            .expect("dial");
        t.close().expect("close");
        let _ = h.join();
    }

    #[test]
    fn poll_order_is_latency() {
        assert_eq!(<TcpTransport as Transport>::POLL_ORDER, poll_order::LATENCY);
    }
}
