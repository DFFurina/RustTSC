//! 全项目唯一的配置真源 `SessionSettings`。
//!
//! 分组覆盖连接、显示、图形、安全、重定向、RemoteApp、重连、日志八块。
//! 取值来源按 `SettingSource` 分级合并：Builtin < RegistryPolicy < RdpFile < Cli。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{CfgError, CfgResult};

/// 配置项来源，数值越大优先级越高。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SettingSource {
    /// 内置默认值
    Builtin,
    /// 注册表策略
    RegistryPolicy,
    /// .rdp 文件
    RdpFile,
    /// 命令行
    Cli,
}

impl SettingSource {
    /// 来源名，用于日志与 UI 展示。
    pub fn name(self) -> &'static str {
        match self {
            SettingSource::Builtin => "builtin",
            SettingSource::RegistryPolicy => "registry",
            SettingSource::RdpFile => "rdpfile",
            SettingSource::Cli => "cli",
        }
    }
}

/// 凭据来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CredentialSource {
    /// 交互输入
    #[default]
    Prompt,
    /// 已登录的当前凭据
    Current,
    /// 凭据管理器里保存的
    Saved,
    /// 智能卡
    Smartcard,
    /// 密码直接给出（/p: 或环境变量）
    Password,
}

/// 服务端证书校验策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CertPolicy {
    /// 严格：链、吊销、主机名全查
    Strict,
    /// 宽松：链可自签，但主机名仍查
    Relaxed,
    /// 不安全：全不查
    Insecure,
}

impl Default for CertPolicy {
    /// 按 AGENTS.md，证书校验默认 strict。
    fn default() -> Self {
        CertPolicy::Strict
    }
}

/// 最低 TLS 版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub enum TlsVersion {
    /// TLS 1.0
    Tls10,
    /// TLS 1.1
    Tls11,
    /// TLS 1.2
    #[default]
    Tls12,
    /// TLS 1.3
    Tls13,
}

/// 连接速度档位，取值与 .rdp 的 `connection type` 一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionType {
    /// 1: Modem (56 Kbps)
    Modem,
    /// 2: Low Speed Broadband (256 Kbps – 2 Mbps)
    LowBroadband,
    /// 3: Cellular/Satellite (2 – 16 Mbps, 高延迟)
    Cellular,
    /// 4: High-speed broadband (2 – 10 Mbps)
    HighBroadband,
    /// 5: WAN (>= 10 Mbps, 高延迟)
    Wan,
    /// 6: LAN (>= 10 Mbps)
    Lan,
    /// 7: 自动检测
    Auto,
}

impl Default for ConnectionType {
    /// 与 mstsc 一致：默认 7（自动检测）。
    fn default() -> Self {
        ConnectionType::Auto
    }
}

impl ConnectionType {
    /// 档位对应的 .rdp 整数值。
    pub fn as_i32(self) -> i32 {
        match self {
            ConnectionType::Modem => 1,
            ConnectionType::LowBroadband => 2,
            ConnectionType::Cellular => 3,
            ConnectionType::HighBroadband => 4,
            ConnectionType::Wan => 5,
            ConnectionType::Lan => 6,
            ConnectionType::Auto => 7,
        }
    }

    /// 由 .rdp 整数值反解；越界返回 None。
    pub fn from_i32(v: i32) -> Option<Self> {
        Some(match v {
            1 => ConnectionType::Modem,
            2 => ConnectionType::LowBroadband,
            3 => ConnectionType::Cellular,
            4 => ConnectionType::HighBroadband,
            5 => ConnectionType::Wan,
            6 => ConnectionType::Lan,
            7 => ConnectionType::Auto,
            _ => return None,
        })
    }
}

/// 编解码偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CodecPref {
    /// 自动，由能力协商决定
    #[default]
    Auto,
    /// 强制 RemoteFX/位图路径
    RemoteFx,
    /// 优先 H.264/AVC
    Avc,
    /// 优先 AVC444
    Avc444,
}

/// 连接相关设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectSettings {
    /// 目标主机
    pub host: String,
    /// 目标端口
    pub port: u16,
    /// 用户名
    pub username: Option<String>,
    /// 域
    pub domain: Option<String>,
    /// 凭据来源
    pub credential_source: CredentialSource,
    /// RD Gateway 地址
    pub gateway_hostname: Option<String>,
    /// Gateway 使用方式（0-4）
    pub gateway_usage_method: i32,
    /// Gateway 凭据来源（0-5）
    pub gateway_credentials_source: i32,
    /// Gateway 预认证服务器
    pub gateway_pre_auth_server: Option<String>,
    /// 是否要求 Gateway 预认证
    pub gateway_require_pre_auth: bool,
    /// 代理串（未在文档确认键名，本地保留）
    pub proxy: Option<String>,
    /// RD Web Access 下发的备用地址
    pub alternate_full_address: Option<String>,
    /// 连接代理负载均衡信息
    pub load_balance_info: Option<String>,
    /// 预连接 Blob
    pub pcb: Option<String>,
    /// 是否连控制台会话
    pub administrative_session: bool,
}

impl Default for ConnectSettings {
    fn default() -> Self {
        ConnectSettings {
            host: String::new(),
            port: 3389,
            username: None,
            domain: None,
            credential_source: CredentialSource::default(),
            gateway_hostname: None,
            gateway_usage_method: 3,
            gateway_credentials_source: 0,
            gateway_pre_auth_server: None,
            gateway_require_pre_auth: false,
            proxy: None,
            alternate_full_address: None,
            load_balance_info: None,
            pcb: None,
            administrative_session: false,
        }
    }
}

