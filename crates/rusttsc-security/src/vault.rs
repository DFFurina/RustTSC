//! 凭据保险箱：内存保管、平台凭据库适配、加密落盘。
//!
//! # 落盘格式（版本 1）
//!
//! ```text
//! 偏移  长度  字段
//! 0     4     魔数 "RTSV"
//! 4     2     容器版本 u16 LE = 1
//! 6     2     保留 / 对齐 = 0
//! 8     1     KDF 算法 = 1 (Argon2id)
//! 9     1     密码算法 = 1 (AES-256-GCM)
//! 10    2     保留 = 0
//! 12    4     Argon2 m_cost（KiB）u32 LE
//! 16    4     Argon2 t_cost        u32 LE
//! 20    4     Argon2 lanes         u32 LE
//! 24    16    Argon2 salt
//! 40    12    GCM nonce
//! 52    ..    密文 + 16 字节 GCM tag
//! ```
//!
//! 头部共 52 字节，**整段头部作为 AAD** 参与 GCM 认证：任何对版本号或 KDF 参数的
//! 篡改都会让解密以 `SecError::CipherFailed` 失败，因此攻击者无法把参数降级成弱 KDF。
//! 盐与 nonce 每次保存都重新随机，密文不重复。
//!
//! # 算法选择
//!
//! - **AES-256-GCM**（而非 ChaCha20-Poly1305）：本 crate 的目标平台是
//!   Windows/macOS/Linux/Android 的主流 x86_64 与 aarch64，全都带 AES-NI 或
//!   ARMv8 Crypto Extensions，AES-GCM 有硬件加速；ChaCha20-Poly1305 只在无 AES
//!   加速的嵌入式目标上更快。凭据库的读写量很小，选有硬加速的一侧。
//!   两者的 128 位 tag 与 96 位 nonce 安全性在 TLS 语境下等价。
//! - **Argon2id**（而非 PBKDF2）：口令来源不可控（用户输入或环境变量），
//!   Argon2id 内存硬，抗 GPU/ASIC 暴力更强；PBKDF2 只有在需要 FIPS 合规时才优先。
//!
//! # 用法
//!
//! ```
//! use rusttsc_security::secret::SecretString;
//! use rusttsc_security::vault::{Credential, CredentialTarget, CredentialVault, MemoryVault};
//!
//! let mut v = MemoryVault::default();
//! let t = CredentialTarget::new("10.0.0.5", "CORP\\alice", "rdp");
//! v.insert(t.clone(), Credential::password("p@ss")).unwrap();
//! assert_eq!(v.get(&t).unwrap().expose(), "p@ss");
//! ```

use core::fmt;
use std::collections::BTreeMap;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};

use crate::error::{SecError, SecResult};
use crate::secret::SecretString;

/// 容器魔数。
pub const VAULT_MAGIC: [u8; 4] = *b"RTSV";
/// 当前容器版本。
pub const VAULT_VERSION: u16 = 1;
/// 容器头部长度。
pub const VAULT_HEADER_LEN: usize = 52;
/// GCM nonce 长度。
pub const NONCE_LEN: usize = 12;
/// Argon2 salt 长度。
pub const SALT_LEN: usize = 16;
/// 密文尾部 GCM tag 长度。
pub const TAG_LEN: usize = 16;

/// KDF 算法标识。
pub const KDF_ARGON2ID: u8 = 1;
/// 密码算法标识。
pub const CIPHER_AES256GCM: u8 = 1;

/// Argon2id 默认参数：64 MiB、3 轮、4 路。
pub const DEFAULT_M_COST_KIB: u32 = 65_536;
/// 默认迭代轮数。
pub const DEFAULT_T_COST: u32 = 3;
/// 默认并行度。
pub const DEFAULT_LANES: u32 = 4;

/// 凭据身份：到哪台主机、以谁的身份、做什么用。
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct CredentialTarget {
    /// 主机名或地址
    pub realm: String,
    /// 用户名（可含域）
    pub user: String,
    /// 用途标签，例如 `rdp`、`gateway`
    pub purpose: String,
}

impl CredentialTarget {
    /// 构造一个目标。
    pub fn new(
        realm: impl Into<String>,
        user: impl Into<String>,
        purpose: impl Into<String>,
    ) -> Self {
        CredentialTarget {
            realm: realm.into(),
            user: user.into(),
            purpose: purpose.into(),
        }
    }

    /// 校验字段非空且不含分隔符，避免目标串歧义。
    pub fn validate(&self) -> SecResult<()> {
        for (name, v) in [
            ("realm", &self.realm),
            ("user", &self.user),
            ("purpose", &self.purpose),
        ] {
            if v.trim().is_empty() {
                return Err(SecError::BadTarget(format!("{name} is empty")));
            }
            if v.contains('\0') || v.contains('\n') {
                return Err(SecError::BadTarget(format!("{name} contains a separator")));
            }
        }
        Ok(())
    }

