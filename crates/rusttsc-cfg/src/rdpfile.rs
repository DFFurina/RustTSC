//! `.rdp` 文件解析与生成。
//!
//! 行格式 `键:类型:值`，类型 `s`/`i`/`b`。解析容忍 UTF-8 BOM、UTF-16LE BOM、CRLF 与 LF、
//! 空行、无值行。未识别的键进 `extras` 原样保留，保证无损回写。
//!
//! 键名与显示名的对应表是签名 `signscope` 的基础，见 [`crate::sign`]。

use std::collections::BTreeMap;

use crate::error::{CfgError, CfgResult};
use crate::settings::{
    CertPolicy, CodecPref, ConnectSettings, ConnectionType, CredentialSource, DisplaySettings,
    GraphicsSettings, RedirectItem, Redirection, RemoteApp, SecuritySettings, SessionSettings,
    TlsVersion,
};

/// 值类型标记。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RdpType {
    /// `s`
    Str,
    /// `i`
    Int,
    /// `b`
    Bool,
}

impl RdpType {
    /// 由类型标记字符解析。
    pub fn from_char(c: char) -> Option<Self> {
        Some(match c.to_ascii_lowercase() {
            's' => RdpType::Str,
            'i' => RdpType::Int,
            'b' => RdpType::Bool,
            _ => return None,
        })
    }

    /// 类型标记字符。
    pub fn as_char(self) -> char {
        match self {
            RdpType::Str => 's',
            RdpType::Int => 'i',
            RdpType::Bool => 'b',
        }
    }
}

/// 值。
#[derive(Debug, Clone, PartialEq)]
pub enum RdpValue {
    /// 字符串
    Str(String),
    /// 整数
    Int(i32),
    /// 布尔
    Bool(bool),
}

impl RdpValue {
    /// 按字符串取；整数与布尔都转成十进制文本。
    pub fn as_str(&self) -> String {
        match self {
            RdpValue::Str(s) => s.clone(),
            RdpValue::Int(i) => i.to_string(),
            RdpValue::Bool(b) => if *b { "1" } else { "0" }.to_string(),
        }
    }

    /// 按整数取；字符串形式能解析成整数才行。
    pub fn as_int(&self) -> Option<i32> {
        match self {
            RdpValue::Int(i) => Some(*i),
            RdpValue::Bool(b) => Some(if *b { 1 } else { 0 }),
            RdpValue::Str(s) => s.trim().parse::<i32>().ok(),
        }
    }

    /// 按布尔取；非零为真。
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            RdpValue::Bool(b) => Some(*b),
            RdpValue::Int(i) => Some(*i != 0),
            RdpValue::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" => Some(true),
                "0" | "false" | "no" => Some(false),
                _ => s.trim().parse::<i32>().ok().map(|i| i != 0),
            },
        }
    }

    /// 原生类型标记。
    pub fn rdp_type(&self) -> RdpType {
        match self {
            RdpValue::Str(_) => RdpType::Str,
            RdpValue::Int(_) => RdpType::Int,
            RdpValue::Bool(_) => RdpType::Bool,
        }
    }
}

/// 键的静态描述。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyDesc {
    /// 文件里的键名（小写，含空格）
    pub key: &'static str,
    /// 签名 signscope 用的显示名
    pub display: &'static str,
    /// 序列化时使用的类型标记
    pub ty: RdpType,
    /// 是否属于签名保护设置
    pub protected: bool,
}

macro_rules! keys {
    ($( $variant:ident = $key:literal, $display:literal, $ty:ident $(, $prot:literal)? ; )*) => {
        /// `.rdp` 键。
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum RdpKey {
            $( $variant, )*
        }

        impl RdpKey {
            /// 全部已知键，顺序即生成文件时的键序。
            pub const ALL: &'static [RdpKey] = &[ $( RdpKey::$variant, )* ];

            /// 键的静态描述。
            pub fn desc(self) -> KeyDesc {
                match self {
                    $( RdpKey::$variant => KeyDesc {
                        key: $key,
                        display: $display,
                        ty: RdpType::$ty,
                        protected: keys!(@prot $( $prot )?),
                    }, )*
                }
            }
        }
    };
    (@prot) => { false };
    (@prot $v:literal) => { $v };
}

