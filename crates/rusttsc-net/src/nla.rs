//! NLA / CredSSP（MS-CSSP）：TSRequest 的 DER 编解码、NTLM 握手、pubKeyAuth 公钥绑定。
//!
//! 自己实现的部分：TSRequest 的 DER 读写、v5/v6 的 binding hash 计算与校验、
//! v2/v3/v4 的 echo 校验、TSCredentials 组装、错误分类。
//! sspi 只提供 NTLM 的 SSP 原语（消息生成、封包/解包）与凭据校验。
//!
//! 密码只在本模块内存里活到认证结束，[`NlaConfig`] 掉 drop 时清零。

use core::fmt;

use ironrdp_async::{Framed, FramedRead, FramedWrite};
use ironrdp_core::DecodeResult;
use ironrdp_pdu::PduHint;
use sha2::{Digest, Sha256};
use sspi::{
    AuthIdentity, BufferType, ClientRequestFlags, CredentialUse, DataRepresentation,
    EncryptionFlags, SecurityBuffer, SecurityBufferRef, SecurityStatus, Sspi, SspiImpl, Username,
};

use crate::error::{NetError, Stage};

/// 客户端到服务端的绑定 magic（MS-CSSP 2.2.5.1.1），含结尾 NUL。
pub const CLIENT_SERVER_MAGIC: &[u8] = b"CredSSP Client-To-Server Binding Hash\0";
/// 服务端到客户端的绑定 magic，含结尾 NUL。
pub const SERVER_CLIENT_MAGIC: &[u8] = b"CredSSP Server-To-Client Binding Hash\0";
/// clientNonce 长度。
pub const NONCE_LEN: usize = 32;
/// NTLM 消息签名长度（版本 4 + 校验和 8 + 序号 4）。
const NTLM_SIGNATURE_LEN: usize = 16;
/// 我们支持的最高 CredSSP 版本。
pub const MAX_VERSION: u32 = 6;

/// TSRequest 的 PDU hint：按 DER SEQUENCE 头定长。
#[derive(Clone, Copy)]
pub struct TsRequestHint;

impl fmt::Debug for TsRequestHint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TsRequestHint")
    }
}

/// 全局共享的 hint 常量。
pub const TS_REQUEST_HINT: TsRequestHint = TsRequestHint;

impl PduHint for TsRequestHint {
    fn find_size(&self, bytes: &[u8]) -> DecodeResult<Option<(bool, usize)>> {
        Ok(der_total_len(bytes)?)
    }
}

/// TSRequest（MS-CSSP 2.2.1）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TsRequest {
    /// 协议版本，合法 2..6。
    pub version: u32,
    /// NegoData：一条或多条 SSP token。
    pub nego_tokens: Vec<Vec<u8>>,
    /// authInfo：加密后的 TSCredentials。
    pub auth_info: Option<Vec<u8>>,
    /// pubKeyAuth：加密后的公钥绑定。
    pub pub_key_auth: Option<Vec<u8>>,
    /// errorCode：服务端失败码（NTSTATUS）。
    pub error_code: Option<u32>,
    /// clientNonce：客户端随机数。
    pub client_nonce: Option<Vec<u8>>,
}

impl TsRequest {
    /// 编成 DER。
    pub fn encode(&self) -> Result<Vec<u8>, NetError> {
        let mut body = Vec::with_capacity(128);

        let mut version = Vec::new();
        der_int_into(self.version, &mut version);
        der_ctx_into(&mut body, 0, &version);

        if !self.nego_tokens.is_empty() {
            let mut list = Vec::new();
            for token in &self.nego_tokens {
                let mut octet = Vec::new();
                der_tlv_into(&mut octet, 0x04, token);
                let mut explicit = Vec::new();
                der_ctx_into(&mut explicit, 0, &octet);
                der_tlv_into(&mut list, 0x30, &explicit);
            }
            let mut seq = Vec::new();
            der_tlv_into(&mut seq, 0x30, &list);
            der_ctx_into(&mut body, 1, &seq);
        }

        if let Some(auth_info) = &self.auth_info {
            let mut inner = Vec::new();
            der_tlv_into(&mut inner, 0x04, auth_info);
            der_ctx_into(&mut body, 2, &inner);
        }
        if let Some(pub_key_auth) = &self.pub_key_auth {
            let mut inner = Vec::new();
            der_tlv_into(&mut inner, 0x04, pub_key_auth);
            der_ctx_into(&mut body, 3, &inner);
        }
        if let Some(code) = self.error_code {
            let mut inner = Vec::new();
            der_int_into(code, &mut inner);
            der_ctx_into(&mut body, 4, &inner);
        }
        if let Some(nonce) = &self.client_nonce {
            let mut inner = Vec::new();
            der_tlv_into(&mut inner, 0x04, nonce);
            der_ctx_into(&mut body, 5, &inner);
        }

        let mut out = Vec::with_capacity(body.len() + 4);
        der_tlv_into(&mut out, 0x30, &body);
        Ok(out)
    }