/// 显示相关设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplaySettings {
    /// 桌面宽
    pub width: u32,
    /// 桌面高
    pub height: u32,
    /// 选用的本地显示器 ID
    pub monitors: Vec<String>,
    /// 是否全屏
    pub fullscreen: bool,
    /// 色深
    pub bpp: u32,
    /// DPI 缩放百分比
    pub dpi_scale: u32,
    /// 是否使用多显示器
    pub use_multimon: bool,
    /// 窗口尺寸变化时自动改远端分辨率（走 DisplayControl 通道发 MonitorLayout）
    pub dynamic_resolution: bool,
}

impl Default for DisplaySettings {
    fn default() -> Self {
        DisplaySettings {
            width: 1152,
            height: 864,
            monitors: Vec::new(),
            fullscreen: false,
            bpp: 32,
            dpi_scale: 100,
            use_multimon: false,
            dynamic_resolution: true,
        }
    }
}

/// 图形相关设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphicsSettings {
    /// 编解码偏好
    pub codec_pref: CodecPref,
    /// 位图缓存上限（MB）
    pub bitmap_cache_size: u32,
    /// 目标帧率
    pub target_fps: u32,
    /// 是否启用 EGFX
    pub egfx: bool,
    /// 是否启用 AVC444
    pub avc444: bool,
    /// 是否启用 bulk compression
    pub compression: bool,
    /// 是否启用持久位图缓存
    pub bitmap_cache_persist: bool,
}

impl Default for GraphicsSettings {
    fn default() -> Self {
        GraphicsSettings {
            codec_pref: CodecPref::default(),
            bitmap_cache_size: 64,
            target_fps: 30,
            egfx: true,
            avc444: false,
            compression: true,
            bitmap_cache_persist: true,
        }
    }
}

/// 安全相关设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecuritySettings {
    /// 证书校验策略
    pub cert_policy: CertPolicy,
    /// 最低 TLS 版本
    pub min_tls: TlsVersion,
    /// 是否允许标准安全层（无 TLS 的 RDP 安全）
    pub allow_standard_security: bool,
    /// 是否允许自签证书
    pub allow_self_signed: bool,
    /// 可信发布者证书指纹（大写无空格）
    pub trusted_cert_thumbprints: Vec<String>,
    /// 是否允许运行未签名 .rdp
    pub allow_unsigned_files: bool,
    /// 是否允许运行有效发布者签名的 .rdp
    pub allow_signed_files: bool,
    /// 验签时是否做证书链吊销检查
    pub cert_chain_revocation_check: bool,
    /// CredSSP/NLA
    pub enable_credssp_support: bool,
    /// 是否允许协商安全层
    pub negotiate_security_layer: bool,
    /// 认证等级（0-3）
    pub authentication_level: i32,
    /// 强制提示凭据
    pub prompt_for_credentials: bool,
}

impl Default for SecuritySettings {
    fn default() -> Self {
        SecuritySettings {
            cert_policy: CertPolicy::default(),
            min_tls: TlsVersion::default(),
            allow_standard_security: true,
            allow_self_signed: false,
            trusted_cert_thumbprints: Vec::new(),
            // 两个文件策略默认允许，与 ADMX「未配置」语义一致
            allow_unsigned_files: true,
            allow_signed_files: true,
            // AGENTS.md：安全开关按最严默认
            cert_chain_revocation_check: true,
            enable_credssp_support: true,
            negotiate_security_layer: true,
            authentication_level: 3,
            prompt_for_credentials: true,
        }
    }
}

/// 单项重定向开关：bool 加可选配置串。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RedirectItem {
    /// 是否启用
    pub enabled: bool,
    /// `drivestoredirect` / `devicestoredirect` 这类配置串
    pub spec: Option<String>,
}

impl RedirectItem {
    /// 生成一个启用的项。
    pub fn on() -> Self {
        RedirectItem {
            enabled: true,
            spec: None,
        }
    }

    /// 生成一个启用并带配置串的项。
    pub fn with(spec: &str) -> Self {
        RedirectItem {
            enabled: true,
            spec: Some(spec.to_string()),
        }
    }
}

/// 重定向设置。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Redirection {
    /// 剪贴板
    pub clipboard: RedirectItem,
    /// 磁盘驱动器
    pub drive: RedirectItem,
    /// 打印机
    pub printer: RedirectItem,
    /// 智能卡
    pub smartcard: RedirectItem,
    /// 音频播放（0 本地 / 1 远端 / 2 不播）
    pub audio: RedirectItem,
    /// 音频采集
    pub audio_capture: RedirectItem,
    /// 串口 COM
    pub com: RedirectItem,
    /// 并口 LPT
    pub parallel: RedirectItem,
    /// 即插即用设备
    pub pnp: RedirectItem,
    /// USB 设备
    pub usb: RedirectItem,
    /// 摄像头
    pub camera: RedirectItem,
    /// 麦克风
    pub microphone: RedirectItem,
    /// 位置
    pub location: RedirectItem,
    /// WebAuthn
    pub webauthn: RedirectItem,
    /// POS 设备
    pub pos: RedirectItem,
    /// DirectX
    pub directx: RedirectItem,
}