keys! {
    // ---- 连接与身份 ----
    FullAddress = "full address", "Full Address", Str, true;
    AlternateFullAddress = "alternate full address", "Alternate Full Address", Str, true;
    ServerPort = "server port", "Server Port", Int, true;
    Username = "username", "Username", Str;
    Domain = "domain", "Domain", Str;
    Pcb = "pcb", "PCB", Str, true;
    AdministrativeSession = "administrative session", "Administrative Session", Int;
    LoadBalanceInfo = "loadbalanceinfo", "LoadBalanceInfo", Str, true;
    UseRedirectionServerName = "use redirection server name", "Use Redirection Server Name", Int, true;
    SupportUrl = "support url", "Support URL", Str, true;
    EventLogUploadAddress = "eventloguploadaddress", "EventLogUploadAddress", Str, true;
    EnableWorkspaceReconnect = "enableworkspacereconnect", "EnableWorkspaceReconnect", Int;
    // ---- 显示 ----
    ScreenModeId = "screen mode id", "Screen Mode ID", Int;
    DesktopWidth = "desktopwidth", "DesktopWidth", Int;
    DesktopHeight = "desktopheight", "DesktopHeight", Int;
    DesktopSizeId = "desktop size id", "Desktop Size ID", Int;
    SessionBpp = "session bpp", "Session Bpp", Int;
    DesktopScaleFactor = "desktopscalefactor", "DesktopScaleFactor", Int;
    DynamicResolution = "dynamic resolution", "Dynamic Resolution", Int;
    SmartSizing = "smart sizing", "Smart Sizing", Int;
    UseMultimon = "use multimon", "Use Multimon", Int;
    SelectedMonitors = "selectedmonitors", "SelectedMonitors", Str;
    MaximizeToCurrentDisplays = "maximizetocurrentdisplays", "MaximizeToCurrentDisplays", Int;
    SingleMonInWindowedMode = "singlemoninwindowedmode", "SingleMonInWindowedMode", Int;
    WinPosStr = "winposstr", "WinPosStr", Str;
    DisplayConnectionBar = "displayconnectionbar", "DisplayConnectionBar", Int;
    HighResolutionMouse = "high resolution mouse", "High Resolution Mouse", Int;
    // ---- 体验 ----
    DisableWallpaper = "disable wallpaper", "Disable wallpaper", Int;
    AllowFontSmoothing = "allow font smoothing", "Allow font smoothing", Int;
    AllowDesktopComposition = "allow desktop composition", "Allow desktop composition", Int;
    DisableFullWindowDrag = "disable full window drag", "Disable full window drag", Int;
    DisableMenuAnims = "disable menu anims", "Disable menu anims", Int;
    DisableThemes = "disable themes", "Disable themes", Int;
    DisableCursorSetting = "disable cursor setting", "Disable Cursor Setting", Int;
    BitmapCachePersistEnable = "bitmapcachepersistenable", "BitmapCachePersistEnable", Int;
    BitmapCacheSize = "bitmapcachesize", "BitmapCacheSize", Int;
    // ---- 压缩与带宽 ----
    Compression = "compression", "Compression", Int;
    NetworkAutodetect = "networkautodetect", "NetworkAutodetect", Int;
    BandwidthAutodetect = "bandwidthautodetect", "BandwidthAutodetect", Int;
    ConnectionType = "connection type", "connection type", Int;
    VideoPlaybackMode = "videoplaybackmode", "VideoPlaybackMode", Int;
    DisableCodec = "disablecodec", "DisableCodec", Int;
    EncodeRedirectedVideoCapture = "encode redirected video capture", "Encode redirected video capture", Int;
    RedirectedVideoCaptureEncodingQuality = "redirected video capture encoding quality", "Redirected video capture encoding quality", Int;
    // ---- 重定向 ----
    AudioMode = "audiomode", "AudioMode", Int, true;
    AudioCaptureMode = "audiocapturemode", "AudioCaptureMode", Int;
    RedirectPrinters = "redirectprinters", "RedirectPrinters", Int, true;
    RedirectComPorts = "redirectcomports", "RedirectCOMPorts", Int, true;
    RedirectSmartCards = "redirectsmartcards", "RedirectSmartCards", Int, true;
    RedirectClipboard = "redirectclipboard", "RedirectClipboard", Int, true;
    RedirectPosDevices = "redirectposdevices", "RedirectPOSDevices", Int, true;
    RedirectDrives = "redirectdrives", "RedirectDrives", Int, true;
    RedirectDirectX = "redirectdirectx", "RedirectDirectX", Int, true;
    DriveStoreRedirect = "drivestoredirect", "DrivesToRedirect", Str, true;
    DeviceStoreRedirect = "devicestoredirect", "DevicesToRedirect", Str, true;
    UsbDeviceStoreRedirect = "usbdevicestoredirect", "USBDevicesToRedirect", Str;
    CameraStoreRedirect = "camerastoredirect", "CameraStoreRedirect", Str;
    RedirectLocation = "redirectlocation", "RedirectLocation", Int;
    RedirectWebAuthn = "redirectwebauthn", "RedirectWebAuthn", Int, true;
    SmartRawPrinters = "smartrawprinters", "SmartRawPrinters", Str;
    DisablePrinterRedirection = "disableprinterredirection", "DisablePrinterRedirection", Int;
    DisableRdpdr = "disablerdpdr", "DisableRdpdr", Int;
    DisableConnectionSharing = "disableconnectionsharing", "DisableConnectionSharing", Int, true;
    // ---- 安全与认证 ----
    AuthenticationLevel = "authentication level", "Authentication Level", Int, true;
    PromptForCredentials = "prompt for credentials", "Prompt For Credentials", Int, true;
    PromptForCredentialsOnClient = "prompt for credentials on client", "Prompt For Credentials On Client", Int;
    PromptCredentialOnce = "promptcredentialonce", "PromptCredentialOnce", Int, true;
    NegotiateSecurityLayer = "negotiate security layer", "Negotiate Security Layer", Int, true;
    EnableCredSspSupport = "enablecredsspsupport", "EnableCredSspSupport", Int, true;
    RequirePreAuthentication = "require pre-authentication", "Require pre-authentication", Int, true;
    PreAuthenticationServerAddress = "pre-authentication server address", "Pre-authentication server address", Str, true;
    EnableRdsAadAuth = "enablerdsaadauth", "EnableRdsAadAuth", Int, true;
    TargetIsAadJoined = "targetisaadjoined", "TargetIsAadJoined", Int;
    RdgIsKdcProxy = "rdgiskdcproxy", "RDGIsKDCProxy", Int, true;
    KdcProxyName = "kdcproxyname", "KDCProxyName", Str, true;
    IgnoreAuthenticationLevel = "ignore authentication level", "IgnoreAuthenticationLevel", Int, true;
    RestrictedAdmin = "restricted admin", "Restricted Admin", Int;
    // ---- Gateway ----
    GatewayHostname = "gatewayhostname", "GatewayHostname", Str, true;
    GatewayUsageMethod = "gatewayusagemethod", "GatewayUsageMethod", Int, true;
    GatewayProfileUsageMethod = "gatewayprofileusagemethod", "GatewayProfileUsageMethod", Int, true;
    GatewayCredentialsSource = "gatewaycredentialssource", "GatewayCredentialsSource", Int, true;
    GatewayAccessToken = "gatewayaccesstoken", "GatewayAccessToken", Str;
    GatewayBrokeringType = "gatewaybrokeringtype", "GatewayBrokeringType", Int;
    GatewayLoadBalancerMethod = "gatewayloadbalancermethod", "GatewayLoadBalancerMethod", Str;
    AuthLoginPage = "auth login page", "AuthLoginPage", Str;
    AuthCookieServerAddress = "auth cookie server address", "AuthCookieServerAddress", Str;
    // ---- 自动重连 ----
    AutoReconnectionEnabled = "autoreconnection enabled", "AutoReconnection Enabled", Int, true;
    AutoReconnectMaxRetries = "autoreconnect max retries", "AutoReconnect Max Retries", Int;
    // ---- shell ----
    AlternateShell = "alternate shell", "Alternate Shell", Str, true;
    ShellWorkingDirectory = "shell working directory", "Shell Working Directory", Str, true;
    // ---- RemoteApp ----
    RemoteApplicationMode = "remoteapplicationmode", "RemoteApplicationMode", Int, true;
    RemoteApplicationName = "remoteapplicationname", "RemoteApplicationName", Str, true;
    RemoteApplicationProgram = "remoteapplicationprogram", "RemoteApplicationProgram", Str, true;
    RemoteApplicationCmdLine = "remoteapplicationcmdline", "RemoteApplicationCmdLine", Str, true;
    RemoteApplicationExpandCmdLine = "remoteapplicationexpandcmdline", "RemoteApplicationExpandCmdLine", Str, true;
    RemoteApplicationExpandWorkingDir = "remoteapplicationexpandworkingdir", "RemoteApplicationExpandWorkingdir", Str, true;
    RemoteApplicationFile = "remoteapplicationfile", "RemoteApplicationFile", Str, true;
    RemoteApplicationFileExtensions = "remoteapplicationfileextensions", "RemoteApplicationFileExtensions", Str, true;
    RemoteApplicationIcon = "remoteapplicationicon", "RemoteApplicationIcon", Str, true;
    RemoteApplicationGuid = "remoteapplicationguid", "RemoteApplicationGuid", Str, true;
    DisableRemoteAppCapsCheck = "disableremoteappcapscheck", "DisableRemoteAppCapsCheck", Int;
    // ---- 签名与来源 ----
    SignScope = "signscope", "SignScope", Str, true;
    Signature = "signature", "Signature", Str;
    Publisher = "publisher", "Publisher", Str;
}

impl RdpKey {
    /// 由文件里的键名查找；大小写不敏感，会折叠连续空白。
    ///
    /// 归一化后仍匹配不到时退回纯小写比较，覆盖 `camerastoredirect` 这类无空格键。
    pub fn from_name(name: &str) -> Option<Self> {
        let norm = normalize_key(name);
        RdpKey::ALL
            .iter()
            .copied()
            .find(|k| normalize_key(k.desc().key) == norm)
            .or_else(|| {
                let lower = name.trim().to_ascii_lowercase();
                RdpKey::ALL
                    .iter()
                    .copied()
                    .find(|k| k.desc().display.to_ascii_lowercase() == lower)
            })
    }

    /// 文件里的键名。
    pub fn name(self) -> &'static str {
        self.desc().key
    }

    /// 签名 signscope 用的显示名。
    pub fn display_name(self) -> &'static str {
        self.desc().display
    }

    /// 序列化时使用的类型标记。
    pub fn ty(self) -> RdpType {
        self.desc().ty
    }

    /// 是否属于签名保护设置。
    pub fn is_protected(self) -> bool {
        self.desc().protected
    }
}