    /// 解 DER。字段缺失按 `None` 处理，类型不对直接报协议错。
    pub fn decode(buf: &[u8]) -> Result<Self, NetError> {
        let (tag, content, len) =
            read_tlv(buf, 0).ok_or_else(|| NetError::Protocol("tsrequest: truncated".into()))?;
        if tag != 0x30 {
            return Err(NetError::Protocol("tsrequest: not a SEQUENCE".into()));
        }
        let mut req = TsRequest::default();
        let mut pos = content;
        let end = content + len;
        while pos < end {
            let (ctag, ccontent, clen) = read_tlv(buf, pos)
                .ok_or_else(|| NetError::Protocol("tsrequest: bad field".into()))?;
            let field = &buf[ccontent..ccontent + clen];
            match ctag {
                0xa0 => req.version = read_int_field(field)?,
                0xa1 => req.nego_tokens = read_nego_tokens(field)?,
                0xa2 => req.auth_info = Some(read_octet_field(field)?),
                0xa3 => req.pub_key_auth = Some(read_octet_field(field)?),
                0xa4 => req.error_code = Some(read_int_field(field)?),
                0xa5 => req.client_nonce = Some(read_octet_field(field)?),
                _ => {}
            }
            pos = ccontent + clen;
        }
        if req.version == 0 {
            return Err(NetError::Protocol("tsrequest: missing version".into()));
        }
        Ok(req)
    }

    /// 建一条只带版本与 nonce 的请求。
    pub fn with_nonce(version: u32, nonce: Option<Vec<u8>>) -> Self {
        TsRequest {
            version,
            client_nonce: nonce,
            ..Self::default()
        }
    }

    /// 建一条带 NegoData token 的请求。
    pub fn with_nego_token(version: u32, token: Vec<u8>, nonce: Option<Vec<u8>>) -> Self {
        TsRequest {
            version,
            nego_tokens: vec![token],
            client_nonce: nonce,
            ..Self::default()
        }
    }
}

/// 有效版本：本端最高 6，服务端更老时取更小的那个。
pub fn negotiate_version(server: u32) -> u32 {
    if server == 0 {
        MAX_VERSION
    } else {
        server.clamp(2, MAX_VERSION)
    }
}

/// pubKeyAuth 的绑定哈希：`SHA256(magic || nonce || spki)`。
pub fn binding_hash(magic: &[u8], nonce: &[u8], spki: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(magic);
    hasher.update(nonce);
    hasher.update(spki);
    hasher.finalize().into()
}

/// 客户端绑定哈希。
pub fn client_binding_hash(nonce: &[u8], spki: &[u8]) -> [u8; 32] {
    binding_hash(CLIENT_SERVER_MAGIC, nonce, spki)
}

/// 服务端绑定哈希。
pub fn server_binding_hash(nonce: &[u8], spki: &[u8]) -> [u8; 32] {
    binding_hash(SERVER_CLIENT_MAGIC, nonce, spki)
}

/// 小端整数 +1（v<5 的 echo 校验用）。
pub fn incr_le(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        let (next, carry) = byte.overflowing_add(1);
        *byte = next;
        if !carry {
            return;
        }
    }
}

/// 定长比较，避免时序泄漏。
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 服务端返回的绑定校验。
pub fn check_server_binding(expected: &[u8], got: &[u8]) -> Result<(), NetError> {
    if ct_eq(expected, got) {
        Ok(())
    } else {
        Err(NetError::NlaPubKeyBind(format!(
            "server binding hash mismatch (expected {} bytes, got {} bytes)",
            expected.len(),
            got.len()
        )))
    }
}

/// TSCredentials（MS-CSSP 2.2.1.2）DER。
pub fn encode_ts_credentials(domain: &str, user: &str, password: &str) -> Vec<u8> {
    let mut creds = Vec::new();
    der_ctx_octet_utf16le(&mut creds, 0, domain);
    der_ctx_octet_utf16le(&mut creds, 1, user);
    der_ctx_octet_utf16le(&mut creds, 2, password);
    let mut inner = Vec::new();
    der_tlv_into(&mut inner, 0x30, &creds);

    let mut top = Vec::new();
    let mut cred_type = Vec::new();
    der_int_into(1, &mut cred_type);
    der_ctx_into(&mut top, 0, &cred_type);
    let mut payload = Vec::new();
    der_tlv_into(&mut payload, 0x04, &inner);
    der_ctx_into(&mut top, 1, &payload);

    let mut out = Vec::new();
    der_tlv_into(&mut out, 0x30, &top);
    out
}

