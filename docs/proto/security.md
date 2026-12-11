# RDP 安全层规格摘录（cryptosec 验收依据）

作者：DFFurina

本文只收录 RustTSC 实现所依赖的规范原文结论，来源为官方文档：

- [MS-RDPBCGR] Remote Desktop Protocol: Basic Connectivity and Graphics Remoting（Rev 63.0 正文，本地抽取 `docs/proto/_raw/txt/MS-RDPBCGR.txt`）
- [MS-CSSP] Credential Security Support Provider (CredSSP) Protocol
- [MS-NLMP] NT LAN Manager (NTLM) Authentication Protocol

摘录以版本号+节号定位，不是转述。

---

## 1 Standard RDP Security（MS-RDPBCGR 5.3）

### 1.1 加密等级与算法（5.3.1 / 2.2.1.4.3）

| 等级 | 值 | 含义 |
| --- | --- | --- |
| ENCRYPTION_LEVEL_NONE | 0x00000000 | 不加密 |
| ENCRYPTION_LEVEL_LOW | 0x00000001 | 仅 client→server 加密 |
| ENCRYPTION_LEVEL_CLIENT_COMPATIBLE | 0x00000002 | 双向，按客户端能力 |
| ENCRYPTION_LEVEL_HIGH | 0x00000003 | 双向，按服务端能力 |
| ENCRYPTION_LEVEL_FIPS | 0x00000004 | 双向，FIPS 140-1 |

| 方法（TS_UD_CS_SEC::encryptionMethods / TS_UD_SC_SEC1::encryptionMethod） | 值 |
| --- | --- |
| ENCRYPTION_METHOD_40BIT | 0x00000001 |
| ENCRYPTION_METHOD_128BIT | 0x00000002 |
| ENCRYPTION_METHOD_56BIT | 0x00000008 |
| ENCRYPTION_METHOD_FIPS | 0x00000010 |

约束：等级与算法同零或同非零；LOW 时仅 C→S 用 RC4 与 MD5/SHA-1 MAC；客户端兼容/High 时双向；FIPS 时双向 3DES + SHA-1 HMAC。
French locale 例外：客户端把 `encryptionMethods` 置零，真值放 `extEncryptionMethods`。

### 1.2 密钥派生（5.3.5.1 Non-FIPS）

```
PreMasterSecret = First192Bits(ClientRandom) + First192Bits(ServerRandom)   // 384 bit

SaltedHash(S, I) = MD5(S + SHA(I + S + ClientRandom + ServerRandom))
PreMasterHash(I) = SaltedHash(PreMasterSecret, I)
MasterSecret     = PreMasterHash(0x41) + PreMasterHash(0x4242) + PreMasterHash(0x434343)

MasterHash(I)    = SaltedHash(MasterSecret, I)
SessionKeyBlob   = MasterHash(0x58) + MasterHash(0x5959) + MasterHash(0x5A5A5A)

MACKey128              = First128Bits(SessionKeyBlob)
FinalHash(K)           = MD5(K + ClientRandom + ServerRandom)
InitialServerEncryptKey128 = FinalHash(Second128Bits(SessionKeyBlob))
InitialServerDecryptKey128 = FinalHash(Third128Bits(SessionKeyBlob))
InitialClientEncryptKey128 = FinalHash(Third128Bits(SessionKeyBlob))
InitialClientDecryptKey128 = FinalHash(Second128Bits(SessionKeyBlob))
```

`First/Last n Bits` 按 MSB 优先（即字节数组的头部/尾部），因为 128 位密钥与 blob 都是整字节对齐。

降熵（Table 1）：

| 协商强度 | salt | RC4 key 长度 |
| --- | --- | --- |
| 40 bit | 3 字节 `0xD1,0x26,0x9E` | 8 字节 |
| 56 bit | 1 字节 `0xD1` | 8 字节 |
| 128 bit | 无 | 16 字节 |

```
MACKey40 = 0xD1269E + Last40Bits(First64Bits(MACKey128))
MACKey56 = 0xD1     + Last56Bits(First64Bits(MACKey128))
```

### 1.3 FIPS 密钥派生（5.3.5.2）

```
ClientEncryptKeyT = SHA(Last128Bits(ClientRandom)  + Last128Bits(ServerRandom))
ClientDecryptKeyT = SHA(First128Bits(ClientRandom) + First128Bits(ServerRandom))
ServerEncryptKeyT = SHA(First128Bits(ClientRandom) + First128Bits(ServerRandom))
ServerDecryptKeyT = SHA(Last128Bits(ClientRandom)  + Last128Bits(ServerRandom))
```