/// 键名归一化：小写、空白折叠为单空格、去首尾。
pub fn normalize_key(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// 解析出来的一行。
#[derive(Debug, Clone, PartialEq)]
pub struct RdpLine {
    /// 原始键名（保留原大小写）
    pub raw_key: String,
    /// 识别到的键；未识别为 None
    pub key: Option<RdpKey>,
    /// 类型标记字符
    pub type_char: char,
    /// 原始值文本
    pub raw_value: String,
    /// 解析后的值
    pub value: RdpValue,
}

/// 解析后的 .rdp 文件。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RdpFile {
    /// 按文件顺序保存的行
    pub lines: Vec<RdpLine>,
}

impl RdpFile {
    /// 空文件。
    pub fn new() -> Self {
        RdpFile::default()
    }

    /// 解析字节。容忍 BOM 与两种行分隔。
    pub fn parse(bytes: &[u8]) -> CfgResult<Self> {
        let text = decode(bytes)?;
        RdpFile::parse_str(&text)
    }

    /// 解析文本。
    pub fn parse_str(text: &str) -> CfgResult<Self> {
        let mut lines = Vec::new();
        for (i, raw) in text.lines().enumerate() {
            let line = raw.trim_end_matches(['\r', '\n']);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parsed = parse_line(trimmed, i + 1)?;
            lines.push(parsed);
        }
        Ok(RdpFile { lines })
    }

    /// 按键取值；同名键取第一条。
    pub fn get(&self, key: RdpKey) -> Option<&RdpValue> {
        self.lines
            .iter()
            .find(|l| l.key == Some(key))
            .map(|l| &l.value)
    }

    /// 按键取字符串值。
    pub fn get_str(&self, key: RdpKey) -> Option<String> {
        self.get(key).map(RdpValue::as_str)
    }

    /// 按键取整数值。
    pub fn get_int(&self, key: RdpKey) -> Option<i32> {
        self.get(key).and_then(RdpValue::as_int)
    }

    /// 按键取布尔值。
    pub fn get_bool(&self, key: RdpKey) -> Option<bool> {
        self.get(key).and_then(RdpValue::as_bool)
    }

    /// 设置一个键；已存在则替换该行的值，否则追加到末尾。
    pub fn set(&mut self, key: RdpKey, value: RdpValue) {
        if let Some(line) = self.lines.iter_mut().find(|l| l.key == Some(key)) {
            line.raw_value = value.as_str();
            line.value = value;
            line.type_char = key.ty().as_char();
            return;
        }
        let value_clone = value.clone();
        self.lines.push(RdpLine {
            raw_key: key.name().to_string(),
            key: Some(key),
            type_char: key.ty().as_char(),
            raw_value: value.as_str(),
            value: value_clone,
        });
    }

    /// 删除一个键的所有行。
    pub fn remove(&mut self, key: RdpKey) {
        self.lines.retain(|l| l.key != Some(key));
    }

    /// 是否含有某键。
    pub fn contains(&self, key: RdpKey) -> bool {
        self.lines.iter().any(|l| l.key == Some(key))
    }

    /// 未识别的键。
    pub fn extras(&self) -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        for l in &self.lines {
            if l.key.is_none() {
                m.insert(l.raw_key.clone(), l.raw_value.clone());
            }
        }
        m
    }

    /// 生成文件文本。按 [`RdpKey::ALL`] 顺序输出已知键，末尾跟未识别键，行分隔 CRLF。
    ///
    /// 与 `Display` 同源；需要显式取文本时用这个，避免与 `ToString` 抢名字。
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        // 已知键按固定键序输出，与 mstsc 保存的文件一致
        for key in RdpKey::ALL {
            for line in self.lines.iter().filter(|l| l.key == Some(*key)) {
                out.push_str(&format!(
                    "{}:{}:{}\r\n",
                    line.raw_key, line.type_char, line.raw_value
                ));
            }
        }
        for line in self.lines.iter().filter(|l| l.key.is_none()) {
            out.push_str(&format!(
                "{}:{}:{}\r\n",
                line.raw_key, line.type_char, line.raw_value
            ));
        }
        out
    }
}

impl std::fmt::Display for RdpFile {
    /// 输出 `.rdp` 文件正文，见 [`RdpFile::to_text`]。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_text())
    }
}

/// 解码字节为文本：识别 UTF-8 BOM、UTF-16LE BOM，无 BOM 按 UTF-8。
fn decode(bytes: &[u8]) -> CfgResult<String> {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        // UTF-16LE
        let body = &bytes[2..];
        let mut u16s = Vec::with_capacity(body.len() / 2);
        for chunk in body.chunks_exact(2) {
            u16s.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        return String::from_utf16(&u16s).map_err(|_| CfgError::BadEncoding);
    }
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8(body.to_vec()).map_err(|_| CfgError::BadEncoding)
}

/// 解析单行 `键:类型:值`。
fn parse_line(line: &str, lineno: usize) -> CfgResult<RdpLine> {
    let (key_part, rest) = line.split_once(':').ok_or_else(|| CfgError::BadLine {
        line: lineno,
        msg: "missing ':' separator".to_string(),
    })?;

    // 值里允许出现 ':'，所以第二个分隔符之后全部是值
    let (type_part, value_part) = match rest.split_once(':') {
        Some((t, v)) => (t, v),
        None => {
            return Err(CfgError::BadLine {
                line: lineno,
                msg: "missing ':<type>:' separator".to_string(),
            })
        }
    };

    let type_char = type_part
        .chars()
        .next()
        .filter(|_| type_part.trim().len() == 1)
        .ok_or_else(|| CfgError::BadLine {
            line: lineno,
            msg: format!("bad type marker '{type_part}'"),
        })?;
    let ty = RdpType::from_char(type_char).ok_or_else(|| CfgError::BadLine {
        line: lineno,
        msg: format!("unknown type '{type_char}'"),
    })?;

    let raw_key = key_part.trim().to_string();
    let key = RdpKey::from_name(&raw_key);
    let raw_value = value_part.to_string();

    // 类型标记只当提示；实际按内容解析，因为 rdpsign 实现的保护表把部分键标成相反类型
    let value = match ty {
        RdpType::Str => RdpValue::Str(raw_value.clone()),
        RdpType::Int => match raw_value.trim().parse::<i32>() {
            Ok(i) => RdpValue::Int(i),
            // 容忍：整型位置放了非数字，降级为字符串而不是报错
            Err(_) => RdpValue::Str(raw_value.clone()),
        },
        RdpType::Bool => match raw_value.trim() {
            "1" | "true" | "True" => RdpValue::Bool(true),
            "0" | "false" | "False" => RdpValue::Bool(false),
            other => match other.parse::<i32>() {
                Ok(i) => RdpValue::Int(i),
                Err(_) => RdpValue::Str(raw_value.clone()),
            },
        },
    };

    Ok(RdpLine {
        raw_key,
        key,
        type_char,
        raw_value,
        value,
    })
}

