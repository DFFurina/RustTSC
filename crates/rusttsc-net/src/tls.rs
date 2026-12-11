//! TLS 层：证书策略、主机名匹配、Tofu 指纹库、SubjectPublicKeyInfo 提取。
//!
//! 默认 [`CertPolicy::Strict`]：链、有效期、EKU serverAuth、主机名（含通配符）全部校验。
//! [`CertPolicy::Tofu`] 第一次见证书时把 SHA-256 指纹写进调用方给的路径，之后必须一致。
//! [`CertPolicy::Insecure`] 只用于本地自签测试。
//!
//! 策略是参数（[`TlsOpts::policy`]），不在这里硬编码。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::ServerName;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::TlsConnector;

use crate::error::{NetError, Stage};

/// 证书策略。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CertPolicy {
    /// 严格校验（默认）。
    #[default]
    Strict,
    /// 首次信任：指纹存到 `store` 指向的文件，之后必须一致。
    Tofu {
        /// 指纹库路径。
        store: PathBuf,
    },
    /// 不校验。仅限本地自签测试。
    Insecure,
}

/// TLS 后端。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TlsBackend {
    /// rustls（默认，跨平台一致）。
    #[default]
    Rustls,
    /// 系统 TLS 栈。
    Native,
}

/// TLS 参数。
#[derive(Debug, Clone)]
pub struct TlsOpts {
    /// 证书策略。
    pub policy: CertPolicy,
    /// ALPN 协议列表。
    pub alpn: Vec<Vec<u8>>,
    /// 是否要求 TLS 1.3。
    pub require_tls13: bool,
    /// 后端选择。
    pub backend: TlsBackend,
}

impl Default for TlsOpts {
    fn default() -> Self {
        Self {
            policy: CertPolicy::Strict,
            alpn: Vec::new(),
            require_tls13: false,
            backend: TlsBackend::Rustls,
        }
    }
}

impl TlsOpts {
    /// 只改策略。
    pub fn with_policy(policy: CertPolicy) -> Self {
        Self {
            policy,
            ..Self::default()
        }
    }
}

/// 握手后拿到的 TLS 事实。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TlsInfo {
    /// 协商到的协议版本，例如 `TLSv1_3`。
    pub version: Option<String>,
    /// 协商到的密码套件。
    pub cipher: Option<String>,
    /// 服务端证书 `SubjectPublicKeyInfo` 里 `subjectPublicKey` 的字节（BIT STRING 内容，
    /// 已去掉 unused-bits 字节）。CredSSP 的 pubKeyAuth 绑定用的就是这一段。
    pub pubkey: Vec<u8>,
    /// 叶子证书 SHA-256 指纹（小写十六进制）。
    pub fingerprint: String,
    /// 服务端链长度。
    pub chain_len: usize,
}

/// 已建立的 TLS 连接。
pub enum TlsConn<S> {
    /// rustls 后端。
    Rustls(Box<tokio_rustls::client::TlsStream<S>>),
    /// native-tls 后端。
    #[cfg(feature = "native-tls")]
    Native(Box<tokio_native_tls::TlsStream<S>>),
}

