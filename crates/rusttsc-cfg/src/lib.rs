//! RustTSC 配置与兼容层：`.rdp` 文件、命令行、注册表策略、体验档位。
//!
//! 只依赖 `rusttsc-common` 与 `rusttsc-security`，不依赖 core/net，避免成环。
//! 本 crate 是所有会话参数的唯一真源，核心类型是 [`SessionSettings`]。

pub mod error;
pub mod experience;
pub mod rdpfile;
pub mod registry;
pub mod settings;

pub use error::{CfgError, CfgResult, SignError, SignStage};
pub use experience::{auto_profile, profile_for, ExperienceProfile};
pub use settings::{
    CertPolicy, CodecPref, ConnectSettings, ConnectionType, CredentialSource, DisplaySettings,
    GraphicsSettings, Logging, Reconnect, RedirectItem, Redirection, RemoteApp, SecuritySettings,
    SessionSettings, SettingSource, TlsVersion,
};
