//! 命令行参数解析：与 mstsc 的参数风格对齐，同时接受裸 host 与 .rdp 文件。

use std::fmt;
use std::path::PathBuf;

/// 编解码偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CodecPref {
    /// 按服务端能力自动选择。
    #[default]
    Auto,
    /// 优先 EGFX（H.264/AVC444/RemoteFX Progressive）。
    Egfx,
    /// 优先 RemoteFX。
    Rfx,
    /// 优先 NSCodec。
    Nsc,
    /// 优先 Progressive。
    Progressive,
    /// 只用 Bitmap 与 GDI orders。
    Bitmap,
}

impl CodecPref {
    /// 从字符串解析。
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "auto" => CodecPref::Auto,
            "egfx" | "gfx" | "h264" => CodecPref::Egfx,
            "rfx" | "remotefx" => CodecPref::Rfx,
            "nsc" | "nscodec" => CodecPref::Nsc,
            "progressive" | "prog" => CodecPref::Progressive,
            "bitmap" | "raw" => CodecPref::Bitmap,
            _ => return None,
        })
    }
}

/// 证书校验策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CertPolicy {
    /// 校验链、有效期、EKU 与主机名；不匹配即失败。
    #[default]
    Strict,
    /// 首次连接记录 SHA-256 指纹，之后必须一致。
    Tofu,
    /// 不校验（仅在隔离环境使用）。
    Insecure,
}

impl CertPolicy {
    /// 从字符串解析。
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "strict" => CertPolicy::Strict,
            "tofu" => CertPolicy::Tofu,
            "insecure" | "none" => CertPolicy::Insecure,
            _ => return None,
        })
    }

    /// 名字，用于日志。
    pub const fn name(self) -> &'static str {
        match self {
            CertPolicy::Strict => "strict",
            CertPolicy::Tofu => "tofu",
            CertPolicy::Insecure => "insecure",
        }
    }
}

/// 连接速度档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnType {
    /// 自动探测。
    #[default]
    Auto,
    /// 1..7 的固定档位。
    Fixed(u8),
}

impl ConnType {
    /// 从字符串解析。
    pub fn parse(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("auto") {
            return Some(ConnType::Auto);
        }
        let n: u8 = s.parse().ok()?;
        if (1..=7).contains(&n) {
            Some(ConnType::Fixed(n))
        } else {
            None
        }
    }

    /// 对应 mstsc 的 connection type 数值，自动档为 0。
    pub const fn as_u32(self) -> u32 {
        match self {
            ConnType::Auto => 0,
            ConnType::Fixed(n) => n as u32,
        }
    }
}

/// 日志级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogLevel {
    /// 关闭。
    Off,
    /// 只记错误。
    Error,
    /// 警告与错误。
    Warn,
    /// 常规信息。
    #[default]
    Info,
    /// 调试。
    Debug,
    /// 全量。
    Trace,
}

impl LogLevel {
    /// 从字符串解析。
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "off" => LogLevel::Off,
            "error" => LogLevel::Error,
            "warn" => LogLevel::Warn,
            "info" => LogLevel::Info,
            "debug" => LogLevel::Debug,
            "trace" => LogLevel::Trace,
            _ => return None,
        })
    }
}

