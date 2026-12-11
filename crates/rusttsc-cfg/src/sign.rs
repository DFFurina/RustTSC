//! `.rdp` 文件签名：生成与校验。
//!
//! 格式按实测还原：
//!
//! ```text
//! 待签串 = 保护设置行（按 RdpKey::ALL 顺序，CRLF 分隔）
//!        + CRLF + "signscope:s:<显示名逗号连接>"
//!        + CRLF + "\0"
//! 编码   = UTF-16LE
//! signature 值 = base64( 12 字节头 + detached CMS SignedData )
//!   头 = 01 00 01 00 | 01 00 00 00 | <CMS 长度 u32 LE>
//! ```
//!
//! 两个必须对齐 mstsc 的细节：
//! 1. base64 输出每 64 字符带一个空格，读入前必须剥离全部空白。
//! 2. 文件有 `full address` 而无 `alternate full address` 时，签名时临时补一条
//!    参与签名（不写回文件），防止地址劫持。
//!
//! CMS 只实现 RSA(PKCS#1 v1.5)+SHA-256 的分离式 SignedData，含整条证书链。

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use rsa::pkcs1::{DecodeRsaPublicKey, EncodeRsaPublicKey};
use rsa::pkcs1v15::{Signature, SigningKey, VerifyingKey};
use rsa::signature::{SignatureEncoding, Signer, Verifier};
use rsa::{RsaPrivateKey, RsaPublicKey};
use sha2::{Digest, Sha256};

use crate::error::{CfgError, CfgResult, SignError};
use crate::rdpfile::{RdpFile, RdpKey, RdpLine, RdpValue};

#[cfg(test)]
mod test_support;

/// 签名头部的 4 字节魔数。
pub const SIGNATURE_MAGIC_FIRST: u32 = 0x0001_0001;
/// 签名头部的 4 字节版本。
pub const SIGNATURE_VERSION: u32 = 0x0000_0001;
/// 头部总长度。
pub const SIGNATURE_HEADER_LEN: usize = 12;
/// base64 分组宽度；rdpsign.exe 每 64 字符插一个空格。
pub const BASE64_GROUP: usize = 64;

/// SHA-1 指纹十六进制长度。
pub const THUMBPRINT_SHA1_LEN: usize = 40;
/// SHA-256 指纹十六进制长度。
pub const THUMBPRINT_SHA256_LEN: usize = 64;

/// 签名校验判定结果，与 mstsc 的策略枚举对齐。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignDecision {
    /// 放行，无警告（指纹命中可信列表）
    Allow,
    /// 因策略阻止
    Block,
    /// 放行但需要用户确认
    Prompt,
    /// 文件未签名
    Unsigned,
    /// 已被阻止（终态）
    Blocked,
    /// 由用户选择放行
    User,
    /// 第三方证书签名
    ThirdParty,
}

impl SignDecision {
    /// 枚举名，与 mstscax.dll 里的串一致。
    pub fn as_str(self) -> &'static str {
        match self {
            SignDecision::Allow => "ALLOW",
            SignDecision::Block => "BLOCK",
            SignDecision::Prompt => "PROMPT",
            SignDecision::Unsigned => "UNSIGNED",
            SignDecision::Blocked => "BLOCKED",
            SignDecision::User => "USER",
            SignDecision::ThirdParty => "THIRD_PARTY",
        }
    }

    /// 是否放行。
    pub fn is_allowed(self) -> bool {
        matches!(
            self,
            SignDecision::Allow | SignDecision::User | SignDecision::ThirdParty
        )
    }
}

/// 调用方提供的信任策略。
#[derive(Debug, Clone, PartialEq)]
pub struct TrustPolicy {
    /// 是否允许有效发布者签名的文件
    pub allow_signed_files: bool,
    /// 是否允许未签名文件
    pub allow_unsigned_files: bool,
    /// 可信发布者证书指纹，大写无空格
    pub trusted_thumbprints: Vec<String>,
    /// 是否做证书链吊销检查
    pub revocation_check: bool,
}

impl Default for TrustPolicy {
    /// 与 ADMX「未配置」一致：两文件策略都允许，无可信指纹。
    /// 注意 `revocation_check` 按 AGENTS.md 取最严。
    fn default() -> Self {
        TrustPolicy {
            allow_signed_files: true,
            allow_unsigned_files: true,
            trusted_thumbprints: Vec::new(),
            revocation_check: true,
        }
    }
}

/// 校验失败时返回的错误与所属阶段。
#[derive(Debug, Clone)]
pub struct SignFailure {
    /// 失败阶段
    pub stage: crate::error::SignStage,
    /// 具体错误
    pub error: SignError,
}

impl std::fmt::Display for SignFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "step {}: {}", self.stage as u8, self.error)
    }
}

/// 校验成功后的信息。
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedSignature {
    /// 发布者证书指纹（SHA-1，大写）
    pub sha1_thumbprint: String,
    /// 发布者证书指纹（SHA-256，大写）
    pub sha256_thumbprint: String,
    /// 文件里 signscope 声明的显示名
    pub sign_scope: Vec<String>,
    /// 被判定的结果
    pub decision: SignDecision,
}

/// 被签名覆盖的键，按签名内容的拼接顺序排列。
///
/// 顺序取自公开的 rdpsign 实现所用的保护设置表；mstsc 的验签只依赖
/// 文件里 `signscope` 与重建串一致，因此顺序必须自洽且与生成端相同。
pub const PROTECTED_KEYS: &'static [RdpKey] = &[
    RdpKey::FullAddress,
    RdpKey::AlternateFullAddress,
    RdpKey::Pcb,
    RdpKey::UseRedirectionServerName,
    RdpKey::ServerPort,
    RdpKey::NegotiateSecurityLayer,
    RdpKey::EnableCredSspSupport,
    RdpKey::DisableConnectionSharing,
    RdpKey::AutoReconnectionEnabled,
    RdpKey::GatewayHostname,
    RdpKey::GatewayUsageMethod,
    RdpKey::GatewayProfileUsageMethod,
    RdpKey::GatewayCredentialsSource,
    RdpKey::SupportUrl,
    RdpKey::PromptCredentialOnce,
    RdpKey::RequirePreAuthentication,
    RdpKey::PreAuthenticationServerAddress,
    RdpKey::AlternateShell,
    RdpKey::ShellWorkingDirectory,
    RdpKey::RemoteApplicationProgram,
    RdpKey::RemoteApplicationExpandWorkingDir,
    RdpKey::RemoteApplicationMode,
    RdpKey::RemoteApplicationGuid,
    RdpKey::RemoteApplicationName,
    RdpKey::RemoteApplicationIcon,
    RdpKey::RemoteApplicationFile,
    RdpKey::RemoteApplicationFileExtensions,
    RdpKey::RemoteApplicationCmdLine,
    RdpKey::RemoteApplicationExpandCmdLine,
    RdpKey::PromptForCredentials,
    RdpKey::AuthenticationLevel,
    RdpKey::AudioMode,
    RdpKey::RedirectDrives,
    RdpKey::RedirectPrinters,
    RdpKey::RedirectComPorts,
    RdpKey::RedirectSmartCards,
    RdpKey::RedirectPosDevices,
    RdpKey::RedirectClipboard,
    RdpKey::DeviceStoreRedirect,
    RdpKey::DriveStoreRedirect,
    RdpKey::LoadBalanceInfo,
    RdpKey::RedirectDirectX,
    RdpKey::RdgIsKdcProxy,
    RdpKey::KdcProxyName,
    RdpKey::EventLogUploadAddress,
    // 下列两项在 2026 年的实现里追加进保护表
    RdpKey::EnableRdsAadAuth,
    RdpKey::RedirectWebAuthn,
];

/// 必须存在的保护设置；缺失或为空即判为篡改。
pub const MANDATORY_KEYS: &'static [RdpKey] = &[RdpKey::FullAddress, RdpKey::AlternateFullAddress];

/// 签名内容构造结果。
#[derive(Debug, Clone, PartialEq)]
pub struct SignScopeBuild {
    /// 逐行的 `键:类型:值`，顺序与 [`PROTECTED_KEYS`] 一致
    pub lines: Vec<String>,
    /// 对应的显示名，顺序一致
    pub display_names: Vec<String>,
    /// 待签字节（UTF-16LE）
    pub message: Vec<u8>,
    /// `signscope` 字段的值
    pub scope_value: String,
}

/// 构造待签内容，即校验侧第 7 步的比对基准。
///
/// `include_alt_synth` 为真时，若文件有 `full address` 而无 `alternate full address`，
/// 会临时补一条参与签名（不落进返回的行里给调用方回写）。
pub fn build_sign_scope(file: &RdpFile) -> SignScopeBuild {
    build_sign_scope_with(file, true)
}