/// 从 `.rdp` 文件生成会话配置。
pub fn to_settings(file: &RdpFile) -> SessionSettings {
    let mut s = SessionSettings::new("");
    let default = SessionSettings::default();

    // ---- 连接 ----
    if let Some(v) = file.get_str(RdpKey::FullAddress) {
        let (h, p) = split_host_port(&v);
        s.connect.host = h;
        if let Some(p) = p {
            s.connect.port = p;
        }
    }
    if let Some(p) = file.get_int(RdpKey::ServerPort) {
        if let Ok(p) = u16::try_from(p) {
            s.connect.port = p;
        }
    }
    s.connect.username = file.get_str(RdpKey::Username);
    s.connect.domain = file.get_str(RdpKey::Domain);
    s.connect.alternate_full_address = file.get_str(RdpKey::AlternateFullAddress);
    s.connect.load_balance_info = file.get_str(RdpKey::LoadBalanceInfo);
    s.connect.pcb = file.get_str(RdpKey::Pcb);
    s.connect.administrative_session = file
        .get_bool(RdpKey::AdministrativeSession)
        .unwrap_or(false);
    if let Some(v) = file.get_int(RdpKey::GatewayUsageMethod) {
        s.connect.gateway_usage_method = v;
    }
    if let Some(v) = file.get_int(RdpKey::GatewayCredentialsSource) {
        s.connect.gateway_credentials_source = v;
    }
    s.connect.gateway_require_pre_auth = file
        .get_bool(RdpKey::RequirePreAuthentication)
        .unwrap_or(false);

    // Gateway 地址：`gatewayhostname` → connect；`pre-authentication server address` 单独放
    s.connect.gateway_pre_auth_server = file.get_str(RdpKey::PreAuthenticationServerAddress);

    // ---- 显示 ----
    if let Some(v) = file.get_int(RdpKey::DesktopWidth) {
        if let Ok(v) = u32::try_from(v) {
            s.display.width = v;
        }
    }
    if let Some(v) = file.get_int(RdpKey::DesktopHeight) {
        if let Ok(v) = u32::try_from(v) {
            s.display.height = v;
        }
    }
    if let Some(v) = file.get_int(RdpKey::SessionBpp) {
        if let Ok(v) = u32::try_from(v) {
            s.display.bpp = v;
        }
    }
    if let Some(v) = file.get_int(RdpKey::ScreenModeId) {
        s.display.fullscreen = v == 2;
    }
    if let Some(v) = file.get_bool(RdpKey::UseMultimon) {
        s.display.use_multimon = v;
    }
    if let Some(v) = file.get_str(RdpKey::SelectedMonitors) {
        s.display.monitors = v
            .split(',')
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect();
    }
    if let Some(v) = file.get_bool(RdpKey::DynamicResolution) {
        s.display.dynamic_resolution = v;
    }
    if let Some(v) = file.get_int(RdpKey::DesktopScaleFactor) {
        if let Ok(v) = u32::try_from(v) {
            s.display.dpi_scale = v;
        }
    }

    // ---- 体验与带宽 ----
    if let Some(v) = file.get_int(RdpKey::ConnectionType) {
        if let Some(t) = ConnectionType::from_i32(v) {
            s.connection_type = t;
        }
    }
    if let Some(v) = file.get_bool(RdpKey::NetworkAutodetect) {
        s.network_autodetect = v;
    }
    if let Some(v) = file.get_bool(RdpKey::BandwidthAutodetect) {
        s.bandwidth_autodetect = v;
    }
    if let Some(v) = file.get_bool(RdpKey::Compression) {
        s.graphics.compression = v;
    }
    if let Some(v) = file.get_bool(RdpKey::BitmapCachePersistEnable) {
        s.graphics.bitmap_cache_persist = v;
    }
    s.experience = crate::experience::profile_for(s.connection_type);
    // 文件里显式给出的开关覆盖档位派生值
    if let Some(v) = file.get_bool(RdpKey::DisableWallpaper) {
        s.experience.wallpaper = !v;
    }
    if let Some(v) = file.get_bool(RdpKey::AllowFontSmoothing) {
        s.experience.font_smoothing = v;
    }
    if let Some(v) = file.get_bool(RdpKey::AllowDesktopComposition) {
        s.experience.desktop_composition = v;
    }
    if let Some(v) = file.get_bool(RdpKey::DisableFullWindowDrag) {
        s.experience.full_window_drag = !v;
    }
    if let Some(v) = file.get_bool(RdpKey::DisableMenuAnims) {
        s.experience.menu_anims = !v;
    }
    if let Some(v) = file.get_bool(RdpKey::DisableThemes) {
        s.experience.themes = !v;
    }
    if let Some(v) = file.get_bool(RdpKey::DisableCursorSetting) {
        s.experience.cursor_settings = !v;
    }
    s.experience.bpp = s.display.bpp;

    // ---- 重定向 ----
    s.redirection.clipboard.enabled = file
        .get_bool(RdpKey::RedirectClipboard)
        .unwrap_or(default.redirection.clipboard.enabled);
    s.redirection.printer.enabled = file
        .get_bool(RdpKey::RedirectPrinters)
        .unwrap_or(default.redirection.printer.enabled);
    s.redirection.smartcard.enabled = file
        .get_bool(RdpKey::RedirectSmartCards)
        .unwrap_or(default.redirection.smartcard.enabled);
    s.redirection.com.enabled = file
        .get_bool(RdpKey::RedirectComPorts)
        .unwrap_or(default.redirection.com.enabled);
    s.redirection.pos.enabled = file
        .get_bool(RdpKey::RedirectPosDevices)
        .unwrap_or(default.redirection.pos.enabled);
    s.redirection.directx.enabled = file
        .get_bool(RdpKey::RedirectDirectX)
        .unwrap_or(default.redirection.directx.enabled);
    s.redirection.audio_capture.enabled = file.get_bool(RdpKey::AudioCaptureMode).unwrap_or(false);
    s.redirection.location.enabled = file.get_bool(RdpKey::RedirectLocation).unwrap_or(false);
    s.redirection.webauthn.enabled = file.get_bool(RdpKey::RedirectWebAuthn).unwrap_or(false);

    if let Some(v) = file.get_int(RdpKey::AudioMode) {
        // audiomode 0=本地播 → 重定向进会话；1=远端播 → 不重定向；2=不播
        s.redirection.audio.enabled = v == 0;
        s.redirection.audio.spec = Some(v.to_string());
    }

    // 驱动与设备重定向：配置串语义
    if let Some(v) = file.get_str(RdpKey::DriveStoreRedirect) {
        s.redirection.drive.enabled = !v.is_empty();
        s.redirection.drive.spec = Some(v);
    } else if let Some(v) = file.get_bool(RdpKey::RedirectDrives) {
        s.redirection.drive.enabled = v;
    }
    if let Some(v) = file.get_str(RdpKey::DeviceStoreRedirect) {
        s.redirection.pnp.enabled = !v.is_empty();
        s.redirection.pnp.spec = Some(v);
    }
    if let Some(v) = file.get_str(RdpKey::UsbDeviceStoreRedirect) {
        s.redirection.usb.enabled = !v.is_empty();
        s.redirection.usb.spec = Some(v);
    }
    if let Some(v) = file.get_str(RdpKey::CameraStoreRedirect) {
        s.redirection.camera.enabled = !v.is_empty();
        s.redirection.camera.spec = Some(v);
    }

    // ---- 安全 ----
    if let Some(v) = file.get_int(RdpKey::AuthenticationLevel) {
        s.security.authentication_level = v;
    }
    if let Some(v) = file.get_bool(RdpKey::PromptForCredentials) {
        s.security.prompt_for_credentials = v;
    }
    if let Some(v) = file.get_bool(RdpKey::NegotiateSecurityLayer) {
        s.security.negotiate_security_layer = v;
    }
    if let Some(v) = file.get_bool(RdpKey::EnableCredSspSupport) {
        s.security.enable_credssp_support = v;
    }
    // authentication level 1 = 认证失败即拒 → 等价严格
    if let Some(0) = file.get_int(RdpKey::AuthenticationLevel) {
        s.security.allow_self_signed = true;
        s.security.cert_policy = CertPolicy::Relaxed;
    }

    // ---- 重连 ----
    if let Some(v) = file.get_bool(RdpKey::AutoReconnectionEnabled) {
        s.reconnect.enabled = v;
    }
    if let Some(v) = file.get_int(RdpKey::AutoReconnectMaxRetries) {
        if let Ok(v) = u32::try_from(v) {
            s.reconnect.max_retries = v;
        }
    }

    // ---- RemoteApp ----
    s.remote_app.enabled = file
        .get_bool(RdpKey::RemoteApplicationMode)
        .unwrap_or(false);
    s.remote_app.program = file.get_str(RdpKey::RemoteApplicationProgram);
    s.remote_app.name = file.get_str(RdpKey::RemoteApplicationName);
    s.remote_app.cmdline = file.get_str(RdpKey::RemoteApplicationCmdLine);
    s.remote_app.file = file.get_str(RdpKey::RemoteApplicationFile);
    s.remote_app.file_extensions = file.get_str(RdpKey::RemoteApplicationFileExtensions);
    s.remote_app.icon = file.get_str(RdpKey::RemoteApplicationIcon);
    s.remote_app.guid = file.get_str(RdpKey::RemoteApplicationGuid);
    s.remote_app.alternate_shell = file.get_str(RdpKey::AlternateShell);
    s.remote_app.shell_working_dir = file.get_str(RdpKey::ShellWorkingDirectory);
    s.remote_app.disable_caps_check = file
        .get_bool(RdpKey::DisableRemoteAppCapsCheck)
        .unwrap_or(false);
    // 这两个键在不同实现里类型不一致：文档写 i，实测参考实现写 s，统一按内容解析
    s.remote_app.expand_cmdline_remote = file
        .get(RdpKey::RemoteApplicationExpandCmdLine)
        .and_then(RdpValue::as_bool)
        .unwrap_or(true);
    s.remote_app.expand_workingdir_remote = file
        .get(RdpKey::RemoteApplicationExpandWorkingDir)
        .and_then(RdpValue::as_bool)
        .unwrap_or(true);

    s.unknown = file.extras();
    s
}

