//! 安全策略：TLS 下限、RDP 安全层降级、自签证书、算法白名单、凭据落盘、空闲锁屏。
//!
//! 默认值按 [AGENTS.md](../../../AGENTS.md)「安全开关默认最严」：TLS 1.2 起、
//! 禁止 Standard RDP Security 降级、禁止自签证书、凭据不落盘、RC4/3DES 关闭。
//!
//! # 用法
//!
//! ```
//! use rusttsc_security::policy::SecurityPolicy;
//!
//! let p = SecurityPolicy::default();
//! p.validate().unwrap();
//! assert_eq!(p.tls_min.suffix(), "1.2");
//!
//! // 旧服务端需要放宽时显式开启，并记录告警。
//! let mut relaxed = p.clone();
//! relaxed.allow_legacy_ciphers = true;
//! assert!(relaxed.legacy_needs_warning());
//! ```

use core::fmt;

use crate::error::{SecError, SecResult};

/// TLS 版本下限。
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Default,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum TlsVersion {
    /// TLS 1.0
    Tls10,
    /// TLS 1.1
    Tls11,
    /// TLS 1.2（默认下限）
    #[default]
    Tls12,
    /// TLS 1.3
    Tls13,
}

impl TlsVersion {
    /// 版本后缀，用于注册表/策略串拼接。
    pub fn suffix(self) -> &'static str {
        match self {
            TlsVersion::Tls10 => "1.0",
            TlsVersion::Tls11 => "1.1",
            TlsVersion::Tls12 => "1.2",
            TlsVersion::Tls13 => "1.3",
        }
    }

    /// 数值形式，便于比较。
    pub fn as_u8(self) -> u8 {
        match self {
            TlsVersion::Tls10 => 10,
            TlsVersion::Tls11 => 11,
            TlsVersion::Tls12 => 12,
            TlsVersion::Tls13 => 13,
        }
    }
}

impl fmt::Display for TlsVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TLS {}", self.suffix())
    }
}

/// 密码学算法白名单条目。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum CipherSuite {
    /// RC4（40/56/128 位），仅 Standard RDP Security 时代的旧算法
    Rc4,
    /// 3DES（DES-EDE CBC），Standard RDP Security 的强档
    TripleDes,
    /// AES-128-GCM，Enhanced Security 下的 TLS 套件
    Aes128Gcm,
    /// AES-256-GCM
    Aes256Gcm,
    /// ChaCha20-Poly1305
    ChaCha20Poly1305,
}

impl CipherSuite {
    /// 是否属于「仅在与旧服务端协商时允许」的一类。
    ///
    /// RC4 与 3DES 都会在开启时记 warn，且默认关闭。
    pub fn is_legacy(self) -> bool {
        matches!(self, CipherSuite::Rc4 | CipherSuite::TripleDes)
    }

    /// 算法名。
    pub fn name(self) -> &'static str {
        match self {
            CipherSuite::Rc4 => "RC4",
            CipherSuite::TripleDes => "3DES",
            CipherSuite::Aes128Gcm => "AES-128-GCM",
            CipherSuite::Aes256Gcm => "AES-256-GCM",
            CipherSuite::ChaCha20Poly1305 => "ChaCha20-Poly1305",
        }
    }

    /// 全部套件，顺序即白名单默认顺序。
    pub fn all() -> [CipherSuite; 5] {
        [
            CipherSuite::Aes256Gcm,
            CipherSuite::ChaCha20Poly1305,
            CipherSuite::Aes128Gcm,
            CipherSuite::TripleDes,
            CipherSuite::Rc4,
        ]
    }
}

impl fmt::Display for CipherSuite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// 凭据落盘方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum CredentialPersistence {
    /// 只在内存驻留（默认）
    #[default]
    MemoryOnly,
    /// 写入加密容器，密钥由调用方提供
    EncryptedFile,
    /// 交给平台凭据库（Windows Credential Manager / Keychain / Secret Service）
    PlatformStore,
}

impl CredentialPersistence {
    /// 名称。
    pub fn name(self) -> &'static str {
        match self {
            CredentialPersistence::MemoryOnly => "memory-only",
            CredentialPersistence::EncryptedFile => "encrypted-file",
            CredentialPersistence::PlatformStore => "platform-store",
        }
    }

    /// 是否触碰磁盘。
    pub fn touches_disk(self) -> bool {
        !matches!(self, CredentialPersistence::MemoryOnly)
    }
}