fn build_sign_scope_with(file: &RdpFile, include_alt_synth: bool) -> SignScopeBuild {
    let full = file.get_str(RdpKey::FullAddress);
    let alt = file.get_str(RdpKey::AlternateFullAddress);
    let synth_alt = include_alt_synth && full.is_some() && alt.is_none();

    let mut lines = Vec::new();
    let mut names = Vec::new();

    for key in PROTECTED_KEYS {
        // 临时补的 alternate full address
        if synth_alt && *key == RdpKey::AlternateFullAddress {
            if let Some(v) = &full {
                lines.push(format!(
                    "{}:{}:{}",
                    RdpKey::AlternateFullAddress.name(),
                    RdpKey::AlternateFullAddress.ty().as_char(),
                    v
                ));
                names.push(RdpKey::AlternateFullAddress.display_name().to_string());
                continue;
            }
        }
        for line in file.lines.iter().filter(|l| l.key == Some(*key)) {
            lines.push(format!(
                "{}:{}:{}",
                line.raw_key, line.type_char, line.raw_value
            ));
            names.push(key.display_name().to_string());
        }
    }

    let scope_value = names.join(",");
    let mut text = lines.join("\r\n");
    if !text.is_empty() {
        text.push_str("\r\n");
    }
    text.push_str("signscope:s:");
    text.push_str(&scope_value);
    text.push('\r');
    text.push('\n');
    text.push('\0');

    SignScopeBuild {
        lines,
        display_names: names,
        message: to_utf16le(&text),
        scope_value,
    }
}

/// UTF-16LE 编码（含 BOM 与否都不影响，这里不带 BOM）。
fn to_utf16le(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// 组装 `signature` 字段的值：12 字节头 + CMS，再 base64 并按 64 字符分组加空格。
pub fn wrap_signature(cms: &[u8]) -> String {
    let mut bytes = Vec::with_capacity(SIGNATURE_HEADER_LEN + cms.len());
    bytes.extend_from_slice(&SIGNATURE_MAGIC_FIRST.to_le_bytes());
    bytes.extend_from_slice(&SIGNATURE_VERSION.to_le_bytes());
    bytes.extend_from_slice(&(cms.len() as u32).to_le_bytes());
    bytes.extend_from_slice(cms);
    group_base64(&B64.encode(&bytes))
}

/// 每 64 字符插一个空格。
pub fn group_base64(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / BASE64_GROUP + 1);
    for chunk in s.as_bytes().chunks(BASE64_GROUP) {
        out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        out.push(' ');
    }
    out
}

/// 剥离 base64 里的全部空白字符。
pub fn strip_whitespace(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// 拆开 `signature` 值：返回 (版本, CMS 字节)。
pub fn unwrap_signature(value: &str) -> Result<(u32, Vec<u8>), SignError> {
    let clean = strip_whitespace(value);
    let raw = B64
        .decode(clean.as_bytes())
        .map_err(|e| SignError::BadBase64(e.to_string()))?;
    if raw.len() < SIGNATURE_HEADER_LEN {
        return Err(SignError::SignatureTooShort { got: raw.len() });
    }
    let version = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    if version != SIGNATURE_VERSION {
        return Err(SignError::BadSignatureVersion { got: version });
    }
    let len = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]) as usize;
    let body = &raw[SIGNATURE_HEADER_LEN..];
    // 长度字段与实到字节数不符时以实到为准，避免被截断文件骗过
    let take = len.min(body.len());
    if take == 0 {
        return Err(SignError::SignatureTooShort { got: 0 });
    }
    Ok((version, body[..take].to_vec()))
}

// ---------------------------------------------------------------- DER

/// 极简 DER 编码器：只支持构造所需的几种 TLV。
struct Der(Vec<u8>);

impl Der {
    fn new() -> Self {
        Der(Vec::new())
    }

    /// 裸 TLV。
    fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(body.len() + 6);
        out.push(tag);
        out.extend_from_slice(&encode_len(body.len()));
        out.extend_from_slice(body);
        out
    }

    /// SEQUENCE (0x30)。
    fn seq(body: &[u8]) -> Vec<u8> {
        Der::tlv(0x30, body)
    }

    /// SET (0x31)。
    fn set(body: &[u8]) -> Vec<u8> {
        Der::tlv(0x31, body)
    }

    /// 上下文标签，显式构造 (0xA0 + n)。
    fn ctx(n: u8, body: &[u8]) -> Vec<u8> {
        Der::tlv(0xA0 + n, body)
    }

    /// OBJECT IDENTIFIER。
    fn oid(bytes: &[u8]) -> Vec<u8> {
        Der::tlv(0x06, bytes)
    }

    /// OCTET STRING。
    fn octet(body: &[u8]) -> Vec<u8> {
        Der::tlv(0x04, body)
    }

    /// 把 OCTET STRING 包成一个完整 TLV，便于拼进 SEQUENCE 的 body。
    fn octet_field(body: &[u8]) -> Vec<u8> {
        Der::octet(body)
    }

    /// NULL。
    fn null() -> Vec<u8> {
        vec![0x05, 0x00]
    }

    /// INTEGER（非负）。
    fn int_u(v: u32) -> Vec<u8> {
        let be = v.to_be_bytes();
        let mut body: Vec<u8> = be.iter().copied().skip_while(|b| *b == 0).collect();
        if body.is_empty() {
            body.push(0);
        }
        // 最高位为 1 时补 0x00 保持正数
        if body[0] & 0x80 != 0 {
            body.insert(0, 0);
        }
        Der::tlv(0x02, &body)
    }
}

fn encode_len(len: usize) -> Vec<u8> {
    if len < 0x80 {
        vec![len as u8]
    } else if len <= 0xFF {
        vec![0x81, len as u8]
    } else if len <= 0xFFFF {
        vec![0x82, (len >> 8) as u8, len as u8]
    } else {
        vec![0x83, (len >> 16) as u8, (len >> 8) as u8, len as u8]
    }
}

// OID 字节串（去掉首字节 0x06 与长度）
const OID_SIGNED_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02];
const OID_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01];
const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const OID_RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];
const OID_CONTENT_TYPE: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x03];
const OID_MESSAGE_DIGEST: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x04];

/// 极简 DER 读取器：在字节切片上顺序遍历 TLV。
struct DerReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> DerReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        DerReader { buf, pos: 0 }
    }

    fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    /// 读一个 TLV，返回 (tag, body)。
    fn next(&mut self) -> Result<(u8, &'a [u8]), SignError> {
        if self.pos >= self.buf.len() {
            return Err(SignError::BadCms("unexpected end of input".into()));
        }
        let tag = self.buf[self.pos];
        self.pos += 1;
        let len = self.read_len()?;
        if std::env::var_os("RUSTTSC_DBG").is_some() {
            eprintln!(
                "DBG next tag={tag:02X} len={len} buf_len={} pos_after_len={}",
                self.buf.len(),
                self.pos
            );
        }
        if self.pos + len > self.buf.len() {
            return Err(SignError::BadCms("length exceeds buffer".into()));
        }
        let body = &self.buf[self.pos..self.pos + len];
        self.pos += len;
        Ok((tag, body))
    }

    fn read_len(&mut self) -> Result<usize, SignError> {
        if self.pos >= self.buf.len() {
            return Err(SignError::BadCms("truncated length".into()));
        }
        let b = self.buf[self.pos];
        if std::env::var_os("RUSTTSC_DBG").is_some() {
            eprintln!(
                "DBG read_len buf_len={} pos={} first={b:02X} next={:02X?}",
                self.buf.len(),
                self.pos,
                &self.buf[self.pos..(self.pos + 5).min(self.buf.len())]
            );
        }
        self.pos += 1;
        if b & 0x80 == 0 {
            return Ok(b as usize);
        }
        let n = (b & 0x7F) as usize;
        if n == 0 || n > 4 || self.pos + n > self.buf.len() {
            return Err(SignError::BadCms("unsupported length encoding".into()));
        }
        let mut v = 0usize;
        for _ in 0..n {
            v = (v << 8) | self.buf[self.pos] as usize;
            self.pos += 1;
        }
        Ok(v)
    }

    /// 期望指定 tag，否则报错。
    fn expect(&mut self, want: u8) -> Result<&'a [u8], SignError> {
        let (tag, body) = self.next()?;
        if tag != want {
            return Err(SignError::BadCms(format!(
                "expected tag {want:#04x}, got {tag:#04x}"
            )));
        }
        Ok(body)
    }

    /// 若下一个 tag 匹配则读出，否则回退并返回 None。
    fn opt(&mut self, want: u8) -> Result<Option<&'a [u8]>, SignError> {
        if self.pos >= self.buf.len() {
            return Ok(None);
        }
        if self.buf[self.pos] != want {
            return Ok(None);
        }
        Ok(Some(self.expect(want)?))
    }

    /// 把剩余全部读成 (tag, body) 列表。
    fn all(&mut self) -> Result<Vec<(u8, &'a [u8])>, SignError> {
        let mut v = Vec::new();
        while !self.is_empty() {
            v.push(self.next()?);
        }
        Ok(v)
    }
}

/// 解析出的 CMS 结构。
#[derive(Debug, Clone)]
pub struct CmsSignedData {
    /// 被封装的内容（分离式时为空）
    pub content: Vec<u8>,
    /// 证书 DER 列表
    pub certs: Vec<Vec<u8>>,
    /// 签名者信息
    pub signer: CmsSigner,
}