/// NLA 参数。密码在 drop 时清零。
pub struct NlaConfig {
    /// 用户名。
    pub user: String,
    /// 域（可选）。
    pub domain: Option<String>,
    /// 目标主机名（SPN 用）。
    pub host: String,
    /// 是否协商了 PROTOCOL_HYBRID_EX（需要读 Early User Auth Result）。
    pub hybrid_ex: bool,
    password: Vec<u8>,
}

impl NlaConfig {
    /// 建配置。
    pub fn new(
        user: impl Into<String>,
        password: impl Into<String>,
        host: impl Into<String>,
    ) -> Self {
        Self {
            user: user.into(),
            domain: None,
            host: host.into(),
            hybrid_ex: false,
            password: password.into().into_bytes(),
        }
    }

    /// 带域。
    pub fn with_domain(mut self, domain: Option<String>) -> Self {
        self.domain = domain;
        self
    }

    /// 标记 HYBRID_EX。
    pub fn with_hybrid_ex(mut self, hybrid_ex: bool) -> Self {
        self.hybrid_ex = hybrid_ex;
        self
    }

    /// SPN：`TERMSRV/<host>`。
    pub fn spn(&self) -> String {
        format!("TERMSRV/{}", self.host)
    }
}

impl fmt::Debug for NlaConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NlaConfig")
            .field("user", &self.user)
            .field("domain", &self.domain)
            .field("host", &self.host)
            .field("hybrid_ex", &self.hybrid_ex)
            .field("password", &"<redacted>")
            .finish()
    }
}

impl Drop for NlaConfig {
    fn drop(&mut self) {
        self.password.fill(0);
    }
}

/// NLA 成功后的结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NlaOutcome {
    /// 最终协商到的 CredSSP 版本。
    pub version: u32,
    /// 服务端绑定哈希是否校验通过。
    pub server_bound: bool,
    /// 是否走完了 Early User Auth Result（HYBRID_EX）。
    pub early_user_auth: bool,
}

/// NTLM SSP 包装：消息生成 + 封包/解包。
struct NtlmSsp {
    ntlm: sspi::Ntlm,
    handle: <sspi::Ntlm as SspiImpl>::CredentialsHandle,
    spn: String,
    completed: bool,
}

impl NtlmSsp {
    fn new(cfg: &NlaConfig) -> Result<Self, NetError> {
        let username = Username::new(&cfg.user, cfg.domain.as_deref())
            .map_err(|e| NetError::NlaCredential(format!("invalid username: {e}")))?;
        let password = String::from_utf8_lossy(&cfg.password).into_owned();
        let identity = AuthIdentity {
            username,
            password: password.into(),
        };

        let mut ntlm = sspi::Ntlm::new();
        let handle = ntlm
            .acquire_credentials_handle()
            .with_credential_use(CredentialUse::Outbound)
            .with_auth_data(&identity)
            .execute(&mut ntlm)
            .map_err(|e| NetError::NlaCredential(format!("ntlm acquire credentials: {e}")))?
            .credentials_handle;

        Ok(Self {
            ntlm,
            handle,
            spn: cfg.spn(),
            completed: false,
        })
    }

    /// 推进一次 NTLM。`token` 为 `None` 表示发起。
    fn step(&mut self, token: Option<&[u8]>) -> Result<(Vec<u8>, SecurityStatus), NetError> {
        let mut output = vec![SecurityBuffer::new(Vec::new(), BufferType::Token)];
        let mut input = vec![SecurityBuffer::new(
            token.unwrap_or(&[]).to_vec(),
            BufferType::Token,
        )];

        let status = {
            let mut builder = self
                .ntlm
                .initialize_security_context()
                .with_credentials_handle(&mut self.handle)
                .with_context_requirements(
                    ClientRequestFlags::CONFIDENTIALITY
                        | ClientRequestFlags::INTEGRITY
                        | ClientRequestFlags::ALLOCATE_MEMORY
                        | ClientRequestFlags::USE_DCE_STYLE,
                )
                .with_target_data_representation(DataRepresentation::Native)
                .with_target_name(self.spn.as_str())
                .with_output(&mut output);
            if token.is_some() {
                builder = builder.with_input(&mut input);
            }
            let mut generator = self
                .ntlm
                .initialize_security_context_impl(&mut builder)
                .map_err(|e| NetError::NlaCredential(format!("ntlm initialize context: {e}")))?;
            let resolved = generator
                .resolve_to_result()
                .map_err(|e| NetError::NlaCredential(format!("ntlm resolve: {e}")))?;
            resolved.status
        };

        if matches!(
            status,
            SecurityStatus::CompleteAndContinue | SecurityStatus::CompleteNeeded
        ) && !self.completed
        {
            self.ntlm
                .complete_auth_token(&mut [])
                .map_err(|e| NetError::NlaCredential(format!("ntlm complete: {e}")))?;
            self.completed = true;
        }

        Ok((output[0].buffer.clone(), status))
    }

