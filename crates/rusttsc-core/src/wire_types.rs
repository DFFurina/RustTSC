//! 连接协商与安全设置相关的本地配置类型。
//!
//! 这些类型是 `rusttsc-client` 的入参，也是 `SessionParams` 的对照基准。

/// RDP 安全协商层，对应 RDP_NEG_REQ 的 requestedProtocols。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SecurityProtocol {
    /// 标准 RDP 安全（PROTOCOL_RDP，0）。
    #[default]
    Rdp,
    /// TLS（PROTOCOL_SSL）。
    Tls,
    /// 凭据安全支持提供程序（PROTOCOL_HYBRID，NLA）。
    Hybrid,
    /// NLA 与服务器强制的账户信息配合使用（PROTOCOL_HYBRID_EX）。
    HybridEx,
}

impl SecurityProtocol {
    /// 该协议在 RDP_NEG_REQ 里的位标志。
    pub const fn flag(self) -> u32 {
        match self {
            SecurityProtocol::Rdp => 0,
            SecurityProtocol::Tls => 0x0000_0001,
            SecurityProtocol::Hybrid => 0x0000_0002,
            SecurityProtocol::HybridEx => 0x0000_0008,
        }
    }

    /// 由服务端 RDP_NEG_RSP 的 selectedProtocol 反推。
    pub const fn from_flag(v: u32) -> Option<Self> {
        match v {
            0 => Some(SecurityProtocol::Rdp),
            0x0000_0001 => Some(SecurityProtocol::Tls),
            0x0000_0002 => Some(SecurityProtocol::Hybrid),
            0x0000_0008 => Some(SecurityProtocol::HybridEx),
            _ => None,
        }
    }

    /// 是否走标准 RDP 安全（需要 Security Exchange PDU 与 RC4 会话密钥）。
    pub const fn is_standard(self) -> bool {
        matches!(self, SecurityProtocol::Rdp)
    }

    /// 是否在 TLS 之上再跑 CredSSP。
    pub const fn needs_credssp(self) -> bool {
        matches!(self, SecurityProtocol::Hybrid | SecurityProtocol::HybridEx)
    }
}

/// 由 SecurityProtocol 推导出的会话安全参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SecuritySettings {
    /// 协商使用的协议。
    pub proto: SecurityProtocol,
    /// 本端是否发送 Security Exchange PDU（标准安全 + 服务端要求加密）。
    pub send_security_exchange: bool,
    /// 服务端 encryptionLevel，0=低 1=客户端兼容 2=高 3=FIPS。
    pub encryption_level: u32,
    /// 服务端 EncryptionMethod 标志位。
    pub encryption_method: u32,
    /// 服务端公钥所属的证书链长度（标准安全路径）。
    pub server_cert_len: u32,
}

/// 一个静态虚拟通道定义（CHANNEL_DEF）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelDef {
    /// 8 字节 ASCII 名称，不足补 0。
    pub name: [u8; 8],
    /// CHANNEL_OPTION_* 位标志。
    pub options: u32,
}

impl ChannelDef {
    /// 由 ASCII 名称构造，名称超过 8 字节时截断。
    pub fn new(name: &str, options: u32) -> Self {
        let mut buf = [0u8; 8];
        for (i, b) in name.bytes().take(8).enumerate() {
            buf[i] = b;
        }
        ChannelDef { name: buf, options }
    }

    /// 名称的 ASCII 形式，尾部 0 被去掉。
    pub fn name_str(&self) -> String {
        let end = self.name.iter().position(|&b| b == 0).unwrap_or(8);
        String::from_utf8_lossy(&self.name[..end]).into_owned()
    }
}

/// 客户端预连接配置，`Session` 全部行为由它派生。
#[derive(Debug, Clone)]
pub struct SessionCfg {
    /// 桌面宽，像素。
    pub width: u16,
    /// 桌面高，像素。
    pub height: u16,
    /// 请求颜色深度，8/15/16/24/32。
    pub color_depth: u16,
    /// 客户端名称，写入 Client Core Data 的 clientName。
    pub client_name: String,
    /// 键盘布局 ID，0 表示使用服务端默认。
    pub keyboard_layout: u32,
    /// 允许的协商协议，按优先级排列。
    pub protocols: Vec<SecurityProtocol>,
    /// 静态虚拟通道列表。
    pub channels: Vec<ChannelDef>,
    /// 是否发送 Client Monitor Data。
    pub send_monitor_data: bool,
    /// 是否启用 Connect-Time Auto-Detection（RTT/带宽测量）。
    pub auto_detect: bool,
    /// 性能标志（PERF_*），0 表示由协商结果推导。
    pub perf_flags: u32,
    /// 显示器数量，写入 Client Monitor Data。
    pub monitor_count: u16,
    /// 初始 Connection Type（0=未指定，自动探测前先用它出档位）。
    pub connection_type: u32,
}

impl Default for SessionCfg {
    fn default() -> Self {
        SessionCfg {
            width: 1920,
            height: 1080,
            color_depth: 32,
            client_name: "RustTSC".to_string(),
            keyboard_layout: 0,
            protocols: vec![
                SecurityProtocol::Hybrid,
                SecurityProtocol::Tls,
                SecurityProtocol::Rdp,
            ],
            channels: vec![],
            send_monitor_data: true,
            auto_detect: true,
            perf_flags: 0,
            monitor_count: 1,
            connection_type: 0,
        }
    }
}

impl SessionCfg {
    /// 按需请求的标准静态通道集合，调用方可在此基础上增删。
    pub fn with_default_channels(mut self) -> Self {
        self.channels = vec![
            ChannelDef::new("rdpdr", 0x8080_0000),
            ChannelDef::new("rdpsnd", 0x8080_0000),
            ChannelDef::new("cliprdr", 0xC0A0_0000),
            ChannelDef::new("drdynvc", 0x8080_0000),
        ];
        self
    }

    /// 请求的协议位掩码，写入 RDP_NEG_REQ。
    pub fn protocol_mask(&self) -> u32 {
        self.protocols.iter().fold(0, |a, p| a | p.flag())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_flags_round_trip() {
        for (p, f) in [
            (SecurityProtocol::Rdp, 0x0u32),
            (SecurityProtocol::Tls, 0x1),
            (SecurityProtocol::Hybrid, 0x2),
            (SecurityProtocol::HybridEx, 0x8),
        ] {
            assert_eq!(p.flag(), f);
            assert_eq!(SecurityProtocol::from_flag(f), Some(p));
        }
        assert_eq!(SecurityProtocol::from_flag(0x4), None);
    }

    #[test]
    fn channel_name_is_nul_trimmed() {
        let d = ChannelDef::new("drdynvc", 0x1);
        assert_eq!(d.name_str(), "drdynvc");
        assert_eq!(d.name, *b"drdynvc\0");
    }

    #[test]
    fn default_protocol_mask_is_hybrid_tls_rdp() {
        assert_eq!(SessionCfg::default().protocol_mask(), 0x3);
    }

    #[test]
    fn default_channels_include_drdynvc() {
        let c = SessionCfg::default().with_default_channels();
        assert_eq!(c.channels.len(), 4);
        assert!(c.channels.iter().any(|d| d.name_str() == "drdynvc"));
    }
}