/// 会话出现的传输安全层。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum SecurityLayer {
    /// Standard RDP Security（RC4/3DES 内建加密）
    #[default]
    Standard,
    /// Enhanced RDP Security + TLS
    Tls,
    /// Enhanced RDP Security + CredSSP/NLA
    CredSsp,
}

impl SecurityLayer {
    /// 名称。
    pub fn name(self) -> &'static str {
        match self {
            SecurityLayer::Standard => "Standard RDP",
            SecurityLayer::Tls => "Enhanced+TLS",
            SecurityLayer::CredSsp => "Enhanced+CredSSP",
        }
    }

    /// 是否属于 Enhanced Security。
    pub fn is_enhanced(self) -> bool {
        matches!(self, SecurityLayer::Tls | SecurityLayer::CredSsp)
    }
}

/// 安全策略。所有字段默认取最严。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SecurityPolicy {
    /// TLS 版本下限，默认 1.2。
    pub tls_min: TlsVersion,
    /// 是否允许降级到 Standard RDP Security，默认 `false`。
    pub allow_standard_rdp_security: bool,
    /// 是否允许接受自签证书，默认 `false`。
    pub allow_self_signed: bool,
    /// 是否允许已过期证书，默认 `false`。
    pub allow_expired_cert: bool,
    /// 是否校验证书链吊销状态，默认 `true`。
    pub revocation_check: bool,
    /// 是否校验 EKU `1.3.6.1.5.5.7.3.1`（serverAuth），默认 `true`。
    pub require_server_auth_eku: bool,
    /// 是否要求主机名与证书匹配，默认 `true`。
    pub require_hostname_match: bool,
    /// 旧算法白名单开关：`true` 才把 RC4/3DES 加入协商列表，默认 `false`。
    pub allow_legacy_ciphers: bool,
    /// 明确被禁的算法（优先级高于 `allow_legacy_ciphers`）。
    pub denied_ciphers: Vec<CipherSuite>,
    /// 凭据是否落盘，默认 `MemoryOnly`。
    pub credential_persistence: CredentialPersistence,
    /// 空闲锁屏阈值（秒），默认 900；`0` 表示不自动锁屏。
    pub idle_lock_secs: u32,
    /// 是否要求凭据零化（默认 `true`，置 `false` 会被 `validate` 拒绝）。
    pub zeroize_credentials: bool,
    /// 是否允许在非 NLA 会话上发送明文凭据，默认 `false`。
    pub allow_plaintext_credentials: bool,
}

impl Default for SecurityPolicy {
    fn default() -> Self {
        SecurityPolicy {
            tls_min: TlsVersion::Tls12,
            allow_standard_rdp_security: false,
            allow_self_signed: false,
            allow_expired_cert: false,
            revocation_check: true,
            require_server_auth_eku: true,
            require_hostname_match: true,
            allow_legacy_ciphers: false,
            denied_ciphers: Vec::new(),
            credential_persistence: CredentialPersistence::MemoryOnly,
            idle_lock_secs: 900,
            zeroize_credentials: true,
            allow_plaintext_credentials: false,
        }
    }
}

/// 空闲锁屏阈值的上限（24 小时）。
const IDLE_LOCK_MAX: u32 = 86_400;

impl SecurityPolicy {
    /// 全部字段取最严的默认策略。
    pub fn strict() -> Self {
        SecurityPolicy::default()
    }

    /// 为旧服务端放宽的策略：TLS 1.0 起、允许 Standard RDP Security 与旧算法、允许自签。
    ///
    /// 每一项放宽都会在 `validate` 后由 [`SecurityPolicy::warnings`] 列出，调用方负责记 warn。
    pub fn relaxed() -> Self {
        SecurityPolicy {
            tls_min: TlsVersion::Tls10,
            allow_standard_rdp_security: true,
            allow_self_signed: true,
            allow_legacy_ciphers: true,
            ..SecurityPolicy::default()
        }
    }

    /// 单一算法是否允许进入协商列表。
    pub fn is_cipher_allowed(&self, c: CipherSuite) -> bool {
        if self.denied_ciphers.contains(&c) {
            return false;
        }
        if c.is_legacy() {
            return self.allow_legacy_ciphers;
        }
        true
    }

