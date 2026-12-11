//! 服务端错误类型与统一 `Result`。

use std::net::IpAddr;

/// 服务端错误。
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    /// 底层 IO 失败。
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// 配置解析或取值非法。
    #[error("config error: {0}")]
    Config(String),
    /// 公共类型（帧、几何）返回的错误。
    #[error("common error: {0}")]
    Common(#[from] rusttsc_common::CommonError),
    /// TLS 身份或握手失败。
    #[error("tls error: {0}")]
    Tls(String),
    /// 证书生成/读取失败。
    #[error("certificate error: {0}")]
    Cert(String),
    /// 采屏失败。
    #[error("capture error: {0}")]
    Capture(String),
    /// 输入注入失败。
    #[error("input error: {0}")]
    Input(String),
    /// 会话管理失败。
    #[error("session error: {0}")]
    Session(String),
    /// 服务控制失败。
    #[error("service error: {0}")]
    Service(String),
    /// 协议层失败。
    #[error("protocol error: {0}")]
    Proto(String),
    /// 音频重定向失败。
    #[error("audio error: {0}")]
    Audio(String),
    /// 剪贴板重定向失败。
    #[error("clipboard error: {0}")]
    Clip(String),
    /// 会话数超过上限。
    #[error("session limit reached: limit {limit}")]
    TooManySessions {
        /// 配置的上限。
        limit: usize,
    },
    /// 来源地址不在白名单内。
    #[error("client address rejected: {0}")]
    AddrRejected(IpAddr),
    /// 认证失败。
    #[error("authentication failed: user {user}")]
    AuthFailed {
        /// 尝试登录的用户名。
        user: String,
    },
    /// 登录失败次数过多，临时锁定。
    #[error("login locked: retry after {secs}s")]
    LoginLocked {
        /// 剩余锁定秒数。
        secs: u64,
    },
    /// 当前平台或当前环境不支持该能力。
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// JSON 配置读写失败。
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

/// 服务端统一返回类型。
pub type Result<T> = core::result::Result<T, ServerError>;

impl ServerError {
    /// 构造配置错误。
    pub fn cfg(msg: impl Into<String>) -> Self {
        Self::Config(msg.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_is_english() {
        let e = ServerError::TooManySessions { limit: 3 };
        assert_eq!(e.to_string(), "session limit reached: limit 3");
        let e = ServerError::AddrRejected("10.0.0.1".parse().expect("ip"));
        assert_eq!(e.to_string(), "client address rejected: 10.0.0.1");
    }
}