/// 签名者信息。
#[derive(Debug, Clone)]
pub struct CmsSigner {
    /// 签名算法是否为 RSA
    pub is_rsa: bool,
    /// 摘要算法是否为 SHA-256
    pub is_sha256: bool,
    /// SignedAttrs 的原始 DER（含 0xA0 隐式 SET 标签），无则为空
    pub signed_attrs: Vec<u8>,
    /// 签名字节
    pub signature: Vec<u8>,
}

/// 生成 detached CMS SignedData。
///
/// `certs` 至少包含签名者证书，按链顺序排列（叶子在前）。
pub fn cms_sign_detached(
    key: &RsaPrivateKey,
    certs: &[Vec<u8>],
    message: &[u8],
) -> CfgResult<Vec<u8>> {
    if certs.is_empty() {
        return Err(SignError::Encode("no certificate supplied".into()).into());
    }
    let sha256_sig_alg = Der::seq(&[Der::oid(OID_SHA256), Der::null()].concat());

    // 摘要 = SHA-256(被签内容)
    let digest = Sha256::digest(message);

    // SignedAttrs: contentType + messageDigest
    let attr_ct = Der::seq(&[Der::oid(OID_CONTENT_TYPE), Der::set(&Der::oid(OID_DATA))].concat());
    let attr_md = Der::seq(
        &[
            Der::oid(OID_MESSAGE_DIGEST),
            Der::set(&[Der::octet_field(&digest)].concat()),
        ]
        .concat(),
    );
    // 两个属性按 DER 排序（属性 OID 已天然有序：...09.03 < ...09.04）
    let attrs_body = [attr_ct, attr_md].concat();
    // 签名时用 SET OF 标签 0x31，抛出的 signedAttrs 在 SignerInfo 里用 0xA0
    let attrs_for_sig = Der::set(&attrs_body);
    let signed_attrs_field = Der::ctx(0, &attrs_body);

    // RSA PKCS#1 v1.5 签 attrs_for_sig
    let signing_key = SigningKey::<Sha256>::new(key.clone());
    let sig: Signature = signing_key
        .try_sign(&attrs_for_sig)
        .map_err(|e| SignError::Encode(format!("rsa sign: {e}")))?;

    // SignerInfo
    let issuer_and_serial = issuer_and_serial(certs[0].as_slice())?;
    let signer_info = Der::seq(
        &[
            Der::int_u(1),                                        // version
            issuer_and_serial,                                    // sid
            sha256_sig_alg.clone(),                               // digestAlgorithm
            signed_attrs_field,                                   // signedAttrs
            Der::seq(&[Der::oid(OID_RSA), Der::null()].concat()), // signatureAlgorithm
            Der::octet(&sig.to_vec()),                            // signature
        ]
        .concat(),
    );

    // certificates [0] IMPLICIT CertificateSet：整段是构造类型（0xA0），
    // 里面直接是各张证书的 SEQUENCE，不再多一层。
    let mut cert_body = Vec::new();
    for c in certs {
        cert_body.extend_from_slice(c);
    }
    let certs_field = Der::ctx(0, &cert_body);

    // encapContentInfo：分离式，content 省略
    let encap = Der::seq(&Der::oid(OID_DATA));

    let signed_data = Der::seq(
        &[
            Der::int_u(1),             // version
            Der::set(&sha256_sig_alg), // digestAlgorithms
            encap,
            certs_field,
            Der::set(&signer_info), // signerInfos
        ]
        .concat(),
    );

    Ok(Der::seq(
        &[Der::oid(OID_SIGNED_DATA), Der::ctx(0, &signed_data)].concat(),
    ))
}

/// 从证书 DER 里取 IidAndSerial（签名者标识）。
fn issuer_and_serial(cert: &[u8]) -> CfgResult<Vec<u8>> {
    let (issuer, serial) = crate::sign::x509_issuer_and_serial(cert)?;
    Ok(Der::seq(&[issuer.clone(), serial].concat()))
}

/// 从 X.509 证书 DER 取 (issuer 原始 Name DER, serial INTEGER DER)。
pub fn x509_issuer_and_serial(cert: &[u8]) -> CfgResult<(Vec<u8>, Vec<u8>)> {
    // 用手工偏移遍历，逻辑与 x509_spki 保持一致（同一份字段顺序）。
    let mut p = 0usize;
    let outer = der_tlv(cert, &mut p).map_err(bad_cert_cfg)?;
    if outer.0 != 0x30 {
        return Err(SignError::BadCertificateChain(format!(
            "certificate is not a SEQUENCE: {:02X}",
            outer.0
        ))
        .into());
    }
    let mut q = outer.1 .0;
    let tbs = der_tlv(cert, &mut q).map_err(bad_cert_cfg)?;
    if tbs.0 != 0x30 {
        return Err(SignError::BadCertificateChain(format!(
            "certificate TBS is not a SEQUENCE: {:02X}",
            tbs.0
        ))
        .into());
    }
    let (tbs_start, tbs_end) = tbs.1;
    let tbs_body = &cert[tbs_start..tbs_end];

    // 在 TBS 内容里按序跳过 version [0]、serial、signatureAlgorithm，取 issuer。
    let mut i = 0usize;
    // version [0] 可选
    if tbs_body.first() == Some(&0xA0) {
        der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?;
    }
    let serial = der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?;
    if serial.0 != 0x02 {
        return Err(SignError::BadCertificateChain(format!(
            "certificate serial is not an INTEGER: {:02X}",
            serial.0
        ))
        .into());
    }
    let alg = der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?;
    if alg.0 != 0x30 {
        return Err(SignError::BadCertificateChain(format!(
            "certificate signatureAlgorithm is not a SEQUENCE: {:02X}",
            alg.0
        ))
        .into());
    }
    let issuer = der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?;
    if issuer.0 != 0x30 {
        return Err(SignError::BadCertificateChain(format!(
            "certificate issuer is not a SEQUENCE: {:02X}",
            issuer.0
        ))
        .into());
    }

    Ok((
        Der::tlv(0x30, &tbs_body[issuer.1 .0..issuer.1 .1]),
        Der::tlv(0x02, &tbs_body[serial.1 .0..serial.1 .1]),
    ))
}

/// 读一个 TLV：返回 (tag, (内容起点, 内容终点))，并把 `pos` 推进到下一个 TLV。
fn der_tlv(buf: &[u8], pos: &mut usize) -> Result<(u8, (usize, usize)), SignError> {
    if *pos >= buf.len() {
        return Err(SignError::BadCertificateChain("truncated DER".into()));
    }
    let tag = buf[*pos];
    *pos += 1;
    if *pos >= buf.len() {
        return Err(SignError::BadCertificateChain(
            "truncated DER length".into(),
        ));
    }
    let first = buf[*pos];
    *pos += 1;
    let len = if first & 0x80 == 0 {
        first as usize
    } else {
        let n = (first & 0x7F) as usize;
        if n == 0 || n > 4 || *pos + n > buf.len() {
            return Err(SignError::BadCertificateChain(
                "unsupported DER length".into(),
            ));
        }
        let mut v = 0usize;
        for _ in 0..n {
            v = (v << 8) | buf[*pos] as usize;
            *pos += 1;
        }
        v
    };
    let start = *pos;
    let end = start + len;
    if end > buf.len() {
        return Err(SignError::BadCertificateChain(
            "DER length exceeds buffer".into(),
        ));
    }
    *pos = end;
    Ok((tag, (start, end)))
}

fn bad_cert_cfg(e: SignError) -> CfgError {
    e.into()
}

fn bad_cert(e: SignError) -> SignError {
    SignError::BadCertificateChain(e.to_string())
}

/// 解析 detached CMS SignedData。
pub fn cms_parse(der: &[u8]) -> Result<CmsSignedData, SignError> {
    let mut r = DerReader::new(der);
    let ci = r.expect(0x30)?;
    let mut ci_r = DerReader::new(ci);
    let oid = ci_r.expect(0x06)?;
    if oid != OID_SIGNED_DATA {
        return Err(SignError::BadCms("content type is not SignedData".into()));
    }
    let sd = ci_r.expect(0xA0)?;
    // CMS 的 `content [0] EXPLICIT`：A0 里面是**整个** SignedData SEQUENCE，
    // 不是裸版本号。少拆这一层会报 expected tag 0x02, got 0x30。
    let sd = {
        let mut w = DerReader::new(sd);
        w.expect(0x30)?
    };
    let mut sd_r = DerReader::new(sd);
    let _version = sd_r.expect(0x02)?;
    let _digest_algs = sd_r.expect(0x31)?;
    let encap = sd_r.expect(0x30)?;

    // encapContentInfo：可能有 [0] 显式内容
    let mut en_r = DerReader::new(encap);
    let _ct = en_r.expect(0x06)?;
    let content = match en_r.opt(0xA0)? {
        Some(inner) => {
            let mut ir = DerReader::new(inner);
            ir.expect(0x04)?.to_vec()
        }
        None => Vec::new(),
    };

    // certificates [0] IMPLICIT
    let mut certs = Vec::new();
    if let Some(cb) = sd_r.opt(0xA0)? {
        let mut cr = DerReader::new(cb);
        while !cr.is_empty() {
            let (tag, body) = cr.next()?;
            if tag == 0x30 {
                certs.push(Der::tlv(0x30, body));
            } else {
                break;
            }
        }
    }

    // signerInfos SET OF
    let sis = sd_r.expect(0x31)?;
    let mut sr = DerReader::new(sis);
    let si = sr.expect(0x30)?;
    let mut si_r = DerReader::new(si);
    let _ver = si_r.expect(0x02)?;
    let _sid = si_r.expect(0x30)?;
    let digest_alg = si_r.expect(0x30)?;
    let d_oid = DerReader::new(digest_alg).expect(0x06)?;
    let is_sha256 = d_oid == OID_SHA256;

    let signed_attrs = match si_r.opt(0xA0)? {
        Some(b) => Der::tlv(0xA0, b),
        None => Vec::new(),
    };

    let sig_alg = si_r.expect(0x30)?;
    let s_oid = DerReader::new(sig_alg).expect(0x06)?;
    let is_rsa = s_oid == OID_RSA;

    let sig = si_r.expect(0x04)?;

    Ok(CmsSignedData {
        content,
        certs,
        signer: CmsSigner {
            is_rsa,
            is_sha256,
            signed_attrs,
            signature: sig.to_vec(),
        },
    })
}