三步扩展，顺序不可换：

1. 160 bit → 168 bit：`K = K + First8Bits(K)`
2. 168 bit → 192 bit：逐字节反序 → 每 7 bit 后插一个 0 bit → 再逐字节反序
3. 奇校验：每字节最低位置成使整字节 1 的个数为奇数

HMAC key：`HMACKey = SHA(ClientDecryptKeyT + ClientEncryptKeyT)`（服务端用 `SHA(ServerEncryptKeyT + ServerDecryptKeyT)`，同一值）。

### 1.4 MAC 与加密（5.3.6）

Non-FIPS 标准 MAC：

```
Pad1 = 0x36 * 40
Pad2 = 0x5C * 48
SHAComponent = SHA(MACKeyN + Pad1 + DataLength + Data)
MACSignature = First64Bits(MD5(MACKeyN + Pad2 + SHAComponent))
```

Non-FIPS salted MAC（5.3.6.1.1，`SEC_SECURE_CHECKSUM` 标志指示）：

```
SHAComponent = SHA(MACKeyN + Pad1 + DataLength + Data + EncryptionCount)
MACSignature = First64Bits(MD5(MACKeyN + Pad2 + SHAComponent))
```

`DataLength` 与 `EncryptionCount` 都是 little-endian 32 bit。`EncryptionCount` 是累计加密次数。

FIPS MAC（5.3.6.2）：

```
IV = {0x12,0x34,0x56,0x78,0x90,0xAB,0xCD,0xEF}
MACSignature = First64Bits(HMAC_SHA1(HMACKey, Data + EncryptionCount))
```

数据用 3DES-CBC 加密，先补齐到 8 字节整数倍，补齐字节数写进 TS_SECURITY_HEADER2::padlen。

### 1.5 会话密钥更新（5.3.7）

Non-FIPS：每 4096 个包更新一次。

```
Pad1 = 0x36 * 40      Pad2 = 0x5C * 48
InitialEncryptKey = （128 bit 时） InitialEncryptKey128，否则 First64Bits(InitialEncryptKeyN)
CurrentEncryptKey = 同理
SHAComponent = SHA(InitialEncryptKey + Pad1 + CurrentEncryptKey)
TempKey128   = MD5(InitialEncryptKey + Pad2 + SHAComponent)

// 128 bit
S-TableEncrypt  = InitRC4(TempKey128)
NewEncryptKey128 = RC4(TempKey128, S-TableEncrypt)

// 40/56 bit
TempKey64        = First64Bits(TempKey128)
S-TableEncrypt   = InitRC4(TempKey64)
PreSaltKey       = RC4(TempKey64, S-TableEncrypt)
NewEncryptKey40  = 0xD1269E + Last40Bits(PreSaltKey)
NewEncryptKey56  = 0xD1     + Last56Bits(PreSaltKey)
```

FIPS 等级下整条连接不做密钥更新。

### 1.6 安全包头（2.2.8.1.1.2）

Basic（TS_SECURITY_HEADER）：`flags: u16` + `flagsHi: u16`。

Non-FIPS（TS_SECURITY_HEADER1）：Basic + `dataSignature: [u8;8]`。

FIPS（TS_SECURITY_HEADER2）：`flags: u16` + `flagsHi: u16` + `length: u16`（必须是 0x0010）+ `version: u8`（TSFIPS_VERSION1 = 0x01）+ `padlen: u8` + `dataSignature: [u8;8]`。

标志位：`SEC_EXCHANGE_PKT 0x0001`、`SEC_ENCRYPT 0x0008`、`SEC_INFO_PKT 0x0040`、`SEC_LICENSE_PKT 0x0080`、`SEC_REDIRECTION_PKT 0x0400`、`SEC_SECURE_CHECKSUM 0x0800`、`SEC_FLAGSHI_VALID 0x8000`（`SEC_LICENSE_ENCRYPT_CS/SC` 同为 0x0200，方向不同）。

### 1.7 Client Random 加密（5.3.4.1）

`c = r^e mod n`，`r` 按**小端无符号整数**解释；密文放进 `(bitlen/8) + 8` 字节的零缓冲（512 bit 公钥 → 72 字节）。服务端反向 `r = c^d mod n`。

### 1.8 自动重连 cookie（2.2.4.2 / 2.2.4.3 / 5.5）