/// 解析后的命令行。
#[derive(Debug, Clone)]
pub struct Cli {
    /// 目标主机。
    pub host: String,
    /// 端口，默认 3389。
    pub port: u16,
    /// .rdp 文件路径。
    pub rdp_file: Option<String>,
    /// 用户名。
    pub user: Option<String>,
    /// 域。
    pub domain: Option<String>,
    /// 口令（来自 /p: 或环境变量）。
    pub password: Option<String>,
    /// 网关。
    pub gateway: Option<String>,
    /// 代理。
    pub proxy: Option<String>,
    /// 负载均衡 cookie。
    pub cookie: Option<String>,
    /// 桌面宽。
    pub width: u16,
    /// 桌面高。
    pub height: u16,
    /// 颜色深度。
    pub bpp: u16,
    /// 全屏。
    pub fullscreen: bool,
    /// 多显示器。
    pub multimon: bool,
    /// 编解码偏好。
    pub codec: CodecPref,
    /// 目标帧率，None 表示由体验档位决定。
    pub fps: Option<u16>,
    /// 位图缓存提示，KB。
    pub cache_kb: Option<u32>,
    /// 证书策略。
    pub cert: CertPolicy,
    /// 最低 TLS 版本。
    pub min_tls: Option<String>,
    /// 是否启用 NLA。
    pub nla: bool,
    /// 是否允许标准 RDP 安全降级。
    pub standard_security: bool,
    /// 连接档位。
    pub conn_type: ConnType,
    /// 体验开关（默认由档位决定，命令行可显式覆写）。
    pub no_background: bool,
    /// 禁用字体平滑。
    pub no_font_smoothing: bool,
    /// 禁用桌面合成。
    pub no_dwm: bool,
    /// 禁用拖动显示内容。
    pub no_drag: bool,
    /// 禁用菜单动画。
    pub no_anims: bool,
    /// 禁用主题。
    pub no_themes: bool,
    /// 启用持久位图缓存。
    pub perf_cache: bool,
    /// 剪贴板重定向。
    pub clipboard: bool,
    /// 音频回放。
    pub audio: bool,
    /// 日志级别。
    pub log: LogLevel,
    /// 只打印连接计划。
    pub dump_plan: bool,
    /// 打印实时指标。
    pub metrics: bool,
    /// 每阶段超时，秒。
    pub timeout_sec: u64,
    /// 打印一帧 X.224 Connection Request 的十六进制字节。
    pub dump_cr: bool,
    /// 走完整协议栈（rusttsc-net）拨号，并在会话循环里跑这么多秒；0 表示只连接。
    pub dial: Option<u64>,
    /// 会话结束时把最后一帧画面写成 PNG 的路径；None 表示不抓帧。
    pub capture: Option<PathBuf>,
    /// 显式出现在命令行的选项位掩码，见 [`set`]。
    ///
    /// 用来实现 mstsc 的优先级：命令行 > `.rdp` 文件 > 内置默认值。
    /// 不能靠「值是否等于默认值」判断，因为显式写 `/w:1920` 与默认值完全相同。
    pub set: u32,
}

/// `Cli::set` 的位定义。
pub mod set {
    /// `/v:` 或裸地址。
    pub const V: u32 = 1 << 0;
    /// `/u:`。
    pub const U: u32 = 1 << 1;
    /// `/d:`。
    pub const D: u32 = 1 << 2;
    /// `/p:`。
    pub const P: u32 = 1 << 3;
    /// `/g:`。
    pub const G: u32 = 1 << 4;
    /// `/proxy:`。
    pub const PROXY: u32 = 1 << 5;
    /// `/a:`。
    pub const A: u32 = 1 << 6;
    /// `/w:`。
    pub const W: u32 = 1 << 7;
    /// `/h:`。
    pub const H: u32 = 1 << 8;
    /// `/bpp:`。
    pub const BPP: u32 = 1 << 9;
    /// `/f`。
    pub const F: u32 = 1 << 10;
    /// `/codec:` `/fps:` `/cache:` `/perfcache`。
    pub const GRAPHICS: u32 = 1 << 11;
    /// `/cert:` `/tls:` `/nla:` `/standard:`。
    pub const SECURITY: u32 = 1 << 12;
    /// `/multimon`。
    pub const MULTIMON: u32 = 1 << 13;
    /// `/type:` 与体验类开关。
    pub const EXPERIENCE: u32 = 1 << 14;
    /// `/clipboard:` `/audio:`。
    pub const REDIRECT: u32 = 1 << 15;
}