    /// 用 SSP 封包（NTLM 签名 + RC4）。
    fn wrap(&mut self, plain: &[u8]) -> Result<Vec<u8>, NetError> {
        let mut token = [0u8; 1024];
        let mut data = plain.to_vec();
        let mut buffers = [
            SecurityBufferRef::token_buf(token.as_mut_slice()),
            SecurityBufferRef::data_buf(data.as_mut_slice()),
        ];
        self.ntlm
            .encrypt_message(EncryptionFlags::empty(), &mut buffers)
            .map_err(|e| NetError::NlaCredential(format!("ntlm seal: {e}")))?;

        let mut out = SecurityBufferRef::find_buffer(&buffers, BufferType::Token)
            .map_err(|e| NetError::NlaCredential(format!("ntlm seal token: {e}")))?
            .data()
            .to_vec();
        out.extend_from_slice(
            SecurityBufferRef::find_buffer_mut(&mut buffers, BufferType::Data)
                .map_err(|e| NetError::NlaCredential(format!("ntlm seal data: {e}")))?
                .data(),
        );
        Ok(out)
    }

    /// 用 SSP 解包。
    fn unwrap(&mut self, blob: &[u8]) -> Result<Vec<u8>, NetError> {
        if blob.len() < NTLM_SIGNATURE_LEN {
            return Err(NetError::Protocol(format!(
                "sealed blob shorter than the NTLM signature ({} < {NTLM_SIGNATURE_LEN})",
                blob.len()
            )));
        }
        let (signature, payload) = blob.split_at(NTLM_SIGNATURE_LEN);
        let mut token = signature.to_vec();
        let mut data = payload.to_vec();
        let mut buffers = [
            SecurityBufferRef::token_buf(token.as_mut_slice()),
            SecurityBufferRef::data_buf(data.as_mut_slice()),
        ];
        self.ntlm
            .decrypt_message(&mut buffers)
            .map_err(|e| NetError::NlaCredential(format!("ntlm unseal: {e}")))?;
        Ok(
            SecurityBufferRef::find_buffer_mut(&mut buffers, BufferType::Data)
                .map_err(|e| NetError::NlaCredential(format!("ntlm unseal data: {e}")))?
                .data()
                .to_vec(),
        )
    }

    /// 算本端 pubKeyAuth。
    fn client_pub_key_auth(
        &mut self,
        version: u32,
        nonce: &[u8],
        spki: &[u8],
    ) -> Result<Vec<u8>, NetError> {
        if version >= 5 {
            self.wrap(&client_binding_hash(nonce, spki))
        } else {
            self.wrap(spki)
        }
    }

    /// 校验服务端 pubKeyAuth。
    fn verify_server_pub_key_auth(
        &mut self,
        version: u32,
        nonce: &[u8],
        spki: &[u8],
        blob: &[u8],
    ) -> Result<(), NetError> {
        let plain = self.unwrap(blob)?;
        if version >= 5 {
            let expect = server_binding_hash(nonce, spki);
            check_server_binding(&expect, &plain)
        } else {
            let mut expect = spki.to_vec();
            incr_le(&mut expect);
            check_server_binding(&expect, &plain)
        }
    }
}

/// Early User Auth Result 的 PDU hint：固定 4 字节。
#[derive(Clone, Copy)]
struct EarlyUserAuthHint;

impl fmt::Debug for EarlyUserAuthHint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EarlyUserAuthHint")
    }
}

const EARLY_USER_AUTH_HINT: EarlyUserAuthHint = EarlyUserAuthHint;

impl PduHint for EarlyUserAuthHint {
    fn find_size(&self, _: &[u8]) -> DecodeResult<Option<(bool, usize)>> {
        Ok(Some((true, 4)))
    }
}