    /// 平台凭据库里使用的稳定目标串。
    pub fn key(&self) -> String {
        format!("rusttsc:{}:{}:{}", self.purpose, self.realm, self.user)
    }
}

impl fmt::Display for CredentialTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}@{}", self.purpose, self.user, self.realm)
    }
}

/// 一条凭据。口令封装在 [`SecretString`] 里，`Debug` 不泄漏。
#[derive(Clone)]
pub struct Credential {
    /// 口令/令牌明文（内存驻留，Drop 擦除）
    pub password: SecretString,
    /// 是否让平台凭据库或系统对话框提示用户
    pub prompt: bool,
}

impl Credential {
    /// 从口令构造。
    pub fn password(pw: &str) -> Self {
        Credential {
            password: SecretString::new(pw),
            prompt: false,
        }
    }

    /// 构造「交给系统提示」的占位凭据。
    pub fn prompt_only() -> Self {
        Credential {
            password: SecretString::empty(),
            prompt: true,
        }
    }

    /// 取出明文。
    pub fn expose(&self) -> &str {
        self.password.expose()
    }

    /// 口令长度。
    pub fn len(&self) -> usize {
        self.password.len()
    }

    /// 口令是否为空。
    pub fn is_empty(&self) -> bool {
        self.password.is_empty()
    }

    /// 立即擦除内存中的口令。
    pub fn zeroize_now(&mut self) {
        self.password.zeroize_now();
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("password", &self.password)
            .field("prompt", &self.prompt)
            .finish()
    }
}

impl PartialEq for Credential {
    fn eq(&self, other: &Self) -> bool {
        self.prompt == other.prompt && self.password.ct_eq_str(other.expose())
    }
}

impl Eq for Credential {}

/// 保险箱接口。默认实现不落盘。
pub trait CredentialVault {
    /// 存入或覆盖一条凭据。
    fn insert(&mut self, target: CredentialTarget, cred: Credential) -> SecResult<()>;
    /// 取出凭据；不存在返回 [`SecError::NotFound`]。
    fn get(&self, target: &CredentialTarget) -> SecResult<&Credential>;
    /// 删除凭据，返回是否真的删掉了。
    fn remove(&mut self, target: &CredentialTarget) -> SecResult<bool>;
    /// 列出全部目标（不含口令）。
    fn list(&self) -> Vec<CredentialTarget>;
    /// 清空并擦除全部口令。
    fn clear(&mut self);
    /// 是否落盘。默认 `false`。
    fn persists(&self) -> bool {
        false
    }
    /// 刷新到落盘介质；纯内存实现是空操作。
    fn flush(&mut self) -> SecResult<()> {
        Ok(())
    }
}

/// 纯内存保险箱。进程结束即丢失，符合「凭据默认不落盘」。
#[derive(Default)]
pub struct MemoryVault {
    /// 目标串 → (目标, 凭据)
    map: BTreeMap<String, (CredentialTarget, Credential)>,
}

impl MemoryVault {
    /// 空保险箱。
    pub fn new() -> Self {
        MemoryVault::default()
    }

    /// 当前条目数。
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// 导出「目标 → 明文口令」快照，供加密落盘时序列化。
    pub(crate) fn snapshot(&self) -> Vec<(CredentialTarget, String)> {
        self.map
            .values()
            .map(|(t, c)| (t.clone(), c.expose().to_string()))
            .collect()
    }
}

impl CredentialVault for MemoryVault {
    fn insert(&mut self, target: CredentialTarget, cred: Credential) -> SecResult<()> {
        target.validate()?;
        self.map.insert(target.key(), (target, cred));
        Ok(())
    }

    fn get(&self, target: &CredentialTarget) -> SecResult<&Credential> {
        target.validate()?;
        self.map
            .get(&target.key())
            .map(|(_, c)| c)
            .ok_or_else(|| SecError::NotFound(target.key()))
    }

    fn remove(&mut self, target: &CredentialTarget) -> SecResult<bool> {
        target.validate()?;
        Ok(self.map.remove(&target.key()).is_some())
    }

    fn list(&self) -> Vec<CredentialTarget> {
        self.map.values().map(|(t, _)| t.clone()).collect()
    }

    fn clear(&mut self) {
        for (_, c) in self.map.values_mut() {
            c.zeroize_now();
        }
        self.map.clear();
    }
}

/// KDF 参数。落盘时写进头部并作为 AAD 参与认证。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KdfParams {
    /// Argon2 内存开销（KiB）
    pub m_cost_kib: u32,
    /// Argon2 迭代轮数
    pub t_cost: u32,
    /// Argon2 并行度
    pub lanes: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        KdfParams {
            m_cost_kib: DEFAULT_M_COST_KIB,
            t_cost: DEFAULT_T_COST,
            lanes: DEFAULT_LANES,
        }
    }
}