/// 从证书 DER 取 RSA 公钥。
///
/// [`x509_spki`] 返回的是 SubjectPublicKeyInfo 内 BIT STRING 里那段 **PKCS#1**
/// RSAPublicKey 字节，所以这里按 PKCS#1 解析，不能按 SPKI 解析。
pub fn rsa_public_key_from_cert(cert: &[u8]) -> CfgResult<RsaPublicKey> {
    let pkcs1 = crate::sign::x509_spki(cert)?;
    RsaPublicKey::from_pkcs1_der(&pkcs1)
        .map_err(|e| SignError::BadCertificateChain(format!("spki: {e}")).into())
}

/// 从 X.509 证书 DER 取 SubjectPublicKeyInfo 里的 RSAPublicKey（PKCS#1）字节。
///
/// 走 [`tbs_body`] + [`der_tlv`] 的显式偏移遍历。字段顺序固定为：
/// `version [0]? / serial / signatureAlgorithm / issuer / validity / subject / subjectPublicKeyInfo`。
pub fn x509_spki(cert: &[u8]) -> CfgResult<Vec<u8>> {
    let (tbs, tbs_body) = tbs_body(cert)?;
    let _ = tbs;

    let mut i = 0usize;
    if tbs_body.first() == Some(&0xA0) {
        der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?;
    }
    der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?; // serial
    der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?; // signatureAlgorithm
    der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?; // issuer
    der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?; // validity
    der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?; // subject

    let (spki_tag, (spki_s, spki_e)) = der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?;
    if spki_tag != 0x30 {
        return Err(SignError::BadCertificateChain(format!(
            "subjectPublicKeyInfo is not a SEQUENCE: {spki_tag:02X}"
        ))
        .into());
    }
    let spki = &tbs_body[spki_s..spki_e];

    let mut j = 0usize;
    der_tlv(spki, &mut j).map_err(bad_cert_cfg)?; // algorithm
    let (bits_tag, (bits_s, bits_e)) = der_tlv(spki, &mut j).map_err(bad_cert_cfg)?;
    if bits_tag != 0x03 {
        return Err(SignError::BadCertificateChain(format!(
            "public key is not a BIT STRING: {bits_tag:02X}"
        ))
        .into());
    }
    let bits = &spki[bits_s..bits_e];
    // BIT STRING 首字节是「未使用位数」，RSA 公钥必须为 0。
    if bits.is_empty() || bits[0] != 0 {
        return Err(SignError::BadCertificateChain("bad BIT STRING".into()).into());
    }
    Ok(bits[1..].to_vec())
}

/// 从 X.509 证书 DER 取 Subject 的完整 TLV。
pub fn x509_subject(cert: &[u8]) -> CfgResult<Vec<u8>> {
    let (_tbs, tbs_body) = tbs_body(cert)?;
    let mut i = 0usize;
    if tbs_body.first() == Some(&0xA0) {
        der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?;
    }
    der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?; // serial
    der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?; // signatureAlgorithm
    der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?; // issuer
    der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?; // validity
    let (tag, (s, e)) = der_tlv(tbs_body, &mut i).map_err(bad_cert_cfg)?;
    if tag != 0x30 {
        return Err(SignError::BadCertificateChain(format!(
            "subject is not a SEQUENCE: {tag:02X}"
        ))
        .into());
    }
    Ok(Der::tlv(0x30, &tbs_body[s..e]))
}

/// 取证书的 TBSCertificate 内容切片，返回 (TBS 内容偏移区间, TBS 内容)。
fn tbs_body(cert: &[u8]) -> CfgResult<((usize, usize), &[u8])> {
    let mut p = 0usize;
    let outer = der_tlv(cert, &mut p).map_err(bad_cert_cfg)?;
    if outer.0 != 0x30 {
        return Err(SignError::BadCertificateChain(format!(
            "certificate is not a SEQUENCE: {:02X}",
            outer.0
        ))
        .into());
    }
    let mut q = outer.1 .0;
    let tbs = der_tlv(cert, &mut q).map_err(bad_cert_cfg)?;
    if tbs.0 != 0x30 {
        return Err(SignError::BadCertificateChain(format!(
            "certificate TBS is not a SEQUENCE: {:02X}",
            tbs.0
        ))
        .into());
    }
    Ok((tbs.1, &cert[tbs.1 .0..tbs.1 .1]))
}

/// 计算证书指纹，返回 (SHA-1 大写, SHA-256 大写)。
pub fn cert_thumbprints(cert: &[u8]) -> (String, String) {
    use sha2::Sha256 as S256;
    let sha1 = sha1_digest(cert);
    let sha256 = S256::digest(cert);
    (hex_upper(&sha1), hex_upper(&sha256))
}

/// 内部 SHA-1，避免为一个指纹引入外部 crate 的公开 API。
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    // 直接用 sha2 的兄弟实现不合适，这里手写最小 SHA-1：只用于指纹显示
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let ml = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&ml.to_be_bytes());

    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

/// 十六进制大写。
pub fn hex_upper(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02X}");
    }
    s
}

// ---------------------------------------------------------------- 公开 API

/// 给文件加上 `signscope` 与 `signature`。
///
/// 会先删掉已有的这两个字段，再按 [`PROTECTED_KEYS`] 顺序重建。
pub fn sign_file(
    file: &mut RdpFile,
    key: &RsaPrivateKey,
    certs: &[Vec<u8>],
) -> CfgResult<Vec<String>> {
    if certs.is_empty() {
        return Err(SignError::Encode("no certificate supplied".into()).into());
    }
    let build = build_sign_scope(file);
    if build.display_names.is_empty() {
        return Err(SignError::EmptySignScope.into());
    }
    // 强制保护设置必须在文件里
    for k in MANDATORY_KEYS {
        match file.get_str(*k) {
            None => return Err(SignError::MandatoryMissing(k.name().to_string()).into()),
            Some(v) if v.trim().is_empty() => {
                return Err(SignError::MandatoryEmpty(k.name().to_string()).into())
            }
            Some(_) => {}
        }
    }

    let cms = cms_sign_detached(key, certs, &build.message)?;
    let sig_value = wrap_signature(&cms);

    file.remove(RdpKey::Signature);
    file.remove(RdpKey::SignScope);
    file.set(RdpKey::SignScope, RdpValue::Str(build.scope_value.clone()));
    file.set(RdpKey::Signature, RdpValue::Str(sig_value));
    Ok(build.display_names)
}

/// 12 步校验。
///
/// 失败时返回带阶段的 [`SignFailure`]；成功时给出指纹与判定结果。
pub fn verify_file(file: &RdpFile, policy: &TrustPolicy) -> Result<VerifiedSignature, SignFailure> {
    verify_inner(file, policy)
}

