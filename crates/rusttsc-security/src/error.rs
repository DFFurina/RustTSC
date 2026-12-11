//! 错误类型。
//!
//! 所有错误信息禁止携带明文凭据；需要携带上下文时只带长度、字段名与阶段。

use thiserror::Error;

/// 本 crate 的统一结果类型。
pub type SecResult<T> = Result<T, SecError>;

/// 安全加固层错误。
#[derive(Debug, Error)]
pub enum SecError {
    /// 主密钥/口令长度不合法。
    #[error("invalid key material length: got {got}, want {want}")]
    KeyLength {
        /// 实际长度
        got: usize,
        /// 期望长度
        want: usize,
    },

    /// 口令为空。
    #[error("passphrase must not be empty")]
    EmptyPassphrase,

    /// 加密算法初始化失败。
    #[error("cipher init failed: {0}")]
    CipherInit(String),

    /// 加解密失败（含认证标签校验失败）。
    #[error("cipher operation failed")]
    CipherFailed,

    /// 落盘/读盘的 IO 失败。
    #[error("io failed: {0}")]
    Io(String),

    /// 容器头不合法：魔数、版本号或 KDF 参数。
    #[error("bad container header: {0}")]
    BadHeader(String),

    /// 容器版本不受支持。
    #[error("unsupported container version: {0}")]
    UnsupportedVersion(u16),

    /// KDF 参数超出允许范围。
    #[error("kdf params out of range: {0}")]
    KdfParams(String),

    /// 凭据不存在。
    #[error("credential not found: {0}")]
    NotFound(String),

    /// 凭据目标名不合法。
    #[error("invalid credential target: {0}")]
    BadTarget(String),

    /// 平台凭据库不可用（桩实现或后端缺失）。
    #[error("platform credential store unavailable: {0}")]
    PlatformUnavailable(String),

    /// 平台凭据库返回错误码。
    #[error("platform credential store error: {0}")]
    Platform(String),

    /// 策略校验失败：一个或多个字段不合规。
    #[error("policy rejected: {} ({})", .reasons.join("; "), .field)]
    Policy {
        /// 拒绝原因列表
        reasons: Vec<String>,
        /// 首个不合规字段名
        field: String,
    },

    /// 审计日志字段不合法。
    #[error("audit field rejected: {0}")]
    AuditField(String),

    /// 内存锁参数不合法（长度为 0 等）。
    #[error("invalid lock request: {0}")]
    BadLock(String),

    /// 特性在当前目标平台未实现。
    #[error("not supported on this target: {0}")]
    Unsupported(&'static str),
}

impl SecError {
    /// 策略错误的便捷构造。
    pub fn policy(field: impl Into<String>, reasons: Vec<String>) -> Self {
        SecError::Policy {
            reasons,
            field: field.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_error_keeps_reasons() {
        let e = SecError::policy("tls", vec!["below floor".into(), "legacy cipher".into()]);
        let s = e.to_string();
        assert!(s.contains("below floor"), "got {s}");
        assert!(s.contains("legacy cipher"), "got {s}");
        assert!(s.contains("tls"), "got {s}");
    }

    #[test]
    fn key_length_error_reports_numbers_only() {
        let e = SecError::KeyLength { got: 9, want: 32 };
        assert_eq!(e.to_string(), "invalid key material length: got 9, want 32");
    }

    #[test]
    fn cipher_failed_has_no_payload() {
        // 认证失败时不泄漏长度、密钥或明文片段。
        assert_eq!(
            SecError::CipherFailed.to_string(),
            "cipher operation failed"
        );
    }
}