impl KdfParams {
    /// 参数下限，防止落盘文件把 KDF 降级成可暴力破解的强度。
    pub const MIN_M_COST_KIB: u32 = 8 * 1024;
    /// t_cost 下限。
    pub const MIN_T_COST: u32 = 1;
    /// lanes 上限。
    pub const MAX_LANES: u32 = 16;

    /// 轻量参数，仅供单元测试使用（8 MiB、1 轮、1 路）。
    pub fn test_fast() -> Self {
        KdfParams {
            m_cost_kib: 8 * 1024,
            t_cost: 1,
            lanes: 1,
        }
    }

    /// 校验参数在允许区间内。
    pub fn validate(&self) -> SecResult<()> {
        if self.m_cost_kib < Self::MIN_M_COST_KIB {
            return Err(SecError::KdfParams(format!(
                "m_cost below {} KiB",
                Self::MIN_M_COST_KIB
            )));
        }
        if self.t_cost < Self::MIN_T_COST {
            return Err(SecError::KdfParams("t_cost must be >= 1".into()));
        }
        if self.lanes == 0 || self.lanes > Self::MAX_LANES {
            return Err(SecError::KdfParams(format!(
                "lanes must be 1..={}",
                Self::MAX_LANES
            )));
        }
        Ok(())
    }

    /// 生成 `Argon2` 实例。
    fn argon2(&self) -> SecResult<Argon2<'_>> {
        let p = Params::new(self.m_cost_kib, self.t_cost, self.lanes, None)
            .map_err(|e| SecError::KdfParams(e.to_string()))?;
        Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, p))
    }
}

/// 落盘容器：头部 + 密文。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VaultFile {
    /// 容器版本
    pub version: u16,
    /// KDF 参数
    pub kdf: KdfParams,
    /// salt（十六进制小写）
    pub salt_hex: String,
    /// nonce（十六进制小写）
    pub nonce_hex: String,
    /// 密文（十六进制小写，含 GCM tag）
    pub ciphertext_hex: String,
}

impl VaultFile {
    /// 序列化为 JSON 文本（便于版本演进与人工排查；机密性由密文保证）。
    pub fn to_json(&self) -> SecResult<String> {
        serde_json::to_string_pretty(self).map_err(|e| SecError::Io(e.to_string()))
    }

    /// 从 JSON 文本读回。
    pub fn from_json(s: &str) -> SecResult<Self> {
        serde_json::from_str(s).map_err(|e| SecError::BadHeader(e.to_string()))
    }

    /// 当前版本。
    pub fn new_version() -> u16 {
        VAULT_VERSION
    }

    /// 检查版本号。
    pub fn check_version(&self) -> SecResult<()> {
        if self.version != VAULT_VERSION {
            return Err(SecError::UnsupportedVersion(self.version));
        }
        Ok(())
    }
}

/// 把明文缓冲打包成容器字节流。
///
/// `aad` 由调用方提供（通常是目标列表等元数据）；salt/nonce 每次重新随机。
pub fn seal(passphrase: &str, plaintext: &[u8], kdf: KdfParams) -> SecResult<Vec<u8>> {
    if passphrase.is_empty() {
        return Err(SecError::EmptyPassphrase);
    }
    kdf.validate()?;

    let mut salt = [0u8; SALT_LEN];
    let mut nonce = [0u8; NONCE_LEN];
    crate::fill_random(&mut salt)?;
    crate::fill_random(&mut nonce)?;

    let mut header = [0u8; VAULT_HEADER_LEN];
    header[0..4].copy_from_slice(&VAULT_MAGIC);
    header[4..6].copy_from_slice(&VAULT_VERSION.to_le_bytes());
    header[8] = KDF_ARGON2ID;
    header[9] = CIPHER_AES256GCM;
    header[12..16].copy_from_slice(&kdf.m_cost_kib.to_le_bytes());
    header[16..20].copy_from_slice(&kdf.t_cost.to_le_bytes());
    header[20..24].copy_from_slice(&kdf.lanes.to_le_bytes());
    header[24..40].copy_from_slice(&salt);
    header[40..52].copy_from_slice(&nonce);

    let key = derive_key(passphrase, &salt, kdf)?;
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key));
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad: &header,
            },
        )
        .map_err(|_| SecError::CipherFailed)?;

    let mut out = Vec::with_capacity(VAULT_HEADER_LEN + ct.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// 从容器字节流还原明文。头部被篡改（含 KDF 降级）时返回 [`SecError::CipherFailed`]。
pub fn open(passphrase: &str, blob: &[u8]) -> SecResult<Vec<u8>> {
    if passphrase.is_empty() {
        return Err(SecError::EmptyPassphrase);
    }
    if blob.len() < VAULT_HEADER_LEN + TAG_LEN {
        return Err(SecError::BadHeader(
            "container shorter than header+tag".into(),
        ));
    }
    let header = &blob[..VAULT_HEADER_LEN];
    if header[0..4] != VAULT_MAGIC {
        return Err(SecError::BadHeader("magic mismatch".into()));
    }
    let version = u16::from_le_bytes([header[4], header[5]]);
    if version != VAULT_VERSION {
        return Err(SecError::UnsupportedVersion(version));
    }
    if header[8] != KDF_ARGON2ID {
        return Err(SecError::BadHeader("unknown kdf id".into()));
    }
    if header[9] != CIPHER_AES256GCM {
        return Err(SecError::BadHeader("unknown cipher id".into()));
    }

    let kdf = KdfParams {
        m_cost_kib: u32::from_le_bytes([header[12], header[13], header[14], header[15]]),
        t_cost: u32::from_le_bytes([header[16], header[17], header[18], header[19]]),
        lanes: u32::from_le_bytes([header[20], header[21], header[22], header[23]]),
    };
    // 参数也要过一遍区间校验，避免头部被换成超小 m_cost。
    kdf.validate()?;

    let salt = &header[24..40];
    let nonce = &header[40..52];
    let key = derive_key(passphrase, salt, kdf)?;
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key));
    cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: &blob[VAULT_HEADER_LEN..],
                aad: header,
            },
        )
        .map_err(|_| SecError::CipherFailed)
}