/// 把主机串拆成 host 与可选端口。
pub fn split_host_port(s: &str) -> (String, Option<u16>) {
    // IPv6 字面量形式 [::1]:3389
    if let Some(rest) = s.strip_prefix('[') {
        if let Some((h, tail)) = rest.split_once(']') {
            let port = tail
                .strip_prefix(':')
                .and_then(|p| p.trim().parse::<u16>().ok());
            return (h.to_string(), port);
        }
    }
    match s.rsplit_once(':') {
        Some((h, p)) => match p.trim().parse::<u16>() {
            Ok(port) => (h.to_string(), Some(port)),
            Err(_) => (s.to_string(), None),
        },
        None => (s.to_string(), None),
    }
}

/// 由会话配置生成 `.rdp` 文件。
pub fn from_settings(s: &SessionSettings) -> RdpFile {
    let mut f = RdpFile::new();
    let c = &s.connect;
    let d = &s.display;
    let sec = &s.security;
    let g = &s.graphics;
    let e = &s.experience;

    // 目标地址：默认不带端口，非 3389 时带上
    let addr = if c.port == 3389 {
        c.host.clone()
    } else {
        format!("{}:{}", c.host, c.port)
    };
    f.set(RdpKey::FullAddress, RdpValue::Str(addr.clone()));
    f.set(
        RdpKey::AlternateFullAddress,
        RdpValue::Str(c.alternate_full_address.clone().unwrap_or(addr)),
    );
    if let Some(v) = &c.username {
        f.set(RdpKey::Username, RdpValue::Str(v.clone()));
    }
    if let Some(v) = &c.domain {
        f.set(RdpKey::Domain, RdpValue::Str(v.clone()));
    }
    if c.administrative_session {
        f.set(RdpKey::AdministrativeSession, RdpValue::Int(1));
    }
    if let Some(v) = &c.load_balance_info {
        f.set(RdpKey::LoadBalanceInfo, RdpValue::Str(v.clone()));
    }
    if let Some(v) = &c.pcb {
        f.set(RdpKey::Pcb, RdpValue::Str(v.clone()));
    }

    f.set(
        RdpKey::ScreenModeId,
        RdpValue::Int(if d.fullscreen { 2 } else { 1 }),
    );
    f.set(RdpKey::DesktopWidth, RdpValue::Int(d.width as i32));
    f.set(RdpKey::DesktopHeight, RdpValue::Int(d.height as i32));
    f.set(RdpKey::SessionBpp, RdpValue::Int(d.bpp as i32));
    f.set(RdpKey::UseMultimon, RdpValue::Int(d.use_multimon as i32));
    if !d.monitors.is_empty() {
        f.set(
            RdpKey::SelectedMonitors,
            RdpValue::Str(d.monitors.join(",")),
        );
    }
    f.set(
        RdpKey::DynamicResolution,
        RdpValue::Int(d.dynamic_resolution as i32),
    );
    f.set(
        RdpKey::DesktopScaleFactor,
        RdpValue::Int(d.dpi_scale as i32),
    );

    f.set(
        RdpKey::ConnectionType,
        RdpValue::Int(s.connection_type.as_i32()),
    );
    f.set(
        RdpKey::NetworkAutodetect,
        RdpValue::Int(s.network_autodetect as i32),
    );
    f.set(
        RdpKey::BandwidthAutodetect,
        RdpValue::Int(s.bandwidth_autodetect as i32),
    );
    f.set(RdpKey::Compression, RdpValue::Int(g.compression as i32));
    f.set(
        RdpKey::BitmapCachePersistEnable,
        RdpValue::Int(g.bitmap_cache_persist as i32),
    );
    f.set(RdpKey::DisableWallpaper, RdpValue::Int(!e.wallpaper as i32));
    f.set(
        RdpKey::AllowFontSmoothing,
        RdpValue::Int(e.font_smoothing as i32),
    );
    f.set(
        RdpKey::AllowDesktopComposition,
        RdpValue::Int(e.desktop_composition as i32),
    );
    f.set(
        RdpKey::DisableFullWindowDrag,
        RdpValue::Int(!e.full_window_drag as i32),
    );
    f.set(
        RdpKey::DisableMenuAnims,
        RdpValue::Int(!e.menu_anims as i32),
    );
    f.set(RdpKey::DisableThemes, RdpValue::Int(!e.themes as i32));
    f.set(
        RdpKey::DisableCursorSetting,
        RdpValue::Int(!e.cursor_settings as i32),
    );

    let r = &s.redirection;
    f.set(
        RdpKey::RedirectClipboard,
        RdpValue::Int(r.clipboard.enabled as i32),
    );
    f.set(
        RdpKey::RedirectPrinters,
        RdpValue::Int(r.printer.enabled as i32),
    );
    f.set(
        RdpKey::RedirectSmartCards,
        RdpValue::Int(r.smartcard.enabled as i32),
    );
    f.set(
        RdpKey::RedirectComPorts,
        RdpValue::Int(r.com.enabled as i32),
    );
    f.set(
        RdpKey::RedirectPosDevices,
        RdpValue::Int(r.pos.enabled as i32),
    );
    f.set(
        RdpKey::RedirectDirectX,
        RdpValue::Int(r.directx.enabled as i32),
    );
    f.set(
        RdpKey::AudioCaptureMode,
        RdpValue::Int(r.audio_capture.enabled as i32),
    );
    f.set(
        RdpKey::RedirectLocation,
        RdpValue::Int(r.location.enabled as i32),
    );
    f.set(
        RdpKey::RedirectWebAuthn,
        RdpValue::Int(r.webauthn.enabled as i32),
    );
    f.set(
        RdpKey::AudioMode,
        RdpValue::Int(
            r.audio
                .spec
                .as_deref()
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(if r.audio.enabled { 0 } else { 1 }),
        ),
    );
    if let Some(v) = &r.drive.spec {
        f.set(RdpKey::DriveStoreRedirect, RdpValue::Str(v.clone()));
    } else {
        f.set(
            RdpKey::RedirectDrives,
            RdpValue::Int(r.drive.enabled as i32),
        );
    }
    if let Some(v) = &r.pnp.spec {
        f.set(RdpKey::DeviceStoreRedirect, RdpValue::Str(v.clone()));
    }
    if let Some(v) = &r.usb.spec {
        f.set(RdpKey::UsbDeviceStoreRedirect, RdpValue::Str(v.clone()));
    }
    if let Some(v) = &r.camera.spec {
        f.set(RdpKey::CameraStoreRedirect, RdpValue::Str(v.clone()));
    }

    f.set(
        RdpKey::AuthenticationLevel,
        RdpValue::Int(sec.authentication_level),
    );
    f.set(
        RdpKey::PromptForCredentials,
        RdpValue::Int(sec.prompt_for_credentials as i32),
    );
    f.set(
        RdpKey::NegotiateSecurityLayer,
        RdpValue::Int(sec.negotiate_security_layer as i32),
    );
    f.set(
        RdpKey::EnableCredSspSupport,
        RdpValue::Int(sec.enable_credssp_support as i32),
    );

    if let Some(v) = &c.gateway_hostname {
        f.set(RdpKey::GatewayHostname, RdpValue::Str(v.clone()));
    }
    f.set(
        RdpKey::GatewayUsageMethod,
        RdpValue::Int(c.gateway_usage_method),
    );
    f.set(
        RdpKey::GatewayCredentialsSource,
        RdpValue::Int(c.gateway_credentials_source),
    );
    if c.gateway_require_pre_auth {
        f.set(RdpKey::RequirePreAuthentication, RdpValue::Int(1));
    }
    if let Some(v) = &c.gateway_pre_auth_server {
        f.set(
            RdpKey::PreAuthenticationServerAddress,
            RdpValue::Str(v.clone()),
        );
    }

    f.set(
        RdpKey::AutoReconnectionEnabled,
        RdpValue::Int(s.reconnect.enabled as i32),
    );
    f.set(
        RdpKey::AutoReconnectMaxRetries,
        RdpValue::Int(s.reconnect.max_retries as i32),
    );

    let ra = &s.remote_app;
    if ra.enabled {
        f.set(RdpKey::RemoteApplicationMode, RdpValue::Int(1));
        if let Some(v) = &ra.program {
            f.set(RdpKey::RemoteApplicationProgram, RdpValue::Str(v.clone()));
        }
        if let Some(v) = &ra.name {
            f.set(RdpKey::RemoteApplicationName, RdpValue::Str(v.clone()));
        }
        if let Some(v) = &ra.cmdline {
            f.set(RdpKey::RemoteApplicationCmdLine, RdpValue::Str(v.clone()));
        }
        if let Some(v) = &ra.file {
            f.set(RdpKey::RemoteApplicationFile, RdpValue::Str(v.clone()));
        }
        if let Some(v) = &ra.icon {
            f.set(RdpKey::RemoteApplicationIcon, RdpValue::Str(v.clone()));
        }
        if let Some(v) = &ra.guid {
            f.set(RdpKey::RemoteApplicationGuid, RdpValue::Str(v.clone()));
        }
        if let Some(v) = &ra.file_extensions {
            f.set(
                RdpKey::RemoteApplicationFileExtensions,
                RdpValue::Str(v.clone()),
            );
        }
        f.set(
            RdpKey::RemoteApplicationExpandCmdLine,
            RdpValue::Str(if ra.expand_cmdline_remote { "1" } else { "0" }.to_string()),
        );
        f.set(
            RdpKey::RemoteApplicationExpandWorkingDir,
            RdpValue::Str(
                if ra.expand_workingdir_remote {
                    "1"
                } else {
                    "0"
                }
                .to_string(),
            ),
        );
        if ra.disable_caps_check {
            f.set(RdpKey::DisableRemoteAppCapsCheck, RdpValue::Int(1));
        }
    }
    if let Some(v) = &ra.alternate_shell {
        f.set(RdpKey::AlternateShell, RdpValue::Str(v.clone()));
    }
    if let Some(v) = &ra.shell_working_dir {
        f.set(RdpKey::ShellWorkingDirectory, RdpValue::Str(v.clone()));
    }

    // 未识别键追加在末尾
    for (k, v) in &s.unknown {
        f.lines.push(RdpLine {
            raw_key: k.clone(),
            key: None,
            type_char: 's',
            raw_value: v.clone(),
            value: RdpValue::Str(v.clone()),
        });
    }

    f
}