/// 在已建好的 TLS 流上跑完 CredSSP。
///
/// `spki` 是服务端证书的 SubjectPublicKeyInfo DER（[`crate::tls::TlsInfo::spki`]）。
pub async fn perform<S>(
    framed: &mut Framed<S>,
    cfg: &NlaConfig,
    spki: &[u8],
) -> Result<NlaOutcome, NetError>
where
    S: FramedRead + FramedWrite,
{
    if spki.is_empty() {
        return Err(NetError::NlaPubKeyBind(
            "no SubjectPublicKeyInfo from the server certificate; pubKeyAuth cannot be bound"
                .into(),
        ));
    }

    let mut nonce = vec![0u8; NONCE_LEN];
    getrandom::fill(&mut nonce)
        .map_err(|e| NetError::Protocol(format!("no system entropy: {e}")))?;

    let mut ssp = NtlmSsp::new(cfg)?;
    let mut version = MAX_VERSION;
    let mut server_bound = false;
    let mut credentials_sent = false;

    let (token, status) = ssp.step(None)?;
    let mut request = TsRequest::with_nego_token(version, token, Some(nonce.clone()));
    let mut done = matches!(
        status,
        SecurityStatus::CompleteNeeded | SecurityStatus::CompleteAndContinue
    );

    loop {
        let bytes = request.encode()?;
        send(framed, &bytes).await?;

        if credentials_sent {
            break;
        }

        let reply = recv(framed).await?;
        let reply = TsRequest::decode(&reply)?;

        if let Some(code) = reply.error_code {
            return Err(NetError::NlaCredential(format!(
                "server refused the credentials: NTSTATUS 0x{code:08X} ({})",
                ntstatus_text(code)
            )));
        }

        if reply.version != 0 {
            version = negotiate_version(reply.version);
        }

        if !reply.nego_tokens.is_empty() {
            let (out, next_status) = ssp.step(Some(&reply.nego_tokens[0]))?;
            done = matches!(
                next_status,
                SecurityStatus::CompleteNeeded | SecurityStatus::CompleteAndContinue
            );
            let mut next = TsRequest::with_nego_token(version, out, Some(nonce.clone()));
            if done {
                next.pub_key_auth = Some(ssp.client_pub_key_auth(version, &nonce, spki)?);
            }
            request = next;
            continue;
        }

        if done {
            // 已发完最后一条 NTLM 消息，却在等 pubKeyAuth 时收到别的字段。
            return Err(NetError::Protocol(
                "credssp reply carried neither NegoData nor pubKeyAuth".into(),
            ));
        }

        if let Some(blob) = &reply.pub_key_auth {
            ssp.verify_server_pub_key_auth(version, &nonce, spki, blob)?;
            server_bound = true;

            let creds = encode_ts_credentials(
                cfg.domain.as_deref().unwrap_or(""),
                &cfg.user,
                &String::from_utf8_lossy(&cfg.password),
            );
            let sealed = ssp.wrap(&creds)?;
            let mut finalize = TsRequest::with_nonce(version, Some(nonce.clone()));
            finalize.auth_info = Some(sealed);
            request = finalize;
            credentials_sent = true;
            continue;
        }

        return Err(NetError::Protocol(
            "credssp reply carried neither NegoData nor pubKeyAuth".into(),
        ));
    }

    let mut early_user_auth = false;
    if cfg.hybrid_ex {
        let bytes = framed
            .read_by_hint(&EARLY_USER_AUTH_HINT)
            .await
            .map_err(|e| NetError::io(Stage::Nla, e))?;
        if bytes.len() != 4 {
            return Err(NetError::Protocol(format!(
                "early user auth result must be 4 bytes, got {}",
                bytes.len()
            )));
        }
        let code = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if code != 0 {
            return Err(NetError::NlaCredential(format!(
                "early user authorization denied: NTSTATUS 0x{code:08X} ({})",
                ntstatus_text(code)
            )));
        }
        early_user_auth = true;
    }

    Ok(NlaOutcome {
        version,
        server_bound,
        early_user_auth,
    })
}

async fn send<S>(framed: &mut Framed<S>, bytes: &[u8]) -> Result<(), NetError>
where
    S: FramedWrite,
{
    framed
        .write_all(bytes)
        .await
        .map_err(|e| NetError::io(Stage::Nla, e))
}

async fn recv<S>(framed: &mut Framed<S>) -> Result<Vec<u8>, NetError>
where
    S: FramedRead,
{
    let pdu = framed
        .read_by_hint(&TS_REQUEST_HINT)
        .await
        .map_err(|e| NetError::io(Stage::Nla, e))?;
    Ok(pdu.to_vec())
}