/// RemoteApp（RAIL）设置。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RemoteApp {
    /// 是否 RemoteApp 模式
    pub enabled: bool,
    /// 远端可执行路径
    pub program: Option<String>,
    /// 显示名
    pub name: Option<String>,
    /// 命令行
    pub cmdline: Option<String>,
    /// 初始打开的文件
    pub file: Option<String>,
    /// 文件类型关联
    pub file_extensions: Option<String>,
    /// 图标路径
    pub icon: Option<String>,
    /// 应用 GUID
    pub guid: Option<String>,
    /// 命令行环境变量在远端展开
    pub expand_cmdline_remote: bool,
    /// 工作目录环境变量在远端展开
    pub expand_workingdir_remote: bool,
    /// 替代 shell
    pub alternate_shell: Option<String>,
    /// shell 工作目录
    pub shell_working_dir: Option<String>,
    /// 跳过能力集校验
    pub disable_caps_check: bool,
}

/// 自动重连设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reconnect {
    /// 是否启用自动重连
    pub enabled: bool,
    /// 最大重试次数
    pub max_retries: u32,
    /// 重试间隔（秒）
    pub interval_secs: u32,
}

impl Default for Reconnect {
    fn default() -> Self {
        Reconnect {
            enabled: true,
            // 服务端默认 20 次、间隔 5 秒（TS_AUTO_RECONNECT）
            max_retries: 20,
            interval_secs: 5,
        }
    }
}

/// 日志设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Logging {
    /// 日志级别串
    pub level: String,
    /// 是否记录协议 PDU 摘要
    pub log_pdu: bool,
    /// 是否把日志写到文件
    pub to_file: bool,
}

impl Default for Logging {
    fn default() -> Self {
        Logging {
            level: "info".to_string(),
            log_pdu: false,
            to_file: false,
        }
    }
}

/// 会话配置真源。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionSettings {
    /// 连接
    pub connect: ConnectSettings,
    /// 显示
    pub display: DisplaySettings,
    /// 图形
    pub graphics: GraphicsSettings,
    /// 安全
    pub security: SecuritySettings,
    /// 重定向
    pub redirection: Redirection,
    /// RemoteApp
    pub remote_app: RemoteApp,
    /// 重连
    pub reconnect: Reconnect,
    /// 日志
    pub logging: Logging,
    /// 连接速度档位
    pub connection_type: ConnectionType,
    /// 网络类型自动检测
    pub network_autodetect: bool,
    /// 自动带宽检测
    pub bandwidth_autodetect: bool,
    /// 体验层开关，由 connection_type 派生或显式覆盖
    pub experience: crate::experience::ExperienceProfile,
    /// 未识别的 .rdp 键，原样保留以便无损回写
    pub unknown: BTreeMap<String, String>,
}

impl SessionSettings {
    /// 生成一份带内置默认值的配置；`host` 由调用方给出。
    pub fn new(host: &str) -> Self {
        let mut s = SessionSettings::default();
        s.connect.host = host.to_string();
        s
    }