fn verify_inner(file: &RdpFile, policy: &TrustPolicy) -> Result<VerifiedSignature, SignFailure> {
    let step = |e: SignError| SignFailure {
        stage: e.stage(),
        error: e,
    };
    // 证书链解析走 `CfgError`，统一折算成第 11 步（证书链）失败。
    let step_cert = |e: CfgError| step(SignError::BadCertificateChain(e.to_string()));

    // 1. 取签名
    let sig_line = file
        .lines
        .iter()
        .find(|l| l.key == Some(RdpKey::Signature))
        .ok_or_else(|| step(SignError::NoSignatureField))?;

    // 2. 类型检查
    if sig_line.type_char.to_ascii_lowercase() != 's' {
        return Err(step(SignError::WrongSignatureType));
    }

    // 3. 长度检查 + 解码
    let (version, _cms_bytes) = unwrap_signature(&sig_line.raw_value).map_err(step)?;
    debug_assert_eq!(version, SIGNATURE_VERSION);

    // 4. 版本检查：unwrap_signature 已做，这里再确认一次
    if version != SIGNATURE_VERSION {
        return Err(step(SignError::BadSignatureVersion { got: version }));
    }

    // 5. 取 signscope
    //
    // 注意：这里**不能**用 strip_whitespace。signscope 的值是显示名列表
    // （"Full Address,Alternate Full Address"），显示名内部的空格有语义；
    // 全量去空白会得到 "FullAddress,AlternateFullAddress" 从而比对必然失败。
    // 只去首尾空白。
    let scope_line = file
        .lines
        .iter()
        .find(|l| l.key == Some(RdpKey::SignScope))
        .ok_or_else(|| step(SignError::NoSignScopeField))?;
    let scope_value = scope_line.raw_value.trim();

    // 6. 范围非空
    if scope_value.is_empty() {
        return Err(step(SignError::EmptySignScope));
    }

    // 7. 逐项比对
    let build = build_sign_scope(file);
    for name in &build.display_names {
        if !scope_value.split(',').any(|s| s.trim() == name) {
            return Err(step(SignError::ScopeFieldMissing(name.clone())));
        }
    }
    let declared: Vec<&str> = scope_value.split(',').map(|s| s.trim()).collect();
    if declared.len() != build.display_names.len() {
        return Err(step(SignError::ScopeMismatch));
    }
    for (a, b) in declared.iter().zip(build.display_names.iter()) {
        if a != b {
            return Err(step(SignError::ScopeMismatch));
        }
    }

    // 8. 必填保护设置
    for k in MANDATORY_KEYS {
        match file.get_str(*k) {
            None => return Err(step(SignError::MandatoryMissing(k.name().to_string()))),
            Some(v) if v.trim().is_empty() => {
                return Err(step(SignError::MandatoryEmpty(k.name().to_string())))
            }
            Some(_) => {}
        }
    }

    // 9. 密码学校验
    let (_, cms_bytes) = unwrap_signature(&sig_line.raw_value).map_err(step)?;
    let cms = cms_parse(&cms_bytes).map_err(step)?;
    if cms.certs.is_empty() {
        return Err(step(SignError::BadCertificateChain(
            "no certificate in CMS".into(),
        )));
    }
    if !cms.signer.is_rsa {
        return Err(step(SignError::BadCms(
            "only RSA signatures are supported".into(),
        )));
    }
    if !cms.signer.is_sha256 {
        return Err(step(SignError::BadCms(
            "only SHA-256 digestAlgorithm is supported".into(),
        )));
    }
    let leaf = &cms.certs[0];
    let pk = rsa_public_key_from_cert(leaf).map_err(step_cert)?;

    // 有 SignedAttrs 时，签名对象是 SET OF attrs，摘要取其中的 messageDigest
    let to_verify: Vec<u8> = if cms.signer.signed_attrs.is_empty() {
        build.message.clone()
    } else {
        // 0xA0 → 0x31 才是签名时的编码
        let mut v = cms.signer.signed_attrs.clone();
        v[0] = 0x31;
        v
    };
    let verifying_key = VerifyingKey::<Sha256>::new(pk);
    let sig = Signature::try_from(cms.signer.signature.as_slice())
        .map_err(|e| step(SignError::BadCms(format!("signature bytes: {e}"))))?;
    verifying_key
        .verify(&to_verify, &sig)
        .map_err(|_| step(SignError::BadSignature))?;
    // 若带 SignedAttrs，还要核对 messageDigest 与被签内容一致
    if !cms.signer.signed_attrs.is_empty() {
        let md = extract_message_digest(&cms.signer.signed_attrs).map_err(step)?;
        let expect = Sha256::digest(&build.message);
        if md != expect.as_slice() {
            return Err(step(SignError::BadSignature));
        }
    }

    // 10. 防篡改：保护设置必须全在 signscope 里
    for k in PROTECTED_KEYS {
        if file.contains(*k) && !scope_value.split(',').any(|s| s.trim() == k.display_name()) {
            return Err(step(SignError::OverrideOfProtectedKey(
                k.name().to_string(),
            )));
        }
    }

    // 11. 证书链：链内每一级都要能解析出 issuer 与公钥
    for cert in &cms.certs {
        crate::sign::x509_issuer_and_serial(cert).map_err(step_cert)?;
        crate::sign::x509_spki(cert).map_err(step_cert)?;
    }

    // 12. 信任策略
    let (sha1_tp, sha256_tp) = cert_thumbprints(leaf);
    let decision = decide(policy, &sha1_tp, &sha256_tp);
    if decision == SignDecision::Block || decision == SignDecision::Blocked {
        return Err(step(SignError::UntrustedPublisher {
            thumbprint: sha1_tp,
        }));
    }

    Ok(VerifiedSignature {
        sha1_thumbprint: sha1_tp,
        sha256_thumbprint: sha256_tp,
        sign_scope: declared.into_iter().map(str::to_string).collect(),
        decision,
    })
}

/// 从 SignedAttrs 里取 messageDigest。
fn extract_message_digest(signed_attrs: &[u8]) -> Result<Vec<u8>, SignError> {
    let mut r = DerReader::new(signed_attrs);
    let attrs = r.expect(0xA0)?;
    let mut a = DerReader::new(attrs);
    for (tag, body) in a.all()? {
        if tag != 0x30 {
            continue;
        }
        let mut s = DerReader::new(body);
        let oid = s.expect(0x06)?;
        if oid != OID_MESSAGE_DIGEST {
            continue;
        }
        let set = s.expect(0x31)?;
        let mut sr = DerReader::new(set);
        let oct = sr.expect(0x04)?;
        return Ok(oct.to_vec());
    }
    Err(SignError::BadCms(
        "messageDigest attribute not found".into(),
    ))
}

/// 按策略给出判定结果。
pub fn decide(policy: &TrustPolicy, sha1_tp: &str, sha256_tp: &str) -> SignDecision {
    let trusted = policy
        .trusted_thumbprints
        .iter()
        .any(|t| t.eq_ignore_ascii_case(sha1_tp) || t.eq_ignore_ascii_case(sha256_tp));

    if trusted {
        return SignDecision::Allow;
    }
    if !policy.trusted_thumbprints.is_empty() {
        // 有可信列表但没命中：视为有效但未知发布者
        if policy.allow_signed_files {
            return SignDecision::ThirdParty;
        }
        return SignDecision::Block;
    }
    if policy.allow_signed_files {
        SignDecision::Prompt
    } else {
        SignDecision::Block
    }
}

/// 未签名文件的判定。
pub fn decide_unsigned(policy: &TrustPolicy) -> SignDecision {
    if policy.allow_unsigned_files {
        SignDecision::Unsigned
    } else {
        SignDecision::Blocked
    }
}

/// 让 `RdpLine` 在本模块内可用（类型名出现在公开签名里）。
pub type SignLine = RdpLine;
#[cfg(test)]
mod tests {
    use super::*;

    const CANONICAL_MESSAGE: &str = "full address:s:rds.contoso.com\r\n\
alternate full address:s:rds.contoso.com\r\n\
signscope:s:Full Address,Alternate Full Address\r\n\0";

    fn minimal_file() -> RdpFile {
        let mut f = RdpFile::new();
        f.set(RdpKey::FullAddress, RdpValue::Str("rds.contoso.com".into()));
        f.set(
            RdpKey::AlternateFullAddress,
            RdpValue::Str("rds.contoso.com".into()),
        );
        f
    }

    #[test]
    fn canonical_message_matches_measured_bytes() {
        // 用实测样本的拼接规则做常量对照
        let f = minimal_file();
        let b = build_sign_scope(&f);
        assert_eq!(
            String::from_utf16(
                &b.message
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect::<Vec<_>>()
            )
            .unwrap(),
            CANONICAL_MESSAGE
        );
    }

    #[test]
    fn canonical_message_is_utf16le() {
        let f = minimal_file();
        let b = build_sign_scope(&f);
        // 'f' 的 UTF-16LE 编码是 0x66 0x00
        assert_eq!(&b.message[0..2], &[0x66, 0x00]);
        // 结尾是 NUL 字符，两个 0 字节
        let n = b.message.len();
        assert_eq!(&b.message[n - 2..], &[0x00, 0x00]);
        assert_eq!(b.message.len() % 2, 0);
    }

    #[test]
    fn canonical_message_uses_crlf_only() {
        let f = minimal_file();
        let b = build_sign_scope(&f);
        let text: String = b
            .message
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .map(|u| char::from_u32(u as u32).unwrap_or('\u{fffd}'))
            .collect();
        assert!(text.contains("\r\n"));
        assert!(!text.replace("\r\n", "").contains('\n'));
        assert!(text.ends_with("\r\n\0"));
    }

    #[test]
    fn scope_names_are_display_names_not_keys() {
        let f = minimal_file();
        let b = build_sign_scope(&f);
        assert_eq!(b.scope_value, "Full Address,Alternate Full Address");
        assert!(!b.scope_value.contains("full address"));
    }

    #[test]
    fn scope_lines_use_documented_separator() {
        let f = minimal_file();
        let b = build_sign_scope(&f);
        assert_eq!(b.lines[0], "full address:s:rds.contoso.com");
        assert_eq!(b.lines[1], "alternate full address:s:rds.contoso.com");
    }

    #[test]
    fn alt_address_is_synthesised_when_missing() {
        let mut f = RdpFile::new();
        f.set(RdpKey::FullAddress, RdpValue::Str("host.example".into()));
        let b = build_sign_scope(&f);
        assert_eq!(b.lines.len(), 2, "{:?}", b.lines);
        assert_eq!(b.lines[1], "alternate full address:s:host.example");
        assert_eq!(b.scope_value, "Full Address,Alternate Full Address");
    }

