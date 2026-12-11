//! 密码学错误类型。

use core::fmt;

/// RDP 安全层的统一错误。
#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    /// 缓冲区长度不足。
    #[error("truncated {what}: need {need} bytes, have {have}")]
    Truncated {
        what: &'static str,
        need: usize,
        have: usize,
    },

    /// 字段取值非法。
    #[error("invalid {field}: {value} (allowed {allowed})")]
    InvalidField {
        field: &'static str,
        value: i64,
        allowed: &'static str,
    },

    /// 长度不是算法块大小的整数倍。
    #[error("{what} length {len} is not a multiple of {block}")]
    NotBlockAligned {
        what: &'static str,
        len: usize,
        block: usize,
    },

    /// 密钥长度非法。
    #[error("invalid key length {len} for {what}")]
    KeyLength { what: &'static str, len: usize },

    /// 数据没有通过补齐校验。
    #[error("invalid padding: padlen {padlen} for ciphertext length {len}")]
    BadPadding { padlen: u8, len: usize },

    /// MAC 不匹配。
    #[error("MAC mismatch on {what}")]
    MacMismatch { what: &'static str },

    /// 密钥流已经到达需要更新的包数上限。
    #[error("RC4 key stream for {what} exhausted after {packets} packets")]
    KeyStreamExhausted {
        what: &'static str,
        packets: u32,
    },

    /// DER 编解码失败。
    #[error("DER {what} failed: {detail}")]
    Der {
        what: &'static str,
        detail: &'static str,
    },

    /// 证书校验失败。
    #[error("certificate rejected: {0}")]
    Cert(#[from] CertError),

    /// 证书指纹存储读写失败。
    #[error("fingerprint store {op} failed: {detail}")]
    FingerprintStore {
        op: &'static str,
        detail: String,
    },

    /// 凭据或安全协议层错误。
    #[error("{what} error: {detail}")]
    Protocol {
        what: &'static str,
        detail: String,
    },

    /// 对端发来的协商结果不受支持。
    #[error("unsupported negotiation result: {detail}")]
    Unsupported { detail: String },
}

/// 证书校验失败的具体原因。
///
/// 调用方需要把「为什么被拒」直接呈现给用户，因此这里是枚举而不是字符串。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CertError {
    /// 证书链为空。
    #[error("empty certificate chain")]
    EmptyChain,

    /// DER 解析失败。
    #[error("malformed certificate: {0}")]
    Malformed(String),

    /// 证书已过期。
    #[error("certificate expired at {not_after}")]
    Expired { not_after: String },

    /// 证书尚未生效。
    #[error("certificate not valid before {not_before}")]
    NotYetValid { not_before: String },

    /// 缺少 Server Authentication EKU。
    #[error("missing extended key usage serverAuth (1.3.6.1.5.5.7.3.1)")]
    MissingServerAuthEku,

    /// EKU 扩展存在但明确排除了 serverAuth。
    #[error("extended key usage forbids serverAuth")]
    EkuForbidsServerAuth,

    /// 证书链无法接到任何信任锚。
    #[error("no trusted issuer for subject {subject}")]
    UnknownIssuer { subject: String },

    /// 中间或根证书的签名校验失败。
    #[error("bad signature on certificate {index} ({subject})")]
    BadSignature { index: usize, subject: String },

    /// 主机名不匹配。
    #[error("hostname mismatch: cert has {presented}, requested {requested}")]
    HostnameMismatch {
        presented: String,
        requested: String,
    },

    /// 通配符位置不合法。
    #[error("invalid wildcard pattern {pattern}: {reason}")]
    BadWildcard { pattern: String, reason: &'static str },

    /// Strict 模式下遇到未知自签证书，且没有指纹记录。
    #[error("unknown self-signed certificate (fingerprint {fingerprint})")]
    UnknownSelfSigned { fingerprint: String },

    /// 指纹与已记录值不一致（Tofu 或 Strict pin 命中但内容变了）。
    #[error("fingerprint mismatch: pinned {pinned}, presented {presented}")]
    FingerprintMismatch { pinned: String, presented: String },

    /// 一条链上出现多个不同叶子指纹。
    #[error("chain contains {count} certificates, expected 1..=16")]
    ChainTooLong { count: usize },

    /// 不支持的签名算法。
    #[error("unsupported signature algorithm: {0}")]
    UnsupportedSignatureAlgorithm(String),

    /// 不支持的公钥算法。
    #[error("unsupported public key algorithm: {0}")]
    UnsupportedPublicKeyAlgorithm(String),

    /// 专有证书签名校验失败。
    #[error("proprietary certificate signature check failed")]
    ProprietaryBadSignature,

    /// 专有证书结构非法。
    #[error("malformed proprietary certificate: {0}")]
    ProprietaryMalformed(&'static str),

    /// 策略禁止自签证书。
    #[error("self-signed certificates are not allowed by policy")]
    SelfSignedNotAllowed,
}

impl CryptoError {
    /// 构造截断错误。
    pub fn trunc(what: &'static str, need: usize, have: usize) -> Self {
        Self::Truncated { what, need, have }
    }
}

/// 需要可读错误文本时用它包一层，避免给密钥类型实现 `Debug`。
pub struct Redacted<'a, E: fmt::Display>(pub &'a E);

impl<E: fmt::Display> fmt::Display for Redacted<'_, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// 密码学结果类型。
pub type Result<T> = core::result::Result<T, CryptoError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cert_error_names_the_reason() {
        let e = CertError::EkuForbidsServerAuth;
        assert!(e.to_string().contains("serverAuth"));
    }

    #[test]
    fn hostname_mismatch_keeps_both_sides() {
        let e = CertError::HostnameMismatch {
            presented: "a.example.com".into(),
            requested: "b.example.com".into(),
        };
        let s = e.to_string();
        assert!(s.contains("a.example.com") && s.contains("b.example.com"));
    }

    #[test]
    fn crypto_error_wraps_cert_error() {
        let e: CryptoError = CertError::EmptyChain.into();
        assert!(matches!(e, CryptoError::Cert(CertError::EmptyChain)));
    }
}