impl<S: AsyncRead + AsyncWrite + Unpin> TlsConn<S> {
    /// 叶子证书 DER。
    pub fn leaf_der(&self) -> Option<Vec<u8>> {
        match self {
            Self::Rustls(s) => s
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|certs| certs.first())
                .map(|cert| cert.as_ref().to_vec()),
            #[cfg(feature = "native-tls")]
            Self::Native(s) => s
                .get_ref()
                .peer_certificate()
                .ok()
                .flatten()
                .and_then(|cert| cert.to_der().ok()),
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for TlsConn<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.as_mut().get_mut() {
            Self::Rustls(s) => std::pin::Pin::new(s.as_mut()).poll_read(cx, buf),
            #[cfg(feature = "native-tls")]
            Self::Native(s) => std::pin::Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl<S: AsyncWrite + AsyncRead + Unpin> AsyncWrite for TlsConn<S> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        match self.as_mut().get_mut() {
            Self::Rustls(s) => std::pin::Pin::new(s.as_mut()).poll_write(cx, data),
            #[cfg(feature = "native-tls")]
            Self::Native(s) => std::pin::Pin::new(s.as_mut()).poll_write(cx, data),
        }
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.as_mut().get_mut() {
            Self::Rustls(s) => std::pin::Pin::new(s.as_mut()).poll_flush(cx),
            #[cfg(feature = "native-tls")]
            Self::Native(s) => std::pin::Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.as_mut().get_mut() {
            Self::Rustls(s) => std::pin::Pin::new(s.as_mut()).poll_shutdown(cx),
            #[cfg(feature = "native-tls")]
            Self::Native(s) => std::pin::Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

/// 对 `stream` 做 TLS 握手。
pub async fn upgrade<S>(
    stream: S,
    host: &str,
    opts: &TlsOpts,
) -> Result<(TlsConn<S>, TlsInfo), NetError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    match opts.backend {
        TlsBackend::Rustls => upgrade_rustls(stream, host, opts).await,
        TlsBackend::Native => {
            #[cfg(feature = "native-tls")]
            {
                upgrade_native(stream, host, opts).await
            }
            #[cfg(not(feature = "native-tls"))]
            {
                let _ = (stream, host);
                Err(NetError::Config(
                    "native-tls backend requested but the `native-tls` feature is off".into(),
                ))
            }
        }
    }
}

async fn upgrade_rustls<S>(
    stream: S,
    host: &str,
    opts: &TlsOpts,
) -> Result<(TlsConn<S>, TlsInfo), NetError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let cfg = Arc::new(build_rustls_config(opts, host)?);
    let domain = server_name(host)?;
    let connector = TlsConnector::from(cfg);
    let tls = connector
        .connect(domain, stream)
        .await
        .map_err(|e| classify_tls_error(&e))?;

    let info = inspect_rustls(&tls)?;
    Ok((TlsConn::Rustls(Box::new(tls)), info))
}

#[cfg(feature = "native-tls")]
async fn upgrade_native<S>(
    stream: S,
    host: &str,
    opts: &TlsOpts,
) -> Result<(TlsConn<S>, TlsInfo), NetError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if matches!(opts.policy, CertPolicy::Tofu { .. }) {
        return Err(NetError::Config(
            "tofu policy needs the rustls backend (native-tls has no per-certificate hook)".into(),
        ));
    }
    let mut builder = tokio_native_tls::native_tls::TlsConnector::builder();
    if matches!(opts.policy, CertPolicy::Insecure) {
        builder.danger_accept_invalid_certs(true);
        builder.danger_accept_invalid_hostnames(true);
    }
    let connector = builder
        .build()
        .map_err(|e| NetError::TlsCert(e.to_string()))?;
    let connector = tokio_native_tls::TlsConnector::from(connector);
    let tls = connector
        .connect(host, stream)
        .await
        .map_err(|e| NetError::TlsCert(e.to_string()))?;

    let leaf = tls
        .get_ref()
        .peer_certificate()
        .ok()
        .flatten()
        .and_then(|c| c.to_der().ok());
    let (spki, fingerprint) = match leaf {
        Some(der) => (
            subject_public_key_der(&der)?.to_vec(),
            fingerprint_hex(&der),
        ),
        None => (Vec::new(), String::new()),
    };
    Ok((
        TlsConn::Native(Box::new(tls)),
        TlsInfo {
            version: None,
            cipher: None,
            pubkey: spki,
            fingerprint,
            chain_len: 1,
        },
    ))
}

fn inspect_rustls<S: AsyncRead + AsyncWrite + Unpin>(
    tls: &tokio_rustls::client::TlsStream<S>,
) -> Result<TlsInfo, NetError> {
    let negotiated = ironrdp_tls::negotiated(tls);
    let leaf = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|certs| certs.first())
        .ok_or_else(|| NetError::TlsCert("server sent no certificate".into()))?;
    let chain_len = tls.get_ref().1.peer_certificates().map_or(0, |c| c.len());
    Ok(TlsInfo {
        version: negotiated.version,
        cipher: negotiated.cipher_suite,
        pubkey: subject_public_key_der(leaf.as_ref())?.to_vec(),
        fingerprint: fingerprint_hex(leaf.as_ref()),
        chain_len,
    })
}

fn classify_tls_error(e: &std::io::Error) -> NetError {
    match e.kind() {
        std::io::ErrorKind::InvalidData | std::io::ErrorKind::ConnectionAborted => {
            NetError::TlsCert(e.to_string())
        }
        _ => {
            let text = e.to_string();
            if text.contains("version") || text.contains("protocol") {
                NetError::TlsVersion(text)
            } else if text.contains("certificate") || text.contains("Certificate") {
                NetError::TlsCert(text)
            } else {
                NetError::io(Stage::Tls, text)
            }
        }
    }
}

fn server_name(host: &str) -> Result<ServerName<'static>, NetError> {
    ServerName::try_from(host.to_owned())
        .map_err(|e| NetError::Config(format!("invalid server name {host}: {e}")))
}

