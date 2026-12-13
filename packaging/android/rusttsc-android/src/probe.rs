//! 连接前的纯 TCP 可达性探测。
//!
//! 用户反馈的「连不上」其实是两类：网络根本没通，和 RDP 协议层失败。这两类在
//! `rusttsc_net` 的错误串里混在一起（都写成 `connect failed`），从日志上分不开。
//! 所以真正去连之前先用标准库做一次 `Socket` + `connect(host, port)`：连上就立刻关掉，
//! 不发一个字节，把结论单独写成一行。判据就变成「探测行说 unreachable，还是说 reachable
//! 但 RDP 失败」。
//!
//! 用法：`session::worker` 在连之前调 [`tcp`]，成功写 [`reachable_line`]，
//! 失败写 [`unreachable_line`] 并把 [`failed_line`] 当错误串往上报。

use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// 探测失败的原因与耗时。
///
/// `ms` 是这一层自己花掉的时间（DNS 解析 + 建连），写进日志好判断是「秒拒」还是「等满超时」。
#[derive(Debug, Clone)]
pub enum ProbeFail {
    /// 主机名解析不出来。
    Dns {
        /// 解析器的原文。
        why: String,
        /// 耗时。
        ms: u128,
    },
    /// 超时内没有连上（丢包、被防火墙静默丢弃）。
    Timeout {
        /// 耗时。
        ms: u128,
    },
    /// 对端明确拒绝（端口没开、有 RST 回来）。
    Refused {
        /// 耗时。
        ms: u128,
    },
    /// 其它 IO 错误（网络不可达、权限被拒等）。
    Io {
        /// 错误原文。
        why: String,
        /// 耗时。
        ms: u128,
    },
}

impl ProbeFail {
    /// 这一层花掉的毫秒数。
    pub fn ms(&self) -> u128 {
        match self {
            Self::Dns { ms, .. } | Self::Timeout { ms } | Self::Refused { ms } | Self::Io { ms, .. } => *ms,
        }
    }

    /// 原因短说法（写探测行）。
    pub fn short(&self) -> String {
        match self {
            Self::Dns { why, .. } => format!("dns: {why}"),
            Self::Timeout { .. } => "timeout".to_string(),
            Self::Refused { .. } => "connection refused".to_string(),
            Self::Io { why, .. } => format!("io: {why}"),
        }
    }

    /// 原因完整说法（写 `FAILED at ...` 行）。
    pub fn long(&self) -> String {
        match self {
            Self::Dns { why, .. } => format!("dns lookup failed: {why}"),
            Self::Timeout { .. } => "connect timed out".to_string(),
            Self::Refused { .. } => "connection refused".to_string(),
            Self::Io { why, .. } => why.clone(),
        }
    }
}

/// 探一次 TCP：能连上返回耗时（毫秒），连不上返回原因。
///
/// `timeout` 是**总预算**：主机名有多个地址时不会每个地址都等满一次超时。
/// 连上之后立刻 drop，探测本身不往对端发任何字节。
pub fn tcp(host: &str, port: u16, timeout: Duration) -> Result<u128, ProbeFail> {
    let t0 = Instant::now();
    let addrs: Vec<SocketAddr> = match (host, port).to_socket_addrs() {
        Ok(it) => it.collect(),
        Err(e) => {
            return Err(ProbeFail::Dns {
                why: e.to_string(),
                ms: t0.elapsed().as_millis(),
            })
        }
    };
    if addrs.is_empty() {
        return Err(ProbeFail::Dns {
            why: "no address for this host".to_string(),
            ms: t0.elapsed().as_millis(),
        });
    }
    let mut last = ProbeFail::Io {
        why: "connect failed".to_string(),
        ms: 0,
    };
    for a in addrs {
        let left = timeout.checked_sub(t0.elapsed()).unwrap_or_default();
        if left.is_zero() {
            return Err(ProbeFail::Timeout {
                ms: t0.elapsed().as_millis(),
            });
        }
        match TcpStream::connect_timeout(&a, left) {
            Ok(s) => {
                drop(s);
                return Ok(t0.elapsed().as_millis());
            }
            Err(e) => {
                let ms = t0.elapsed().as_millis();
                last = match e.kind() {
                    std::io::ErrorKind::TimedOut => ProbeFail::Timeout { ms },
                    std::io::ErrorKind::ConnectionRefused => ProbeFail::Refused { ms },
                    _ => ProbeFail::Io {
                        why: e.to_string(),
                        ms,
                    },
                };
            }
        }
    }
    Err(last)
}

