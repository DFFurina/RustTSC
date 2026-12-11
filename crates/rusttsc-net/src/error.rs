//! 网络层错误分类与超时配置。
//!
//! 上层（cli/gui）只按 [`NetError`] 的变体分流：可重试的走重连，凭据类的弹密码框，
//! 证书类的弹证书确认，其余直接报错。

use core::fmt;
use std::time::Duration;

use ironrdp_connector::{ConnectorError, ConnectorErrorKind};

/// 连接阶段。用于超时定位与错误归因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// DNS 解析。
    Dns,
    /// TCP 建连（含代理/网关的 TCP 段）。
    Tcp,
    /// TLS 握手。
    Tls,
    /// CredSSP/NLA 交换。
    Nla,
    /// RD Gateway 隧道建立。
    Gateway,
    /// SOCKS5 / HTTP CONNECT 代理握手。
    Proxy,
    /// PDU 协商与后续会话数据。
    Post,
}

impl Stage {
    /// 阶段名，日志与错误正文用英文。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dns => "dns",
            Self::Tcp => "tcp",
            Self::Tls => "tls",
            Self::Nla => "nla",
            Self::Gateway => "gateway",
            Self::Proxy => "proxy",
            Self::Post => "post",
        }
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 各阶段的独立超时。全部可按连接档位覆盖。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// DNS 解析超时。
    pub dns: Duration,
    /// TCP 建连超时。
    pub tcp: Duration,
    /// TLS 握手超时。
    pub tls: Duration,
    /// NLA 交换超时。
    pub nla: Duration,
    /// 网关隧道建立超时。
    pub gateway: Duration,
    /// 代理握手超时。
    pub proxy: Duration,
    /// 连接协商（PDU 阶段）超时。
    pub post: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            dns: Duration::from_secs(8),
            tcp: Duration::from_secs(8),
            tls: Duration::from_secs(10),
            nla: Duration::from_secs(20),
            gateway: Duration::from_secs(12),
            proxy: Duration::from_secs(10),
            post: Duration::from_secs(45),
        }
    }
}

impl Timeouts {
    /// 按阶段取超时。
    pub fn of(&self, stage: Stage) -> Duration {
        match stage {
            Stage::Dns => self.dns,
            Stage::Tcp => self.tcp,
            Stage::Tls => self.tls,
            Stage::Nla => self.nla,
            Stage::Gateway => self.gateway,
            Stage::Proxy => self.proxy,
            Stage::Post => self.post,
        }
    }
}

/// 网络层错误。
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    /// DNS 解析失败。
    #[error("dns lookup failed for {host}: {detail}")]
    Dns {
        /// 目标主机名。
        host: String,
        /// 解析器给的文本。
        detail: String,
    },

    /// 阶段超时。
    #[error("{stage} stage timed out after {timeout:?}")]
    ConnectTimeout {
        /// 超时的阶段。
        stage: Stage,
        /// 生效的超时值。
        timeout: Duration,
    },

    /// 证书被拒绝（链、有效期、EKU、主机名、指纹）。
    #[error("tls certificate rejected: {0}")]
    TlsCert(String),

    /// TLS 版本或密码套件不可接受。
    #[error("tls version/cipher unacceptable: {0}")]
    TlsVersion(String),

    /// 凭据被拒（NLA 里服务端拒绝或 NTSTATUS 失败）。
    #[error("nla credential rejected: {0}")]
    NlaCredential(String),

    /// pubKeyAuth 公钥绑定校验失败。
    #[error("nla public key binding failed: {0}")]
    NlaPubKeyBind(String),

    /// 协议数据不合法。
    #[error("protocol error: {0}")]
    Protocol(String),

    /// 对端断开或本地主动断开。
    #[error("disconnected: {0}")]
    Disconnected(String),

    /// 网关认证失败。
    #[error("gateway authentication failed: {0}")]
    GatewayAuth(String),

    /// 代理失败。
    #[error("proxy error: {0}")]
    Proxy(String),

    /// 底层 IO 错误。
    #[error("io error at {stage}: {detail}")]
    Io {
        /// 出错阶段。
        stage: Stage,
        /// 错误正文。
        detail: String,
    },

    /// 被取消令牌中断。
    #[error("cancelled at {stage}")]
    Cancelled {
        /// 取消发生的阶段。
        stage: Stage,
    },

    /// 配置不合法。
    #[error("invalid configuration: {0}")]
    Config(String),
}

impl NetError {
    /// 包一层 IO 错误。
    pub fn io(stage: Stage, e: impl fmt::Display) -> Self {
        Self::Io {
            stage,
            detail: e.to_string(),
        }
    }

    /// 阶段超时。
    pub fn timeout(stage: Stage, timeout: Duration) -> Self {
        Self::ConnectTimeout { stage, timeout }
    }

    /// 出错阶段；`Config` 没有阶段。
    pub fn stage(&self) -> Option<Stage> {
        match self {
            Self::Dns { .. } => Some(Stage::Dns),
            Self::ConnectTimeout { stage, .. }
            | Self::Io { stage, .. }
            | Self::Cancelled { stage } => Some(*stage),
            Self::TlsCert(_) | Self::TlsVersion(_) => Some(Stage::Tls),
            Self::NlaCredential(_) | Self::NlaPubKeyBind(_) => Some(Stage::Nla),
            Self::GatewayAuth(_) => Some(Stage::Gateway),
            Self::Proxy(_) => Some(Stage::Proxy),
            Self::Protocol(_) | Self::Disconnected(_) => Some(Stage::Post),
            Self::Config(_) => None,
        }
    }