    /// 按来源分级合并：`other` 中显式设置过的项覆盖 `self` 中来源更低的项。
    ///
    /// 返回被实际覆盖的字段名列表，便于日志与 UI 提示。
    /// 把注册表策略快照折进设置。
    ///
    /// 只映射**确实存在对应字段**的那几项；其余策略项（签名信任、MRU、默认用户名）
    /// 由各自的调用方处理。以前 `registry::PolicySnapshot::load()` 写好了也有单测，
    /// 但运行时从不被调用——管理员通过组策略配的项因此完全不被遵守。这里就是接上它的
    /// 那一步，调用点在 `rusttsc-cli` 的启动路径（优先级 Builtin < Registry < RdpFile < Cli）。
    pub fn apply_policy(&mut self, snap: &crate::registry::PolicySnapshot) -> Vec<&'static str> {
        let sec = &mut self.security;
        let mut out: Vec<&'static str> = Vec::new();
        if let Some(v) = snap.allow_signed_files {
            if sec.allow_signed_files != v {
                sec.allow_signed_files = v;
                out.push("security.allow_signed_files");
            }
        }
        if let Some(v) = snap.allow_unsigned_files {
            if sec.allow_unsigned_files != v {
                sec.allow_unsigned_files = v;
                out.push("security.allow_unsigned_files");
            }
        }
        if let Some(v) = snap.cert_chain_revocation_check {
            if sec.cert_chain_revocation_check != v {
                sec.cert_chain_revocation_check = v;
                out.push("security.cert_chain_revocation_check");
            }
        }
        // 这一支也要比一次：无条件赋值加 push 的话，同一份策略重复应用会一直报告
        // 「有变化」，调用方会误以为策略每次都改了东西。
        if !snap.trusted_cert_thumbprints.is_empty()
            && sec.trusted_cert_thumbprints != snap.trusted_cert_thumbprints
        {
            sec.trusted_cert_thumbprints = snap.trusted_cert_thumbprints.clone();
            out.push("security.trusted_cert_thumbprints");
        }
        out
    }

    pub fn merge(&mut self, other: &SessionSettings, src: SettingSource) -> Vec<&'static str> {
        let _ = src;
        let mut changed = Vec::new();

        merge_connect(&mut self.connect, &other.connect, &mut changed);
        merge_display(&mut self.display, &other.display, &mut changed);
        merge_graphics(&mut self.graphics, &other.graphics, &mut changed);
        merge_security(&mut self.security, &other.security, &mut changed);
        merge_redirection(&mut self.redirection, &other.redirection, &mut changed);
        merge_remote_app(&mut self.remote_app, &other.remote_app, &mut changed);
        merge_reconnect(&mut self.reconnect, &other.reconnect, &mut changed);

        if other.connection_type != ConnectionType::default() {
            self.connection_type = other.connection_type;
            changed.push("connection_type");
        }
        if other.network_autodetect != SessionSettings::default().network_autodetect {
            self.network_autodetect = other.network_autodetect;
            changed.push("network_autodetect");
        }
        if other.bandwidth_autodetect != SessionSettings::default().bandwidth_autodetect {
            self.bandwidth_autodetect = other.bandwidth_autodetect;
            changed.push("bandwidth_autodetect");
        }
        for (k, v) in &other.unknown {
            self.unknown.insert(k.clone(), v.clone());
            changed.push("unknown");
        }
        changed
    }

    /// 冲突与范围检测。返回第一个错误。
    pub fn validate(&self) -> CfgResult<()> {
        let c = &self.connect;
        let d = &self.display;
        let s = &self.security;

        if c.host.trim().is_empty() {
            return Err(CfgError::Missing("connect.host"));
        }
        if c.port == 0 {
            return Err(CfgError::OutOfRange {
                field: "connect.port",
                value: 0,
                allowed: "1..=65535",
            });
        }
        if !(0..=4).contains(&c.gateway_usage_method) {
            return Err(CfgError::OutOfRange {
                field: "connect.gateway_usage_method",
                value: c.gateway_usage_method as i64,
                allowed: "0..=4",
            });
        }
        // Gateway 要求使用时必须有地址，否则连接必然失败
        if c.gateway_usage_method == 1 && c.gateway_hostname.is_none() {
            return Err(CfgError::Conflict(
                "gateway_usage_method=1 (always) but gateway_hostname is empty".into(),
            ));
        }
        if !(0..=5).contains(&c.gateway_credentials_source) {
            return Err(CfgError::OutOfRange {
                field: "connect.gateway_credentials_source",
                value: c.gateway_credentials_source as i64,
                allowed: "0..=5",
            });
        }

        if !matches!(d.bpp, 8 | 15 | 16 | 24 | 32) {
            return Err(CfgError::OutOfRange {
                field: "display.bpp",
                value: d.bpp as i64,
                allowed: "8 | 15 | 16 | 24 | 32",
            });
        }
        // 单色深（8/15）与自动档位并存时，自动档位会把它拉回 32，属隐式冲突
        if d.bpp < 16 && self.connection_type == ConnectionType::Auto {
            return Err(CfgError::Conflict(format!(
                "display.bpp={} conflicts with connection_type=7 (auto): auto profile forces bpp=32",
                d.bpp
            )));
        }
        for (name, v) in [("display.width", d.width), ("display.height", d.height)] {
            if !(200..=8192).contains(&v) {
                return Err(CfgError::OutOfRange {
                    field: name,
                    value: v as i64,
                    allowed: "200..=8192",
                });
            }
        }
        if d.use_multimon && d.monitors.is_empty() {
            return Err(CfgError::Conflict(
                "display.use_multimon=true but display.monitors is empty".into(),
            ));
        }
        if !(25..=500).contains(&d.dpi_scale) {
            return Err(CfgError::OutOfRange {
                field: "display.dpi_scale",
                value: d.dpi_scale as i64,
                allowed: "25..=500",
            });
        }

        if s.cert_policy == CertPolicy::Insecure {
            return Err(CfgError::Conflict(
                "security.cert_policy=Insecure always conflicts with the default strict policy"
                    .into(),
            ));
        }
        if s.cert_policy == CertPolicy::Relaxed && !s.allow_self_signed {
            return Err(CfgError::Conflict(
                "security.cert_policy=Relaxed requires allow_self_signed=true".into(),
            ));
        }
        if s.min_tls < TlsVersion::Tls12 {
            return Err(CfgError::Conflict(format!(
                "security.min_tls={:?} is below the required TLS 1.2 floor",
                s.min_tls
            )));
        }
        if !s.allow_standard_security && !s.enable_credssp_support {
            return Err(CfgError::Conflict(
                "allow_standard_security=false and enable_credssp_support=false leaves no \
                 usable security layer"
                    .into(),
            ));
        }
        if !(0..=3).contains(&s.authentication_level) {
            return Err(CfgError::OutOfRange {
                field: "security.authentication_level",
                value: s.authentication_level as i64,
                allowed: "0..=3",
            });
        }
        for t in &s.trusted_cert_thumbprints {
            if t.len() != 40 && t.len() != 64 {
                return Err(CfgError::Conflict(format!(
                    "trusted_cert_thumbprints entry has length {} (expect 40 for SHA-1 or 64 for SHA-256)",
                    t.len()
                )));
            }
            if t.chars().any(|c| c.is_ascii_lowercase() || c == ' ') {
                return Err(CfgError::Conflict(format!(
                    "trusted_cert_thumbprints entry must be uppercase without spaces: {t}"
                )));
            }
        }

        if self.remote_app.enabled && self.remote_app.program.is_none() {
            return Err(CfgError::Missing("remote_app.program"));
        }
        if self.reconnect.max_retries > 1000 {
            return Err(CfgError::OutOfRange {
                field: "reconnect.max_retries",
                value: self.reconnect.max_retries as i64,
                allowed: "0..=1000",
            });
        }
        if self.graphics.target_fps == 0 || self.graphics.target_fps > 240 {
            return Err(CfgError::OutOfRange {
                field: "graphics.target_fps",
                value: self.graphics.target_fps as i64,
                allowed: "1..=240",
            });
        }
        // AVC444 需要 EGFX 承载
        if self.graphics.avc444 && !self.graphics.egfx {
            return Err(CfgError::Conflict(
                "graphics.avc444=true requires graphics.egfx=true".into(),
            ));
        }
        Ok(())
    }

    /// 从 .rdp 字节解析。
    pub fn from_rdp_file(bytes: &[u8]) -> CfgResult<Self> {
        let file = crate::rdpfile::RdpFile::parse(bytes)?;
        Ok(Self::from_rdp(&file))
    }

    /// 从已解析的 `RdpFile` 生成配置。
    pub fn from_rdp(file: &crate::rdpfile::RdpFile) -> Self {
        crate::rdpfile::to_settings(file)
    }

    /// 生成 .rdp 文件内容。
    pub fn to_rdp_file(&self) -> String {
        crate::rdpfile::from_settings(self).to_string()
    }
}