/// Argon2id 派生 32 字节密钥。
fn derive_key(passphrase: &str, salt: &[u8], kdf: KdfParams) -> SecResult<[u8; 32]> {
    let a = kdf.argon2()?;
    let mut key = [0u8; 32];
    a.hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|e| SecError::CipherInit(e.to_string()))?;
    Ok(key)
}

/// 加密落盘的可选实现。
///
/// 数据只在内存里以明文形态存在；[`CredentialVault::flush`] 才整体加密写盘。
/// 落盘内容是「目标 → 口令」的 JSON，再经 [`seal`] 包一层。
pub struct EncryptedFileVault {
    inner: MemoryVault,
    passphrase: SecretString,
    kdf: KdfParams,
    path: Option<std::path::PathBuf>,
    dirty: bool,
}

impl EncryptedFileVault {
    /// 构造一个不绑定路径的加密保险箱（`flush` 前须 [`EncryptedFileVault::with_path`]）。
    pub fn new(passphrase: &str) -> SecResult<Self> {
        if passphrase.is_empty() {
            return Err(SecError::EmptyPassphrase);
        }
        Ok(EncryptedFileVault {
            inner: MemoryVault::new(),
            passphrase: SecretString::new(passphrase),
            kdf: KdfParams::default(),
            path: None,
            dirty: false,
        })
    }

    /// 覆盖 KDF 参数（测试用轻量参数）。
    pub fn with_kdf(mut self, kdf: KdfParams) -> SecResult<Self> {
        kdf.validate()?;
        self.kdf = kdf;
        Ok(self)
    }

    /// 绑定落盘路径。
    pub fn with_path(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// 当前绑定的路径。
    pub fn path(&self) -> Option<&std::path::Path> {
        self.path.as_deref()
    }

    /// 从文件加载到内存。
    pub fn load(path: impl AsRef<std::path::Path>, passphrase: &str) -> SecResult<Self> {
        let path = path.as_ref();
        let raw = std::fs::read(path).map_err(|e| SecError::Io(e.to_string()))?;
        let mut v = EncryptedFileVault::new(passphrase)?.with_path(path);
        let json = open(passphrase, &raw)?;
        v.kdf = read_kdf(&raw)?;
        let entries: Vec<(CredentialTarget, String)> =
            serde_json::from_slice(&json).map_err(|e| SecError::BadHeader(e.to_string()))?;
        for (t, pw) in entries {
            v.inner.insert(t, Credential::password(&pw))?;
        }
        v.dirty = false;
        Ok(v)
    }

    /// 加密写盘。使用「写临时文件 + 原子替换」，避免半截文件毁掉保险箱。
    pub fn flush(&mut self) -> SecResult<()> {
        let path = self
            .path
            .clone()
            .ok_or_else(|| SecError::Io("vault path not set".into()))?;
        let entries = self.inner.snapshot();
        let plain = serde_json::to_vec(&entries).map_err(|e| SecError::Io(e.to_string()))?;
        let blob = seal(self.passphrase.expose(), &plain, self.kdf)?;

        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, &blob).map_err(|e| SecError::Io(e.to_string()))?;
        restrict_permissions(&tmp)?;
        std::fs::rename(&tmp, &path).map_err(|e| SecError::Io(e.to_string()))?;
        self.dirty = false;
        Ok(())
    }

    /// 是否有未落盘的改动。
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
}