impl Cli {
    /// 按 mstsc 的优先级把 `.rdp` 文件里的设置合并进来：命令行 > 文件 > 默认值。
    ///
    /// 只覆盖命令行**没有**显式给出的项，靠 `set` 掩码判断——不能比较默认值，
    /// 因为显式写 `/w:1920` 与默认值完全相同。
    pub fn merge_rdp(&mut self, s: &rusttsc_cfg::SessionSettings) -> Result<(), String> {
        let c = &s.connect;
        let d = &s.display;
        let g = &s.graphics;
        let sec = &s.security;

        if self.set & set::V == 0 && !c.host.is_empty() {
            self.host = c.host.clone();
            self.port = c.port;
        }
        if self.set & set::U == 0 {
            self.user = c.username.clone();
        }
        if self.set & set::D == 0 {
            self.domain = c.domain.clone();
        }
        if self.set & set::G == 0 {
            self.gateway = c.gateway_hostname.clone();
        }
        if self.set & set::PROXY == 0 {
            self.proxy = c.proxy.clone();
        }
        if self.set & set::A == 0 {
            self.cookie = c.load_balance_info.clone();
        }
        if self.set & set::W == 0 && d.width > 0 {
            self.width = u16::try_from(d.width)
                .map_err(|_| format!("desktopwidth out of range: {}", d.width))?;
        }
        if self.set & set::H == 0 && d.height > 0 {
            self.height = u16::try_from(d.height)
                .map_err(|_| format!("desktopheight out of range: {}", d.height))?;
        }
        if self.set & set::BPP == 0 && matches!(d.bpp, 8 | 15 | 16 | 24 | 32) {
            self.bpp = d.bpp as u16;
        }
        if self.set & set::F == 0 {
            self.fullscreen = d.fullscreen;
        }
        if self.set & set::MULTIMON == 0 {
            self.multimon = d.use_multimon;
        }
        if self.set & set::GRAPHICS == 0 {
            if let Some(v) = CodecPref::from_cfg(g.codec_pref) {
                self.codec = v;
            }
            if g.target_fps > 0 {
                self.fps = Some(u16::try_from(g.target_fps).unwrap_or(u16::MAX));
            }
            self.perf_cache = g.bitmap_cache_persist;
        }
        if self.set & set::SECURITY == 0 {
            if let Some(v) = CertPolicy::from_cfg(sec.cert_policy) {
                self.cert = v;
            }
            self.nla = sec.enable_credssp_support;
            self.standard_security = sec.allow_standard_security;
        }
        Ok(())
    }
}

impl CodecPref {
    /// 把 rusttsc-cfg 的编解码偏好映射到本 crate 的取值。
    ///
    /// cfg 的 `Avc`/`Avc444` 在客户端都走「优先 EGFX/H.264」这条路径。
    pub fn from_cfg(v: rusttsc_cfg::settings::CodecPref) -> Option<Self> {
        use rusttsc_cfg::settings::CodecPref as C;
        Some(match v {
            C::Auto => CodecPref::Auto,
            C::RemoteFx => CodecPref::Rfx,
            C::Avc => CodecPref::Egfx,
            C::Avc444 => CodecPref::Egfx,
        })
    }
}

impl CertPolicy {
    /// 把 rusttsc-cfg 的证书策略映射到本 crate 的取值。
    ///
    /// cfg 的 `Relaxed` 允许自签但校验主机名；本 crate 没有对应档位，
    /// 按「不放宽主机名校验」的原则映射到 `Insecure` 会破坏 strict 语义，
    /// 因此这里返回 `None` 表示不覆盖，由命令行/默认值决定。
    pub fn from_cfg(v: rusttsc_cfg::settings::CertPolicy) -> Option<Self> {
        use rusttsc_cfg::settings::CertPolicy as C;
        Some(match v {
            C::Strict => CertPolicy::Strict,
            C::Insecure => CertPolicy::Insecure,
            C::Relaxed => return None,
        })
    }
}

impl Default for Cli {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 3389,
            rdp_file: None,
            user: None,
            domain: None,
            password: None,
            gateway: None,
            proxy: None,
            cookie: None,
            width: 1920,
            height: 1080,
            bpp: 32,
            fullscreen: false,
            multimon: false,
            codec: CodecPref::Auto,
            fps: None,
            cache_kb: None,
            cert: CertPolicy::Strict,
            min_tls: None,
            nla: true,
            standard_security: false,
            conn_type: ConnType::Auto,
            no_background: false,
            no_font_smoothing: false,
            no_dwm: false,
            no_drag: false,
            no_anims: false,
            no_themes: false,
            perf_cache: false,
            clipboard: true,
            audio: false,
            log: LogLevel::Info,
            dump_plan: false,
            metrics: false,
            timeout_sec: 10,
            dump_cr: false,
            dial: None,
            set: 0,
            capture: None,
        }
    }
}

/// 解析错误。
#[derive(Debug, thiserror::Error)]
pub enum ArgError {
    /// 未知参数。
    #[error("unknown option: {0}")]
    Unknown(String),
    /// 缺少取值。
    #[error("option {0} requires a value")]
    MissingValue(String),
    /// 取值非法。
    #[error("invalid value for {option}: {value}")]
    BadValue {
        /// 参数名。
        option: &'static str,
        /// 取值。
        value: String,
    },
    /// 缺少目标。
    #[error("no target: pass a host, or a .rdp file")]
    NoTarget,
    /// 请求帮助。
    #[error("help")]
    Help(String),
}