fn merge_opt_str(
    dst: &mut Option<String>,
    src: &Option<String>,
    name: &'static str,
    out: &mut Vec<&'static str>,
) {
    if let Some(v) = src {
        if dst.as_deref() != Some(v.as_str()) {
            *dst = Some(v.clone());
            out.push(name);
        }
    }
}

fn merge_connect(dst: &mut ConnectSettings, src: &ConnectSettings, out: &mut Vec<&'static str>) {
    let d = ConnectSettings::default();
    if !src.host.is_empty() && src.host != d.host {
        dst.host = src.host.clone();
        out.push("connect.host");
    }
    if src.port != d.port {
        dst.port = src.port;
        out.push("connect.port");
    }
    merge_opt_str(&mut dst.username, &src.username, "connect.username", out);
    merge_opt_str(&mut dst.domain, &src.domain, "connect.domain", out);
    if src.credential_source != d.credential_source {
        dst.credential_source = src.credential_source;
        out.push("connect.credential_source");
    }
    merge_opt_str(
        &mut dst.gateway_hostname,
        &src.gateway_hostname,
        "connect.gateway_hostname",
        out,
    );
    if src.gateway_usage_method != d.gateway_usage_method {
        dst.gateway_usage_method = src.gateway_usage_method;
        out.push("connect.gateway_usage_method");
    }
    if src.gateway_credentials_source != d.gateway_credentials_source {
        dst.gateway_credentials_source = src.gateway_credentials_source;
        out.push("connect.gateway_credentials_source");
    }
    merge_opt_str(
        &mut dst.gateway_pre_auth_server,
        &src.gateway_pre_auth_server,
        "connect.gateway_pre_auth_server",
        out,
    );
    merge_opt_str(&mut dst.proxy, &src.proxy, "connect.proxy", out);
    merge_opt_str(
        &mut dst.alternate_full_address,
        &src.alternate_full_address,
        "connect.alternate_full_address",
        out,
    );
    merge_opt_str(
        &mut dst.load_balance_info,
        &src.load_balance_info,
        "connect.load_balance_info",
        out,
    );
    merge_opt_str(&mut dst.pcb, &src.pcb, "connect.pcb", out);
    if src.gateway_require_pre_auth {
        dst.gateway_require_pre_auth = true;
        out.push("connect.gateway_require_pre_auth");
    }
    if src.administrative_session {
        dst.administrative_session = true;
        out.push("connect.administrative_session");
    }
}

fn merge_display(dst: &mut DisplaySettings, src: &DisplaySettings, out: &mut Vec<&'static str>) {
    let d = DisplaySettings::default();
    if src.width != d.width {
        dst.width = src.width;
        out.push("display.width");
    }
    if src.height != d.height {
        dst.height = src.height;
        out.push("display.height");
    }
    if !src.monitors.is_empty() {
        dst.monitors = src.monitors.clone();
        out.push("display.monitors");
    }
    if src.fullscreen != d.fullscreen {
        dst.fullscreen = src.fullscreen;
        out.push("display.fullscreen");
    }
    if src.bpp != d.bpp {
        dst.bpp = src.bpp;
        out.push("display.bpp");
    }
    if src.dpi_scale != d.dpi_scale {
        dst.dpi_scale = src.dpi_scale;
        out.push("display.dpi_scale");
    }
    if src.use_multimon != d.use_multimon {
        dst.use_multimon = src.use_multimon;
        out.push("display.use_multimon");
    }
    if src.dynamic_resolution != d.dynamic_resolution {
        dst.dynamic_resolution = src.dynamic_resolution;
        out.push("display.dynamic_resolution");
    }
}

