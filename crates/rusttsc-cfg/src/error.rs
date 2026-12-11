//! 配置层错误类型。
//!
//! 所有公开接口返回 `CfgError`；`SignError` 单独一层，便于签名校验区分失败阶段。

use std::fmt;
use std::path::PathBuf;

/// 配置层错误。
#[derive(Debug, thiserror::Error)]
pub enum CfgError {
    /// .rdp 文件行格式非法
    #[error("rdp file line {line}: {msg}")]
    BadLine { line: usize, msg: String },
    /// .rdp 文件读取失败
    #[error("rdp file io {path}: {src}")]
    Io {
        path: PathBuf,
        #[source]
        src: std::io::Error,
    },
    /// .rdp 文件编码非法（UTF-8 / UTF-16LE 都不是）
    #[error("rdp file encoding not recognised")]
    BadEncoding,
    /// 键值无法解析为目标类型
    #[error("key '{key}': cannot parse '{raw}' as {want}")]
    BadValue {
        key: String,
        raw: String,
        want: &'static str,
    },
    /// 设置冲突
    #[error("conflict: {0}")]
    Conflict(String),
    /// 范围越界
    #[error("out of range: {field}={value} (allowed {allowed})")]
    OutOfRange {
        field: &'static str,
        value: i64,
        allowed: &'static str,
    },
    /// 必填项缺失
    #[error("missing required: {0}")]
    Missing(&'static str),
    /// 命令行解析失败
    #[error("cli: {0}")]
    Cli(String),
    /// 注册表读取失败
    #[error("registry {path}\\{value}: {src}")]
    Registry {
        path: String,
        value: String,
        #[source]
        src: std::io::Error,
    },
    /// 签名相关失败
    #[error(transparent)]
    Sign(#[from] SignError),
}

/// 签名校验/生成的失败阶段。
///
/// 阶段名与 mstsc 的诊断串一一对应，便于对照排查。
#[derive(Debug, Clone)]
pub enum SignError {
    /// 第 1 步：文件里没有 signature 字段
    NoSignatureField,
    /// 第 2 步：signature 字段类型不是 s
    WrongSignatureType,
    /// 第 3 步：signature 字段为空或解码后长度不足 12 字节
    SignatureTooShort { got: usize },
    /// 第 3 步：base64 解码失败
    BadBase64(String),
    /// 第 4 步：头部版本不是 1
    BadSignatureVersion { got: u32 },
    /// 第 5 步：文件里没有 signscope 字段
    NoSignScopeField,
    /// 第 6 步：signscope 字段为空
    EmptySignScope,
    /// 第 7 步：signscope 声明的项在文件里找不到
    ScopeFieldMissing(String),
    /// 第 7 步：signscope 与文件内容不一致
    ScopeMismatch,
    /// 第 8 步：强制保护设置缺失
    MandatoryMissing(String),
    /// 第 8 步：强制保护设置为空
    MandatoryEmpty(String),
    /// 第 9 步：密码学校验失败
    BadSignature,
    /// 第 10 步：已签名文件里出现超出 signscope 的保护设置改写
    OverrideOfProtectedKey(String),
    /// 第 11 步：证书链构建失败
    BadCertificateChain(String),
    /// 第 12 步：证书指纹不在可信列表内
    UntrustedPublisher { thumbprint: String },
    /// CMS 结构非法
    BadCms(String),
    /// 编码/序列化失败
    Encode(String),
}

impl fmt::Display for SignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SignError::NoSignatureField => write!(f, "RDP file signature is missing"),
            SignError::WrongSignatureType => write!(f, "RDP file signature has a wrong type"),
            SignError::SignatureTooShort { got } => {
                write!(f, "too few bytes in signature: {got}")
            }
            SignError::BadBase64(e) => write!(f, "Base64StringToBinary failed: {e}"),
            SignError::BadSignatureVersion { got } => {
                write!(f, "invalid signature version: {got}")
            }
            SignError::NoSignScopeField => write!(f, "SignScope field not found in store"),
            SignError::EmptySignScope => write!(f, "Empty signscope field"),
            SignError::ScopeFieldMissing(k) => {
                write!(f, "Field in SignScope not found in store: {k}")
            }
            SignError::ScopeMismatch => {
                write!(f, "Settings in signscope and file do not match up")
            }
            SignError::MandatoryMissing(k) => {
                write!(f, "Mandatory sensitive setting not present: {k}")
            }
            SignError::MandatoryEmpty(k) => {
                write!(f, "Mandatory sensitive setting empty: {k}")
            }
            SignError::BadSignature => write!(f, "Signature verification failed"),
            SignError::OverrideOfProtectedKey(k) => write!(
                f,
                "Attempted override of sensitive settings for signed file: {k}"
            ),
            SignError::BadCertificateChain(e) => write!(f, "ValidateCertificate failed: {e}"),
            SignError::UntrustedPublisher { thumbprint } => {
                write!(f, "publisher not trusted: {thumbprint}")
            }
            SignError::BadCms(e) => write!(f, "invalid CMS structure: {e}"),
            SignError::Encode(e) => write!(f, "encode failed: {e}"),
        }
    }
}

impl std::error::Error for SignError {}

/// 签名校验的 12 个阶段序号，用于返回「失败在第几步」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SignStage {
    /// 取签名
    SignatureField = 1,
    /// 类型检查
    SignatureType = 2,
    /// 长度检查
    SignatureLength = 3,
    /// 版本检查
    SignatureVersion = 4,
    /// 取 signscope
    SignScopePresence = 5,
    /// 范围非空检查
    SignScopeNonEmpty = 6,
    /// 逐项比对
    SignScopeMatch = 7,
    /// 必填保护设置
    MandatorySettings = 8,
    /// 密码学校验
    Crypto = 9,
    /// 防篡改
    ProtectedOverride = 10,
    /// 证书链
    CertificateChain = 11,
    /// 信任策略
    TrustPolicy = 12,
}

impl SignError {
    /// 该错误对应的校验阶段。
    pub fn stage(&self) -> SignStage {
        match self {
            SignError::NoSignatureField => SignStage::SignatureField,
            SignError::WrongSignatureType => SignStage::SignatureType,
            SignError::SignatureTooShort { .. } | SignError::BadBase64(_) => {
                SignStage::SignatureLength
            }
            SignError::BadSignatureVersion { .. } => SignStage::SignatureVersion,
            SignError::NoSignScopeField => SignStage::SignScopePresence,
            SignError::EmptySignScope => SignStage::SignScopeNonEmpty,
            SignError::ScopeFieldMissing(_) | SignError::ScopeMismatch => SignStage::SignScopeMatch,
            SignError::MandatoryMissing(_) | SignError::MandatoryEmpty(_) => {
                SignStage::MandatorySettings
            }
            SignError::BadSignature | SignError::BadCms(_) | SignError::Encode(_) => {
                SignStage::Crypto
            }
            SignError::OverrideOfProtectedKey(_) => SignStage::ProtectedOverride,
            SignError::BadCertificateChain(_) => SignStage::CertificateChain,
            SignError::UntrustedPublisher { .. } => SignStage::TrustPolicy,
        }
    }
}

/// 配置层结果别名。
pub type CfgResult<T> = Result<T, CfgError>;