/// 取 rustls 的默认密码学提供者。
///
/// 这个构建明确只用 ring：后量子套件需要 aws-lc-rs，而 aws-lc-sys 在 Windows 上要
/// cmake + nasm。ring 的 `default_provider` 被标注了 deprecation（就是缺 PQ 套件），
/// 这里显式接受。
#[allow(deprecated)]
pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// 建 rustls 配置。策略决定用哪个 verifier。
pub fn build_rustls_config(opts: &TlsOpts, host: &str) -> Result<rustls::ClientConfig, NetError> {
    let provider = provider();
    let versions: &[&rustls::SupportedProtocolVersion] = if opts.require_tls13 {
        &[&rustls::version::TLS13]
    } else {
        rustls::DEFAULT_VERSIONS
    };

    let verifier: Arc<dyn ServerCertVerifier> = match &opts.policy {
        CertPolicy::Strict => strict_verifier(&provider)?,
        CertPolicy::Tofu { store } => Arc::new(TofuVerifier {
            inner: strict_verifier(&provider)?,
            store: TofuStore::new(store.clone()),
            host: host.to_owned(),
        }),
        CertPolicy::Insecure => Arc::new(NoVerify {
            algos: provider.signature_verification_algorithms,
        }),
    };

    let mut cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .map_err(|e| NetError::TlsVersion(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    cfg.alpn_protocols = opts.alpn.clone();
    cfg.resumption = rustls::client::Resumption::disabled();
    Ok(cfg)
}

fn strict_verifier(
    provider: &Arc<rustls::crypto::CryptoProvider>,
) -> Result<Arc<dyn ServerCertVerifier>, NetError> {
    let roots = native_roots()?;
    let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .map_err(|e| NetError::TlsCert(e.to_string()))?;
    Ok(verifier)
}

/// 平台根证书库。
pub fn native_roots() -> Result<rustls::RootCertStore, NetError> {
    let loaded = rustls_native_certs::load_native_certs();
    let mut roots = rustls::RootCertStore::empty();
    let (added, _ignored) = roots.add_parsable_certificates(loaded.certs);
    if added == 0 {
        return Err(NetError::TlsCert(
            "platform trust store has no usable roots".into(),
        ));
    }
    Ok(roots)
}

/// Tofu：链校验失败时按指纹库决定，通过后落库。
struct TofuVerifier {
    inner: Arc<dyn ServerCertVerifier>,
    store: TofuStore,
    host: String,
}

impl std::fmt::Debug for TofuVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TofuVerifier")
            .field("host", &self.host)
            .finish()
    }
}

impl ServerCertVerifier for TofuVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        intermediates: &[rustls::pki_types::CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: rustls::pki_types::UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let der = end_entity.as_ref();
        let fp = fingerprint_hex(der);
        if self
            .inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
            .is_ok()
        {
            let _ = self.store.put(&self.host, &fp);
            return Ok(ServerCertVerified::assertion());
        }

        let names = san_names(der).unwrap_or_default();
        let stored = self.store.get(&self.host).unwrap_or(None);
        match tofu_decide(&self.host, &fp, &names, stored.as_deref()) {
            TofuVerdict::Trusted => Ok(ServerCertVerified::assertion()),
            TofuVerdict::StoreAndTrust => {
                if self.store.put(&self.host, &fp).is_err() {
                    return Err(rustls::Error::InvalidCertificate(
                        rustls::CertificateError::ApplicationVerificationFailure,
                    ));
                }
                Ok(ServerCertVerified::assertion())
            }
            TofuVerdict::FingerprintMismatch | TofuVerdict::HostMismatch => {
                Err(rustls::Error::InvalidCertificate(
                    rustls::CertificateError::ApplicationVerificationFailure,
                ))
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// 什么都不校验，只留握手签名校验需要的算法表。
struct NoVerify {
    algos: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl std::fmt::Debug for NoVerify {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NoVerify")
    }
}

impl ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algos)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algos)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.algos.supported_schemes()
    }
}

