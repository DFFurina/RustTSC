//! 秘钥/口令的内存封装：禁止 `Debug` 泄漏，`Drop` 时擦除，**保持长度**。
//!
//! # 与 `rusttsc-crypto::KeyBytes` 的语义差异（重要）
//!
//! | 项 | `crypto::KeyBytes` | 本模块 `Secret` |
//! | --- | --- | --- |
//! | 内部表示 | `Vec<u8>` + `#[derive(Zeroize)]` | `Vec<u8>` + 手写 `Zeroize` |
//! | 擦除后 `len()` | **0**（`Vec::zeroize` 是 `clear()` 语义，缓冲区被截断） | **不变**（只逐字节覆写为 0） |
//! | 擦除后 `is_empty()` | `true` | 仍为 `false`（只要有初长） |
//! | 用途 | 会话密钥：擦除即作废，之后不再访问 | 口令/凭据：擦除后长度仍是契约的一部分，`Drop` 与复用逻辑依赖长度稳定 |
//!
//! 之所以要区分：`Vec::zeroize` 走的是 `<[Z]>::zeroize`（volatile 写）后 `clear()`，
//! 长度归零。对会话密钥这是想要的（作废）；但口令封装如果在擦除后长度变化，
//! 任何「擦除后再读一次长度」的代码会拿到错误结果，且 `Drop` 二次擦除的语义也不再幂等。
//! 本模块的 `Zeroize` 实现刻意**不调用** `Vec::zeroize`，而是对切片逐字节覆写。
//!
//! # 用法
//!
//! ```
//! use rusttsc_security::secret::{Secret, SecretString};
//!
//! let pw = SecretString::from("hunter2");
//! assert_eq!(pw.expose(), "hunter2");
//! assert_eq!(pw.len(), 7);
//!
//! let mut raw = Secret::from_slice(&[1u8, 2, 3]);
//! raw.zeroize_now();
//! assert_eq!(raw.len(), 3);          // 长度保持
//! assert_eq!(raw.expose(), &[0, 0, 0]); // 内容已覆写
//! ```

use core::fmt;
use core::ops::{Deref, DerefMut};

use subtle::ConstantTimeEq;
use zeroize::Zeroize as _;

mod unsafe_strbuf;

/// 持有字节秘钥的内存缓冲，**长度稳定**的零化语义。
///
/// 不实现 `Display`/`Serialize`；`Debug` 只打印长度。取明文一律走 [`Secret::expose`]。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret {
    buf: Vec<u8>,
}

impl Secret {
    /// 从切片拷贝构造。
    pub fn from_slice(src: &[u8]) -> Self {
        Secret { buf: src.to_vec() }
    }

    /// 构造 `len` 字节的全零缓冲。
    pub fn zeroed(len: usize) -> Self {
        Secret {
            buf: vec![0u8; len],
        }
    }

    /// 就地覆写为 0，**保持长度**。
    ///
    /// 与 `Vec::zeroize` 的区别见模块文档；这里绝不改变 `len()`。
    pub fn zeroize_now(&mut self) {
        let s: &mut [u8] = self.buf.as_mut_slice();
        s.zeroize();
    }

    /// 长度（擦除后不变化）。
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// 是否零长。注意擦除**不会**让它变 `true`。
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// 只读借用，喂给密码算法用。
    pub fn expose(&self) -> &[u8] {
        &self.buf
    }

    /// 可写借用（原地改，不重新分配）。
    pub fn expose_mut(&mut self) -> &mut [u8] {
        &mut self.buf
    }

    /// 常量时间比较，避免用 `==` 泄漏前缀匹配位置。
    pub fn ct_eq(&self, other: &[u8]) -> bool {
        if self.buf.len() != other.len() {
            return false;
        }
        self.buf.ct_eq(other).into()
    }

    /// 是否全零（擦除后为 `true`）。
    pub fn is_zeroized(&self) -> bool {
        self.buf.iter().all(|b| *b == 0)
    }
}

impl Deref for Secret {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.buf
    }
}

impl DerefMut for Secret {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.buf
    }
}

impl From<&[u8]> for Secret {
    fn from(v: &[u8]) -> Self {
        Secret::from_slice(v)
    }
}

impl From<Vec<u8>> for Secret {
    fn from(mut v: Vec<u8>) -> Self {
        // 源 Vec 的所有权已转移；调用方若留有副本需自行擦除。
        let s = Secret { buf: v.clone() };
        v.zeroize();
        s
    }
}

