//! 服务端配置：JSON 文件 + 命令行覆盖。
//!
//! 缺省值全部取「安全最严 + 无副作用」：只监听、不写盘、不联网。
//! 未显式调用 `write_default` 时不会在磁盘留下任何文件。

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{Result, ServerError};

/// 默认监听端口（RDP）。
pub const DEFAULT_PORT: u16 = 3389;
/// 默认会话上限。
pub const DEFAULT_MAX_SESSIONS: usize = 2;
/// 桌面尺寸下限，低于此值的客户端请求不接受。
pub const MIN_DESKTOP: u16 = 640;
/// 桌面尺寸上限。
pub const MAX_DESKTOP: u16 = 4096;

/// 一个 IPv4/IPv6 网段或单地址。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    net: IpAddr,
    bits: u8,
}

impl Cidr {
    /// 单地址：掩码长度取满。
    pub fn host(ip: IpAddr) -> Self {
        let bits = match ip {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        Self { net: ip, bits }
    }

    /// 是否包含该地址。IPv4 映射的 IPv6 地址会按 v4 比较。
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = match ip {
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(v6),
            },
            other => other,
        };
        match (self.net, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let host = u32::from(ip);
                let net = u32::from(net);
                let mask = if self.bits == 0 {
                    0
                } else {
                    u32::MAX << (32_u32.saturating_sub(u32::from(self.bits)))
                };
                (host & mask) == (net & mask)
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let host = u128::from(ip);
                let net = u128::from(net);
                let mask = if self.bits == 0 {
                    0
                } else {
                    u128::MAX << (128_u32.saturating_sub(u32::from(self.bits)))
                };
                (host & mask) == (net & mask)
            }
            _ => false,
        }
    }
}

impl FromStr for Cidr {
    type Err = ServerError;

    fn from_str(s: &str) -> Result<Self> {
        let s = s.trim();
        let (addr, len) = match s.split_once('/') {
            Some((a, l)) => (a, Some(l)),
            None => (s, None),
        };
        let ip: IpAddr = addr
            .parse()
            .map_err(|_| ServerError::cfg(format!("invalid address `{s}`")))?;
        match len {
            None => Ok(Self::host(ip)),
            Some(l) => {
                let bits: u8 = l
                    .parse()
                    .map_err(|_| ServerError::cfg(format!("invalid prefix length `{l}`")))?;
                let max = if ip.is_ipv4() { 32 } else { 128 };
                if bits > max {
                    return Err(ServerError::cfg(format!("prefix length {bits} > {max}")));
                }
                Ok(Self { net: ip, bits })
            }
        }
    }
}

impl fmt::Display for Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.net, self.bits)
    }
}

impl Serialize for Cidr {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Cidr {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::from_str(&s).map_err(serde::de::Error::custom)
    }
}

/// 采集后端。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CaptureBackend {
    /// 只走 GDI 软件路径（默认，无 GPU 依赖）。
    #[default]
    Gdi,
    /// 只走 Desktop Duplication（贪图加速时显式开启）。
    Dxgi,
    /// 先探测 Desktop Duplication，失败自动回退 GDI。
    Auto,
}

impl CaptureBackend {
    /// 用于日志的名字。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Gdi => "gdi",
            Self::Dxgi => "dxgi",
            Self::Auto => "auto",
        }
    }
}

/// 缩放算法。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ScaleMode {
    /// 最近邻，最快，低占用优先时的默认值。
    #[default]
    Nearest,
    /// 双线性，质量好一点，1080p 上单帧几毫秒到几十毫秒。
    Bilinear,
}

