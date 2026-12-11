//! 传输层抽象。
//!
//! `rusttsc-net` 提供真实实现（TCP / TLS / 网关 / 代理），测试用假实现。
//! 接口刻意很窄：批量发、批量收、关闭。这样既能复用缓冲，也方便替换。

/// 轮询顺序提示：让实现知道调用方更关心延迟还是吞吐。
pub mod poll_order {
    /// 低延迟：有数据立刻返回，哪怕很少。
    pub const LATENCY: u8 = 0;
    /// 吞吐：尽量收满缓冲再返回。
    pub const THROUGHPUT: u8 = 1;
}

/// 传输层。
pub trait Transport {
    /// 本实现期望的轮询顺序。
    const POLL_ORDER: u8 = poll_order::LATENCY;

    /// 发送字节。要求实现内部保证完整写出（可分片）。
    fn send(&mut self, bytes: &[u8]) -> Result<(), std::io::Error>;

    /// 读入可读数据到 `out` 的尾部，返回读入字节数；0 表示暂无可读（非阻塞语义）。
    ///
    /// 实现必须允许 `out` 里已经有未消费的字节（状态机的半包缓冲就放在那里）。
    fn poll_into(&mut self, out: &mut Vec<u8>, order: u8) -> Result<usize, std::io::Error>;

    /// 关闭连接。
    fn close(&mut self) -> Result<(), std::io::Error>;
}

/// 连接参数：拨号所需的最小信息集合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectParams {
    /// 主机名或 IP。
    pub host: String,
    /// 端口。
    pub port: u16,
    /// 用户名。
    pub username: Option<String>,
    /// 域。
    pub domain: Option<String>,
    /// 口令。**不允许进日志**，只用于认证。
    pub password: Option<String>,
    /// 网关主机。
    pub gateway: Option<String>,
    /// 代理 URL。
    pub proxy: Option<String>,
}

impl Default for ConnectParams {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 3389,
            username: None,
            domain: None,
            password: None,
            gateway: None,
            proxy: None,
        }
    }
}

impl ConnectParams {
    /// 主机:端口 的显示形式，日志里用它。
    pub fn endpoint(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// 是否配置了代理。
    pub fn has_proxy(&self) -> bool {
        self.proxy.as_ref().is_some_and(|p| !p.is_empty())
    }

    /// 是否走网关。
    pub fn uses_gateway(&self) -> bool {
        self.gateway.as_ref().is_some_and(|g| !g.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_formats_ipv6_with_brackets() {
        let p = ConnectParams {
            host: "fe80::1".into(),
            port: 3389,
            ..Default::default()
        };
        assert_eq!(p.endpoint(), "[fe80::1]:3389");
    }

    #[test]
    fn endpoint_formats_hostname_plain() {
        let p = ConnectParams {
            host: "rdp.example.com".into(),
            port: 3390,
            ..Default::default()
        };
        assert_eq!(p.endpoint(), "rdp.example.com:3390");
    }

    #[test]
    fn proxy_and_gateway_detection() {
        let mut p = ConnectParams::default();
        assert!(!p.has_proxy());
        assert!(!p.uses_gateway());
        p.proxy = Some(String::new());
        assert!(!p.has_proxy(), "empty proxy string must not count");
        p.proxy = Some("socks5://127.0.0.1:1080".into());
        assert!(p.has_proxy());
        p.gateway = Some("gw.example.com".into());
        assert!(p.uses_gateway());
    }

    #[test]
    fn default_port_is_3389() {
        assert_eq!(ConnectParams::default().port, 3389);
    }
}