    /// 当前生效的算法列表，按 [`CipherSuite::all`] 顺序过滤并排序：非旧算法在前。
    pub fn negotiated_ciphers(&self) -> Vec<CipherSuite> {
        let mut v: Vec<CipherSuite> = CipherSuite::all()
            .into_iter()
            .filter(|c| self.is_cipher_allowed(*c))
            .collect();
        v.sort_by_key(|c| c.is_legacy());
        v
    }

    /// 是否因为放宽设置而需要记 warn。
    pub fn legacy_needs_warning(&self) -> bool {
        self.allow_legacy_ciphers
            || self.allow_standard_rdp_security
            || self.tls_min < TlsVersion::Tls12
            || self.allow_self_signed
            || self.allow_expired_cert
            || !self.revocation_check
            || self.allow_plaintext_credentials
    }

    /// 逐条列出放宽项，供调用方写 warn 日志（正文英文）。
    pub fn warnings(&self) -> Vec<String> {
        let mut w = Vec::new();
        if self.tls_min < TlsVersion::Tls12 {
            w.push(format!("tls floor lowered to {}", self.tls_min.suffix()));
        }
        if self.allow_standard_rdp_security {
            w.push("standard rdp security downgrade permitted".to_string());
        }
        if self.allow_self_signed {
            w.push("self-signed certificates accepted".to_string());
        }
        if self.allow_expired_cert {
            w.push("expired certificates accepted".to_string());
        }
        if !self.revocation_check {
            w.push("certificate revocation check disabled".to_string());
        }
        if !self.require_hostname_match {
            w.push("certificate hostname match disabled".to_string());
        }
        if !self.require_server_auth_eku {
            w.push("serverAuth EKU check disabled".to_string());
        }
        if self.allow_legacy_ciphers {
            w.push("legacy ciphers (RC4/3DES) enabled for old servers".to_string());
        }
        for c in &self.denied_ciphers {
            w.push(format!("cipher {} explicitly denied", c.name()));
        }
        if self.credential_persistence.touches_disk() {
            w.push(format!(
                "credentials persist to {}",
                self.credential_persistence.name()
            ));
        }
        if self.allow_plaintext_credentials {
            w.push("plaintext credentials on non-NLA session permitted".to_string());
        }
        w
    }

    /// 校验策略自洽性。返回首个错误；全部合法时返回 `Ok(())`。
    pub fn validate(&self) -> SecResult<()> {
        if !self.zeroize_credentials {
            return Err(SecError::policy(
                "zeroize_credentials",
                vec!["credential zeroization must stay enabled".into()],
            ));
        }
        if self.allow_plaintext_credentials && !self.allow_standard_rdp_security {
            return Err(SecError::policy(
                "allow_plaintext_credentials",
                vec!["plaintext credentials require standard rdp security to be permitted".into()],
            ));
        }
        if self.idle_lock_secs > IDLE_LOCK_MAX {
            return Err(SecError::policy(
                "idle_lock_secs",
                vec![format!("idle lock threshold exceeds {IDLE_LOCK_MAX}s")],
            ));
        }
        if self.negotiated_ciphers().is_empty() {
            return Err(SecError::policy(
                "denied_ciphers",
                vec!["cipher allowlist is empty after applying denials".into()],
            ));
        }
        // 「现代算法被显式禁用」「弱 TLS 组合自签」这类组合是合法但危险的配置：
        // 不算校验失败，由 warnings() 逐条列出，调用方负责记 warn。
        Ok(())
    }

    /// 把策略落到具体会话参数上。
    ///
    /// `sink` 由调用方实现（通常是会话协商器的适配层），本 crate 不依赖 core/net。
    pub fn apply_to<S: PolicySink>(&self, sink: &mut S) -> SecResult<()> {
        self.validate()?;
        sink.set_tls_min(self.tls_min);
        sink.set_allow_standard_rdp_security(self.allow_standard_rdp_security);
        sink.set_allow_self_signed(self.allow_self_signed);
        sink.set_allow_expired_cert(self.allow_expired_cert);
        sink.set_revocation_check(self.revocation_check);
        sink.set_require_server_auth_eku(self.require_server_auth_eku);
        sink.set_require_hostname_match(self.require_hostname_match);
        sink.set_ciphers(&self.negotiated_ciphers());
        sink.set_credential_persistence(self.credential_persistence);
        sink.set_idle_lock_secs(self.idle_lock_secs);
        for w in self.warnings() {
            sink.record_warning(&w);
        }
        Ok(())
    }
}