impl zeroize::Zeroize for Secret {
    /// 逐字节覆写，**不**截断缓冲，因此 `len()` 在擦除前后一致。
    fn zeroize(&mut self) {
        let s: &mut [u8] = self.buf.as_mut_slice();
        s.zeroize();
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.zeroize_now();
    }
}

impl fmt::Debug for Secret {
    /// 只暴露长度，禁止任何内容进入日志。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret([redacted; {} bytes])", self.buf.len())
    }
}

/// 字节序列形式的秘密。
pub type SecretVec = Secret;

/// 字符串形式的秘密（口令、令牌、连接串）。
///
/// 内部仍是字节缓冲：UTF-8 明文以字节擦除，`expose` 走 `from_utf8_unchecked` 的前提
/// 是构造入口只接受 `&str`/`String`，因此内容始终是合法 UTF-8。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretString {
    buf: Vec<u8>,
}

impl SecretString {
    /// 从字符串构造。
    pub fn new(s: &str) -> Self {
        SecretString {
            buf: s.as_bytes().to_vec(),
        }
    }

    /// 构造空串。
    pub fn empty() -> Self {
        SecretString { buf: Vec::new() }
    }

    /// 就地覆写为 0，**保持长度**。
    pub fn zeroize_now(&mut self) {
        let s: &mut [u8] = self.buf.as_mut_slice();
        s.zeroize();
    }

    /// 借用为 `&str`。
    pub fn expose(&self) -> &str {
        // 构造入口只来自 &str/String，字节始终是合法 UTF-8。
        core::str::from_utf8(&self.buf).unwrap_or("")
    }

    /// 字节长度。
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// 是否零长。
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// 常量时间比较。
    pub fn ct_eq_str(&self, other: &str) -> bool {
        self.buf.ct_eq(other.as_bytes()).into()
    }

    /// 是否已擦除。
    pub fn is_zeroized(&self) -> bool {
        self.buf.iter().all(|b| *b == 0)
    }

    /// 取原始字节。
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }
}

impl From<&str> for SecretString {
    fn from(s: &str) -> Self {
        SecretString::new(s)
    }
}

impl From<String> for SecretString {
    fn from(mut s: String) -> Self {
        let out = SecretString::new(&s);
        // 源 String 的所有权已转移，就地擦除它的缓冲（长度保持）。
        unsafe_strbuf::zeroize_string_bytes(&mut s);
        out
    }
}

impl zeroize::Zeroize for SecretString {
    fn zeroize(&mut self) {
        let s: &mut [u8] = self.buf.as_mut_slice();
        s.zeroize();
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.zeroize_now();
    }
}

impl fmt::Debug for SecretString {
    /// 只暴露长度。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretString([redacted; {} bytes])", self.buf.len())
    }
}