/// 从容器字节流读回 KDF 参数。
fn read_kdf(blob: &[u8]) -> SecResult<KdfParams> {
    if blob.len() < VAULT_HEADER_LEN {
        return Err(SecError::BadHeader("container shorter than header".into()));
    }
    Ok(KdfParams {
        m_cost_kib: u32::from_le_bytes([blob[12], blob[13], blob[14], blob[15]]),
        t_cost: u32::from_le_bytes([blob[16], blob[17], blob[18], blob[19]]),
        lanes: u32::from_le_bytes([blob[20], blob[21], blob[22], blob[23]]),
    })
}

/// 收紧文件权限到 0600（Unix）；Windows 交给 ACL 默认值。
#[cfg(unix)]
fn restrict_permissions(path: &std::path::Path) -> SecResult<()> {
    use std::os::unix::fs::PermissionsExt;
    let perm = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(path, perm).map_err(|e| SecError::Io(e.to_string()))
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &std::path::Path) -> SecResult<()> {
    Ok(())
}

impl CredentialVault for EncryptedFileVault {
    fn insert(&mut self, target: CredentialTarget, cred: Credential) -> SecResult<()> {
        self.inner.insert(target, cred)?;
        self.dirty = true;
        Ok(())
    }

    fn get(&self, target: &CredentialTarget) -> SecResult<&Credential> {
        self.inner.get(target)
    }

    fn remove(&mut self, target: &CredentialTarget) -> SecResult<bool> {
        let r = self.inner.remove(target)?;
        if r {
            self.dirty = true;
        }
        Ok(r)
    }

    fn list(&self) -> Vec<CredentialTarget> {
        self.inner.list()
    }

    fn clear(&mut self) {
        self.inner.clear();
        self.dirty = true;
    }

    fn persists(&self) -> bool {
        true
    }

    fn flush(&mut self) -> SecResult<()> {
        EncryptedFileVault::flush(self)
    }
}

impl fmt::Debug for EncryptedFileVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncryptedFileVault")
            .field("entries", &self.inner.len())
            .field("path", &self.path)
            .field("dirty", &self.dirty)
            .finish()
    }
}

/// 平台凭据库的抽象。三个平台各自实现，接口在这里定死。
///
/// 约定：
/// - `store`：已存在则覆盖；返回最终写入的目标串。
/// - `fetch`：不存在返回 [`SecError::NotFound`]，后端不可用返回 [`SecError::PlatformUnavailable`]。
/// - `list`：只返回 rusttsc 前缀的条目，不枚举用户其他凭据。
pub trait PlatformCredentialStore {
    /// 后端名称，用于日志。
    fn backend_name(&self) -> &'static str;

    /// 写入凭据。
    fn store(&mut self, target: &CredentialTarget, cred: &Credential) -> SecResult<()>;

    /// 读取凭据。
    fn fetch(&self, target: &CredentialTarget) -> SecResult<Credential>;

    /// 删除凭据，返回是否命中。
    fn erase(&mut self, target: &CredentialTarget) -> SecResult<bool>;

    /// 列出本进程写入过的目标。
    fn list(&self) -> SecResult<Vec<CredentialTarget>>;

    /// 后端当前是否可用。
    fn is_available(&self) -> bool;
}

/// 平台后端桩。
///
/// 各平台真实实现见 `crate::vault::platform`；本结构用于在不支持的目标上保持接口可编译，
/// 或在测试中替代真实后端。所有操作返回 [`SecError::PlatformUnavailable`]。
#[derive(Debug, Clone, Copy, Default)]
pub struct PlatformStub {
    /// 汇报给日志的后端名
    pub name: &'static str,
}

impl PlatformStub {
    /// 以给定名字构造。
    pub fn new(name: &'static str) -> Self {
        PlatformStub { name }
    }
}

impl PlatformCredentialStore for PlatformStub {
    fn backend_name(&self) -> &'static str {
        self.name
    }

    fn store(&mut self, _t: &CredentialTarget, _c: &Credential) -> SecResult<()> {
        Err(SecError::PlatformUnavailable(self.name.to_string()))
    }

    fn fetch(&self, _t: &CredentialTarget) -> SecResult<Credential> {
        Err(SecError::PlatformUnavailable(self.name.to_string()))
    }

    fn erase(&mut self, _t: &CredentialTarget) -> SecResult<bool> {
        Err(SecError::PlatformUnavailable(self.name.to_string()))
    }

    fn list(&self) -> SecResult<Vec<CredentialTarget>> {
        Err(SecError::PlatformUnavailable(self.name.to_string()))
    }

    fn is_available(&self) -> bool {
        false
    }
}

/// 平台后端：Windows Credential Manager / macOS Keychain / Linux Secret Service。
///
/// 真实后端尚未接入平台 SDK，当前一律返回 [`PlatformStub`]；接口已定死，
/// 接入时只需替换本模块内的构造实现，不动调用方。
pub mod platform {
    use super::{CredentialTarget, PlatformCredentialStore, PlatformStub};