/// 策略落地的接收端。会话协商层实现它，把策略翻译成实际的连接参数。
pub trait PolicySink {
    /// 设置 TLS 版本下限。
    fn set_tls_min(&mut self, v: TlsVersion);
    /// 设置是否允许 Standard RDP Security。
    fn set_allow_standard_rdp_security(&mut self, v: bool);
    /// 设置是否允许自签证书。
    fn set_allow_self_signed(&mut self, v: bool);
    /// 设置是否允许过期证书。
    fn set_allow_expired_cert(&mut self, v: bool);
    /// 设置是否做吊销检查。
    fn set_revocation_check(&mut self, v: bool);
    /// 设置是否要求 serverAuth EKU。
    fn set_require_server_auth_eku(&mut self, v: bool);
    /// 设置是否要求主机名匹配。
    fn set_require_hostname_match(&mut self, v: bool);
    /// 设置最终生效的算法列表。
    fn set_ciphers(&mut self, c: &[CipherSuite]);
    /// 设置凭据落盘方式。
    fn set_credential_persistence(&mut self, p: CredentialPersistence);
    /// 设置空闲锁屏阈值。
    fn set_idle_lock_secs(&mut self, secs: u32);
    /// 记录一条放宽告警。
    fn record_warning(&mut self, w: &str);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 记录所有落地调用的测试接收端。
    #[derive(Default)]
    struct Rec {
        tls: Option<TlsVersion>,
        std_rdp: Option<bool>,
        self_signed: Option<bool>,
        expired: Option<bool>,
        revocation: Option<bool>,
        eku: Option<bool>,
        hostname: Option<bool>,
        ciphers: Vec<CipherSuite>,
        persistence: Option<CredentialPersistence>,
        idle: Option<u32>,
        warnings: Vec<String>,
    }

    impl PolicySink for Rec {
        fn set_tls_min(&mut self, v: TlsVersion) {
            self.tls = Some(v);
        }
        fn set_allow_standard_rdp_security(&mut self, v: bool) {
            self.std_rdp = Some(v);
        }
        fn set_allow_self_signed(&mut self, v: bool) {
            self.self_signed = Some(v);
        }
        fn set_allow_expired_cert(&mut self, v: bool) {
            self.expired = Some(v);
        }
        fn set_revocation_check(&mut self, v: bool) {
            self.revocation = Some(v);
        }
        fn set_require_server_auth_eku(&mut self, v: bool) {
            self.eku = Some(v);
        }
        fn set_require_hostname_match(&mut self, v: bool) {
            self.hostname = Some(v);
        }
        fn set_ciphers(&mut self, c: &[CipherSuite]) {
            self.ciphers = c.to_vec();
        }
        fn set_credential_persistence(&mut self, p: CredentialPersistence) {
            self.persistence = Some(p);
        }
        fn set_idle_lock_secs(&mut self, secs: u32) {
            self.idle = Some(secs);
        }
        fn record_warning(&mut self, w: &str) {
            self.warnings.push(w.to_string());
        }
    }

    #[test]
    fn default_is_strict() {
        let p = SecurityPolicy::default();
        assert_eq!(p.tls_min, TlsVersion::Tls12);
        assert!(!p.allow_standard_rdp_security);
        assert!(!p.allow_self_signed);
        assert!(!p.allow_expired_cert);
        assert!(p.revocation_check);
        assert!(p.require_server_auth_eku);
        assert!(p.require_hostname_match);
        assert!(!p.allow_legacy_ciphers);
        assert_eq!(p.credential_persistence, CredentialPersistence::MemoryOnly);
        assert_eq!(p.idle_lock_secs, 900);
        assert!(p.zeroize_credentials);
        assert!(!p.allow_plaintext_credentials);
        assert!(p.validate().is_ok());
        assert!(
            p.warnings().is_empty(),
            "strict policy must warn about nothing"
        );
        assert!(!p.legacy_needs_warning());
    }

    #[test]
    fn legacy_ciphers_off_by_default() {
        let p = SecurityPolicy::default();
        assert!(!p.is_cipher_allowed(CipherSuite::Rc4));
        assert!(!p.is_cipher_allowed(CipherSuite::TripleDes));
        assert!(p.is_cipher_allowed(CipherSuite::Aes256Gcm));
        assert!(p.is_cipher_allowed(CipherSuite::ChaCha20Poly1305));
        assert!(p.is_cipher_allowed(CipherSuite::Aes128Gcm));
    }