/// 由 `ConnectionType` 反解 `.rdp` 整数值；供 cli 复用。
pub fn connection_type_to_int(t: ConnectionType) -> i32 {
    t.as_i32()
}

/// 域/用户名/凭据来源的默认值表，供 cli 合并时判断"用户是否显式设置"。
pub fn default_credential_source() -> CredentialSource {
    CredentialSource::default()
}

/// 显示设置的默认值，供 cli 合并时判断"用户是否显式设置"。
pub fn default_display() -> DisplaySettings {
    DisplaySettings::default()
}

/// 连接设置的默认值。
pub fn default_connect() -> ConnectSettings {
    ConnectSettings::default()
}

/// 图形设置的默认值。
pub fn default_graphics() -> GraphicsSettings {
    GraphicsSettings::default()
}

/// 安全设置的默认值。
pub fn default_security() -> SecuritySettings {
    SecuritySettings::default()
}

/// 重定向默认值。
pub fn default_redirection() -> Redirection {
    Redirection::default()
}

/// RemoteApp 默认值。
pub fn default_remote_app() -> RemoteApp {
    RemoteApp::default()
}

/// 编解码偏好默认值。
pub fn default_codec_pref() -> CodecPref {
    CodecPref::default()
}

/// TLS 版本默认值。
pub fn default_tls() -> TlsVersion {
    TlsVersion::default()
}