/// Tofu 判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TofuVerdict {
    /// 指纹已存且一致。
    Trusted,
    /// 首次见到这个主机，且证书确实是发给它的：信任并落库。
    StoreAndTrust,
    /// 指纹与库里记录不一致：拒绝。
    FingerprintMismatch,
    /// 库里没有记录，且证书的主机名也对不上：拒绝。
    HostMismatch,
}

/// Tofu 决策（纯函数，便于单测）。
pub fn tofu_decide(
    host: &str,
    fp_hex: &str,
    names: &[String],
    stored: Option<&str>,
) -> TofuVerdict {
    match stored {
        Some(known) => {
            if known.eq_ignore_ascii_case(fp_hex) {
                TofuVerdict::Trusted
            } else {
                TofuVerdict::FingerprintMismatch
            }
        }
        None => {
            if names.iter().any(|name| host_match(name, host)) {
                TofuVerdict::StoreAndTrust
            } else {
                TofuVerdict::HostMismatch
            }
        }
    }
}

/// 主机名匹配：大小写不敏感、支持最左一级通配符、IP 字面量只做全等。
pub fn host_match(pattern: &str, host: &str) -> bool {
    let pattern = pattern.trim().trim_end_matches('.').to_ascii_lowercase();
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || pattern.is_empty() {
        return false;
    }
    let host_is_ip = host.parse::<std::net::IpAddr>().is_ok();
    let pattern_is_ip = pattern.parse::<std::net::IpAddr>().is_ok();
    if host_is_ip || pattern_is_ip {
        return pattern == host;
    }
    match pattern.strip_prefix("*.") {
        Some(suffix) => {
            let host_labels = host.split('.').count();
            let suffix_labels = suffix.split('.').count();
            host_labels == suffix_labels + 1 && host.ends_with(&format!(".{suffix}"))
        }
        None => pattern == host,
    }
}

/// 叶子证书的 SHA-256 指纹（小写十六进制）。
pub fn fingerprint_hex(cert_der: &[u8]) -> String {
    hex::encode(Sha256::digest(cert_der))
}

// ---------------------------------------------------------------------------
// DER 扫描：只取 SubjectPublicKeyInfo、SAN、CN
// ---------------------------------------------------------------------------

/// 读一个 TLV。`pos` 指向 tag；返回 `(tag, 内容起点, 内容长度, TLV 总长)`。
fn tlv(buf: &[u8], pos: usize) -> Option<(u8, usize, usize, usize)> {
    let tag = *buf.get(pos)?;
    if tag & 0x1f == 0x1f {
        return None; // 不做多字节 tag
    }
    let first = *buf.get(pos + 1)?;
    let (len, len_bytes) = if first & 0x80 == 0 {
        (usize::from(first), 1)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 4 || buf.len() < pos + 2 + n {
            return None;
        }
        let mut v = 0usize;
        for i in 0..n {
            v = (v << 8) | usize::from(buf[pos + 2 + i]);
        }
        (v, 1 + n)
    };
    let content = pos + 1 + len_bytes;
    let total = 1 + len_bytes + len;
    if content + len > buf.len() {
        return None;
    }
    Some((tag, content, len, total))
}

/// 遍历一个构造型 TLV 的直接子节点，返回 `(tag, 内容起点, 内容长度, TLV 起点)`。
fn children(buf: &[u8], start: usize, end: usize) -> Vec<(u8, usize, usize, usize)> {
    let mut out = Vec::new();
    let mut pos = start;
    while pos < end {
        match tlv(buf, pos) {
            Some((tag, content, len, total)) => {
                out.push((tag, content, len, pos));
                pos += total;
            }
            None => break,
        }
    }
    out
}