```
ARC_SC_PRIVATE_PACKET { cbLen: u32 = 0x1C, Version: u32 = 1, LogonId: u32, ArcRandomBits: [u8;16] }
ARC_CS_PRIVATE_PACKET { cbLen: u32 = 0x1C, Version: u32 = 1, LogonId: u32, SecurityVerifier: [u8;16] }
SecurityVerifier = HMAC_MD5(AutoReconnectRandom, ClientRandom)
```

Enhanced RDP Security 下没有 Client Random，验算时用 32 字节零数组代入。

### 1.9 专有证书签名（5.3.3.1）

```
PublicKeyBlob = wBlobType + wBlobLen + PublicKeyBytes
hash = MD5(dwVersion + dwSigAlgID + dwKeyAlgID + PublicKeyBlob)
s = m^d mod n          // d = 私有指数，n = 64 字节模数
m = s^e mod n          // 校验
```

签名前把 16 字节 MD5 拷进 63 字节缓冲（第 17 字节 `0x00`，18..62 为 `0xFF`，第 63 字节 `0x01`），按小端整数做 RSA。校验通过后要求解出值满足同一布局。

---

## 2 Enhanced RDP Security（MS-RDPBCGR 5.4）

外部安全协议：TLS 1.0/1.1/1.2/1.3、CredSSP、RDSTLS、RDS AAD Auth。
Enhanced 下 `encryptionMethod` 与 `encryptionLevel` 都必须是 0，安全头不出现（Client Info 与 licensing PDU 例外）。
协议标识：`PROTOCOL_RDP 0x00000000`、`PROTOCOL_SSL 0x00000001`、`PROTOCOL_HYBRID 0x00000002`、`PROTOCOL_RDSTLS 0x00000004`、`PROTOCOL_HYBRID_EX 0x00000008`、`PROTOCOL_AAD 0x00000010`。

### 2.1 CredSSP 消息（MS-CSSP 2.2.1）

DER / ASN.1 编码：

```
TSRequest ::= SEQUENCE {
    version     [0] INTEGER,
    negoTokens  [1] NegoData OPTIONAL,
    authInfo    [2] OCTET STRING OPTIONAL,
    pubKeyAuth  [3] OCTET STRING OPTIONAL,
    errorCode   [4] INTEGER OPTIONAL,
    clientNonce [5] OCTET STRING OPTIONAL
}
NegoData ::= SEQUENCE OF SEQUENCE { negoToken [0] OCTET STRING }
TSCredentials ::= SEQUENCE { credType [0] INTEGER, credentials [1] OCTET STRING }
TSPasswordCreds ::= SEQUENCE {
    domainName [0] OCTET STRING, userName [1] OCTET STRING, password [2] OCTET STRING
}
TSSmartCardCreds ::= SEQUENCE {
    pin [0] OCTET STRING, cspData [1] TSCspDataDetail,
    userHint [2] OCTET STRING OPTIONAL, domainHint [3] OCTET STRING OPTIONAL
}
TSCspDataDetail ::= SEQUENCE {
    keySpec [0] INTEGER, cardName [1] OCTET STRING OPTIONAL, readerName [2] OCTET STRING OPTIONAL,
    containerName [3] OCTET STRING OPTIONAL, cspName [4] OCTET STRING OPTIONAL
}
```

`version` 合法值 2..6。`credType`：1 = TSPasswordCreds，2 = TSSmartCardCreds，6 = TSRemoteGuardCreds。
收到的 version 大于本地理解时，按本地理解的版本继续。

### 2.2 CredSSP 时序（MS-CSSP 3.1.5）

1. TLS 握手完成（服务端不请求客户端证书），后续全部消息在 TLS 内。
2. SPNEGO/Kerberos/NTLM 握手，token 装进 `negoTokens`。此阶段 `authInfo` 省略；只有客户端发最后一个 NTLM 消息时，`pubKeyAuth` 才必须与 `negoTokens` 同时出现。
   服务端失败且客户端 version ≥ 3 时，服务端在 `errorCode` 放 NTSTATUS；客户端收到 `errorCode` 必须立刻失败。
3. 客户端算 TLS 绑定哈希并发 `pubKeyAuth`。
4. 服务端校验并回自己的绑定哈希。
5. 客户端校验服务端绑定，然后用 SPNEGO 密钥加密凭据放进 `authInfo`。

版本 5/6 的绑定（必须实现，这是 TLS 通道绑定的核心）：

```
ClientServerHashMagic = "CredSSP Client-To-Server Binding Hash"
ClientServerHash = SHA256(ClientServerHashMagic, Nonce, SubjectPublicKey)
TSRequest.pubKeyAuth = Encrypt(ClientServerHash)

ServerClientHashMagic = "CredSSP Server-To-Client Binding Hash"
ServerClientHash = SHA256(ServerClientHashMagic, Nonce, SubjectPublicKey)
```