    /// Windows 后端名。
    pub const WINDOWS_BACKEND: &str = "Windows Credential Manager";
    /// macOS 后端名。
    pub const MACOS_BACKEND: &str = "macOS Keychain";
    /// Linux 后端名。
    pub const LINUX_BACKEND: &str = "Linux Secret Service";
    /// 未知平台后端名。
    pub const UNKNOWN_BACKEND: &str = "unsupported platform";

    /// 返回当前目标平台的凭据库后端。未接入前一律是桩。
    ///
    /// Windows 用 `CredWriteW`/`CredReadW`，macOS 用 `SecItemAdd`/`SecItemCopyMatching`
    /// （`kSecClassGenericPassword`），Linux 用 Secret Service 的 `org.freedesktop.secrets`
    /// D-Bus 接口。三者都把 [`CredentialTarget::key`] 当账户名，`purpose` 当服务名。
    pub fn backend() -> PlatformStub {
        #[cfg(windows)]
        {
            PlatformStub::new(WINDOWS_BACKEND)
        }
        #[cfg(target_os = "macos")]
        {
            PlatformStub::new(MACOS_BACKEND)
        }
        #[cfg(target_os = "linux")]
        {
            PlatformStub::new(LINUX_BACKEND)
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            PlatformStub::new(UNKNOWN_BACKEND)
        }
    }

    /// 该平台是否存在已接入的后端。
    pub fn is_implemented() -> bool {
        false
    }

    /// 后端是否声明可用。
    pub fn available() -> bool {
        let b = backend();
        b.is_available()
    }