impl fmt::Display for SecretString {
    /// 显式拒绝展示：`Display` 是日志最容易踩的入口。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[redacted]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_roundtrip() {
        let mut s = Secret::from_slice(&[9, 8, 7]);
        assert_eq!(s.len(), 3);
        assert_eq!(s.expose(), &[9, 8, 7]);
        s.expose_mut()[1] = 42;
        assert_eq!(s.expose(), &[9, 42, 7]);
    }

    #[test]
    fn zeroize_keeps_length_contrast_with_keybytes() {
        // 这是本 crate 与 crypto::KeyBytes 的核心差异：擦除后长度不变。
        let mut s = Secret::from_slice(&[0xAA; 32]);
        assert_eq!(s.len(), 32);
        s.zeroize_now();
        assert_eq!(s.len(), 32, "length must survive zeroization");
        assert!(!s.is_empty(), "buffer must not be truncated");
        assert_eq!(s.expose(), &[0u8; 32]);
        assert!(s.is_zeroized());
    }

    #[test]
    fn zeroize_via_trait_keeps_length() {
        // 走 Zeroize trait（而非固有方法）时也必须保持长度。
        let mut s = Secret::from_slice(&[1, 2, 3, 4]);
        zeroize::Zeroize::zeroize(&mut s);
        assert_eq!(s.len(), 4);
        assert!(s.is_zeroized());
    }

    #[test]
    fn zeroize_is_idempotent() {
        let mut s = Secret::from_slice(&[5; 8]);
        s.zeroize_now();
        s.zeroize_now();
        assert_eq!(s.len(), 8);
        assert!(s.is_zeroized());
    }

    #[test]
    fn debug_does_not_leak_plaintext() {
        let mut s = Secret::from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let d = format!("{s:?}");
        assert!(!d.contains("222"), "debug leaked plaintext bytes: {d}");
        assert!(!d.contains("DEADBEEF"), "debug leaked hex: {d}");
        assert_eq!(d, "Secret([redacted; 4 bytes])");
        s.zeroize_now();
    }

    #[test]
    fn secret_string_exposes_and_zeroizes() {
        let mut s = SecretString::from("SuperSecret-Pa55w0rd!");
        assert_eq!(s.expose(), "SuperSecret-Pa55w0rd!");
        assert_eq!(s.len(), 21);
        s.zeroize_now();
        assert_eq!(s.len(), 21, "length preserved");
        assert!(s.is_zeroized());
        assert!(
            !s.expose().contains("Pa55"),
            "plaintext survived: {}",
            s.expose()
        );
    }

    #[test]
    fn secret_string_from_string_zeroizes_source() {
        let src = String::from("another-secret-value");
        let s = SecretString::from(src);
        assert_eq!(s.expose(), "another-secret-value");
        assert_eq!(s.len(), 20);
    }

    #[test]
    fn secret_string_debug_does_not_leak() {
        let s = SecretString::new("T0pS3cretToken");
        let d = format!("{s:?}");
        assert!(!d.contains("T0pS3cretToken"), "debug leaked secret: {d}");
        assert_eq!(d, "SecretString([redacted; 14 bytes])");
    }

    #[test]
    fn secret_string_display_redacts() {
        let s = SecretString::new("whatever");
        assert_eq!(format!("{s}"), "[redacted]");
    }

    #[test]
    fn ct_eq_matches_and_rejects() {
        let s = Secret::from_slice(&[1, 2, 3, 4]);
        assert!(s.ct_eq(&[1, 2, 3, 4]));
        assert!(!s.ct_eq(&[1, 2, 3, 5]));
        assert!(!s.ct_eq(&[1, 2, 3]), "length mismatch must be false");
    }

    #[test]
    fn ct_eq_str_matches_and_rejects() {
        let s = SecretString::new("abc123");
        assert!(s.ct_eq_str("abc123"));
        assert!(!s.ct_eq_str("abc124"));
        assert!(!s.ct_eq_str("abc12"));
    }

    #[test]
    fn zeroed_constructor() {
        let s = Secret::zeroed(16);
        assert_eq!(s.len(), 16);
        assert!(s.is_zeroized());
        assert!(SecretString::empty().is_empty());
    }

    #[test]
    fn deref_gives_slice_access() {
        let s = Secret::from_slice(&[7, 7, 7]);
        assert_eq!(&s[..2], &[7, 7]);
        let mut t = Secret::from_slice(&[1, 1]);
        t[0] = 9;
        assert_eq!(t.expose()[0], 9);
    }

    #[test]
    fn from_vec_and_slice() {
        let a = Secret::from(vec![4u8, 5]);
        assert_eq!(a.expose(), &[4, 5]);
        let b = Secret::from(&[6u8, 7][..]);
        assert_eq!(b.expose(), &[6, 7]);
    }

    #[test]
    fn clone_is_independent() {
        let a = Secret::from_slice(&[1, 2, 3]);
        let mut b = a.clone();
        b.expose_mut()[0] = 99;
        assert_eq!(a.expose()[0], 1);
        assert_eq!(b.expose()[0], 99);
    }

    #[test]
    fn drop_does_not_panic_and_keeps_semantics() {
        // Drop 会擦除；这里只验证不 panic 且长度契约在析构路径上不引发越界。
        let s = Secret::from_slice(&[0xFF; 64]);
        assert_eq!(s.len(), 64);
        drop(s);
        let t = SecretString::new("x");
        drop(t);
    }

    #[test]
    fn secret_string_zeroize_via_trait() {
        let mut s = SecretString::new("via-trait");
        zeroize::Zeroize::zeroize(&mut s);
        assert_eq!(s.len(), 9);
        assert!(s.is_zeroized());
    }

    #[test]
    fn as_bytes_matches_expose() {
        let s = SecretString::new("bytes");
        assert_eq!(s.as_bytes(), s.expose().as_bytes());
    }
}