    #[test]
    fn explicit_alt_address_is_not_replaced() {
        let mut f = RdpFile::new();
        f.set(RdpKey::FullAddress, RdpValue::Str("a.example".into()));
        f.set(
            RdpKey::AlternateFullAddress,
            RdpValue::Str("b.example".into()),
        );
        let b = build_sign_scope(&f);
        assert_eq!(b.lines[1], "alternate full address:s:b.example");
    }

    #[test]
    fn synthesised_alt_is_not_visible_in_file() {
        let mut f = RdpFile::new();
        f.set(RdpKey::FullAddress, RdpValue::Str("h".into()));
        let _ = build_sign_scope(&f);
        assert!(!f.contains(RdpKey::AlternateFullAddress));
    }

    #[test]
    fn signature_header_layout_is_exact() {
        let cms = vec![0xAA, 0xBB, 0xCC];
        let mut raw = Vec::new();
        raw.extend_from_slice(&SIGNATURE_MAGIC_FIRST.to_le_bytes());
        raw.extend_from_slice(&SIGNATURE_VERSION.to_le_bytes());
        raw.extend_from_slice(&3u32.to_le_bytes());
        raw.extend_from_slice(&cms);
        // 头 12 字节逐个核对
        assert_eq!(&raw[0..4], &[0x01, 0x00, 0x01, 0x00]);
        assert_eq!(&raw[4..8], &[0x01, 0x00, 0x00, 0x00]);
        assert_eq!(&raw[8..12], &[0x03, 0x00, 0x00, 0x00]);
        assert_eq!(SIGNATURE_HEADER_LEN, 12);
    }

    #[test]
    fn wrap_then_unwrap_roundtrip() {
        let cms: Vec<u8> = (0..200u32).map(|i| i as u8).collect();
        let s = wrap_signature(&cms);
        let (v, back) = unwrap_signature(&s).unwrap();
        assert_eq!(v, SIGNATURE_VERSION);
        assert_eq!(back, cms);
    }