impl fmt::Display for Cli {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}{} {}x{} {}bpp codec={} cert={} nla={} tls-min={:?}",
            self.host,
            self.port,
            self.user
                .as_deref()
                .map(|u| format!(" user={u}"))
                .unwrap_or_default(),
            self.width,
            self.height,
            self.bpp,
            match self.codec {
                CodecPref::Auto => "auto",
                CodecPref::Egfx => "egfx",
                CodecPref::Rfx => "rfx",
                CodecPref::Nsc => "nsc",
                CodecPref::Progressive => "progressive",
                CodecPref::Bitmap => "bitmap",
            },
            self.cert.name(),
            self.nla,
            self.min_tls
        )
    }
}

impl Cli {
    /// 从 argv 解析。
    pub fn parse(argv: &[String]) -> Result<Self, ArgError> {
        let mut c = Cli::default();
        let mut bare: Option<String> = None;

        for a in argv.iter().skip(1) {
            // 兼容 mstsc 的 /xxx:value 与 GNU 风格 --xxx=value。
            let body = if let Some(rest) = a.strip_prefix("--") {
                rest
            } else if let Some(rest) = a.strip_prefix('/') {
                rest
            } else if let Some(rest) = a.strip_prefix('-') {
                rest
            } else {
                if a.to_ascii_lowercase().ends_with(".rdp") {
                    c.rdp_file = Some(a.clone());
                } else if bare.is_none() {
                    bare = Some(a.clone());
                } else {
                    return Err(ArgError::Unknown(a.clone()));
                }
                continue;
            };

            let (key, val) = match body.split_once([':', '=']) {
                Some((k, v)) => (k.to_ascii_lowercase(), Some(v.to_string())),
                None => (body.to_ascii_lowercase(), None),
            };

            macro_rules! need {
                ($opt:expr) => {
                    val.clone()
                        .ok_or_else(|| ArgError::MissingValue($opt.to_string()))?
                };
            }

            match key.as_str() {
                "help" | "?" | "h?" => return Err(ArgError::Help(super::HELP.to_string())),
                "v" => {
                    c.set |= set::V;
                    set_host(&mut c, &need!("v"))?;
                }
                "u" => {
                    c.set |= set::U;
                    c.user = Some(need!("u"));
                }
                "d" => {
                    c.set |= set::D;
                    c.domain = Some(need!("d"));
                }
                "p" => {
                    c.set |= set::P;
                    c.password = Some(need!("p"));
                }
                "g" => {
                    c.set |= set::G;
                    c.gateway = Some(need!("g"));
                }
                "proxy" => {
                    c.set |= set::PROXY;
                    c.proxy = Some(need!("proxy"));
                }
                "a" => {
                    c.set |= set::A;
                    c.cookie = Some(need!("a"));
                }
                "w" => {
                    c.set |= set::W;
                    c.width = parse_u16("w", &need!("w"))?;
                }
                "h" => {
                    c.set |= set::H;
                    c.height = parse_u16("h", &need!("h"))?;
                }
                "bpp" => {
                    c.set |= set::BPP;
                    let v = parse_u16("bpp", &need!("bpp"))?;
                    if !matches!(v, 8 | 15 | 16 | 24 | 32) {
                        return Err(ArgError::BadValue {
                            option: "bpp",
                            value: v.to_string(),
                        });
                    }
                    c.bpp = v;
                }
                "f" | "fullscreen" => {
                    c.set |= set::F;
                    c.fullscreen = true;
                }
                "multimon" => {
                    c.set |= set::MULTIMON;
                    c.multimon = true;
                }
                "codec" => {
                    c.set |= set::GRAPHICS;
                    let v = need!("codec");
                    c.codec = CodecPref::parse(&v).ok_or(ArgError::BadValue {
                        option: "codec",
                        value: v,
                    })?;
                }
                "fps" => {
                    c.set |= set::GRAPHICS;
                    c.fps = Some(parse_u16("fps", &need!("fps"))?);
                }
                "cache" => {
                    c.set |= set::GRAPHICS;
                    c.cache_kb = Some(parse_u32("cache", &need!("cache"))?);
                }
                "cert" => {
                    c.set |= set::SECURITY;
                    let v = need!("cert");
                    c.cert = CertPolicy::parse(&v).ok_or(ArgError::BadValue {
                        option: "cert",
                        value: v,
                    })?;
                }
                "tls" => {
                    c.set |= set::SECURITY;
                    let v = need!("tls");
                    if !matches!(v.as_str(), "1.2" | "1.3" | "1.2+" | "default") {
                        return Err(ArgError::BadValue {
                            option: "tls",
                            value: v,
                        });
                    }
                    c.min_tls = Some(v);
                }
                "nla" => {
                    c.set |= set::SECURITY;
                    c.nla = parse_onoff("nla", &need!("nla"))?;
                }
                "standard" => {
                    c.set |= set::SECURITY;
                    c.standard_security = parse_onoff("standard", &need!("standard"))?;
                }
                "type" => {
                    c.set |= set::EXPERIENCE;
                    let v = need!("type");
                    c.conn_type = ConnType::parse(&v).ok_or(ArgError::BadValue {
                        option: "type",
                        value: v,
                    })?;
                }
                "nobackground" => {
                    c.set |= set::EXPERIENCE;
                    c.no_background = true;
                }
                "nofontsmoothing" => {
                    c.set |= set::EXPERIENCE;
                    c.no_font_smoothing = true;
                }
                "nodwm" => {
                    c.set |= set::EXPERIENCE;
                    c.no_dwm = true;
                }
                "nodrag" => {
                    c.set |= set::EXPERIENCE;
                    c.no_drag = true;
                }
                "noanims" => {
                    c.set |= set::EXPERIENCE;
                    c.no_anims = true;
                }
                "nothemes" => {
                    c.set |= set::EXPERIENCE;
                    c.no_themes = true;
                }
                "perfcache" => {
                    c.set |= set::GRAPHICS;
                    c.perf_cache = true;
                }
                "clipboard" => {
                    c.set |= set::REDIRECT;
                    c.clipboard = parse_onoff("clipboard", &need!("clipboard"))?;
                }
                "audio" => {
                    c.set |= set::REDIRECT;
                    c.audio = parse_onoff("audio", &need!("audio"))?;
                }
                "log" => {
                    let v = need!("log");
                    c.log = LogLevel::parse(&v).ok_or(ArgError::BadValue {
                        option: "log",
                        value: v,
                    })?;
                }
                "dump-plan" => c.dump_plan = true,
                "dump-cr" => c.dump_cr = true,
                "metrics" => c.metrics = true,
                "dial" => {
                    // /dial 等价于 /dial:0，只建立连接不进会话循环。
                    c.dial = Some(match &val {
                        Some(v) => parse_u32("dial", v)? as u64,
                        None => 0,
                    });
                }
                "timeout" => c.timeout_sec = parse_u32("timeout", &need!("timeout"))? as u64,
                "capture" => c.capture = Some(PathBuf::from(need!("capture"))),
                other => return Err(ArgError::Unknown(other.to_string())),
            }
        }

        // 口令优先从环境变量取，命令行不留痕。
        if c.password.is_none() {
            if let Ok(v) = std::env::var("RUSTTSC_PASSWORD") {
                if !v.is_empty() {
                    c.password = Some(v);
                }
            }
        }

        if let Some(b) = bare {
            if c.rdp_file.is_none() || !c.host.is_empty() {
                set_host(&mut c, &b)?;
            }
        }
        if c.host.is_empty() && c.rdp_file.is_none() {
            return Err(ArgError::NoTarget);
        }
        Ok(c)
    }