fn merge_graphics(dst: &mut GraphicsSettings, src: &GraphicsSettings, out: &mut Vec<&'static str>) {
    let d = GraphicsSettings::default();
    if src.codec_pref != d.codec_pref {
        dst.codec_pref = src.codec_pref;
        out.push("graphics.codec_pref");
    }
    if src.bitmap_cache_size != d.bitmap_cache_size {
        dst.bitmap_cache_size = src.bitmap_cache_size;
        out.push("graphics.bitmap_cache_size");
    }
    if src.target_fps != d.target_fps {
        dst.target_fps = src.target_fps;
        out.push("graphics.target_fps");
    }
    if src.egfx != d.egfx {
        dst.egfx = src.egfx;
        out.push("graphics.egfx");
    }
    if src.avc444 != d.avc444 {
        dst.avc444 = src.avc444;
        out.push("graphics.avc444");
    }
    if src.compression != d.compression {
        dst.compression = src.compression;
        out.push("graphics.compression");
    }
    if src.bitmap_cache_persist != d.bitmap_cache_persist {
        dst.bitmap_cache_persist = src.bitmap_cache_persist;
        out.push("graphics.bitmap_cache_persist");
    }
}

fn merge_security(dst: &mut SecuritySettings, src: &SecuritySettings, out: &mut Vec<&'static str>) {
    let d = SecuritySettings::default();
    if src.cert_policy != d.cert_policy {
        dst.cert_policy = src.cert_policy;
        out.push("security.cert_policy");
    }
    if src.min_tls != d.min_tls {
        dst.min_tls = src.min_tls;
        out.push("security.min_tls");
    }
    if src.allow_standard_security != d.allow_standard_security {
        dst.allow_standard_security = src.allow_standard_security;
        out.push("security.allow_standard_security");
    }
    if src.allow_self_signed != d.allow_self_signed {
        dst.allow_self_signed = src.allow_self_signed;
        out.push("security.allow_self_signed");
    }
    if !src.trusted_cert_thumbprints.is_empty() {
        dst.trusted_cert_thumbprints = src.trusted_cert_thumbprints.clone();
        out.push("security.trusted_cert_thumbprints");
    }
    if src.allow_unsigned_files != d.allow_unsigned_files {
        dst.allow_unsigned_files = src.allow_unsigned_files;
        out.push("security.allow_unsigned_files");
    }
    if src.allow_signed_files != d.allow_signed_files {
        dst.allow_signed_files = src.allow_signed_files;
        out.push("security.allow_signed_files");
    }
    if src.cert_chain_revocation_check != d.cert_chain_revocation_check {
        dst.cert_chain_revocation_check = src.cert_chain_revocation_check;
        out.push("security.cert_chain_revocation_check");
    }
    if src.enable_credssp_support != d.enable_credssp_support {
        dst.enable_credssp_support = src.enable_credssp_support;
        out.push("security.enable_credssp_support");
    }
    if src.negotiate_security_layer != d.negotiate_security_layer {
        dst.negotiate_security_layer = src.negotiate_security_layer;
        out.push("security.negotiate_security_layer");
    }
    if src.authentication_level != d.authentication_level {
        dst.authentication_level = src.authentication_level;
        out.push("security.authentication_level");
    }
    if src.prompt_for_credentials != d.prompt_for_credentials {
        dst.prompt_for_credentials = src.prompt_for_credentials;
        out.push("security.prompt_for_credentials");
    }
}

fn merge_item(
    dst: &mut RedirectItem,
    src: &RedirectItem,
    name: &'static str,
    out: &mut Vec<&'static str>,
) {
    if src.enabled {
        dst.enabled = true;
        out.push(name);
    }
    if src.spec.is_some() {
        dst.spec = src.spec.clone();
        out.push(name);
    }
}

fn merge_redirection(dst: &mut Redirection, src: &Redirection, out: &mut Vec<&'static str>) {
    merge_item(
        &mut dst.clipboard,
        &src.clipboard,
        "redirect.clipboard",
        out,
    );
    merge_item(&mut dst.drive, &src.drive, "redirect.drive", out);
    merge_item(&mut dst.printer, &src.printer, "redirect.printer", out);
    merge_item(
        &mut dst.smartcard,
        &src.smartcard,
        "redirect.smartcard",
        out,
    );
    merge_item(&mut dst.audio, &src.audio, "redirect.audio", out);
    merge_item(
        &mut dst.audio_capture,
        &src.audio_capture,
        "redirect.audio_capture",
        out,
    );
    merge_item(&mut dst.com, &src.com, "redirect.com", out);
    merge_item(&mut dst.parallel, &src.parallel, "redirect.parallel", out);
    merge_item(&mut dst.pnp, &src.pnp, "redirect.pnp", out);
    merge_item(&mut dst.usb, &src.usb, "redirect.usb", out);
    merge_item(&mut dst.camera, &src.camera, "redirect.camera", out);
    merge_item(
        &mut dst.microphone,
        &src.microphone,
        "redirect.microphone",
        out,
    );
    merge_item(&mut dst.location, &src.location, "redirect.location", out);
    merge_item(&mut dst.webauthn, &src.webauthn, "redirect.webauthn", out);
    merge_item(&mut dst.pos, &src.pos, "redirect.pos", out);
    merge_item(&mut dst.directx, &src.directx, "redirect.directx", out);
}