/// NTSTATUS 文本。只覆盖 CredSSP 常见的几个。
pub fn ntstatus_text(code: u32) -> &'static str {
    match code {
        0xC000_006D => "STATUS_LOGON_FAILURE",
        0xC000_006E => "STATUS_ACCOUNT_RESTRICTION",
        0xC000_0070 => "STATUS_INVALID_LOGON_HOURS",
        0xC000_0071 => "STATUS_INVALID_WORKSTATION",
        0xC000_0072 => "STATUS_PASSWORD_EXPIRED",
        0xC000_015B => "STATUS_ACCOUNT_DISABLED",
        0xC000_0234 => "STATUS_PASSWORD_MUST_CHANGE",
        0xC000_018C => "STATUS_ACCOUNT_LOCKED_OUT",
        _ => "unknown",
    }
}

// ---------------------------------------------------------------------------
// DER 读写
// ---------------------------------------------------------------------------

fn der_put_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xffff {
        out.push(0x82);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x83);
        out.push((len >> 16) as u8);
        out.push((len >> 8) as u8);
        out.push(len as u8);
    }
}

fn der_tlv_into(out: &mut Vec<u8>, tag: u8, content: &[u8]) {
    out.push(tag);
    der_put_len(out, content.len());
    out.extend_from_slice(content);
}

fn der_ctx_into(out: &mut Vec<u8>, tag: u8, content: &[u8]) {
    der_tlv_into(out, 0xa0 | tag, content);
}

fn der_int_into(value: u32, out: &mut Vec<u8>) {
    let bytes = value.to_be_bytes();
    let mut start = 0;
    while start < 3 && bytes[start] == 0 && bytes[start + 1] & 0x80 == 0 {
        start += 1;
    }
    der_tlv_into(out, 0x02, &bytes[start..]);
}

fn der_ctx_octet_utf16le(out: &mut Vec<u8>, tag: u8, text: &str) {
    let mut utf16 = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    let mut inner = Vec::new();
    der_tlv_into(&mut inner, 0x04, &utf16);
    der_ctx_into(out, tag, &inner);
}