/// 采屏配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CaptureCfg {
    /// 采集后端。
    pub backend: CaptureBackend,
    /// 采纳客户端请求的分辨率（按 min/max 夹紧），会话内缩放。
    pub honor_client_size: bool,
    /// 桌面宽度下限。
    pub min_width: u16,
    /// 桌面高度下限。
    pub min_height: u16,
    /// 桌面宽度上限。
    pub max_width: u16,
    /// 桌面高度上限。
    pub max_height: u16,
    /// 空闲时的轮询间隔（毫秒），越小越灵敏、越费 CPU。
    pub idle_poll_ms: u64,
    /// 长时间空闲后的轮询间隔（毫秒）；输入事件仍会立刻唤醒采集。
    pub deep_idle_poll_ms: u64,
    /// 有活动时的轮询间隔（毫秒）。
    pub active_poll_ms: u64,
    /// 连续多少毫秒无变化后回到空闲间隔。
    pub idle_after_ms: u64,
    /// 脏区合并窗口（毫秒），同一窗口内的改动合并成一批。
    pub dirty_merge_ms: u64,
    /// 缩放算法。
    pub scale: ScaleMode,
    /// 是否请求 PrintWindow 的整窗渲染标志。
    pub print_full_content: bool,
    /// 只采集指定标题的窗口（空为整个桌面）。
    pub window_title: Option<String>,
}

impl CaptureCfg {
    /// 进入「深度空闲」的等待时长：空闲时长 + 3 秒。
    pub fn deep_idle_after_ms(&self) -> u64 {
        self.idle_after_ms.saturating_add(3000)
    }
}

impl Default for CaptureCfg {
    fn default() -> Self {
        Self {
            backend: CaptureBackend::Gdi,
            honor_client_size: true,
            min_width: MIN_DESKTOP,
            min_height: 480,
            max_width: MAX_DESKTOP,
            max_height: MAX_DESKTOP,
            idle_poll_ms: 200,
            deep_idle_poll_ms: 1000,
            active_poll_ms: 16,
            idle_after_ms: 1500,
            dirty_merge_ms: 24,
            scale: ScaleMode::Bilinear,
            print_full_content: true,
            window_title: None,
        }
    }
}

/// 编码策略配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CodecCfg {
    /// 广告 RemoteFX（图像模式）。
    pub image_rfx: bool,
    /// 广告 RemoteFX（视频模式）。
    pub rfx: bool,
    /// 广告 NSCodec。
    pub nsc: bool,
    /// 带宽档位：auto 用 rusttsc-core 的自动探测，其余为固定档。
    pub tier: String,
    /// 单个更新载荷上限（KB），超过就切成多块。
    pub max_update_kb: u32,
    /// 目标帧率上限。
    pub max_fps: u16,
}

impl Default for CodecCfg {
    fn default() -> Self {
        Self {
            image_rfx: true,
            rfx: true,
            nsc: true,
            tier: "auto".into(),
            max_update_kb: 256,
            max_fps: 30,
        }
    }
}

/// 音频重定向配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioCfg {
    /// 是否挂载 rdpsnd 通道。
    pub enabled: bool,
    /// 是否在服务端播放收到的音频（回放）。纯 CPU，默认关闭。
    pub playback: bool,
    /// 采样率。
    pub sample_rate: u32,
    /// 声道数。
    pub channels: u16,
}

impl Default for AudioCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            playback: false,
            sample_rate: 44100,
            channels: 2,
        }
    }
}

/// 剪贴板重定向配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClipCfg {
    /// 是否挂载 CLIPRDR 通道。
    pub enabled: bool,
    /// 是否允许文本。
    pub text: bool,
    /// 是否允许位图。
    pub bitmap: bool,
    /// 是否允许文件列表。
    pub files: bool,
}

impl Default for ClipCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            text: true,
            bitmap: false,
            files: false,
        }
    }
}

/// TLS 配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TlsCfg {
    /// 是否启用 TLS（默认开）。
    pub enabled: bool,
    /// 证书与私钥所在目录；空表示用数据目录。
    pub dir: String,
    /// 证书文件名。
    pub cert: String,
    /// 私钥文件名。
    pub key: String,
    /// 证书里额外写入的 SAN（主机名或 IP）。
    pub sans: Vec<String>,
}

impl Default for TlsCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            dir: String::new(),
            cert: "server.crt".into(),
            key: "server.key".into(),
            sans: Vec::new(),
        }
    }
}