fn merge_remote_app(dst: &mut RemoteApp, src: &RemoteApp, out: &mut Vec<&'static str>) {
    if src.enabled {
        dst.enabled = true;
        out.push("remote_app.enabled");
    }
    merge_opt_str(&mut dst.program, &src.program, "remote_app.program", out);
    merge_opt_str(&mut dst.name, &src.name, "remote_app.name", out);
    merge_opt_str(&mut dst.cmdline, &src.cmdline, "remote_app.cmdline", out);
    merge_opt_str(&mut dst.file, &src.file, "remote_app.file", out);
    merge_opt_str(
        &mut dst.file_extensions,
        &src.file_extensions,
        "remote_app.file_extensions",
        out,
    );
    merge_opt_str(&mut dst.icon, &src.icon, "remote_app.icon", out);
    merge_opt_str(&mut dst.guid, &src.guid, "remote_app.guid", out);
    merge_opt_str(
        &mut dst.alternate_shell,
        &src.alternate_shell,
        "remote_app.alternate_shell",
        out,
    );
    merge_opt_str(
        &mut dst.shell_working_dir,
        &src.shell_working_dir,
        "remote_app.shell_working_dir",
        out,
    );
    if src.expand_cmdline_remote {
        dst.expand_cmdline_remote = true;
        out.push("remote_app.expand_cmdline_remote");
    }
    if src.expand_workingdir_remote {
        dst.expand_workingdir_remote = true;
        out.push("remote_app.expand_workingdir_remote");
    }
    if src.disable_caps_check {
        dst.disable_caps_check = true;
        out.push("remote_app.disable_caps_check");
    }
}