    /// 目标地址（host, port），未指定时用默认。
    pub fn target(&self) -> (String, u16) {
        (self.host.clone(), self.port)
    }

    /// 口令是否已提供。
    pub fn has_password(&self) -> bool {
        self.password.is_some()
    }
}

fn set_host(c: &mut Cli, v: &str) -> Result<(), ArgError> {
    // 支持 [v6]:port、host:port、裸 host 三种形式。
    if let Some(rest) = v.strip_prefix('[') {
        if let Some((h, p)) = rest.split_once("]:") {
            c.host = h.to_string();
            c.port = parse_u16("port", p)?;
            return Ok(());
        }
    }
    // 注意：裸 IPv6 里也有冒号，所以只在最后一段能解析成端口时切分。
    if let Some((h, p)) = v.rsplit_once(':') {
        if !h.is_empty() && !h.contains(':') {
            if let Ok(pp) = p.parse::<u16>() {
                c.host = h.to_string();
                c.port = pp;
                return Ok(());
            }
        }
    }
    c.host = v.to_string();
    Ok(())
}

fn parse_u16(opt: &'static str, v: &str) -> Result<u16, ArgError> {
    v.parse::<u16>().map_err(|_| ArgError::BadValue {
        option: opt,
        value: v.to_string(),
    })
}