字符串必须带上结尾 `\0`。`Nonce` 是客户端生成的 32 字节随机数，放在 `clientNonce`，即 `SEQUENCE { magic || 0x00, nonce, SubjectPublicKey }` 的 SHA-256。
`SubjectPublicKey` 是 X.509 `SubjectPublicKeyInfo` 里的 ASN.1 编码子字段。

版本 2/3/4 的绑定：`pubKeyAuth = Encrypt(SubjectPublicKey)`，服务端回 `Encrypt(SubjectPublicKey 首字节 + 1)`，防止重放。

错序容错：MS-CSSP 4.x 说明 Windows 同时授权两种三元组顺序，实现侧校验时按「顺序不敏感」接受。

---

## 3 NTLM（MS-NLMP 3.3 / 3.4）

```
NTOWFv1(P,U,D) = MD4(UNICODE(P))
LMOWFv1(P,U,D) = DES(UpperCase(P)[0..6], "KGS!@#$%") || DES(UpperCase(P)[7..13], "KGS!@#$%")

NTOWFv2(P,U,D) = HMAC_MD5(MD4(UNICODE(P)), UNICODE(Upper(U) + D))
LMOWFv2       = NTOWFv2
```

NTLMv1（`NTLMSSP_NEGOTIATE_EXTENDED_SESSIONSECURITY` 置位时）：

```
NtChallengeResponse = DESL(ResponseKeyNT, MD5(ServerChallenge || ClientChallenge)[0..7])
LmChallengeResponse = ClientChallenge || Z(16)
SessionBaseKey      = MD4(NTOWF)
```

`DESL(K,D) = DES(K[0..6],D) || DES(K[7..13],D) || DES(K[14..15] || Z(5), D)`。

NTLMv2：

```
temp = 01 01 || Z(6) || Time || ClientChallenge || Z(4) || ServerName || Z(4)
NTProofStr         = HMAC_MD5(ResponseKeyNT, ServerChallenge || temp)
NtChallengeResponse = NTProofStr || temp
LmChallengeResponse = HMAC_MD5(ResponseKeyLM, ServerChallenge || ClientChallenge) || ClientChallenge
SessionBaseKey      = HMAC_MD5(ResponseKeyNT, NTProofStr)
```

`ServerName` 即 `TargetInfo` 字节串。

会话密钥（3.4.5）：

```
SIGNKEY(ExtSessSec, Key, Client) = MD5(Key || "session key to client-to-server signing key magic constant\0")
SIGNKEY(ExtSessSec, Key, Server) = MD5(Key || "session key to server-to-client signing key magic constant\0")
SEALKEY(ExtSessSec, Key, Client) = MD5(Key || "session key to client-to-server sealing key magic constant\0")
SEALKEY(ExtSessSec, Key, Server) = MD5(Key || "session key to server-to-client sealing key magic constant\0")
```

GSS_Wrap（3.4.3 / 3.4.6）：

```
Checksum  = HMAC_MD5(SigningKey, SeqNum || Message)[0..7]
Ciphertext = RC4(SealKey, Message)
Signature  = 01 00 00 00 || RC4(SealKey_stream, Checksum) || SeqNum
```

注意：`RC4(SealKey, Message)` 与 `RC4(SealKey, Checksum)` 用的是**同一条 RC4 密钥流**，先后顺序是先数据后校验和。

---

## 4 与 RustTSC 的对应

| 规格节 | 实现位置 |
| --- | --- |
| 5.3.1 / 5.3.2 | `rusttsc-crypto::standard::negotiation` |
| 5.3.3.1 | `rusttsc-crypto::cert::proprietary` |
| 5.3.4 | `rusttsc-crypto::blast`（Client Random 加解密） |
| 5.3.5 | `rusttsc-crypto::derive::nonfips` / `fips` |
| 5.3.6 | `rusttsc-crypto::mac` + `symmetric` |
| 5.3.7 | `rusttsc-crypto::symmetric::StreamKeys::update` |
| 5.3.8 / 2.2.8.1.1.2 | `rusttsc-crypto::header` |
| 5.4 | `rusttsc-crypto::tls` / `credssp` / `rdstls` |
| 5.5 | `rusttsc-crypto::blast::arc` |
| [MS-CSSP] | `rusttsc-crypto::credssp` |
| [MS-NLMP] | `rusttsc-crypto::ntlm` |
| X.509 校验 | `rusttsc-crypto::cert` |