    /// 换一条连接就能好转的（重连模块只看这个）。
    pub fn retryable(&self) -> bool {
        match self {
            Self::Dns { .. }
            | Self::ConnectTimeout { .. }
            | Self::Proxy(_)
            | Self::Disconnected(_) => true,
            Self::Io { stage, .. } => !matches!(stage, Stage::Post),
            _ => false,
        }
    }

    /// 安全相关（凭据、证书、绑定）：不自动重试，必须上层确认。
    pub fn is_security(&self) -> bool {
        matches!(
            self,
            Self::TlsCert(_)
                | Self::TlsVersion(_)
                | Self::NlaCredential(_)
                | Self::NlaPubKeyBind(_)
                | Self::GatewayAuth(_)
        )
    }

    /// 凭据类错误（可弹密码框重试）。
    pub fn is_credential(&self) -> bool {
        matches!(self, Self::NlaCredential(_) | Self::GatewayAuth(_))
    }
}

/// 把 IronRDP 连接器的错误映射到本层的分类。
///
/// `Context` 阶段的 `AccessDenied` / CredSSP 失败按凭据错处理，解码/编码失败按协议错处理。
pub fn classify_connector(e: &ConnectorError) -> NetError {
    match e.kind() {
        ConnectorErrorKind::AccessDenied => NetError::NlaCredential("access denied".to_owned()),
        ConnectorErrorKind::Credssp(inner) => NetError::NlaCredential(inner.to_string()),
        ConnectorErrorKind::Negotiation(failure) => NetError::TlsVersion(failure.to_string()),
        ConnectorErrorKind::Encode(_) | ConnectorErrorKind::Decode(_) => {
            NetError::Protocol(e.to_string())
        }
        ConnectorErrorKind::Reason(reason) => NetError::Protocol(reason.clone()),
        ConnectorErrorKind::General | ConnectorErrorKind::Custom => {
            NetError::Protocol(e.to_string())
        }
        _ => NetError::Protocol(e.to_string()),
    }
}

/// 从 IO 错误里认出「对端关闭」。
pub fn is_eof(e: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    matches!(
        e.kind(),
        ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::BrokenPipe
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_connector::ConnectorErrorExt as _;

    #[test]
    fn stage_names_are_english() {
        assert_eq!(Stage::Nla.as_str(), "nla");
        assert_eq!(Stage::Dns.to_string(), "dns");
    }

    #[test]
    fn timeouts_default_is_staged_and_covers_every_stage() {
        let t = Timeouts::default();
        assert!(t.nla > t.dns);
        for stage in [
            Stage::Dns,
            Stage::Tcp,
            Stage::Tls,
            Stage::Nla,
            Stage::Gateway,
            Stage::Proxy,
            Stage::Post,
        ] {
            assert!(
                t.of(stage) >= Duration::from_secs(5),
                "stage {stage} too tight"
            );
        }
    }

    #[test]
    fn retryability_matches_category() {
        assert!(NetError::timeout(Stage::Tcp, Duration::from_secs(8)).retryable());
        assert!(NetError::Proxy("connect failed".into()).retryable());
        assert!(NetError::Disconnected("eof".into()).retryable());
        assert!(!NetError::TlsCert("expired".into()).retryable());
        assert!(!NetError::NlaCredential("wrong password".into()).retryable());
        assert!(!NetError::Protocol("bad pdu".into()).retryable());
    }

    #[test]
    fn security_flag_covers_cert_credential_and_binding() {
        assert!(NetError::TlsCert("x".into()).is_security());
        assert!(NetError::TlsVersion("x".into()).is_security());
        assert!(NetError::NlaCredential("x".into()).is_security());
        assert!(NetError::NlaPubKeyBind("x".into()).is_security());
        assert!(NetError::GatewayAuth("x".into()).is_security());
        assert!(!NetError::Protocol("x".into()).is_security());
        assert!(NetError::NlaCredential("x".into()).is_credential());
        assert!(!NetError::NlaPubKeyBind("x".into()).is_credential());
    }

    #[test]
    fn connector_error_mapping_keeps_credential_signal() {
        let denied = ConnectorError::new("CredSSP", ConnectorErrorKind::AccessDenied);
        assert!(matches!(
            classify_connector(&denied),
            NetError::NlaCredential(_)
        ));

        let decode = ConnectorError::decode(ironrdp_core::DecodeError::new(
            "test",
            ironrdp_core::DecodeErrorKind::InvalidField {
                field: "length",
                reason: "zero",
            },
        ));
        assert!(matches!(classify_connector(&decode), NetError::Protocol(_)));

        let reason = ConnectorError::reason("CredSSP", "logon denied");
        match classify_connector(&reason) {
            NetError::Protocol(text) => assert_eq!(text, "logon denied"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn eof_detection() {
        assert!(is_eof(&std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "eof"
        )));
        assert!(!is_eof(&std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied"
        )));
    }
}