/// NLA / CredSSP 配置。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NlaCfg {
    /// 是否广告 HYBRID（CredSSP）。需要配置账号密码。
    pub enabled: bool,
    /// 客户端必须走 NLA，否则拒绝。
    pub required: bool,
}

/// 认证与登录限速配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthCfg {
    /// 允许登录的用户名；空表示改判本机账号（由 `allow_anonymous` 决定是否兜底放行）。
    pub user: String,
    /// 口令；空表示只认用户名。
    pub password: Option<String>,
    /// 域，NTLM 应答需要。
    pub domain: String,
    /// 时间窗内允许的失败次数。
    pub max_fails: u32,
    /// 失败计数窗口（秒）。
    pub fail_window_sec: u64,
    /// 超限后的锁定时间（秒）。
    pub lock_sec: u64,
    /// 启动时用 LogonUser 验证本地账号是否存在。
    pub verify_local_account: bool,
    /// 是否无条件放行凭据校验；默认 false（没配账号时默认拒绝）。
    pub allow_anonymous: bool,
    /// 没配账号时，是否允许拿客户端给的凭据去校验**本机账号**（`LogonUserW`）。
    ///
    /// 默认 `false`：那会让一台"没配账号"的机器对外变成一个可尝试登录的入口。
    /// 打开后仍受 `max_fails` / `fail_window_sec` / `lock_sec` 限速约束。
    #[serde(default)]
    pub check_local_account: bool,
}

impl Default for AuthCfg {
    fn default() -> Self {
        Self {
            user: String::new(),
            password: None,
            domain: String::new(),
            max_fails: 5,
            fail_window_sec: 300,
            lock_sec: 300,
            verify_local_account: false,
            allow_anonymous: false,
            check_local_account: false,
        }
    }
}

/// Windows 服务配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServiceCfg {
    /// 服务名。
    pub name: String,
    /// 显示名。
    pub display_name: String,
    /// 描述。
    pub description: String,
    /// 是否自动启动（默认手动，避免自启动垃圾）。
    pub auto_start: bool,
    /// 服务启动时附加的参数。
    pub args: Vec<String>,
}

impl Default for ServiceCfg {
    fn default() -> Self {
        Self {
            name: "RustTSC".into(),
            display_name: "RustTSC RDP Server".into(),
            description: "RustTSC remote desktop server".into(),
            auto_start: false,
            args: Vec::new(),
        }
    }
}

/// 服务端总配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// 监听地址。
    pub bind: String,
    /// 监听端口。
    pub port: u16,
    /// 并发会话上限。
    pub max_sessions: usize,
    /// 单来源 IP 的会话上限。
    pub per_ip_sessions: usize,
    /// 握手超时（秒），超时直接断开。
    pub handshake_timeout_sec: u64,
    /// 空闲断开（秒），0 表示不断开。
    pub idle_timeout_sec: u64,
    /// 允许的来源网段，空表示不限制。
    pub allow: Vec<Cidr>,
    /// 明确拒绝的来源网段，优先级高于 allow。
    pub deny: Vec<Cidr>,
    /// TLS。
    pub tls: TlsCfg,
    /// NLA。
    pub nla: NlaCfg,
    /// 认证。
    pub auth: AuthCfg,
    /// 采屏。
    pub capture: CaptureCfg,
    /// 编码。
    pub codec: CodecCfg,
    /// 音频。
    pub audio: AudioCfg,
    /// 剪贴板。
    pub clip: ClipCfg,
    /// 服务。
    pub service: ServiceCfg,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0".into(),
            port: DEFAULT_PORT,
            max_sessions: DEFAULT_MAX_SESSIONS,
            per_ip_sessions: 2,
            handshake_timeout_sec: 15,
            idle_timeout_sec: 0,
            allow: Vec::new(),
            deny: Vec::new(),
            tls: TlsCfg::default(),
            nla: NlaCfg::default(),
            auth: AuthCfg::default(),
            capture: CaptureCfg::default(),
            codec: CodecCfg::default(),
            audio: AudioCfg::default(),
            clip: ClipCfg::default(),
            service: ServiceCfg::default(),
        }
    }
}