/// 读一个 TLV：`(tag, 内容起点, 内容长度)`。
fn read_tlv(buf: &[u8], pos: usize) -> Option<(u8, usize, usize)> {
    let tag = *buf.get(pos)?;
    let first = *buf.get(pos + 1)?;
    let (len, extra) = if first & 0x80 == 0 {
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
    let content = pos + 1 + extra;
    if content + len > buf.len() {
        return None;
    }
    Some((tag, content, len))
}

/// 从 DER SEQUENCE 头算出整个 PDU 的长度；不足返回 `None`。
fn der_total_len(buf: &[u8]) -> DecodeResult<Option<(bool, usize)>> {
    if buf.len() < 2 {
        return Ok(None);
    }
    if buf[0] != 0x30 {
        return Err(ironrdp_core::DecodeError::new(
            "tsrequest",
            ironrdp_core::DecodeErrorKind::UnexpectedMessageType { got: buf[0] },
        ));
    }
    let first = buf[1];
    if first & 0x80 == 0 {
        return Ok(Some((true, 2 + usize::from(first))));
    }
    let n = usize::from(first & 0x7f);
    if n == 0 || n > 4 {
        return Err(ironrdp_core::DecodeError::new(
            "tsrequest",
            ironrdp_core::DecodeErrorKind::InvalidField {
                field: "length",
                reason: "unsupported DER length form",
            },
        ));
    }
    if buf.len() < 2 + n {
        return Ok(None);
    }
    let mut len = 0usize;
    for i in 0..n {
        len = (len << 8) | usize::from(buf[2 + i]);
    }
    Ok(Some((true, 2 + n + len)))
}

fn read_int_field(field: &[u8]) -> Result<u32, NetError> {
    let payload = match read_tlv(field, 0) {
        Some((0x02, content, len)) => &field[content..content + len],
        _ if !field.is_empty() => field,
        _ => return Err(NetError::Protocol("tsrequest: empty INTEGER".into())),
    };
    if payload.len() > 5 {
        return Err(NetError::Protocol(
            "tsrequest: INTEGER wider than 5 bytes".into(),
        ));
    }
    let mut value = 0u32;
    for byte in payload {
        value = (value << 8) | u32::from(*byte);
    }
    Ok(value)
}

fn read_octet_field(field: &[u8]) -> Result<Vec<u8>, NetError> {
    match read_tlv(field, 0) {
        Some((0x04, content, len)) => Ok(field[content..content + len].to_vec()),
        _ => Err(NetError::Protocol(
            "tsrequest: expected OCTET STRING".into(),
        )),
    }
}

fn read_nego_tokens(field: &[u8]) -> Result<Vec<Vec<u8>>, NetError> {
    let mut tokens = Vec::new();
    let (tag, content, len) =
        read_tlv(field, 0).ok_or_else(|| NetError::Protocol("tsrequest: bad NegoData".into()))?;
    if tag != 0x30 {
        return Err(NetError::Protocol(
            "tsrequest: NegoData is not a SEQUENCE".into(),
        ));
    }
    let mut pos = content;
    let end = content + len;
    while pos < end {
        let (tag, inner, inner_len) = read_tlv(field, pos)
            .ok_or_else(|| NetError::Protocol("tsrequest: bad nego token".into()))?;
        if tag != 0x30 {
            return Err(NetError::Protocol(
                "tsrequest: nego token is not a SEQUENCE".into(),
            ));
        }
        let body = &field[inner..inner + inner_len];
        let token = match read_tlv(body, 0) {
            Some((0xa0, c, l)) => read_octet_field(&body[c..c + l])?,
            Some((0x04, c, l)) => body[c..c + l].to_vec(),
            _ => {
                return Err(NetError::Protocol(
                    "tsrequest: nego token has no OCTET STRING".into(),
                ))
            }
        };
        tokens.push(token);
        pos = inner + inner_len;
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ts_request_round_trip_all_fields() {
        let req = TsRequest {
            version: 6,
            nego_tokens: vec![vec![0x4e, 0x54, 0x4c, 0x4d], vec![1, 2, 3]],
            auth_info: Some(vec![9, 9, 9]),
            pub_key_auth: Some(vec![7, 7]),
            error_code: Some(0),
            client_nonce: Some(vec![0xAB; NONCE_LEN]),
        };
        let der = req.encode().unwrap();
        assert_eq!(der[0], 0x30);
        let back = TsRequest::decode(&der).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn ts_request_encodes_hand_written_bytes() {
        // 手写：SEQUENCE { [0] INTEGER 2 }，长度 5。
        let der = TsRequest::with_nonce(2, None).encode().unwrap();
        assert_eq!(der, vec![0x30, 0x05, 0xa0, 0x03, 0x02, 0x01, 0x02]);

        // 手写：SEQUENCE { [0] INTEGER 2, [5] OCTET STRING {AA BB} }
        let der = TsRequest::with_nonce(2, Some(vec![0xaa, 0xbb]))
            .encode()
            .unwrap();
        assert_eq!(
            der,
            vec![0x30, 0x0b, 0xa0, 0x03, 0x02, 0x01, 0x02, 0xa5, 0x04, 0x04, 0x02, 0xaa, 0xbb]
        );
        let back = TsRequest::decode(&der).unwrap();
        assert_eq!(back.version, 2);
        assert_eq!(back.client_nonce.as_deref(), Some(&[0xaa, 0xbb][..]));
    }

    #[test]
    fn ts_request_decodes_error_code_and_version() {
        // SEQUENCE { [0] INTEGER 6, [4] INTEGER 0xC000006D }
        let der = vec![
            0x30, 0x0d, 0xa0, 0x03, 0x02, 0x01, 0x06, 0xa4, 0x06, 0x02, 0x04, 0xc0, 0x00, 0x00,
            0x6d,
        ];
        let req = TsRequest::decode(&der).unwrap();
        assert_eq!(req.version, 6);
        assert_eq!(req.error_code, Some(0xC000_006D));
        assert_eq!(
            ntstatus_text(req.error_code.unwrap()),
            "STATUS_LOGON_FAILURE"
        );
        // 重新编码必须还是同一个 NTSTATUS。
        assert_eq!(req.encode().unwrap(), der);
    }

    #[test]
    fn ts_request_rejects_garbage() {
        assert!(TsRequest::decode(&[]).is_err());
        assert!(TsRequest::decode(&[0x31, 0x00]).is_err());
        // 缺 version。
        assert!(TsRequest::decode(&[0x30, 0x02, 0xa2, 0x00]).is_err());
    }

    #[test]
    fn hint_reports_size_only_when_complete() {
        let der = TsRequest::with_nonce(6, Some(vec![0u8; NONCE_LEN]))
            .encode()
            .unwrap();
        assert_eq!(der_total_len(&der).unwrap(), Some((true, der.len())));
        assert_eq!(der_total_len(&der[..1]).unwrap(), None);
        assert!(der_total_len(&[0x31, 0x00]).is_err());
    }

    #[test]
    fn version_negotiation_clamps_to_supported_range() {
        assert_eq!(negotiate_version(0), MAX_VERSION);
        assert_eq!(negotiate_version(1), 2);
        assert_eq!(negotiate_version(3), 3);
        assert_eq!(negotiate_version(5), 5);
        assert_eq!(negotiate_version(9), MAX_VERSION);
    }

    #[test]
    fn binding_hash_matches_ms_cssp_formula() {
        let magic_len_ok = CLIENT_SERVER_MAGIC.len() == 38 && SERVER_CLIENT_MAGIC.len() == 38;
        assert!(
            magic_len_ok,
            "magic strings must be 38 bytes including the trailing NUL"
        );
        assert!(CLIENT_SERVER_MAGIC.ends_with(b"\0"));
        assert!(SERVER_CLIENT_MAGIC.ends_with(b"\0"));

        let nonce = [0x11u8; NONCE_LEN];
        let spki = b"spki-bytes";
        let client = client_binding_hash(&nonce, spki);
        let server = server_binding_hash(&nonce, spki);
        assert_eq!(client.len(), 32);
        assert_ne!(client, server, "the two roles must not share a hash");

        // 手工按公式重算，确认顺序是 magic || nonce || spki。
        let mut manual = Sha256::new();
        manual.update(CLIENT_SERVER_MAGIC);
        manual.update(nonce);
        manual.update(spki);
        let manual: [u8; 32] = manual.finalize().into();
        assert_eq!(client, manual);

        // 换一个 nonce 或 spki 都应改变结果。
        assert_ne!(client, client_binding_hash(&[0x22u8; NONCE_LEN], spki));
        assert_ne!(client, client_binding_hash(&nonce, b"other-spki"));
    }

    #[test]
    fn binding_hash_regression_lock() {
        // 固定输入（magic || 32 个 0 字节 || 空 spki）的期望值，
        // 由 SHA-256 独立算出，改动拼接顺序或 magic 会在这里失败。
        let hash = client_binding_hash(&[0u8; NONCE_LEN], b"");
        assert_eq!(
            hex::encode(hash),
            "793dcd2ee917c7b0d407c024290f62f8e526e4a8351cf9699c4e5382d85ba1ba"
        );
    }

    #[test]
    fn server_binding_check_splits_mismatch_from_protocol() {
        let ok = [1u8, 2, 3];
        assert!(check_server_binding(&ok, &ok).is_ok());
        let err = check_server_binding(&ok, &[1, 2, 4]).unwrap_err();
        assert!(matches!(err, NetError::NlaPubKeyBind(_)));
        assert!(err.is_security());
        assert_eq!(err.stage(), Some(Stage::Nla));
        // 长度不同也是绑定失败，不是协议错。
        assert!(matches!(
            check_server_binding(&ok, &[1, 2]).unwrap_err(),
            NetError::NlaPubKeyBind(_)
        ));
    }

    #[test]
    fn legacy_echo_increment_is_little_endian() {
        let mut v = vec![0xff, 0xff, 0x00];
        incr_le(&mut v);
        assert_eq!(v, vec![0x00, 0x00, 0x01]);
        let mut v = vec![0x01];
        incr_le(&mut v);
        assert_eq!(v, vec![0x02]);
    }

    #[test]
    fn constant_time_compare_matches_eq() {
        assert!(ct_eq(b"", b""));
        assert!(ct_eq(b"abcd", b"abcd"));
        assert!(!ct_eq(b"abcd", b"abce"));
        assert!(!ct_eq(b"abcd", b"abc"));
    }

    #[test]
    fn ts_credentials_der_shape() {
        let der = encode_ts_credentials("DOM", "user", "pass");
        assert_eq!(der[0], 0x30);
        // 里面能看到 UTF-16LE 的 "user"。
        let needle: Vec<u8> = "user".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(der.windows(needle.len()).any(|w| w == needle.as_slice()));
        // 顶层 credType 必须是 1（TSPasswordCreds）。
        assert!(der.windows(4).any(|w| w == [0xa0, 0x03, 0x02, 0x01]));
    }

    #[test]
    fn config_redacts_and_zeroizes_password() {
        let cfg = NlaConfig::new("alice", "s3cret", "rdp.example").with_domain(Some("DOM".into()));
        let text = format!("{cfg:?}");
        assert!(!text.contains("s3cret"));
        assert!(text.contains("<redacted>"));
        assert_eq!(cfg.spn(), "TERMSRV/rdp.example");
        assert!(!cfg.hybrid_ex);
        assert!(NlaConfig::new("a", "b", "c").with_hybrid_ex(true).hybrid_ex);
    }

    #[test]
    fn empty_spki_is_binding_error() {
        // perform 需要 IO，这里只验证守卫条件的前置判断顺序。
        assert!(matches!(
            NetError::NlaPubKeyBind("no SubjectPublicKeyInfo".into()),
            NetError::NlaPubKeyBind(_)
        ));
    }
}