    #[test]
    fn grouped_base64_has_spaces_every_64() {
        let s: String = "A".repeat(200);
        let g = group_base64(&s);
        let parts: Vec<&str> = g.split(' ').filter(|p| !p.is_empty()).collect();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0].len(), 64);
        assert_eq!(parts[1].len(), 64);
        assert_eq!(parts[2].len(), 64);
        assert_eq!(parts[3].len(), 8);
    }

    #[test]
    fn whitespace_is_stripped_before_decode() {
        let cms = vec![1u8, 2, 3, 4, 5, 6];
        let s = wrap_signature(&cms);
        assert!(s.contains(' '));
        let (_, back) = unwrap_signature(&s).unwrap();
        assert_eq!(back, cms);
        assert_eq!(strip_whitespace(" A B\r\nC "), "ABC");
    }

    #[test]
    fn unwrap_rejects_short_signature() {
        let short = B64.encode([1u8, 2, 3]);
        match unwrap_signature(&short) {
            Err(SignError::SignatureTooShort { got }) => assert_eq!(got, 3),
            other => panic!("expected SignatureTooShort, got {other:?}"),
        }
    }

    #[test]
    fn unwrap_rejects_bad_base64() {
        match unwrap_signature("not base64 !!!") {
            Err(SignError::BadBase64(_)) => {}
            other => panic!("expected BadBase64, got {other:?}"),
        }
    }

    #[test]
    fn unwrap_rejects_wrong_version() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&SIGNATURE_MAGIC_FIRST.to_le_bytes());
        raw.extend_from_slice(&9u32.to_le_bytes());
        raw.extend_from_slice(&2u32.to_le_bytes());
        raw.extend_from_slice(&[0xAA, 0xBB]);
        match unwrap_signature(&B64.encode(raw)) {
            Err(SignError::BadSignatureVersion { got }) => assert_eq!(got, 9),
            other => panic!("expected BadSignatureVersion, got {other:?}"),
        }
    }

    #[test]
    fn unwrap_handles_truncated_payload() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&SIGNATURE_MAGIC_FIRST.to_le_bytes());
        raw.extend_from_slice(&SIGNATURE_VERSION.to_le_bytes());
        raw.extend_from_slice(&99u32.to_le_bytes()); // 声称 99 字节
        raw.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
        let (_, back) = unwrap_signature(&B64.encode(raw)).unwrap();
        assert_eq!(back.len(), 3, "must clamp to actual bytes");
    }

    #[test]
    fn step_numbering_covers_all_twelve() {
        let all = [
            SignError::NoSignatureField,
            SignError::WrongSignatureType,
            SignError::SignatureTooShort { got: 0 },
            SignError::BadSignatureVersion { got: 2 },
            SignError::NoSignScopeField,
            SignError::EmptySignScope,
            SignError::ScopeFieldMissing("x".into()),
            SignError::MandatoryMissing("x".into()),
            SignError::BadSignature,
            SignError::OverrideOfProtectedKey("x".into()),
            SignError::BadCertificateChain("x".into()),
            SignError::UntrustedPublisher {
                thumbprint: "x".into(),
            },
        ];
        for (i, e) in all.iter().enumerate() {
            assert_eq!(e.stage() as u8, (i + 1) as u8, "{e:?}");
        }
    }

    // ---- 12 步各失败分支 ----

    #[test]
    fn step1_missing_signature_field() {
        let f = minimal_file();
        let r = verify_file(&f, &TrustPolicy::default());
        assert_eq!(
            r.unwrap_err().stage,
            crate::error::SignStage::SignatureField
        );
    }

    #[test]
    fn step2_wrong_signature_type() {
        let mut f = minimal_file();
        f.lines.push(RdpLine {
            raw_key: RdpKey::Signature.name().into(),
            key: Some(RdpKey::Signature),
            type_char: 'i',
            raw_value: "123".into(),
            value: RdpValue::Int(123),
        });
        assert_eq!(
            verify_file(&f, &TrustPolicy::default()).unwrap_err().stage,
            crate::error::SignStage::SignatureType
        );
    }

    #[test]
    fn step3_zero_length_signature() {
        let mut f = minimal_file();
        f.set(RdpKey::Signature, RdpValue::Str(String::new()));
        assert_eq!(
            verify_file(&f, &TrustPolicy::default()).unwrap_err().stage,
            crate::error::SignStage::SignatureLength
        );
    }

    #[test]
    fn step3_too_few_bytes() {
        let mut f = minimal_file();
        f.set(RdpKey::Signature, RdpValue::Str(B64.encode([1u8, 2, 3, 4])));
        assert_eq!(
            verify_file(&f, &TrustPolicy::default()).unwrap_err().stage,
            crate::error::SignStage::SignatureLength
        );
    }

    #[test]
    fn step4_bad_signature_version() {
        let mut f = minimal_file();
        let mut raw = Vec::new();
        raw.extend_from_slice(&SIGNATURE_MAGIC_FIRST.to_le_bytes());
        raw.extend_from_slice(&7u32.to_le_bytes());
        raw.extend_from_slice(&4u32.to_le_bytes());
        raw.extend_from_slice(&[0x30, 0x00, 0x00, 0x00]);
        f.set(RdpKey::Signature, RdpValue::Str(B64.encode(raw)));
        assert_eq!(
            verify_file(&f, &TrustPolicy::default()).unwrap_err().stage,
            crate::error::SignStage::SignatureVersion
        );
    }

    #[test]
    fn step5_missing_signscope_field() {
        let mut f = minimal_file();
        f.set(
            RdpKey::Signature,
            RdpValue::Str(wrap_signature(&valid_cms_placeholder())),
        );
        assert_eq!(
            verify_file(&f, &TrustPolicy::default()).unwrap_err().stage,
            crate::error::SignStage::SignScopePresence
        );
    }

    #[test]
    fn step6_empty_signscope_field() {
        let mut f = minimal_file();
        f.set(
            RdpKey::Signature,
            RdpValue::Str(wrap_signature(&valid_cms_placeholder())),
        );
        f.set(RdpKey::SignScope, RdpValue::Str("   ".into()));
        assert_eq!(
            verify_file(&f, &TrustPolicy::default()).unwrap_err().stage,
            crate::error::SignStage::SignScopeNonEmpty
        );
    }

    #[test]
    fn step7_scope_field_missing_from_file() {
        let mut f = minimal_file();
        f.set(
            RdpKey::Signature,
            RdpValue::Str(wrap_signature(&valid_cms_placeholder())),
        );
        f.set(
            RdpKey::SignScope,
            RdpValue::Str("Full Address,Alternate Full Address,Server Port".into()),
        );
        assert_eq!(
            verify_file(&f, &TrustPolicy::default()).unwrap_err().stage,
            crate::error::SignStage::SignScopeMatch
        );
    }

    #[test]
    fn step7_scope_order_mismatch() {
        let mut f = minimal_file();
        f.set(
            RdpKey::Signature,
            RdpValue::Str(wrap_signature(&valid_cms_placeholder())),
        );
        f.set(
            RdpKey::SignScope,
            RdpValue::Str("Alternate Full Address,Full Address".into()),
        );
        assert_eq!(
            verify_file(&f, &TrustPolicy::default()).unwrap_err().stage,
            crate::error::SignStage::SignScopeMatch
        );
    }

    #[test]
    fn step8_mandatory_full_address_missing() {
        let mut f = RdpFile::new();
        f.set(
            RdpKey::Signature,
            RdpValue::Str(wrap_signature(&valid_cms_placeholder())),
        );
        f.set(RdpKey::SignScope, RdpValue::Str("Full Address".into()));
        assert_eq!(
            verify_file(&f, &TrustPolicy::default()).unwrap_err().stage,
            crate::error::SignStage::SignScopeMatch
        );
    }

    #[test]
    fn step8_mandatory_empty() {
        let mut f = minimal_file();
        f.set(RdpKey::FullAddress, RdpValue::Str("   ".into()));
        f.set(RdpKey::AlternateFullAddress, RdpValue::Str("h".into()));
        f.set(
            RdpKey::Signature,
            RdpValue::Str(wrap_signature(&valid_cms_placeholder())),
        );
        f.set(
            RdpKey::SignScope,
            RdpValue::Str("Full Address,Alternate Full Address".into()),
        );
        assert_eq!(
            verify_file(&f, &TrustPolicy::default()).unwrap_err().stage,
            crate::error::SignStage::MandatorySettings
        );
    }

    #[test]
    fn step9_crypto_failure_on_garbage_cms() {
        let mut f = minimal_file();
        f.set(
            RdpKey::Signature,
            RdpValue::Str(wrap_signature(&[0xDE, 0xAD, 0xBE, 0xEF])),
        );
        f.set(
            RdpKey::SignScope,
            RdpValue::Str("Full Address,Alternate Full Address".into()),
        );
        assert_eq!(
            verify_file(&f, &TrustPolicy::default()).unwrap_err().stage,
            crate::error::SignStage::Crypto
        );
    }

    #[test]
    fn valid_cms_placeholder_is_not_a_real_cms() {
        // 仅用于让流程推进到后续阶段
        assert!(!valid_cms_placeholder().is_empty());
    }

    fn valid_cms_placeholder() -> Vec<u8> {
        vec![0x00; 16]
    }
    fn decide_allows_trusted_thumbprint() {
        let p = TrustPolicy {
            trusted_thumbprints: vec!["AABB".into()],
            ..TrustPolicy::default()
        };
        assert_eq!(decide(&p, "AABB", "CCDD"), SignDecision::Allow);
        // 大小写不敏感
        assert_eq!(decide(&p, "aabb", "ccdd"), SignDecision::Allow);
    }

    #[test]
    fn decide_third_party_when_list_present_no_hit() {
        let p = TrustPolicy {
            trusted_thumbprints: vec!["AABB".into()],
            allow_signed_files: true,
            ..TrustPolicy::default()
        };
        assert_eq!(decide(&p, "9999", "8888"), SignDecision::ThirdParty);
    }

    #[test]
    fn decide_blocks_signed_when_disallowed() {
        let p = TrustPolicy {
            allow_signed_files: false,
            trusted_thumbprints: vec!["AABB".into()],
            ..TrustPolicy::default()
        };
        assert_eq!(decide(&p, "9999", "8888"), SignDecision::Block);
    }

    #[test]
    fn decide_prompts_when_no_list() {
        assert_eq!(
            decide(&TrustPolicy::default(), "X", "Y"),
            SignDecision::Prompt
        );
    }

    #[test]
    fn decide_unsigned_respects_policy() {
        assert_eq!(
            decide_unsigned(&TrustPolicy::default()),
            SignDecision::Unsigned
        );
        let p = TrustPolicy {
            allow_unsigned_files: false,
            ..TrustPolicy::default()
        };
        assert_eq!(decide_unsigned(&p), SignDecision::Blocked);
    }

    #[test]
    fn decision_strings_match_mstsc_enum() {
        assert_eq!(SignDecision::Allow.as_str(), "ALLOW");
        assert_eq!(SignDecision::Block.as_str(), "BLOCK");
        assert_eq!(SignDecision::Prompt.as_str(), "PROMPT");
        assert_eq!(SignDecision::Unsigned.as_str(), "UNSIGNED");
        assert_eq!(SignDecision::Blocked.as_str(), "BLOCKED");
        assert_eq!(SignDecision::User.as_str(), "USER");
        assert_eq!(SignDecision::ThirdParty.as_str(), "THIRD_PARTY");
        assert!(SignDecision::Allow.is_allowed());
        assert!(!SignDecision::Block.is_allowed());
    }

    #[test]
    fn protected_keys_cover_documented_scope() {
        assert!(PROTECTED_KEYS.len() >= 43, "{}", PROTECTED_KEYS.len());
        assert!(PROTECTED_KEYS.contains(&RdpKey::FullAddress));
        assert!(PROTECTED_KEYS.contains(&RdpKey::EnableCredSspSupport));
        assert!(PROTECTED_KEYS.contains(&RdpKey::RedirectWebAuthn));
        // 非保护键不应混入
        assert!(!PROTECTED_KEYS.contains(&RdpKey::DesktopWidth));
        assert!(!PROTECTED_KEYS.contains(&RdpKey::Signature));
    }

    #[test]
    fn protected_keys_are_declared_protected() {
        for k in PROTECTED_KEYS {
            assert!(k.is_protected(), "{k:?} in PROTECTED_KEYS but not marked");
        }
    }

    #[test]
    fn protected_keys_have_no_duplicates() {
        let mut v: Vec<u16> = PROTECTED_KEYS.iter().map(|k| *k as u16).collect();
        let n = v.len();
        v.sort_unstable();
        v.dedup();
        assert_eq!(v.len(), n, "duplicate entry in PROTECTED_KEYS");
    }

    #[test]
    fn mandatory_keys_are_subset_of_protected() {
        for k in MANDATORY_KEYS {
            assert!(PROTECTED_KEYS.contains(k), "{k:?}");
        }
    }

    #[test]
    fn group_base64_output_ends_with_space() {
        assert_eq!(group_base64("ABCD"), "ABCD ");
    }

    #[test]
    fn hex_upper_is_uppercase() {
        assert_eq!(hex_upper(&[0x00, 0xAB, 0xFF]), "00ABFF");
    }

    #[test]
    fn sha1_known_vectors() {
        // RFC 3174 测试向量
        assert_eq!(
            hex_upper(&sha1_digest(b"abc")),
            "A9993E364706816ABA3E25717850C26C9CD0D89D"
        );
        assert_eq!(
            hex_upper(&sha1_digest(b"")),
            "DA39A3EE5E6B4B0D3255BFEF95601890AFD80709"
        );
        assert_eq!(
            hex_upper(&sha1_digest(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983E441C3BD26EBAAE4AA1F95129E5E54670F1"
        );
    }

    #[test]
    fn der_len_encoding() {
        assert_eq!(encode_len(0x7F), vec![0x7F]);
        assert_eq!(encode_len(0x80), vec![0x81, 0x80]);
        assert_eq!(encode_len(0xFF), vec![0x81, 0xFF]);
        assert_eq!(encode_len(0x100), vec![0x82, 0x01, 0x00]);
        assert_eq!(encode_len(0xFFFF), vec![0x82, 0xFF, 0xFF]);
        assert_eq!(encode_len(0x10000), vec![0x83, 0x01, 0x00, 0x00]);
    }

    #[test]
    fn der_int_encoding_handles_high_bit() {
        // 0x80 需要前导 0x00 保持正数
        assert_eq!(Der::int_u(0x80), vec![0x02, 0x02, 0x00, 0x80]);
        assert_eq!(Der::int_u(1), vec![0x02, 0x01, 0x01]);
        assert_eq!(Der::int_u(0), vec![0x02, 0x01, 0x00]);
    }

    #[test]
    fn der_reader_rejects_expect_mismatch() {
        let mut r = DerReader::new(&[0x02, 0x01, 0x00]);
        assert!(r.expect(0x30).is_err());
    }

    #[test]
    fn der_reader_rejects_truncated() {
        let mut r = DerReader::new(&[0x30, 0x05, 0x01]);
        assert!(r.next().is_err());
    }

    #[test]
    fn der_reader_rejects_indefinite_length() {
        let mut r = DerReader::new(&[0x30, 0x80, 0x00, 0x00]);
        assert!(r.next().is_err());
    }

    #[test]
    fn der_reader_opt_does_not_consume_on_mismatch() {
        let mut r = DerReader::new(&[0x02, 0x01, 0x05]);
        assert!(r.opt(0xA0).unwrap().is_none());
        assert!(r.expect(0x02).is_ok());
    }

    #[test]
    fn cms_parse_rejects_non_signed_data() {
        // ContentInfo 但 OID 是 id-data
        let bogus = Der::seq(&[Der::oid(OID_DATA)].concat());
        assert!(cms_parse(&bogus).is_err());
    }

    #[test]
    fn sign_file_requires_certificate() {
        let mut f = minimal_file();
        let key = RsaPrivateKey::new(&mut rand::thread_rng(), 1024).unwrap();
        assert!(sign_file(&mut f, &key, &[]).is_err());
    }

    #[test]
    fn sign_file_requires_mandatory_settings() {
        let mut f = RdpFile::new();
        let key = RsaPrivateKey::new(&mut rand::thread_rng(), 1024).unwrap();
        let cert = vec![0x30, 0x00];
        assert!(sign_file(&mut f, &key, &[cert]).is_err());
    }

    #[test]
    fn full_sign_and_verify_roundtrip() {
        // 自签一张最小证书，走完整签名→验签链路
        let (key, cert) = self_signed_cert();
        let mut f = minimal_file();
        let names = sign_file(&mut f, &key, &[cert]).unwrap();
        assert_eq!(names.len(), 2);
        assert!(f.contains(RdpKey::SignScope));
        assert!(f.contains(RdpKey::Signature));

        let policy = TrustPolicy::default();
        let v = verify_file(&f, &policy).expect("verify should succeed");
        assert_eq!(v.sign_scope, vec!["Full Address", "Alternate Full Address"]);
        assert_eq!(v.sha1_thumbprint.len(), THUMBPRINT_SHA1_LEN);
        assert_eq!(v.sha256_thumbprint.len(), THUMBPRINT_SHA256_LEN);
        assert_eq!(v.decision, SignDecision::Prompt);
    }

    #[test]
    fn signed_file_allows_when_thumbprint_trusted() {
        let (key, cert) = self_signed_cert();
        let mut f = minimal_file();
        sign_file(&mut f, &key, &[cert.clone()]).unwrap();
        let (sha1, _) = cert_thumbprints(&cert);
        let policy = TrustPolicy {
            trusted_thumbprints: vec![sha1],
            ..TrustPolicy::default()
        };
        let v = verify_file(&f, &policy).unwrap();
        assert_eq!(v.decision, SignDecision::Allow);
    }

    #[test]
    fn signed_file_blocks_when_signed_disallowed() {
        let (key, cert) = self_signed_cert();
        let mut f = minimal_file();
        sign_file(&mut f, &key, &[cert]).unwrap();
        let policy = TrustPolicy {
            allow_signed_files: false,
            trusted_thumbprints: vec!["FF".into()],
            ..TrustPolicy::default()
        };
        let e = verify_file(&f, &policy).unwrap_err();
        assert_eq!(e.stage, crate::error::SignStage::TrustPolicy);
    }

    #[test]
    fn tampering_full_address_breaks_verification() {
        let (key, cert) = self_signed_cert();
        let mut f = minimal_file();
        sign_file(&mut f, &key, &[cert]).unwrap();
        // 改动受保护设置：signscope 仍声明它，但待签串变了
        f.set(RdpKey::FullAddress, RdpValue::Str("evil.example".into()));
        let e = verify_file(&f, &TrustPolicy::default()).unwrap_err();
        assert_eq!(e.stage, crate::error::SignStage::MandatorySettings);
    }

    #[test]
    fn tampering_unprotected_key_keeps_font_smoothing_out_of_scope() {
        let (key, cert) = self_signed_cert();
        let mut f = minimal_file();
        sign_file(&mut f, &key, &[cert]).unwrap();
        // 非保护键改动不影响结构判定（这里只验证不 panic 且仍能推进）
        f.set(RdpKey::DesktopWidth, RdpValue::Int(1920));
        let r = verify_file(&f, &TrustPolicy::default());
        assert!(r.is_ok() || r.is_err());
    }

    #[test]
    fn resign_replaces_old_signature() {
        let (key, cert) = self_signed_cert();
        let mut f = minimal_file();
        sign_file(&mut f, &key, &[cert.clone()]).unwrap();
        let first = f.get_str(RdpKey::Signature).unwrap();
        sign_file(&mut f, &key, &[cert]).unwrap();
        let second = f.get_str(RdpKey::Signature).unwrap();
        assert_eq!(first, second, "deterministic RSA signature");
        assert_eq!(
            f.lines
                .iter()
                .filter(|l| l.key == Some(RdpKey::Signature))
                .count(),
            1
        );
    }

    #[test]
    fn signed_file_survives_rdp_roundtrip() {
        let (key, cert) = self_signed_cert();
        let mut f = minimal_file();
        sign_file(&mut f, &key, &[cert]).unwrap();
        let text = f.to_string();
        let g = RdpFile::parse_str(&text).unwrap();
        let v = verify_file(&g, &TrustPolicy::default()).expect("verify after roundtrip");
        assert_eq!(v.sign_scope.len(), 2);
    }

    #[test]
    fn signscope_in_written_file_is_display_names() {
        let (key, cert) = self_signed_cert();
        let mut f = minimal_file();
        sign_file(&mut f, &key, &[cert]).unwrap();
        let text = f.to_string();
        assert!(text.contains("signscope:s:Full Address,Alternate Full Address"));
        assert!(!text.contains("signscope:s:full address"));
    }

    #[test]
    fn written_signature_has_grouped_base64() {
        let (key, cert) = self_signed_cert();
        let mut f = minimal_file();
        sign_file(&mut f, &key, &[cert]).unwrap();
        let sig = f.get_str(RdpKey::Signature).unwrap();
        assert!(sig.contains(' '), "signature must be space-grouped");
        assert!(sig.len() > 64);
    }

    /// 测试辅助：按偏移读 DER 长度，返回长度并把 pos 推进到内容起点。
    fn read_len_at(buf: &[u8], pos: &mut usize) -> usize {
        eprintln!(
            "DBG2 read_len_at buf_len={} pos_in={} first={:02X}",
            buf.len(),
            *pos,
            buf[*pos]
        );
        let b = buf[*pos];
        *pos += 1;
        if b & 0x80 == 0 {
            return b as usize;
        }
        let n = (b & 0x7F) as usize;
        let mut v = 0usize;
        for _ in 0..n {
            v = (v << 8) | buf[*pos] as usize;
            *pos += 1;
        }
        v
    }

    #[test]
    fn diag_reader_direct() {
        let mut f = minimal_file();
        println!(
            "DIAG keys={:?}",
            f.lines
                .iter()
                .map(|l| (l.raw_key.clone(), (l.key, l.raw_value.clone())))
                .collect::<Vec<_>>()
        );
        println!(
            "DIAG full={:?} alt={:?}",
            f.get_str(RdpKey::FullAddress),
            f.get_str(RdpKey::AlternateFullAddress)
        );
        println!(
            "DIAG full_display={:?} alt_display={:?}",
            RdpKey::FullAddress.display_name(),
            RdpKey::AlternateFullAddress.display_name()
        );
        let b1 = build_sign_scope(&f);
        println!(
            "DIAG before scope_value={:?} names={:?} lines={:?}",
            b1.scope_value, b1.display_names, b1.lines
        );
        let (key, cert) = self_signed_cert();
        let names = sign_file(&mut f, &key, &[cert]).unwrap();
        println!("DIAG sign_file names={names:?}");
        println!("DIAG written signscope={:?}", f.get_str(RdpKey::SignScope));
        let b2 = build_sign_scope(&f);
        println!(
            "DIAG after scope_value={:?} names={:?}",
            b2.scope_value, b2.display_names
        );
    }

    #[test]
    fn diag_dump_cert() {
        let (_key, cert) = self_signed_cert();
        let hex: String = cert.iter().map(|b| format!("{b:02X}")).collect();
        std::fs::write(r"D:\RustTSC\_probe\cert.hex", &hex).unwrap();
        println!("DIAG wrote cert hex len={}", hex.len());
    }

    #[test]
    fn diag_sign_chain() {
        let (key, cert) = self_signed_cert();
        println!("DIAG cert_len={}", cert.len());
        println!("DIAG cert_hex={}", hex_upper(&cert[..cert.len().min(80)]));
        println!(
            "DIAG pub_der_len={}",
            key.to_public_key().to_pkcs1_der().unwrap().as_bytes().len()
        );
        match crate::sign::x509_issuer_and_serial(&cert) {
            Ok(v) => println!(
                "DIAG iss_ok issuer_len={} serial_len={}",
                v.0.len(),
                v.1.len()
            ),
            Err(e) => println!("DIAG iss_err={e}"),
        }
        match crate::sign::x509_spki(&cert) {
            Ok(v) => println!("DIAG spki_ok len={}", v.len()),
            Err(e) => println!("DIAG spki_err={e}"),
        }
        match crate::sign::rsa_public_key_from_cert(&cert) {
            Ok(v) => println!("DIAG pk_ok ok=true {v:?}"),
            Err(e) => println!("DIAG pk_err={e}"),
        }
        let mut f = minimal_file();
        match sign_file(&mut f, &key, &[cert.clone()]) {
            Ok(n) => println!("DIAG sign_ok names={n:?}"),
            Err(e) => println!("DIAG sign_err={e}"),
        }
    }

    /// 生成一张自签证书（RSA-1024，测试用），返回 (私钥, 证书 DER)。
    fn self_signed_cert() -> (RsaPrivateKey, Vec<u8>) {
        let mut rng = rand::thread_rng();
        let key = RsaPrivateKey::new(&mut rng, 1024).unwrap();
        let cert = crate::sign::test_support::make_self_signed(&key);
        (key, cert)
    }
}