/// 取 `TbsCertificate` 的内容范围。
fn tbs_range(cert: &[u8]) -> Option<(usize, usize)> {
    let (tag, content, _, _) = tlv(cert, 0)?;
    if tag != 0x30 {
        return None;
    }
    let (tag, inner, inner_len, _) = tlv(cert, content)?;
    if tag != 0x30 {
        return None;
    }
    Some((inner, inner + inner_len))
}

/// 提取 `subjectPublicKey`：`SubjectPublicKeyInfo` 里 BIT STRING 的内容，
/// 去掉开头表示 unused bits 的那一个字节。MS-CSSP 的 pubKeyAuth 绑定用这段字节。
pub fn subject_public_key_der(cert_der: &[u8]) -> Result<&[u8], NetError> {
    let (start, end) =
        tbs_range(cert_der).ok_or_else(|| NetError::TlsCert("malformed certificate".into()))?;
    let kids = children(cert_der, start, end);
    // [0] version 可选：`[0]? serial signature issuer validity subject spki`
    let skip = usize::from(kids.first().is_some_and(|(tag, _, _, _)| *tag == 0xa0));
    let (tag, content, len, tlv_start) = *kids
        .get(skip + 5)
        .ok_or_else(|| NetError::TlsCert("certificate has no SubjectPublicKeyInfo".into()))?;
    if tag != 0x30 {
        return Err(NetError::TlsCert(
            "SubjectPublicKeyInfo is not a SEQUENCE".into(),
        ));
    }

    // SubjectPublicKeyInfo ::= SEQUENCE { algorithm AlgorithmIdentifier, subjectPublicKey BIT STRING }
    let inner = children(cert_der, content, content + len);
    let (bit_tag, bit_content, bit_len, _) = *inner
        .get(1)
        .ok_or_else(|| NetError::TlsCert("SubjectPublicKeyInfo has no subjectPublicKey".into()))?;
    if bit_tag != 0x03 || bit_len < 1 {
        return Err(NetError::TlsCert(
            "subjectPublicKey is not a BIT STRING".into(),
        ));
    }
    let _ = tlv_start;
    // 第一个内容字节是 unused bits，必须为 0；后面才是公钥字节。
    if cert_der[bit_content] != 0 {
        return Err(NetError::TlsCert(
            "subjectPublicKey is not byte aligned (unused bits set)".into(),
        ));
    }
    Ok(&cert_der[bit_content + 1..bit_content + bit_len])
}

/// 取证书里的 SAN（dNSName 与 iPAddress）与 CN。
pub fn san_names(cert_der: &[u8]) -> Result<Vec<String>, NetError> {
    let (start, end) =
        tbs_range(cert_der).ok_or_else(|| NetError::TlsCert("malformed certificate".into()))?;
    let kids = children(cert_der, start, end);
    let mut names = Vec::new();

    let subject_idx = if kids.first().is_some_and(|(tag, _, _, _)| *tag == 0xa0) {
        5
    } else {
        4
    };
    if let Some((_, content, len, _)) = kids.get(subject_idx).copied() {
        names.extend(read_cn(cert_der, content, content + len));
    }

    for (tag, content, len, _) in &kids {
        if *tag != 0xa3 {
            continue;
        }
        // [3] 里是 SEQUENCE OF Extension，直接把内容范围交给 SAN 解析。
        names.extend(read_san_extension(cert_der, *content, content + len));
    }

    Ok(names)
}

const OID_SAN: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x11];
const OID_CN: &[u8] = &[0x06, 0x03, 0x55, 0x04, 0x03];

/// 从一个 Name（`SEQUENCE OF RDN`，RDN 是 SET）里取 CN。
fn read_cn(der: &[u8], start: usize, end: usize) -> Vec<String> {
    let mut out = Vec::new();
    for (tag, content, len, _) in children(der, start, end) {
        let rdns = if tag == 0x31 {
            children(der, content, content + len)
        } else {
            vec![(tag, content, len, 0)]
        };
        for (rdn_tag, rdn_content, rdn_len, _) in rdns {
            if rdn_tag != 0x30 {
                continue;
            }
            let kv = children(der, rdn_content, rdn_content + rdn_len);
            let is_cn = kv.first().is_some_and(|(_, oid_start, oid_len, _)| {
                der[*oid_start..*oid_start + *oid_len] == OID_CN[2..]
            });
            if is_cn {
                if let Some((_, val_start, val_len, _)) = kv.get(1) {
                    if let Ok(text) = std::str::from_utf8(&der[*val_start..*val_start + *val_len]) {
                        out.push(text.to_owned());
                    }
                }
            }
        }
    }
    out
}