/// 把一个 `RedirectItem` 写成 .rdp 的值。
pub fn redirect_item_value(item: &RedirectItem) -> RdpValue {
    RdpValue::Int(item.enabled as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> &'static str {
        "screen mode id:i:2\r\n\
         use multimon:i:0\r\n\
         desktopwidth:i:1920\r\n\
         desktopheight:i:1080\r\n\
         session bpp:i:32\r\n\
         full address:s:rds.contoso.com\r\n\
         alternate full address:s:rds.contoso.com\r\n\
         username:s:alice\r\n\
         domain:s:CONTOSO\r\n\
         audiomode:i:0\r\n\
         redirectclipboard:i:1\r\n\
         redirectdrives:i:1\r\n\
         drivestoredirect:s:C:\\;E:\\;\r\n\
         redirectprinters:i:0\r\n\
         redirectcomports:i:1\r\n\
         redirectsmartcards:i:1\r\n\
         authentication level:i:2\r\n\
         enablecredsspsupport:i:1\r\n\
         negotiate security layer:i:1\r\n\
         connection type:i:6\r\n\
         networkautodetect:i:1\r\n\
         bandwidthautodetect:i:1\r\n\
         compression:i:1\r\n\
         bitmapcachepersistenable:i:1\r\n\
         disable wallpaper:i:0\r\n\
         allow font smoothing:i:1\r\n\
         allow desktop composition:i:1\r\n\
         disable full window drag:i:0\r\n\
         disable menu anims:i:0\r\n\
         disable themes:i:0\r\n\
         disable cursor setting:i:0\r\n\
         autoreconnection enabled:i:1\r\n\
         gatewayusagemethod:i:3\r\n\
         gatewaycredentialssource:i:0\r\n"
    }

    #[test]
    fn parse_basic_fields() {
        let f = RdpFile::parse_str(sample()).unwrap();
        assert_eq!(
            f.get_str(RdpKey::FullAddress).as_deref(),
            Some("rds.contoso.com")
        );
        assert_eq!(f.get_int(RdpKey::DesktopWidth), Some(1920));
        assert_eq!(f.get_int(RdpKey::SessionBpp), Some(32));
        assert_eq!(f.get_int(RdpKey::ConnectionType), Some(6));
        assert_eq!(f.get_bool(RdpKey::RedirectClipboard), Some(true));
        assert_eq!(f.get_bool(RdpKey::RedirectPrinters), Some(false));
    }

    #[test]
    fn parse_utf16le_with_bom() {
        let text = "full address:s:host.example\r\n";
        let mut bytes = vec![0xFF, 0xFE];
        for u in text.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let f = RdpFile::parse(&bytes).unwrap();
        assert_eq!(
            f.get_str(RdpKey::FullAddress).as_deref(),
            Some("host.example")
        );
    }

    #[test]
    fn parse_utf8_with_bom() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"full address:s:host.example\r\n");
        let f = RdpFile::parse(&bytes).unwrap();
        assert_eq!(
            f.get_str(RdpKey::FullAddress).as_deref(),
            Some("host.example")
        );
    }

    #[test]
    fn parse_lf_only() {
        let f = RdpFile::parse_str("full address:s:h\nusername:s:u\n").unwrap();
        assert_eq!(f.get_str(RdpKey::Username).as_deref(), Some("u"));
    }

    #[test]
    fn parse_skips_blank_lines() {
        let f = RdpFile::parse_str("\r\n\r\nfull address:s:h\r\n\r\n   \r\n").unwrap();
        assert_eq!(f.lines.len(), 1);
    }

    #[test]
    fn parse_value_containing_colon() {
        let f = RdpFile::parse_str("gatewayhostname:s:gw.example.com:443\r\n").unwrap();
        assert_eq!(
            f.get_str(RdpKey::GatewayHostname).as_deref(),
            Some("gw.example.com:443")
        );
    }

    #[test]
    fn parse_rejects_missing_type_marker() {
        assert!(RdpFile::parse_str("full address:host\r\n").is_err());
    }

    #[test]
    fn parse_rejects_no_separator() {
        assert!(RdpFile::parse_str("garbage line\r\n").is_err());
    }

    #[test]
    fn parse_rejects_unknown_type_char() {
        assert!(RdpFile::parse_str("full address:z:host\r\n").is_err());
    }

    #[test]
    fn parse_unknown_key_is_kept() {
        let f = RdpFile::parse_str("my custom thing:s:abc\r\n").unwrap();
        let x = f.extras();
        assert_eq!(x.get("my custom thing").map(String::as_str), Some("abc"));
    }

    #[test]
    fn key_name_lookup_is_case_insensitive() {
        assert_eq!(RdpKey::from_name("FULL ADDRESS"), Some(RdpKey::FullAddress));
        assert_eq!(
            RdpKey::from_name("Full   Address"),
            Some(RdpKey::FullAddress)
        );
        assert_eq!(RdpKey::from_name("nonexistent key"), None);
    }

    #[test]
    fn normalize_key_folds_whitespace() {
        assert_eq!(normalize_key("  Full   Address  "), "full address");
    }

    #[test]
    fn parse_tolerates_wrong_int_type() {
        // 参考实现把这两个键标成 s，文档写 i；两边都要能解析
        let f = RdpFile::parse_str("remoteapplicationexpandcmdline:s:1\r\n").unwrap();
        assert_eq!(
            f.get(RdpKey::RemoteApplicationExpandCmdLine)
                .and_then(RdpValue::as_bool),
            Some(true)
        );
        let f2 = RdpFile::parse_str("remoteapplicationexpandcmdline:i:0\r\n").unwrap();
        assert_eq!(
            f2.get(RdpKey::RemoteApplicationExpandCmdLine)
                .and_then(RdpValue::as_bool),
            Some(false)
        );
    }

    #[test]
    fn parse_int_position_with_text_degrades_to_str() {
        let f = RdpFile::parse_str("desktopwidth:i:wide\r\n").unwrap();
        assert_eq!(f.get_int(RdpKey::DesktopWidth), None);
        assert_eq!(f.get_str(RdpKey::DesktopWidth).as_deref(), Some("wide"));
    }

    #[test]
    fn roundtrip_preserves_known_values() {
        let f = RdpFile::parse_str(sample()).unwrap();
        let s = f.to_string();
        let g = RdpFile::parse_str(&s).unwrap();
        for key in [
            RdpKey::FullAddress,
            RdpKey::DesktopWidth,
            RdpKey::SessionBpp,
            RdpKey::ConnectionType,
            RdpKey::DriveStoreRedirect,
        ] {
            assert_eq!(f.get(key), g.get(key), "{key:?}");
        }
    }

    #[test]
    fn roundtrip_preserves_unknown_keys() {
        let f =
            RdpFile::parse_str("full address:s:h\r\nweird key:s:value with spaces\r\n").unwrap();
        let g = RdpFile::parse_str(&f.to_string()).unwrap();
        assert_eq!(
            g.extras().get("weird key").map(String::as_str),
            Some("value with spaces")
        );
    }

    #[test]
    fn to_string_emits_crlf_only() {
        let f = RdpFile::parse_str("full address:s:h\nusername:s:u\n").unwrap();
        let out = f.to_string();
        assert!(out.contains("\r\n"));
        assert!(!out.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn to_string_follows_canonical_key_order() {
        let mut f = RdpFile::new();
        f.set(RdpKey::SessionBpp, RdpValue::Int(32));
        f.set(RdpKey::FullAddress, RdpValue::Str("h".into()));
        let out = f.to_string();
        let i_addr = out.find("full address").unwrap();
        let i_bpp = out.find("session bpp").unwrap();
        assert!(i_addr < i_bpp, "full address must precede session bpp");
    }

    #[test]
    fn set_replaces_existing_line() {
        let mut f = RdpFile::parse_str("desktopwidth:i:800\r\n").unwrap();
        f.set(RdpKey::DesktopWidth, RdpValue::Int(1920));
        assert_eq!(f.lines.len(), 1);
        assert_eq!(f.get_int(RdpKey::DesktopWidth), Some(1920));
    }

    #[test]
    fn set_appends_new_line() {
        let mut f = RdpFile::new();
        f.set(RdpKey::FullAddress, RdpValue::Str("h".into()));
        assert_eq!(f.lines.len(), 1);
        assert!(f.contains(RdpKey::FullAddress));
    }

    #[test]
    fn remove_drops_all_occurrences() {
        let mut f = RdpFile::parse_str("username:s:a\r\nusername:s:b\r\n").unwrap();
        assert_eq!(f.lines.len(), 2);
        f.remove(RdpKey::Username);
        assert!(!f.contains(RdpKey::Username));
    }

    #[test]
    fn settings_from_sample_file() {
        let f = RdpFile::parse_str(sample()).unwrap();
        let s = to_settings(&f);
        assert_eq!(s.connect.host, "rds.contoso.com");
        assert_eq!(s.connect.port, 3389);
        assert_eq!(s.connect.username.as_deref(), Some("alice"));
        assert_eq!(s.connect.domain.as_deref(), Some("CONTOSO"));
        assert_eq!(s.display.width, 1920);
        assert_eq!(s.display.height, 1080);
        assert!(s.display.fullscreen);
        assert_eq!(s.connection_type, ConnectionType::Lan);
        assert!(s.redirection.clipboard.enabled);
        assert!(!s.redirection.printer.enabled);
        assert!(s.redirection.com.enabled);
        assert_eq!(s.redirection.drive.spec.as_deref(), Some("C:\\;E:\\;"));
        assert!(s.redirection.drive.enabled);
        assert_eq!(s.security.authentication_level, 2);
        assert!(s.reconnect.enabled);
    }

    #[test]
    fn settings_roundtrip_through_rdp_file() {
        let f = RdpFile::parse_str(sample()).unwrap();
        let s = to_settings(&f);
        let text = from_settings(&s).to_string();
        let s2 = to_settings(&RdpFile::parse_str(&text).unwrap());
        assert_eq!(s.connect.host, s2.connect.host);
        assert_eq!(s.display.width, s2.display.width);
        assert_eq!(s.display.bpp, s2.display.bpp);
        assert_eq!(s.connection_type, s2.connection_type);
        assert_eq!(
            s.redirection.clipboard.enabled,
            s2.redirection.clipboard.enabled
        );
        assert_eq!(s.redirection.drive.spec, s2.redirection.drive.spec);
        assert_eq!(
            s.security.authentication_level,
            s2.security.authentication_level
        );
    }

    #[test]
    fn settings_roundtrip_keeps_experience_flags() {
        let mut f = RdpFile::new();
        f.set(RdpKey::FullAddress, RdpValue::Str("h".into()));
        f.set(RdpKey::ConnectionType, RdpValue::Int(1));
        let s = to_settings(&f);
        assert!(!s.experience.wallpaper);
        let s2 = to_settings(&RdpFile::parse_str(&from_settings(&s).to_string()).unwrap());
        assert_eq!(s.experience, s2.experience);
    }

    #[test]
    fn split_host_port_variants() {
        assert_eq!(split_host_port("h"), ("h".into(), None));
        assert_eq!(split_host_port("h:3389"), ("h".into(), Some(3389)));
        assert_eq!(split_host_port("h:99999"), ("h:99999".into(), None));
        assert_eq!(split_host_port("[::1]:3389"), ("::1".into(), Some(3389)));
        assert_eq!(
            split_host_port("rds.contoso.com"),
            ("rds.contoso.com".into(), None)
        );
    }

    #[test]
    fn from_settings_writes_port_when_non_default() {
        let mut s = SessionSettings::new("h");
        s.connect.port = 13389;
        let f = from_settings(&s);
        assert_eq!(f.get_str(RdpKey::FullAddress).as_deref(), Some("h:13389"));
    }

    #[test]
    fn from_settings_omits_port_when_default() {
        let s = SessionSettings::new("h");
        let f = from_settings(&s);
        assert_eq!(f.get_str(RdpKey::FullAddress).as_deref(), Some("h"));
    }

    #[test]
    fn from_settings_synthesises_alternate_address() {
        let s = SessionSettings::new("h");
        let f = from_settings(&s);
        assert_eq!(
            f.get_str(RdpKey::AlternateFullAddress).as_deref(),
            Some("h")
        );
    }

    #[test]
    fn from_settings_remote_app_block() {
        let mut s = SessionSettings::new("h");
        s.remote_app.enabled = true;
        s.remote_app.program = Some("||notepad".into());
        s.remote_app.name = Some("Notepad".into());
        let f = from_settings(&s);
        assert_eq!(f.get_int(RdpKey::RemoteApplicationMode), Some(1));
        assert_eq!(
            f.get_str(RdpKey::RemoteApplicationProgram).as_deref(),
            Some("||notepad")
        );
        assert_eq!(
            f.get_str(RdpKey::RemoteApplicationName).as_deref(),
            Some("Notepad")
        );
    }

    #[test]
    fn from_settings_omits_remote_app_when_disabled() {
        let s = SessionSettings::new("h");
        let f = from_settings(&s);
        assert!(!f.contains(RdpKey::RemoteApplicationMode));
    }

    #[test]
    fn protected_key_set_matches_documented_list() {
        // 文档里 43 项保护设置，加上后来补的 webAuthn / AAD 两类
        let prot: Vec<_> = RdpKey::ALL.iter().filter(|k| k.is_protected()).collect();
        assert!(prot.len() >= 43, "protected keys = {}", prot.len());
        assert!(RdpKey::FullAddress.is_protected());
        assert!(RdpKey::EnableCredSspSupport.is_protected());
        assert!(!RdpKey::DesktopWidth.is_protected());
        assert!(!RdpKey::Signature.is_protected());
    }

    #[test]
    fn all_keys_have_unique_names() {
        let mut names: Vec<&str> = RdpKey::ALL.iter().map(|k| k.name()).collect();
        let n = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), n, "duplicate key names in RdpKey");
    }

    #[test]
    fn all_keys_have_unique_display_names() {
        let mut d: Vec<&str> = RdpKey::ALL.iter().map(|k| k.display_name()).collect();
        let n = d.len();
        d.sort_unstable();
        d.dedup();
        assert_eq!(d.len(), n, "duplicate display names in RdpKey");
    }

    #[test]
    fn every_key_roundtrips_through_lookup() {
        for k in RdpKey::ALL {
            assert_eq!(RdpKey::from_name(k.name()), Some(*k), "{k:?}");
            assert_eq!(RdpKey::from_name(k.display_name()), Some(*k), "{k:?}");
        }
    }

    #[test]
    fn key_count_is_at_least_documented_scope() {
        assert!(RdpKey::ALL.len() >= 100, "keys = {}", RdpKey::ALL.len());
    }

    #[test]
    fn rdp_value_conversions() {
        assert_eq!(RdpValue::Str("x".into()).as_str(), "x");
        assert_eq!(RdpValue::Int(7).as_str(), "7");
        assert_eq!(RdpValue::Bool(true).as_str(), "1");
        assert_eq!(RdpValue::Str("12".into()).as_int(), Some(12));
        assert_eq!(RdpValue::Bool(false).as_int(), Some(0));
        assert_eq!(RdpValue::Str("yes".into()).as_bool(), Some(true));
        assert_eq!(RdpValue::Str("no".into()).as_bool(), Some(false));
        assert_eq!(RdpValue::Int(2).as_bool(), Some(true));
    }

    #[test]
    fn rdp_type_char_roundtrip() {
        for t in [RdpType::Str, RdpType::Int, RdpType::Bool] {
            assert_eq!(RdpType::from_char(t.as_char()), Some(t));
        }
        assert_eq!(RdpType::from_char('S'), Some(RdpType::Str));
        assert_eq!(RdpType::from_char('z'), None);
    }
}