fn parse_u32(opt: &'static str, v: &str) -> Result<u32, ArgError> {
    v.parse::<u32>().map_err(|_| ArgError::BadValue {
        option: opt,
        value: v.to_string(),
    })
}

fn parse_onoff(opt: &'static str, v: &str) -> Result<bool, ArgError> {
    match v.to_ascii_lowercase().as_str() {
        "on" | "1" | "true" | "yes" => Ok(true),
        "off" | "0" | "false" | "no" => Ok(false),
        _ => Err(ArgError::BadValue {
            option: opt,
            value: v.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, ArgError> {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        Cli::parse(&owned)
    }

    #[test]
    fn bare_host_is_target() {
        let c = parse(&["rusttsc", "rdp.example.com"]).unwrap();
        assert_eq!(c.host, "rdp.example.com");
        assert_eq!(c.port, 3389);
    }

    #[test]
    fn host_with_port_split() {
        let c = parse(&["rusttsc", "rdp.example.com:3390"]).unwrap();
        assert_eq!(c.host, "rdp.example.com");
        assert_eq!(c.port, 3390);
    }

    #[test]
    fn ipv6_brackets_with_port() {
        let c = parse(&["rusttsc", "[::1]:3390"]).unwrap();
        assert_eq!(c.host, "::1");
        assert_eq!(c.port, 3390);
    }

    #[test]
    fn bare_ipv6_keeps_colons() {
        let c = parse(&["rusttsc", "fe80::1"]).unwrap();
        assert_eq!(c.host, "fe80::1");
        assert_eq!(c.port, 3389);
    }

    #[test]
    fn mstsc_style_v_option() {
        let c = parse(&["rusttsc", "/v:10.0.0.5:3391", "/u:bee", "/d:RUSTTSC"]).unwrap();
        assert_eq!(c.host, "10.0.0.5");
        assert_eq!(c.port, 3391);
        assert_eq!(c.user.as_deref(), Some("bee"));
        assert_eq!(c.domain.as_deref(), Some("RUSTTSC"));
    }

    #[test]
    fn gnu_style_equals() {
        let c = parse(&["rusttsc", "--v=host", "--bpp=16", "--codec=rfx"]).unwrap();
        assert_eq!(c.host, "host");
        assert_eq!(c.bpp, 16);
        assert_eq!(c.codec, CodecPref::Rfx);
    }

    #[test]
    fn rdp_file_argument() {
        let c = parse(&["rusttsc", "session.rdp"]).unwrap();
        assert_eq!(c.rdp_file.as_deref(), Some("session.rdp"));
    }

    #[test]
    fn rdp_file_plus_override() {
        let c = parse(&["rusttsc", "session.rdp", "/v:1.2.3.4"]).unwrap();
        assert_eq!(c.rdp_file.as_deref(), Some("session.rdp"));
        assert_eq!(c.host, "1.2.3.4");
    }

    #[test]
    fn bad_bpp_rejected() {
        assert!(matches!(
            parse(&["rusttsc", "h", "/bpp:7"]),
            Err(ArgError::BadValue { option: "bpp", .. })
        ));
    }

    #[test]
    fn bad_cert_policy_rejected() {
        assert!(matches!(
            parse(&["rusttsc", "h", "/cert:whatever"]),
            Err(ArgError::BadValue { option: "cert", .. })
        ));
    }

    #[test]
    fn conn_type_bounds() {
        assert_eq!(ConnType::parse("7").unwrap().as_u32(), 7);
        assert!(ConnType::parse("0").is_none());
        assert!(ConnType::parse("8").is_none());
        assert_eq!(ConnType::parse("auto").unwrap().as_u32(), 0);
    }

    #[test]
    fn missing_value_reported() {
        assert!(matches!(
            parse(&["rusttsc", "/v"]),
            Err(ArgError::MissingValue(_))
        ));
    }

    #[test]
    fn unknown_option_reported() {
        assert!(matches!(
            parse(&["rusttsc", "/zzz"]),
            Err(ArgError::Unknown(_))
        ));
    }

    #[test]
    fn no_target_reported() {
        assert!(matches!(parse(&["rusttsc"]), Err(ArgError::NoTarget)));
    }

    #[test]
    fn help_short_circuits() {
        assert!(matches!(
            parse(&["rusttsc", "/help"]),
            Err(ArgError::Help(_))
        ));
        assert!(matches!(parse(&["rusttsc", "--?"]), Err(ArgError::Help(_))));
    }

    #[test]
    fn onoff_parsing() {
        let c = parse(&["rusttsc", "h", "/clipboard:off", "/audio:on"]).unwrap();
        assert!(!c.clipboard);
        assert!(c.audio);
    }

    #[test]
    fn experience_flags_set() {
        let c = parse(&[
            "rusttsc",
            "h",
            "/nobackground",
            "/nothemes",
            "/nodwm",
            "/nofontsmoothing",
        ])
        .unwrap();
        assert!(c.no_background);
        assert!(c.no_themes);
        assert!(c.no_dwm);
        assert!(c.no_font_smoothing);
    }

    #[test]
    fn default_security_is_strict_and_nla() {
        let c = parse(&["rusttsc", "h"]).unwrap();
        assert_eq!(c.cert, CertPolicy::Strict);
        assert!(c.nla);
        assert!(!c.standard_security);
    }

    #[test]
    fn display_defaults() {
        let c = parse(&["rusttsc", "h"]).unwrap();
        assert_eq!((c.width, c.height, c.bpp), (1920, 1080, 32));
        assert!(!c.fullscreen);
    }

    #[test]
    fn display_overrides() {
        let c = parse(&["rusttsc", "h", "/w:1280", "/h:720", "/bpp:15", "/f"]).unwrap();
        assert_eq!((c.width, c.height, c.bpp), (1280, 720, 15));
        assert!(c.fullscreen);
    }

    #[test]
    fn timeout_and_diagnostics() {
        let c = parse(&["rusttsc", "h", "/timeout:30", "/metrics", "/log:trace"]).unwrap();
        assert_eq!(c.timeout_sec, 30);
        assert!(c.metrics);
        assert_eq!(c.log, LogLevel::Trace);
    }

    #[test]
    fn capture_path_is_optional_and_parsed() {
        let c = parse(&["rusttsc", "h"]).unwrap();
        assert!(c.capture.is_none(), "default is no capture");
        let c = parse(&["rusttsc", "h", "/capture:D:\\RustTSC\\_cap.png"]).unwrap();
        assert_eq!(c.capture, Some(PathBuf::from("D:\\RustTSC\\_cap.png")));
    }

    #[test]
    fn capture_without_value_is_rejected() {
        assert!(matches!(
            parse(&["rusttsc", "h", "/capture"]),
            Err(ArgError::MissingValue(_))
        ));
    }

    #[test]
    fn display_never_leaks_password() {
        let c = parse(&["rusttsc", "h", "/p:secret123"]).unwrap();
        let shown = format!("{c}");
        assert!(
            !shown.contains("secret123"),
            "password must not appear: {shown}"
        );
    }

    #[test]
    fn codec_and_type_parsing() {
        let c = parse(&["rusttsc", "h", "/codec:EGFX", "/type:2"]).unwrap();
        assert_eq!(c.codec, CodecPref::Egfx);
        assert_eq!(c.conn_type.as_u32(), 2);
    }

    #[test]
    fn proxy_and_gateway_options() {
        let c = parse(&[
            "rusttsc",
            "h",
            "/proxy:socks5://127.0.0.1:1080",
            "/g:gw.example.com",
        ])
        .unwrap();
        assert_eq!(c.proxy.as_deref(), Some("socks5://127.0.0.1:1080"));
        assert_eq!(c.gateway.as_deref(), Some("gw.example.com"));
    }

    #[test]
    fn all_codec_names_parse() {
        for n in ["auto", "egfx", "rfx", "nsc", "progressive", "bitmap"] {
            assert!(CodecPref::parse(n).is_some(), "{n} must parse");
        }
    }

    #[test]
    fn all_log_levels_parse() {
        for n in ["off", "error", "warn", "info", "debug", "trace"] {
            assert!(LogLevel::parse(n).is_some(), "{n} must parse");
        }
    }
}