/// 探测成功那一行：`probe tcp HOST:PORT -> reachable in Nms`。
pub fn reachable_line(host: &str, port: u16, ms: u128) -> String {
    format!("probe tcp {host}:{port} -> reachable in {ms}ms")
}

/// 探测失败那一行：`probe tcp HOST:PORT -> unreachable: <原因> after Nms`。
pub fn unreachable_line(host: &str, port: u16, fail: &ProbeFail) -> String {
    format!(
        "probe tcp {host}:{port} -> unreachable: {} after {}ms",
        fail.short(),
        fail.ms()
    )
}

/// 探测失败时的错误串：`FAILED at tcp HOST:PORT after Nms: <原因>`。
///
/// 阶段（tcp）写在串里，和 RDP 阶段的 `FAILED at rdp ...` 分得开；状态行与日志都带它。
pub fn failed_line(host: &str, port: u16, fail: &ProbeFail) -> String {
    format!(
        "FAILED at tcp {host}:{port} after {}ms: {}",
        fail.ms(),
        fail.long()
    )
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    /// 本机上真开一个监听口，探它必须是 reachable。
    #[test]
    fn a_listening_socket_is_reachable() {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind a local listener");
        let port = l.local_addr().expect("local addr").port();
        let ms = tcp("127.0.0.1", port, Duration::from_millis(2000)).expect("reachable");
        let line = reachable_line("127.0.0.1", port, ms);
        assert!(line.starts_with(&format!("probe tcp 127.0.0.1:{port} -> reachable in ")), "{line}");
        assert!(line.ends_with("ms"), "{line}");
        drop(l);
    }

    /// 关掉的端口必须回 unreachable，并且失败行三段齐全（host:port / 阶段 / 耗时）。
    #[test]
    fn a_closed_port_fails_with_a_tcp_failure_line() {
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").expect("bind a local listener");
            l.local_addr().expect("local addr").port()
        };
        let fail = tcp("127.0.0.1", port, Duration::from_millis(500)).expect_err("closed port");
        let unreachable = unreachable_line("127.0.0.1", port, &fail);
        assert!(
            unreachable.starts_with(&format!("probe tcp 127.0.0.1:{port} -> unreachable: ")),
            "{unreachable}"
        );
        let failed = failed_line("127.0.0.1", port, &fail);
        assert!(failed.starts_with(&format!("FAILED at tcp 127.0.0.1:{port} after ")), "{failed}");
        assert!(failed.contains(&format!(" after {}ms: ", fail.ms())), "{failed}");
        assert!(!fail.long().is_empty());
        assert!(!fail.short().is_empty());
    }

    /// 探测行与失败行都要带阶段：tcp 与其它阶段的错误串不能在日志里混起来。
    #[test]
    fn the_lines_keep_the_stage_and_the_host_port() {
        let fail = ProbeFail::Timeout { ms: 5003 };
        assert_eq!(
            failed_line("10.0.0.7", 3390, &fail),
            "FAILED at tcp 10.0.0.7:3390 after 5003ms: connect timed out"
        );
        assert_eq!(
            unreachable_line("10.0.0.7", 3390, &fail),
            "probe tcp 10.0.0.7:3390 -> unreachable: timeout after 5003ms"
        );
        assert_eq!(
            failed_line("h", 1, &ProbeFail::Refused { ms: 3 }),
            "FAILED at tcp h:1 after 3ms: connection refused"
        );
        let dns = ProbeFail::Dns {
            why: "no such host".to_string(),
            ms: 2,
        };
        assert_eq!(failed_line("h", 1, &dns), "FAILED at tcp h:1 after 2ms: dns lookup failed: no such host");
    }

    /// 解析不出主机名时不能等到超时：它属于 DNS 阶段，要单独判。
    #[test]
    fn an_unresolvable_host_fails_at_dns_or_io_without_hanging() {
        let e = tcp("host.invalid", 3389, Duration::from_millis(1500));
        match e {
            Err(f) => assert!(f.ms() <= 5000, "must not burn the whole budget: {f:?}"),
            Ok(_) => panic!("a .invalid name cannot resolve"),
        }
    }
}