    /// 校验目标能被后端接受。
    pub fn check_target(t: &CredentialTarget) -> crate::error::SecResult<()> {
        t.validate()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tgt() -> CredentialTarget {
        CredentialTarget::new("host.example", "alice", "rdp")
    }

    #[test]
    fn memory_vault_roundtrip() {
        let mut v = MemoryVault::new();
        v.insert(tgt(), Credential::password("s3cret")).unwrap();
        assert_eq!(v.get(&tgt()).unwrap().expose(), "s3cret");
        assert_eq!(v.len(), 1);
        assert!(!v.persists());
    }

    #[test]
    fn memory_vault_missing_is_not_found() {
        let v = MemoryVault::new();
        match v.get(&tgt()) {
            Err(SecError::NotFound(k)) => assert!(k.contains("alice")),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn memory_vault_insert_overwrites() {
        let mut v = MemoryVault::new();
        v.insert(tgt(), Credential::password("old")).unwrap();
        v.insert(tgt(), Credential::password("new")).unwrap();
        assert_eq!(v.get(&tgt()).unwrap().expose(), "new");
        assert_eq!(v.len(), 1);
    }

    #[test]
    fn memory_vault_remove_and_clear() {
        let mut v = MemoryVault::new();
        v.insert(tgt(), Credential::password("x")).unwrap();
        assert!(v.remove(&tgt()).unwrap());
        assert!(!v.remove(&tgt()).unwrap());
        v.insert(tgt(), Credential::password("y")).unwrap();
        v.insert(
            CredentialTarget::new("h2", "bob", "gw"),
            Credential::password("z"),
        )
        .unwrap();
        assert_eq!(v.list().len(), 2);
        assert!(v.len() == 2);
        v.clear();
        assert!(v.is_empty());
        assert_eq!(v.list().len(), 0);
    }

    #[test]
    fn target_key_is_stable_and_ordered() {
        let a = CredentialTarget::new("h", "u", "rdp");
        assert_eq!(a.key(), "rusttsc:rdp:h:u");
        assert_eq!(a.to_string(), "rdp/u@h");
        // 不同 purpose 不冲突
        let b = CredentialTarget::new("h", "u", "gw");
        assert_ne!(a.key(), b.key());
    }

    #[test]
    fn target_validation_rejects_empty_fields() {
        assert!(CredentialTarget::new("", "u", "rdp").validate().is_err());
        assert!(CredentialTarget::new("h", "  ", "rdp").validate().is_err());
        assert!(CredentialTarget::new("h", "u", "").validate().is_err());
        assert!(CredentialTarget::new("h\nx", "u", "rdp")
            .validate()
            .is_err());
        assert!(tgt().validate().is_ok());
    }

    #[test]
    fn credential_debug_does_not_leak() {
        let c = Credential::password("VerySecretPassw0rd");
        let d = format!("{c:?}");
        assert!(!d.contains("VerySecretPassw0rd"), "debug leaked: {d}");
        assert!(d.contains("redacted"), "debug should mark redaction: {d}");
    }

    #[test]
    fn credential_zeroize_now() {
        let mut c = Credential::password("wipe-me");
        assert_eq!(c.len(), 7);
        c.zeroize_now();
        assert!(c.expose().is_empty() || c.expose().chars().all(|ch| ch == '\0'));
        assert_eq!(c.len(), 7, "length preserved after zeroize");
    }

    #[test]
    fn credential_prompt_only_has_no_password() {
        let c = Credential::prompt_only();
        assert!(c.prompt);
        assert!(c.is_empty());
    }

    #[test]
    fn credential_eq_is_content_based() {
        let a = Credential::password("same");
        let b = Credential::password("same");
        let c = Credential::password("diff");
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn seal_open_roundtrip() {
        let blob = seal("pw", b"hello vault", KdfParams::test_fast()).unwrap();
        assert_eq!(&blob[0..4], &VAULT_MAGIC);
        assert!(blob.len() >= VAULT_HEADER_LEN + TAG_LEN);
        let out = open("pw", &blob).unwrap();
        assert_eq!(out, b"hello vault");
    }

    #[test]
    fn seal_rejects_empty_passphrase() {
        assert!(matches!(
            seal("", b"x", KdfParams::test_fast()),
            Err(SecError::EmptyPassphrase)
        ));
        let blob = seal("pw", b"x", KdfParams::test_fast()).unwrap();
        assert!(matches!(open("", &blob), Err(SecError::EmptyPassphrase)));
    }

    #[test]
    fn open_rejects_wrong_passphrase() {
        let blob = seal("right", b"secret", KdfParams::test_fast()).unwrap();
        assert!(matches!(open("wrong", &blob), Err(SecError::CipherFailed)));
    }

    #[test]
    fn open_rejects_tampered_kdf_params() {
        // 参数在 AAD 内，改了就必须认证失败，防 KDF 降级。
        let mut blob = seal("pw", b"secret", KdfParams::test_fast()).unwrap();
        blob[12] = 0x01; // 拉低 m_cost
        let r = open("pw", &blob);
        assert!(
            matches!(r, Err(SecError::CipherFailed) | Err(SecError::KdfParams(_))),
            "got {r:?}"
        );
    }

    #[test]
    fn open_rejects_tampered_ciphertext() {
        let mut blob = seal("pw", b"secret payload", KdfParams::test_fast()).unwrap();
        let last = blob.len() - 1;
        blob[last] ^= 0xFF;
        assert!(matches!(open("pw", &blob), Err(SecError::CipherFailed)));
    }

    #[test]
    fn open_rejects_bad_magic_and_version() {
        let mut blob = seal("pw", b"x", KdfParams::test_fast()).unwrap();
        blob[0] = b'X';
        match open("pw", &blob) {
            Err(SecError::BadHeader(m)) => assert!(m.contains("magic")),
            other => panic!("expected bad magic, got {other:?}"),
        }

        let mut blob2 = seal("pw", b"x", KdfParams::test_fast()).unwrap();
        blob2[4] = 0x09;
        match open("pw", &blob2) {
            Err(SecError::UnsupportedVersion(v)) => assert_eq!(v, 9),
            other => panic!("expected version error, got {other:?}"),
        }
    }

    #[test]
    fn open_rejects_short_container() {
        match open("pw", &[0u8; 10]) {
            Err(SecError::BadHeader(m)) => assert!(m.contains("shorter")),
            other => panic!("expected header error, got {other:?}"),
        }
    }

    #[test]
    fn seal_is_non_deterministic() {
        // 每次 salt/nonce 都重新随机，同一明文两次密文不同。
        let a = seal("pw", b"same", KdfParams::test_fast()).unwrap();
        let b = seal("pw", b"same", KdfParams::test_fast()).unwrap();
        assert_ne!(a, b);
        assert_eq!(open("pw", &a).unwrap(), open("pw", &b).unwrap());
    }

    #[test]
    fn kdf_params_validation() {
        assert!(KdfParams::test_fast().validate().is_ok());
        assert!(KdfParams::default().validate().is_ok());
        let bad = KdfParams {
            m_cost_kib: 16,
            ..KdfParams::test_fast()
        };
        assert!(matches!(bad.validate(), Err(SecError::KdfParams(_))));
        let bad2 = KdfParams {
            lanes: 0,
            ..KdfParams::test_fast()
        };
        assert!(matches!(bad2.validate(), Err(SecError::KdfParams(_))));
        let bad3 = KdfParams {
            lanes: 999,
            ..KdfParams::test_fast()
        };
        assert!(matches!(bad3.validate(), Err(SecError::KdfParams(_))));
    }

    #[test]
    fn client_supplied_kdf_is_rejected() {
        // 调用方不能传一个弱 KDF 参数糊过去。
        let weak = KdfParams {
            m_cost_kib: 1,
            t_cost: 1,
            lanes: 1,
        };
        assert!(seal("pw", b"x", weak).is_err());
    }

    #[test]
    fn encrypted_file_vault_disk_roundtrip() {
        let dir = std::env::temp_dir().join(format!("rusttsc-vault-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("creds.vault");

        let mut v = EncryptedFileVault::new("master-key")
            .unwrap()
            .with_kdf(KdfParams::test_fast())
            .unwrap()
            .with_path(&path);
        v.insert(tgt(), Credential::password("disk-secret"))
            .unwrap();
        assert!(v.is_dirty());
        assert!(v.persists());
        v.flush().unwrap();
        assert!(!v.is_dirty());

        // 落盘内容不得出现明文口令。
        let raw = std::fs::read(&path).unwrap();
        let raw_as_lossy = String::from_utf8_lossy(&raw);
        assert!(!raw_as_lossy.contains("disk-secret"), "plaintext on disk!");
        assert!(!raw_as_lossy.contains("alice"), "target leaked on disk!");

        let re = EncryptedFileVault::load(&path, "master-key").unwrap();
        assert_eq!(re.get(&tgt()).unwrap().expose(), "disk-secret");
        assert!(!re.is_dirty());
        assert_eq!(re.list().len(), 1);

        // 错误口令必须读不出来（自动回滚：不用 fallback）。
        assert!(EncryptedFileVault::load(&path, "wrong-key").is_err());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn encrypted_file_vault_remove_and_clear_persist() {
        let dir = std::env::temp_dir().join(format!("rusttsc-vault2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("c.vault");
        let mut v = EncryptedFileVault::new("k")
            .unwrap()
            .with_kdf(KdfParams::test_fast())
            .unwrap()
            .with_path(&path);
        v.insert(tgt(), Credential::password("a")).unwrap();
        v.flush().unwrap();
        assert!(v.remove(&tgt()).unwrap());
        v.flush().unwrap();
        let re = EncryptedFileVault::load(&path, "k").unwrap();
        assert!(re.list().is_empty());

        v.insert(tgt(), Credential::password("b")).unwrap();
        v.clear();
        v.flush().unwrap();
        let re2 = EncryptedFileVault::load(&path, "k").unwrap();
        assert!(re2.list().is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn encrypted_file_vault_flush_without_path_fails() {
        let mut v = EncryptedFileVault::new("k").unwrap();
        match v.flush() {
            Err(SecError::Io(m)) => assert!(m.contains("path")),
            other => panic!("expected io error, got {other:?}"),
        }
    }

    #[test]
    fn encrypted_file_vault_debug_hides_secrets() {
        let mut v = EncryptedFileVault::new("master-passphrase").unwrap();
        v.insert(tgt(), Credential::password("hidden")).unwrap();
        let d = format!("{v:?}");
        assert!(!d.contains("hidden"));
        assert!(!d.contains("master-passphrase"));
        assert!(d.contains("entries"));
    }

    #[test]
    fn vault_file_json_roundtrip_and_version() {
        let vf = VaultFile {
            version: VaultFile::new_version(),
            kdf: KdfParams::test_fast(),
            salt_hex: "00ff".into(),
            nonce_hex: "11".into(),
            ciphertext_hex: "22".into(),
        };
        let j = vf.to_json().unwrap();
        let back = VaultFile::from_json(&j).unwrap();
        assert_eq!(vf, back);
        assert!(back.check_version().is_ok());

        let old = VaultFile { version: 99, ..vf };
        assert!(matches!(
            old.check_version(),
            Err(SecError::UnsupportedVersion(99))
        ));
    }

    #[test]
    fn platform_stub_is_unavailable_but_well_formed() {
        let mut s = PlatformStub::new("test backend");
        assert_eq!(s.backend_name(), "test backend");
        assert!(!s.is_available());
        assert!(matches!(
            s.store(&tgt(), &Credential::password("x")),
            Err(SecError::PlatformUnavailable(_))
        ));
        assert!(matches!(
            s.fetch(&tgt()),
            Err(SecError::PlatformUnavailable(_))
        ));
        assert!(matches!(
            s.erase(&tgt()),
            Err(SecError::PlatformUnavailable(_))
        ));
        assert!(s.list().is_err());
    }

    #[test]
    fn platform_selector_names_the_right_backend() {
        let b = platform::backend();
        #[cfg(windows)]
        assert_eq!(b.backend_name(), platform::WINDOWS_BACKEND);
        #[cfg(target_os = "macos")]
        assert_eq!(b.backend_name(), platform::MACOS_BACKEND);
        #[cfg(target_os = "linux")]
        assert_eq!(b.backend_name(), platform::LINUX_BACKEND);
        assert!(!platform::is_implemented());
        assert!(!platform::available());
        assert!(platform::check_target(&tgt()).is_ok());
    }

    #[test]
    fn memory_vault_can_stand_in_for_platform_store() {
        // 平台桩不可用时，调用方可以退回内存实现，接口一致。
        fn store_one<S: CredentialVault>(s: &mut S) -> SecResult<()> {
            s.insert(tgt(), Credential::password("via-trait"))?;
            Ok(())
        }
        let mut m = MemoryVault::new();
        store_one(&mut m).unwrap();
        assert_eq!(m.get(&tgt()).unwrap().expose(), "via-trait");
    }
}
