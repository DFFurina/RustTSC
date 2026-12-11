//! 安全加固：凭据保护、内存零化、策略校验、审计脱敏。
//!
//! # 模块
//!
//! | 模块 | 内容 |
//! | --- | --- |
//! | [`secret`] | `Secret` / `SecretString` / `SecretVec`：长度稳定的零化语义 |
//! | [`policy`] | `SecurityPolicy`：TLS 下限、降级开关、算法白名单、空闲锁屏 |
//! | [`vault`] | `CredentialVault`：内存保管、平台凭据库 trait、加密落盘 |
//! | [`audit`] | `AuditLog` / `Redactor`：结构化脱敏日志 |
//! | [`lock`] | `MemLock`：`mlock`/`VirtualLock` 平台封装，失败降级记日志 |
//!
//! # 与 `rusttsc-crypto` 的分工
//!
//! `rusttsc-crypto` 管协议所需原语（RC4/3DES、密钥派生、MAC、证书校验）；
//! 本 crate 管**凭据的生命周期**：它怎么存在内存里、能不能落盘、落盘时用什么包、
//! 出错时日志里能出现什么。两者不重叠，本 crate 不重复实现协议算法。
//!
//! # 零化语义（最容易搞错的一点）
//!
//! [`secret::Secret`] 与 `rusttsc_crypto::KeyBytes` 都基于 `zeroize`，但**语义不同**：
//!
//! - `KeyBytes` 内部是 `Vec<u8>` 且 `#[derive(Zeroize)]`，`Vec::zeroize` 等价于
//!   `clear()`：擦除后 `len() == 0`，缓冲被截断。
//! - [`secret::Secret`] 手写 `Zeroize`，只对切片逐字节覆写，**保持长度**：
//!   擦除后 `len()` 不变，`is_zeroized()` 为 `true`。
//!
//! 会话密钥「擦除即作废」，截断语义没问题；凭据封装的长度是契约的一部分
//! （`Drop` 二次擦除要幂等、调用方可能在擦除后读长度），所以必须保长。
//!
//! # 用法
//!
//! ```
//! use rusttsc_security::prelude::*;
//!
//! // 1. 最严策略，一次校验后落地到会话参数
//! let policy = SecurityPolicy::strict();
//! policy.validate().unwrap();
//!
//! // 2. 凭据只进内存
//! let mut vault = MemoryVault::new();
//! let target = CredentialTarget::new("10.0.0.5", "CORP\\alice", "rdp");
//! vault.insert(target.clone(), Credential::password("hunter2")).unwrap();
//!
//! // 3. 审计日志自动脱敏
//! let mut log = AuditLog::new("sess-1");
//! log.event("auth", "nla-ok").host("10.0.0.5").user("alice").field("password", "hunter2").emit();
//! assert!(!serde_json::to_string(&log.to_json()).unwrap().contains("hunter2"));
//! # let _ = (&vault, &target);
//! ```

#![warn(missing_docs)]

pub mod audit;
pub mod error;
pub mod lock;
pub mod policy;
pub mod secret;
pub mod vault;

pub use error::{SecError, SecResult};
pub use lock::{MemLock, MemoryLock, SystemMemLock};
pub use policy::{
    CipherSuite, CredentialPersistence, PolicySink, SecurityLayer, SecurityPolicy, TlsVersion,
};
pub use secret::{Secret, SecretString, SecretVec};
pub use vault::{
    Credential, CredentialTarget, CredentialVault, EncryptedFileVault, KdfParams, MemoryVault,
    PlatformCredentialStore, PlatformStub, VaultFile,
};

/// 常用导入。
pub mod prelude {
    pub use crate::audit::{AuditLevel, AuditLog, Redactor, REDACTED};
    pub use crate::error::{SecError, SecResult};
    pub use crate::lock::{MemLock, MemoryLock, SystemMemLock};
    pub use crate::policy::{
        CipherSuite, CredentialPersistence, PolicySink, SecurityLayer, SecurityPolicy, TlsVersion,
    };
    pub use crate::secret::{Secret, SecretString, SecretVec};
    pub use crate::vault::{
        Credential, CredentialTarget, CredentialVault, EncryptedFileVault, KdfParams, MemoryVault,
        PlatformCredentialStore, PlatformStub, VaultFile,
    };
}

/// 用平台随机源填充缓冲。
///
/// 用于生成 salt 与 nonce。取随机失败时返回 [`SecError::Io`]，
/// 绝不静默回退到弱随机。
pub(crate) fn fill_random(buf: &mut [u8]) -> SecResult<()> {
    getrandom::getrandom(buf).map_err(|e| SecError::Io(format!("rng unavailable: {e}")))
}

/// 用平台随机源生成 `N` 字节随机值。
pub fn random_bytes<const N: usize>() -> SecResult<[u8; N]> {
    let mut out = [0u8; N];
    fill_random(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_compiles_and_exports_resolve() {
        let _ = SecurityPolicy::strict();
        let _: Option<SecretString> = None;
        let _: Option<MemoryVault> = None;
    }

    #[test]
    fn random_bytes_are_filled_and_vary() {
        let a = random_bytes::<16>().unwrap();
        let b = random_bytes::<16>().unwrap();
        assert_ne!(a, b, "two draws must differ");
        assert!(a.iter().any(|x| *x != 0), "buffer must be filled");
    }

    #[test]
    fn random_bytes_supports_zero_length() {
        let a = random_bytes::<0>().unwrap();
        assert_eq!(a.len(), 0);
    }
}