/// 在给定范围里找 SAN 扩展（OID 2.5.29.17），并解析其中的 GeneralName。
///
/// 输入可以是 Extension 内容、`SEQUENCE OF Extension` 的内容，
/// 也可以再多一层包裹的 SEQUENCE；这里逐层剥到看得见 OID 为止。
fn read_san_extension(der: &[u8], start: usize, end: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut scope = children(der, start, end);

    for _ in 0..4 {
        if is_san_oid(der, scope.first()) {
            emit_san_names(der, &scope, &mut out);
            return out;
        }

        // 按 `SEQUENCE OF Extension` 逐个试。
        let mut found = false;
        for (tag, content, len, _) in &scope {
            if *tag != 0x30 {
                continue;
            }
            let inner = children(der, *content, content + len);
            if is_san_oid(der, inner.first()) {
                emit_san_names(der, &inner, &mut out);
                found = true;
            }
        }
        if found {
            return out;
        }

        // 里面还不是 OID：只有单个 SEQUENCE 时再剥一层。
        if scope.len() == 1 && scope[0].0 == 0x30 {
            let (_, content, len, _) = scope[0];
            scope = children(der, content, content + len);
            continue;
        }
        break;
    }
    out
}

fn is_san_oid(der: &[u8], node: Option<&(u8, usize, usize, usize)>) -> bool {
    node.is_some_and(|(tag, oid_start, oid_len, _)| {
        *tag == 0x06 && der[*oid_start..*oid_start + *oid_len] == OID_SAN[2..]
    })
}
fn emit_san_names(der: &[u8], kids: &[(u8, usize, usize, usize)], out: &mut Vec<String>) {
    let Some((_, value_start, _, _)) = kids.iter().find(|(tag, _, _, _)| *tag == 0x04).copied()
    else {
        return;
    };
    let Some((_, list_start, list_len, _)) = tlv(der, value_start) else {
        return;
    };
    for (tag, content, len, _) in children(der, list_start, list_start + list_len) {
        let bytes = &der[content..content + len];
        match tag {
            0x82 => {
                if let Ok(text) = std::str::from_utf8(bytes) {
                    out.push(text.to_owned());
                }
            }
            0x87 if len == 4 => out.push(format!(
                "{}.{}.{}.{}",
                bytes[0], bytes[1], bytes[2], bytes[3]
            )),
            0x87 if len == 16 => {
                let mut parts = [0u16; 8];
                for (i, part) in parts.iter_mut().enumerate() {
                    *part = u16::from_be_bytes([bytes[i * 2], bytes[i * 2 + 1]]);
                }
                out.push(
                    parts
                        .iter()
                        .map(|p| format!("{p:x}"))
                        .collect::<Vec<_>>()
                        .join(":"),
                );
            }
            _ => {}
        }
    }
}

/// Tofu 指纹库：一行一条 `host sha256hex`。
#[derive(Debug, Clone)]
pub struct TofuStore {
    path: PathBuf,
}

impl TofuStore {
    /// 指定文件路径。
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 查某个主机的指纹。
    pub fn get(&self, host: &str) -> Result<Option<String>, NetError> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(NetError::io(Stage::Tls, e)),
        };
        Ok(parse_store(&text, host))
    }

    /// 写入或更新某个主机的指纹。
    pub fn put(&self, host: &str, fp_hex: &str) -> Result<(), NetError> {
        let text = std::fs::read_to_string(&self.path).unwrap_or_default();
        let mut lines: Vec<String> = text
            .lines()
            .filter(|line| {
                let mut it = line.split_whitespace();
                it.next().is_some_and(|h| !h.eq_ignore_ascii_case(host))
            })
            .map(str::to_owned)
            .collect();
        lines.push(format!("{host} {}", fp_hex.to_ascii_lowercase()));
        let mut body = lines.join("\n");
        body.push('\n');
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| NetError::io(Stage::Tls, e))?;
            }
        }
        std::fs::write(&self.path, body).map_err(|e| NetError::io(Stage::Tls, e))
    }
}