    #[test]
    fn negotiated_ciphers_excludes_legacy_and_orders_modern_first() {
        let mut p = SecurityPolicy::default();
        let v = p.negotiated_ciphers();
        assert_eq!(v.len(), 3);
        assert!(!v.iter().any(|c| c.is_legacy()));
        assert_eq!(v[0], CipherSuite::Aes256Gcm);

        p.allow_legacy_ciphers = true;
        let v2 = p.negotiated_ciphers();
        assert_eq!(v2.len(), 5);
        // 旧算法必须排在最后。
        assert_eq!(v2[0], CipherSuite::Aes256Gcm);
        assert!(v2[3].is_legacy());
        assert!(v2[4].is_legacy());
    }

    #[test]
    fn denied_cipher_wins_over_allowlist() {
        let mut p = SecurityPolicy::default();
        p.denied_ciphers.push(CipherSuite::Rc4);
        p.allow_legacy_ciphers = true;
        assert!(
            !p.is_cipher_allowed(CipherSuite::Rc4),
            "denial must override"
        );
        // 现代算法也可被显式禁掉。
        p.denied_ciphers.push(CipherSuite::Aes128Gcm);
        assert!(!p.is_cipher_allowed(CipherSuite::Aes128Gcm));
    }

    #[test]
    fn validate_rejects_empty_cipher_allowlist() {
        let p = SecurityPolicy {
            denied_ciphers: vec![
                CipherSuite::Aes256Gcm,
                CipherSuite::Aes128Gcm,
                CipherSuite::ChaCha20Poly1305,
            ],
            ..SecurityPolicy::default()
        };
        match p.validate() {
            Err(SecError::Policy { field, .. }) => assert_eq!(field, "denied_ciphers"),
            other => panic!("expected policy rejection, got {other:?}"),
        }
    }

    #[test]
    fn validate_rejects_disabled_zeroization() {
        let p = SecurityPolicy {
            zeroize_credentials: false,
            ..SecurityPolicy::default()
        };
        match p.validate() {
            Err(SecError::Policy { field, .. }) => assert_eq!(field, "zeroize_credentials"),
            other => panic!("expected policy rejection, got {other:?}"),
        }
    }

    #[test]
    fn validate_rejects_plaintext_credentials_without_standard_rdp() {
        let p = SecurityPolicy {
            allow_plaintext_credentials: true,
            ..SecurityPolicy::default()
        };
        assert!(
            p.validate().is_err(),
            "plaintext creds alone must be rejected"
        );
        let q = SecurityPolicy {
            allow_standard_rdp_security: true,
            ..p
        };
        assert!(
            q.validate().is_ok(),
            "with standard rdp permitted it is legal"
        );
    }

    #[test]
    fn validate_rejects_idle_lock_above_cap() {
        let p = SecurityPolicy {
            idle_lock_secs: IDLE_LOCK_MAX + 1,
            ..SecurityPolicy::default()
        };
        match p.validate() {
            Err(SecError::Policy { field, .. }) => assert_eq!(field, "idle_lock_secs"),
            other => panic!("expected policy rejection, got {other:?}"),
        }
        let q = SecurityPolicy {
            idle_lock_secs: IDLE_LOCK_MAX,
            ..SecurityPolicy::default()
        };
        assert!(q.validate().is_ok());
    }

    #[test]
    fn idle_lock_zero_means_disabled_but_valid() {
        let p = SecurityPolicy {
            idle_lock_secs: 0,
            ..SecurityPolicy::default()
        };
        assert!(p.validate().is_ok());
    }

    #[test]
    fn tls_ordering_is_monotonic() {
        assert!(TlsVersion::Tls10 < TlsVersion::Tls11);
        assert!(TlsVersion::Tls11 < TlsVersion::Tls12);
        assert!(TlsVersion::Tls12 < TlsVersion::Tls13);
        assert_eq!(TlsVersion::default(), TlsVersion::Tls12);
    }

    #[test]
    fn relaxed_policy_warns_per_relaxation() {
        let p = SecurityPolicy::relaxed();
        assert!(p.validate().is_ok());
        let w = p.warnings();
        assert!(p.legacy_needs_warning());
        assert!(
            w.iter().any(|s| s.contains("tls floor lowered")),
            "got {w:?}"
        );
        assert!(
            w.iter().any(|s| s.contains("standard rdp security")),
            "got {w:?}"
        );
        assert!(w.iter().any(|s| s.contains("legacy ciphers")), "got {w:?}");
        assert!(w.iter().any(|s| s.contains("self-signed")), "got {w:?}");
    }