fn merge_reconnect(dst: &mut Reconnect, src: &Reconnect, out: &mut Vec<&'static str>) {
    let d = Reconnect::default();
    if src.enabled != d.enabled {
        dst.enabled = src.enabled;
        out.push("reconnect.enabled");
    }
    if src.max_retries != d.max_retries {
        dst.max_retries = src.max_retries;
        out.push("reconnect.max_retries");
    }
    if src.interval_secs != d.interval_secs {
        dst.interval_secs = src.interval_secs;
        out.push("reconnect.interval_secs");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_policy_maps_only_the_security_fields() {
        // 策略快照里只有这几项在 SessionSettings 里有对应字段；其余由别的调用方处理。
        use crate::registry::PolicySnapshot;
        let mut s = SessionSettings::default();
        let before = s.security.clone();
        assert!(
            s.apply_policy(&PolicySnapshot::empty()).is_empty(),
            "an empty policy must change nothing"
        );
        assert_eq!(s.security, before);

        // 注意 cert_chain_revocation_check 默认就是 true，要给 false 才算一次真变化。
        let snap = PolicySnapshot {
            allow_signed_files: Some(false),
            allow_unsigned_files: Some(false),
            cert_chain_revocation_check: Some(false),
            trusted_cert_thumbprints: vec!["AABB".into()],
            ..PolicySnapshot::empty()
        };
        let changed = s.apply_policy(&snap);
        assert_eq!(
            changed,
            vec![
                "security.allow_signed_files",
                "security.allow_unsigned_files",
                "security.cert_chain_revocation_check",
                "security.trusted_cert_thumbprints",
            ],
            "every mapped field must be reported"
        );
        assert!(!s.security.allow_signed_files);
        assert!(!s.security.allow_unsigned_files);
        assert!(!s.security.cert_chain_revocation_check);
        assert_eq!(s.security.trusted_cert_thumbprints, vec!["AABB".to_string()]);

        // 同样的策略再应用一次：值都没变，就不该报告任何键。
        assert!(
            s.apply_policy(&snap).is_empty(),
            "re-applying an identical policy must report nothing"
        );
    }

    #[test]
    fn default_is_strict_and_secure() {
        let s = SessionSettings::default();
        assert_eq!(s.security.cert_policy, CertPolicy::Strict);
        assert_eq!(s.security.min_tls, TlsVersion::Tls12);
        assert!(!s.security.allow_self_signed);
        assert!(s.security.cert_chain_revocation_check);
        assert!(s.security.enable_credssp_support);
        assert_eq!(s.connect.port, 3389);
        assert!(s.unknown.is_empty());
    }

    #[test]
    fn source_priority_ordering() {
        assert!(SettingSource::Builtin < SettingSource::RegistryPolicy);
        assert!(SettingSource::RegistryPolicy < SettingSource::RdpFile);
        assert!(SettingSource::RdpFile < SettingSource::Cli);
    }

    #[test]
    fn connection_type_roundtrip() {
        for v in 1..=7 {
            let t = ConnectionType::from_i32(v).expect("in range");
            assert_eq!(t.as_i32(), v);
        }
        assert!(ConnectionType::from_i32(0).is_none());
        assert!(ConnectionType::from_i32(8).is_none());
    }

    #[test]
    fn validate_accepts_defaults_with_host() {
        let s = SessionSettings::new("host.example.com");
        s.validate().expect("defaults valid");
    }

    #[test]
    fn validate_rejects_empty_host() {
        let s = SessionSettings::default();
        assert!(matches!(
            s.validate(),
            Err(CfgError::Missing("connect.host"))
        ));
    }

    #[test]
    fn validate_rejects_port_zero() {
        let mut s = SessionSettings::new("h");
        s.connect.port = 0;
        assert!(s.validate().is_err());
    }

    #[test]
    fn validate_rejects_bpp_with_auto() {
        let mut s = SessionSettings::new("h");
        s.display.bpp = 8;
        s.connection_type = ConnectionType::Auto;
        let e = s.validate().unwrap_err();
        assert!(
            e.to_string().contains("conflicts with connection_type=7"),
            "{e}"
        );
    }

    #[test]
    fn validate_accepts_bpp8_with_fixed_type() {
        let mut s = SessionSettings::new("h");
        s.display.bpp = 8;
        s.connection_type = ConnectionType::Modem;
        assert!(s.validate().is_ok());
    }

    #[test]
    fn validate_rejects_insecure_cert_policy() {
        let mut s = SessionSettings::new("h");
        s.security.cert_policy = CertPolicy::Insecure;
        let e = s.validate().unwrap_err();
        assert!(e.to_string().contains("Insecure"), "{e}");
    }

    #[test]
    fn validate_rejects_relaxed_without_self_signed() {
        let mut s = SessionSettings::new("h");
        s.security.cert_policy = CertPolicy::Relaxed;
        s.security.allow_self_signed = false;
        assert!(s.validate().is_err());
        s.security.allow_self_signed = true;
        assert!(s.validate().is_ok());
    }

    #[test]
    fn validate_rejects_no_security_layer() {
        let mut s = SessionSettings::new("h");
        s.security.allow_standard_security = false;
        s.security.enable_credssp_support = false;
        let e = s.validate().unwrap_err();
        assert!(e.to_string().contains("no usable security layer"), "{e}");
    }

    #[test]
    fn validate_rejects_tls_below_floor() {
        let mut s = SessionSettings::new("h");
        s.security.min_tls = TlsVersion::Tls10;
        assert!(s.validate().is_err());
    }

    #[test]
    fn validate_rejects_bad_thumbprint_case() {
        let mut s = SessionSettings::new("h");
        s.security.trusted_cert_thumbprints =
            vec!["aabbccddeeff00112233445566778899aabbccdd".into()];
        assert!(s.validate().is_err());
    }

    #[test]
    fn validate_accepts_upper_thumbprint() {
        let mut s = SessionSettings::new("h");
        s.security.trusted_cert_thumbprints =
            vec!["AABBCCDDEEFF00112233445566778899AABBCCDD".into()];
        assert!(s.validate().is_ok());
    }

    #[test]
    fn validate_rejects_multimon_without_monitors() {
        let mut s = SessionSettings::new("h");
        s.display.use_multimon = true;
        assert!(s.validate().is_err());
    }

    #[test]
    fn validate_rejects_remote_app_without_program() {
        let mut s = SessionSettings::new("h");
        s.remote_app.enabled = true;
        assert!(matches!(
            s.validate(),
            Err(CfgError::Missing("remote_app.program"))
        ));
    }

    #[test]
    fn validate_rejects_avc444_without_egfx() {
        let mut s = SessionSettings::new("h");
        s.graphics.avc444 = true;
        s.graphics.egfx = false;
        assert!(s.validate().is_err());
    }

    #[test]
    fn validate_rejects_gateway_always_without_host() {
        let mut s = SessionSettings::new("h");
        s.connect.gateway_usage_method = 1;
        assert!(s.validate().is_err());
        s.connect.gateway_hostname = Some("gw.example.com".into());
        assert!(s.validate().is_ok());
    }

    #[test]
    fn validate_rejects_out_of_range_fps() {
        let mut s = SessionSettings::new("h");
        s.graphics.target_fps = 0;
        assert!(s.validate().is_err());
        s.graphics.target_fps = 241;
        assert!(s.validate().is_err());
        s.graphics.target_fps = 60;
        assert!(s.validate().is_ok());
    }

    #[test]
    fn merge_takes_non_default_from_other() {
        let mut base = SessionSettings::new("old");
        let mut other = SessionSettings::default();
        other.connect.host = "new".into();
        other.display.width = 1920;
        other.redirection.clipboard = RedirectItem::on();
        let changed = base.merge(&other, SettingSource::RdpFile);
        assert_eq!(base.connect.host, "new");
        assert_eq!(base.display.width, 1920);
        assert!(base.redirection.clipboard.enabled);
        assert!(changed.contains(&"connect.host"));
        assert!(changed.contains(&"display.width"));
        assert!(changed.contains(&"redirect.clipboard"));
    }

    #[test]
    fn merge_keeps_local_when_other_is_default() {
        let mut base = SessionSettings::new("keep");
        base.display.width = 2560;
        let other = SessionSettings::default();
        let changed = base.merge(&other, SettingSource::RdpFile);
        assert_eq!(base.connect.host, "keep");
        assert_eq!(base.display.width, 2560);
        assert!(changed.is_empty(), "{changed:?}");
    }

    #[test]
    fn merge_redirect_spec_overrides() {
        let mut base = SessionSettings::new("h");
        base.redirection.drive = RedirectItem::with("C:\\;");
        let mut other = SessionSettings::default();
        other.redirection.drive = RedirectItem::with("D:\\;");
        base.merge(&other, SettingSource::Cli);
        assert_eq!(base.redirection.drive.spec.as_deref(), Some("D:\\;"));
    }

    #[test]
    fn merge_unknown_keys_accumulate() {
        let mut base = SessionSettings::new("h");
        let mut other = SessionSettings::default();
        other.unknown.insert("my custom key".into(), "v".into());
        base.merge(&other, SettingSource::RdpFile);
        assert_eq!(
            base.unknown.get("my custom key").map(String::as_str),
            Some("v")
        );
    }
}