/// 从指纹库文本里取某个主机的记录。
pub fn parse_store(text: &str, host: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split_whitespace();
        let (Some(h), Some(fp)) = (it.next(), it.next()) else {
            continue;
        };
        if h.eq_ignore_ascii_case(host) {
            return Some(fp.to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用 DER 拼装。
    fn push_len(out: &mut Vec<u8>, n: usize) {
        if n < 0x80 {
            out.push(n as u8);
        } else if n <= 0xff {
            out.push(0x81);
            out.push(n as u8);
        } else {
            out.push(0x82);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
    }

    fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        push_len(&mut out, content.len());
        out.extend_from_slice(content);
        out
    }

    fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut content = Vec::new();
        for part in parts {
            content.extend_from_slice(part);
        }
        tlv(0x30, &content)
    }

    fn set(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut content = Vec::new();
        for part in parts {
            content.extend_from_slice(part);
        }
        tlv(0x31, &content)
    }

    /// 手写一张结构合法的证书，用于验证 DER 扫描。返回 `(证书, 期望的公钥字节)`。
    fn synthetic_cert() -> (Vec<u8>, Vec<u8>) {
        let key = [0xde, 0xad, 0xbe, 0xef];
        let spki = seq(&[
            seq(&[
                tlv(
                    0x06,
                    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01],
                ),
                tlv(0x05, &[]),
            ]),
            tlv(0x03, &[0x00, 0xde, 0xad, 0xbe, 0xef]),
        ]);
        let san_list = seq(&[tlv(0x82, b"rdp.example"), tlv(0x87, &[192, 0, 2, 1])]);
        let san_ext = seq(&[tlv(0x06, &OID_SAN[2..]), tlv(0x04, &san_list)]);
        let cn = seq(&[tlv(0x06, &OID_CN[2..]), tlv(0x0c, b"rdp.example")]);
        let tbs = seq(&[
            tlv(0xa0, &tlv(0x02, &[0x02])),
            tlv(0x02, &[0x01]),
            seq(&[]),
            seq(&[]),
            seq(&[]),
            seq(&[set(&[cn])]),
            spki.clone(),
            tlv(0xa3, &seq(&[san_ext])),
        ]);
        (
            seq(&[tbs, seq(&[]), tlv(0x03, &[0x00, 0x00])]),
            key.to_vec(),
        )
    }

    #[test]
    fn subject_public_key_der_returns_bit_string_content() {
        let (cert, expect) = synthetic_cert();
        let key = subject_public_key_der(&cert).expect("public key");
        assert_eq!(key, expect.as_slice());
        assert_eq!(key, &[0xde, 0xad, 0xbe, 0xef]);
        // 必须比整个证书短，且不含 SubjectPublicKeyInfo 的算法标识。
        assert!(key.len() < cert.len());
        assert!(subject_public_key_der(&[0x30, 0x00]).is_err());
    }

    #[test]
    fn san_names_picks_dns_ip_and_cn() {
        let (cert, _) = synthetic_cert();
        let names = san_names(&cert).expect("san");
        assert!(names.contains(&"rdp.example".to_owned()), "got {names:?}");
        assert!(names.contains(&"192.0.2.1".to_owned()), "got {names:?}");
    }

    #[test]
    fn fingerprint_is_stable_sha256() {
        assert_eq!(
            fingerprint_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn host_match_handles_wildcard_and_ip() {
        assert!(host_match("rdp.example", "rdp.example"));
        assert!(host_match("RDP.EXAMPLE", "rdp.example"));
        assert!(host_match("*.example.com", "a.example.com"));
        assert!(!host_match("*.example.com", "a.b.example.com"));
        assert!(!host_match("*.example.com", "example.com"));
        assert!(!host_match("rdp.example", "other.example"));
        assert!(host_match("192.0.2.1", "192.0.2.1"));
        assert!(!host_match("*.example.com", "192.0.2.1"));
        assert!(!host_match("", "rdp.example"));
    }

    #[test]
    fn tofu_decision_covers_four_outcomes() {
        let names = vec!["rdp.example".to_owned()];
        assert_eq!(
            tofu_decide("rdp.example", "aa", &names, None),
            TofuVerdict::StoreAndTrust
        );
        assert_eq!(
            tofu_decide("rdp.example", "aa", &names, Some("AA")),
            TofuVerdict::Trusted
        );
        assert_eq!(
            tofu_decide("rdp.example", "aa", &names, Some("bb")),
            TofuVerdict::FingerprintMismatch
        );
        assert_eq!(
            tofu_decide("rdp.other", "aa", &names, None),
            TofuVerdict::HostMismatch
        );
    }

    #[test]
    fn tofu_store_round_trips_and_replaces() {
        let path = std::env::temp_dir().join(format!("rusttsc-tofu-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let store = TofuStore::new(&path);
        assert_eq!(store.get("rdp.example").unwrap(), None);
        store.put("rdp.example", "AABB").unwrap();
        assert_eq!(store.get("rdp.example").unwrap().as_deref(), Some("aabb"));
        store.put("rdp.example", "CCDD").unwrap();
        assert_eq!(store.get("rdp.example").unwrap().as_deref(), Some("ccdd"));
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 1);
        store.put("other.example", "1122").unwrap();
        assert_eq!(store.get("rdp.example").unwrap().as_deref(), Some("ccdd"));
        assert_eq!(store.get("other.example").unwrap().as_deref(), Some("1122"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn store_text_parsing_skips_comments() {
        let text = "# comment\nrdp.example aabb\n\nbad-line\n";
        assert_eq!(parse_store(text, "RDP.EXAMPLE").as_deref(), Some("aabb"));
        assert_eq!(parse_store(text, "missing"), None);
    }

    #[test]
    fn default_policy_is_strict() {
        assert_eq!(CertPolicy::default(), CertPolicy::Strict);
        assert_eq!(TlsOpts::default().policy, CertPolicy::Strict);
        assert_eq!(TlsOpts::default().backend, TlsBackend::Rustls);
        assert!(!TlsOpts::default().require_tls13);
        match TlsOpts::with_policy(CertPolicy::Tofu { store: "x".into() }).policy {
            CertPolicy::Tofu { store } => assert_eq!(store, PathBuf::from("x")),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn strict_config_builds_from_platform_roots() {
        let opts = TlsOpts::default();
        match build_rustls_config(&opts, "rdp.example") {
            Ok(cfg) => assert!(cfg.alpn_protocols.is_empty()),
            // 无根证书的裁剪环境里只允许这一种失败。
            Err(NetError::TlsCert(text)) => assert!(text.contains("roots")),
            Err(other) => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn insecure_and_tofu_configs_build_without_platform_roots() {
        let (cert, _) = synthetic_cert();
        let names = san_names(&cert).unwrap();
        assert!(names.len() >= 2);

        let insecure = TlsOpts::with_policy(CertPolicy::Insecure);
        build_rustls_config(&insecure, "rdp.example").expect("insecure config");

        let tofu = TlsOpts::with_policy(CertPolicy::Tofu {
            store: std::env::temp_dir().join("rusttsc-tofu-cfg.txt"),
        });
        build_rustls_config(&tofu, "rdp.example").expect("tofu config");

        let tls13 = TlsOpts {
            require_tls13: true,
            ..TlsOpts::with_policy(CertPolicy::Insecure)
        };
        build_rustls_config(&tls13, "rdp.example").expect("tls13 config");
    }

    #[test]
    fn server_name_rejects_garbage() {
        assert!(server_name("rdp.example").is_ok());
        assert!(server_name("").is_err());
    }

    #[test]
    fn tls_errors_are_classified() {
        let bad = std::io::Error::new(std::io::ErrorKind::InvalidData, "bad certificate");
        assert!(matches!(classify_tls_error(&bad), NetError::TlsCert(_)));
        let version = std::io::Error::other("peer sent invalid protocol version");
        assert!(matches!(
            classify_tls_error(&version),
            NetError::TlsVersion(_)
        ));
        let other = std::io::Error::other("timed out in tls");
        match classify_tls_error(&other) {
            NetError::Io { stage, .. } => assert_eq!(stage, Stage::Tls),
            e => panic!("unexpected {e:?}"),
        }
    }
}