    #[test]
    fn warnings_are_english_log_lines() {
        // AGENTS.md：日志正文英文，无 emoji。
        let p = SecurityPolicy::relaxed();
        for line in p.warnings() {
            assert!(!line.is_empty());
            assert!(
                line.is_ascii(),
                "warning must be plain ascii for logs, got {line}"
            );
        }
    }

    #[test]
    fn policy_matrix_default_none_relaxed_all() {
        // 策略判定矩阵：strict 全不告警，relaxed 至少覆盖 4 项。
        let s = SecurityPolicy::strict();
        let r = SecurityPolicy::relaxed();
        assert_eq!(s.warnings().len(), 0);
        assert!(r.warnings().len() >= 4);
        assert!(s.negotiated_ciphers().len() < r.negotiated_ciphers().len());
        assert!(s.validate().is_ok() && r.validate().is_ok());
    }

    #[test]
    fn credential_persistence_disk_flags() {
        assert!(!CredentialPersistence::MemoryOnly.touches_disk());
        assert!(CredentialPersistence::EncryptedFile.touches_disk());
        assert!(CredentialPersistence::PlatformStore.touches_disk());

        let p = SecurityPolicy {
            credential_persistence: CredentialPersistence::EncryptedFile,
            ..SecurityPolicy::default()
        };
        let w = p.warnings();
        assert!(
            w.iter().any(|s| s.contains("credentials persist")),
            "got {w:?}"
        );
    }

    #[test]
    fn apply_to_populates_sink() {
        let p = SecurityPolicy::default();
        let mut rec = Rec::default();
        p.apply_to(&mut rec).unwrap();
        assert_eq!(rec.tls, Some(TlsVersion::Tls12));
        assert_eq!(rec.std_rdp, Some(false));
        assert_eq!(rec.self_signed, Some(false));
        assert_eq!(rec.revocation, Some(true));
        assert_eq!(rec.eku, Some(true));
        assert_eq!(rec.hostname, Some(true));
        assert_eq!(rec.persistence, Some(CredentialPersistence::MemoryOnly));
        assert_eq!(rec.idle, Some(900));
        assert_eq!(rec.ciphers.len(), 3);
        assert!(rec.warnings.is_empty());
    }

    #[test]
    fn apply_to_forwards_warnings_and_rejects_bad_policy() {
        let r = SecurityPolicy::relaxed();
        let mut rec = Rec::default();
        r.apply_to(&mut rec).unwrap();
        assert!(!rec.warnings.is_empty());
        assert_eq!(rec.ciphers.len(), 5);

        let bad = SecurityPolicy {
            zeroize_credentials: false,
            ..SecurityPolicy::default()
        };
        let mut rec2 = Rec::default();
        assert!(bad.apply_to(&mut rec2).is_err());
        // 校验失败时不得落地任何参数。
        assert_eq!(rec2.tls, None);
    }

    #[test]
    fn security_layer_classification() {
        assert!(!SecurityLayer::Standard.is_enhanced());
        assert!(SecurityLayer::Tls.is_enhanced());
        assert!(SecurityLayer::CredSsp.is_enhanced());
        assert_eq!(SecurityLayer::default(), SecurityLayer::Standard);
        assert_eq!(SecurityLayer::CredSsp.name(), "Enhanced+CredSSP");
    }

    #[test]
    fn legacy_classification_of_ciphers() {
        assert!(CipherSuite::Rc4.is_legacy());
        assert!(CipherSuite::TripleDes.is_legacy());
        assert!(!CipherSuite::Aes256Gcm.is_legacy());
        assert!(!CipherSuite::ChaCha20Poly1305.is_legacy());
        assert_eq!(CipherSuite::all().len(), 5);
    }

    #[test]
    fn policy_serde_roundtrip() {
        let p = SecurityPolicy::relaxed();
        let j = serde_json::to_string(&p).unwrap();
        let back: SecurityPolicy = serde_json::from_str(&j).unwrap();
        assert_eq!(p, back);
    }

    #[test]
    fn display_impls() {
        assert_eq!(TlsVersion::Tls13.to_string(), "TLS 1.3");
        assert_eq!(CipherSuite::Rc4.to_string(), "RC4");
        assert_eq!(
            CredentialPersistence::EncryptedFile.name(),
            "encrypted-file"
        );
    }
}