impl Config {
    /// 监听套接字地址。
    pub fn socket_addr(&self) -> Result<SocketAddr> {
        let ip: IpAddr = self
            .bind
            .parse()
            .map_err(|_| ServerError::cfg(format!("invalid bind address `{}`", self.bind)))?;
        Ok(SocketAddr::new(ip, self.port))
    }

    /// 数据目录：`%ProgramData%\RustTSC` 优先，退到 `%APPDATA%\RustTSC`。
    pub fn data_dir() -> PathBuf {
        if let Some(p) = std::env::var_os("ProgramData") {
            let d = PathBuf::from(p).join("RustTSC");
            if !d.as_os_str().is_empty() {
                return d;
            }
        }
        if let Some(p) = std::env::var_os("APPDATA") {
            return PathBuf::from(p).join("RustTSC");
        }
        PathBuf::from(".")
    }

    /// 默认配置文件路径。
    pub fn default_path() -> PathBuf {
        Self::data_dir().join("server.json")
    }

    /// 证书目录。
    pub fn tls_dir(&self) -> PathBuf {
        if self.tls.dir.is_empty() {
            Self::data_dir()
        } else {
            PathBuf::from(&self.tls.dir)
        }
    }

    /// 读配置；文件不存在时返回缺省值，不写盘。
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(ServerError::Io(e)),
        }
    }

    /// 写配置（仅显式调用时才会写盘）。
    pub fn write_default(path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(&Self::default())?;
        std::fs::write(path, text)?;
        Ok(())
    }

    /// 来源是否允许。
    pub fn addr_allowed(&self, ip: IpAddr) -> bool {
        if self.deny.iter().any(|c| c.contains(ip)) {
            return false;
        }
        self.allow.is_empty() || self.allow.iter().any(|c| c.contains(ip))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().expect("ip")
    }

    #[test]
    fn cidr_host_and_prefix() {
        let c: Cidr = "192.168.1.0/24".parse().expect("cidr");
        assert!(c.contains(ip("192.168.1.5")));
        assert!(!c.contains(ip("192.168.2.5")));
        let h = Cidr::host(ip("10.1.2.3"));
        assert!(h.contains(ip("10.1.2.3")));
        assert!(!h.contains(ip("10.1.2.4")));
    }

    #[test]
    fn cidr_v4_mapped_v6() {
        let c: Cidr = "127.0.0.0/8".parse().expect("cidr");
        assert!(c.contains(ip("::ffff:127.0.0.1")));
    }

    #[test]
    fn cidr_rejects_bad_input() {
        assert!("10.0.0.0/40".parse::<Cidr>().is_err());
        assert!("not-an-ip".parse::<Cidr>().is_err());
    }

    #[test]
    fn cidr_roundtrip_json() {
        let v: Vec<Cidr> = vec!["10.0.0.0/8".parse().expect("c"), "::1".parse().expect("c")];
        let s = serde_json::to_string(&v).expect("ser");
        assert_eq!(s, r#"["10.0.0.0/8","::1/128"]"#);
        let back: Vec<Cidr> = serde_json::from_str(&s).expect("de");
        assert_eq!(back, v);
    }

    #[test]
    fn default_config_is_strict_and_writes_nothing() {
        let c = Config::default();
        assert!(c.tls.enabled);
        assert!(!c.nla.required);
        assert_eq!(c.port, DEFAULT_PORT);
        assert!(c.addr_allowed(ip("127.0.0.1")));
        let missing = Config::default_path().with_extension("definitely-missing.json");
        let loaded = Config::load(&missing).expect("load");
        assert_eq!(loaded.port, DEFAULT_PORT);
        assert!(!missing.exists());
    }

    #[test]
    fn deny_wins_over_allow() {
        let mut c = Config::default();
        c.allow = vec!["10.0.0.0/8".parse().expect("c")];
        c.deny = vec!["10.1.0.0/16".parse().expect("c")];
        assert!(c.addr_allowed(ip("10.2.0.1")));
        assert!(!c.addr_allowed(ip("10.1.0.1")));
        assert!(!c.addr_allowed(ip("192.168.0.1")));
    }
}
