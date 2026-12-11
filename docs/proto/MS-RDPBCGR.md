# MS-RDPBCGR — 基础连接与图形远程处理

> 依据 Microsoft Open Specifications `[MS-RDPBCGR]`（v20260511 系列）整理，配套 X.224 [X224]、MCS/GCC [T125]/[T124]、TPKT [T123]。字段名与常量保留规范原名。
> 本笔记是 RustTSC 协议层的实现基准：`crates/rusttsc-pdu`。

## 0. 分层总览

| 层 | 封装 | 字节 | 说明 |
| --- | --- | --- | --- |
| TPKT | `tpktHeader` | 4 | `version=0x03`, `reserved=0x00`, `length`(u16 BE) 含自身 |
| X.224 / COTP | `x224Data` | 3 | `li=0x02`, `type=0xF0`(DT Data), `EOT=0x80` |
| MCS | `mcsCi` / `mcsCrsp` | 变长 | BER 编码，仅连接序列用；之后为 `SendDataRequest/Indication` |
| GCC | `gccCCrq` / `gccCCrsp` | 变长 | PER 编码，内含 TLV 数据块 |
| Security | `TS_SECURITY_HEADER` | 4/12 | 仅当 Standard RDP Security 激活 |
| Share Control | `TS_SHARECONTROLHEADER` | 6 | 之后是具体 PDU |

X.224 连接阶段 PDU 类型（1 字节）：

| 名称 | 值 | 方向 |
| --- | --- | --- |
| `CR` Connection Request | `0xE0` | C→S |
| `CC` Connection Confirm | `0xD0` | S→C |
| `DT` Data TPDU | `0xF0` | 双向 |
| `DR` Disconnect Request | `0x80` | 双向 |
| `ER` Error | `0x70` | 双向 |

TPKT 总长上限：Standard 场景 1024 字节 `userData`；服务端在 `RDP_NEG_RSP.flags` 置 `EXTENDED_CLIENT_DATA_SUPPORTED (0x01)` 后放宽到 4096。

---

## 1. 连接序列（10 个阶段）

| # | 阶段 | 主要 PDU |
| --- | --- | --- |
| 1 | Connection Initiation | `X.224 Connection Request` → `X.224 Connection Confirm` |
| 2 | Basic Settings Exchange | `MCS Connect Initial`(GCC CCRq) → `MCS Connect Response`(GCC CCRsp) |
| 3 | Channel Connection | `MCS Erect Domain Request` → `Attach User Request/Confirm` → `Channel Join Request/Confirm` ×N |
| 4 | RDP Security Commencement | `Security Exchange PDU`（仅 Standard Security + 加密）|
| 5 | Secure Settings Exchange | `Client Info PDU` |
| 6 | Optional Connect-Time Auto-Detection | 见 §9 |
| 7 | Licensing | `[MS-RDPELE]` PDU 序列 |
| 8 | Optional Multitransport Bootstrapping | `Server Initiate Multitransport Request` → `Client Initiate Multitransport Response` |
| 9 | Capabilities Exchange | `Server Demand Active`(+`Monitor Layout`) → `Client Confirm Active` |
| 10 | Connection Finalization | `Client Synchronize`/`Control(Cooperate)`/`Control(Request Control)`/`Font List` → `Server Synchronize`/`Control(Cooperate)`/`Control(Granted Control)`/`Font Map` |

时序约束：

- 1–5、9 严格同步；阶段 10 的服务端 PDU 依赖客户端 PDU。
- 客户端 `Confirm Active` 之后即可发输入；服务端收到 `Font List` 之后才可发图形。
- 阶段 10 的客户端 PDU 之间无服务端依赖，可批量发送但需保序。
- RDP 8.1/10.x 客户端把全部 `Channel Join Request` 一次性批量发出；旧客户端逐个等确认。

### 1.1 X.224 Connection Request / Confirm

`Client_X_224_Connection_Request_PDU`：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `tpktHeader` | 4B | 见 §0 |
| `x224Crq` | 7B | `li=0x06, type=0xE0, dst-ref=0x0000, src-ref=0x0000, class=0x00` |
| `routingToken` | 变长 | 可选，`Cookie: mstshash=<user>\r\n` |
| `rdpNegReq` | 8B | 可选，`RDP_NEG_REQ` |
| `rdpCorrelationInfo` | 变长 | 可选，需 `CORRELATION_INFO_PRESENT (0x08)` |

`Server_X_224_Connection_Confirm_PDU`：`li=0x06, type=0xD0, dst-ref(2B), src-ref(2B), class=0x00` + 可选 `rdpNegRsp` + 可选 `rdpCorrelationInfo`。

### 1.2 RDP 协商

`RDP_NEG_REQ`

| 字段 | 类型 | 长度 | 取值 |
| --- | --- | --- | --- |
| `type` | u8 | 1 | `0x01` TYPE_RDP_NEG_REQ |
| `flags` | u8 | 1 | `0x01` RESTRICTED_ADMIN_MODE_REQUIRED；`0x02` REDIRECTED_AUTHENTICATION_MODE_REQUIRED；`0x08` CORRELATION_INFO_PRESENT |
| `length` | u16 | 2 | `0x0008` |
| `requestedProtocols` | u32 | 4 | 见下表 |

| requestedProtocols 取值 | 值 |
| --- | --- |
| `PROTOCOL_RDP` | `0x00000000` |
| `PROTOCOL_SSL` | `0x00000001` |
| `PROTOCOL_HYBRID` | `0x00000002` |
| `PROTOCOL_RDSTLS` | `0x00000004` |
| `PROTOCOL_HYBRID_EX` | `0x00000008` |
| `PROTOCOL_RDSAAD` | `0x00000010` |

`RDP_NEG_RSP`：`type=0x02`，`flags`：`EXTENDED_CLIENT_DATA_SUPPORTED 0x01`、`DYNVC_GFX_PROTOCOL_SUPPORTED 0x02`、`NEGRSP_FLAG_RESERVED 0x04`、`RESTRICTED_ADMIN_MODE_SUPPORTED 0x08`、`REDIRECTED_AUTHENTICATION_MODE_SUPPORTED 0x10`；`length=0x0008`；`selectedProtocol` 同上表。

`RDP_NEG_FAILURE`：`type=0x03`，`length=0x0008`，`failureCode`：

| 名称 | 值 | 名称 | 值 |
| --- | --- | --- | --- |
| `SSL_REQUIRED_BY_SERVER` | `0x00000001` | `SSL_NOT_ALLOWED_BY_SERVER` | `0x00000002` |
| `SSL_CERT_NOT_ON_SERVER` | `0x00000003` | `INCONSISTENT_FLAGS` | `0x00000004` |
| `HYBRID_REQUIRED_BY_SERVER` | `0x00000005` | `SSL_WITH_USER_AUTH_REQUIRED_BY_SERVER` | `0x00000006` |

### 1.3 MCS Connect Initial（GCC Conference Create Request）

`Client_MCS_Connect_Initial_PDU_with_GCC_Conference_Create_Request`：

| 字段 | 长度 | 说明 |
| --- | --- | --- |
| `tpktHeader` | 4B | — |
| `x224Data` | 3B | — |
| `mcsCi` | 变长 | BER，definite-length；`userData` 承载 GCC CCRq |
| `gccCCrq` | 变长 | PER；`userData` 为拼接的 Client Data Blocks |

`mcsCi` 的 BER 结构（T125 §11.1）：

```
ConnectInitial ::= [APPLICATION 101] SEQUENCE {
  callingDomainSelector  OCTET_STRING,   -- 0x01 "D"
  calledDomainSelector   OCTET_STRING,   -- 0x01 "D"
  upwardFlag             BOOLEAN,        -- TRUE
  targetParameters       SEQUENCE OF TargetParameter,
  minimumParameters      SEQUENCE OF TargetParameter,
  maximumParameters      SEQUENCE OF TargetParameter,
  userData               OCTET_STRING }
TargetParameter ::= SEQUENCE { maxChannelIds INTEGER, maxUserIds INTEGER,
  maxTokenIds INTEGER, numPriorities INTEGER, minThroughput INTEGER,
  maxHeight INTEGER, maxMCSPDUsize INTEGER, protocolVersion INTEGER }
```

MS 客户端固定使用 `ClientNetworkData` 之外的固定 target 三元组（三次重复同一组值），要点是 `maxMCSPDUsize = 65535` 与 `protocolVersion = 2`。

`gccCCrq` 的 PER 编码固定前导：

| 字节 | 含义 |
| --- | --- |
| `00 05 00 14 7C 00 01` | GCC Connect PDU 头（`T.124` userData 长度前缀）|
| `2A 14 76 0A 01 01 00 00 00 00` | `ConferenceCreateRequest` 固定串 |
| 之后 | `userData` = `numberOfSets = 1` + 各 Client Data Block 拼接 |

`CS_CORE` 之后的 `userData` 前缀固定为 `0xC001 0x0000`（`TS_UD_HEADER` + `version` 高 4 字节由数据块自身给出）。

### 1.4 Client Data Blocks（GCC userData TLV）

`TS_UD_HEADER`（每个数据块的前 4 字节）：

| 字段 | 类型 | 长度 | 说明 |
| --- | --- | --- | --- |
| `type` | u16 LE | 2 | 见下表 |
| `length` | u16 LE | 2 | 含本头的数据块总长 |

| 客户端块 | 值 | 服务端块 | 值 |
| --- | --- | --- | --- |
| `CS_CORE` | `0xC001` | `SC_CORE` | `0x0C01` |
| `CS_SECURITY` | `0xC002` | `SC_SECURITY` | `0x0C02` |
| `CS_NET` | `0xC003` | `SC_NET` | `0x0C03` |
| `CS_CLUSTER` | `0xC004` | `SC_MCS_MSGCHANNEL` | `0x0C04` |
| `CS_MONITOR` | `0xC005` | `SC_MULTITRANSPORT` | `0x0C08` |
| `CS_MCS_MSGCHANNEL` | `0xC006` | — | — |
| `CS_MONITOR_EX` | `0xC008` | — | — |
| `CS_MULTITRANSPORT` | `0xC00A` | — | — |
| `CS_UNUSED1` | `0xC00C` | — | — |

数据块顺序可任意，靠 `TS_UD_HEADER.type` 识别。

#### 1.4.1 TS_UD_CS_CORE

| 字段 | 类型 | 长度 | 说明 / 取值 |
| --- | --- | --- | --- |
| `header` | TS_UD_HEADER | 4 | `type=0xC001` |
| `version` | u32 LE | 4 | RDP 版本；`0x00080004` = RDP 5.0–8.1，`0x00080005` = 10.0，… `0x00080011` = 10.12 |
| `desktopWidth` | u16 | 2 | 像素 |
| `desktopHeight` | u16 | 2 | 像素 |
| `colorDepth` | u16 | 2 | `RNS_UD_COLOR_4BPP 0xCA00`、`RNS_UD_COLOR_8BPP 0xCA01` |
| `SASSequence` | u16 | 2 | `RNS_UD_SAS_DEL 0xAA03` |
| `keyboardLayout` | u32 | 4 | 输入法标识（HKL 低 16 位），0 表示用默认 |
| `clientBuild` | u32 | 4 | 内部版本号 |
| `clientName` | UTF-16LE | 32 | ≤15 字符 + NUL |
| `keyboardType` | u32 | 4 | 见下 |
| `keyboardSubType` | u32 | 4 | OEM 值 |
| `keyboardFunctionKey` | u32 | 4 | 功能键数量 |
| `imeFileName` | UTF-16LE | 64 | ≤31 字符 + NUL |
| `postBeta2ColorDepth` | u16 | 2 | `0xCA00`/`0xCA01`/`0xCA02`(15bpp 555)/`0xCA03`(16bpp 565)/`0xCA04`(24bpp) |
| `clientProductId` | u16 | 2 | 建议 1 |
| `serialNumber` | u32 | 4 | 建议 0 |
| `highColorDepth` | u16 | 2 | `0x0004`/`0x0008`/`0x000F`/`0x0010`/`0x0018` |
| `supportedColorDepths` | u16 | 2 | `RNS_UD_24BPP_SUPPORT 0x0001`、`RNS_UD_16BPP_SUPPORT 0x0002`、`RNS_UD_15BPP_SUPPORT 0x0004`、`RNS_UD_32BPP_SUPPORT 0x0008` |
| `earlyCapabilityFlags` | u16 | 2 | 见下 |
| `clientDigProductId` | UTF-16LE | 64 | 唯一标识 |
| `connectionType` | u8 | 1 | `0x01` modem…`0x07` autodetect |
| `pad1octet` | u8 | 1 | 对齐填充 |
| `serverSelectedProtocol` | u32 | 4 | 回填 `RDP_NEG_RSP.selectedProtocol` |
| `desktopPhysicalWidth` | u32 | 4 | 毫米，10–10000 有效 |
| `desktopPhysicalHeight` | u32 | 4 | 毫米 |
| `desktopOrientation` | u16 | 2 | `0`/`90`/`180`/`270` |
| `desktopScaleFactor` | u32 | 4 | 100–500（%）|
| `deviceScaleFactor` | u32 | 4 | `100`/`140`/`180` |

`keyboardType`：`0x01` IBM PC/XT 83 键、`0x02` Olivetti 102 键、`0x03` IBM PC/AT 84 键、`0x04` IBM 增强 101/102 键、`0x05` Nokia 1050、`0x06` Nokia 9140、`0x07` 日文、`0x08` 韩文。

`earlyCapabilityFlags`（关键位）：

| 名称 | 值 | 含义 |
| --- | --- | --- |
| `RNS_UD_CS_SUPPORT_ERRINFO_PDU` | `0x0001` | 支持 Set Error Info PDU |
| `RNS_UD_CS_WANT_32BPP_SESSION` | `0x0002` | 请求 32bpp 会话（此时 `highColorDepth` 置 24）|
| `RNS_UD_CS_SUPPORT_STATUSINFO_PDU` | `0x0004` | 支持 Server Status Info PDU |
| `RNS_UD_CS_STRONG_ASYMMETRIC_KEYS` | `0x0008` | 支持 >512 位非对称密钥 |
| `RNS_UD_CS_RELATIVE_MOUSE_INPUT` | `0x0010` | 支持相对鼠标模式 |
| `RNS_UD_CS_VALID_CONNECTION_TYPE` | `0x0020` | `connectionType` 有效 |
| `RNS_UD_CS_SUPPORT_MONITOR_LAYOUT_PDU` | `0x0040` | 支持 Monitor Layout PDU |
| `RNS_UD_CS_SUPPORT_NETCHAR_AUTODETECT` | `0x0080` | 支持网络特征探测 |
| `RNS_UD_CS_SUPPORT_DYNVC_GFX_PROTOCOL` | `0x0100` | 支持 EGFX（隐式要求支持 netchar）|
| `RNS_UD_CS_SUPPORT_DYNAMIC_TIME_ZONE` | `0x0200` | 支持动态 DST |
| `RNS_UD_CS_SUPPORT_HEARTBEAT_PDU` | `0x0400` | 支持 Heartbeat PDU |
| `RNS_UD_CS_SUPPORT_SKIP_CHANNELJOIN` | `0x0800` | 跳过 MCS Channel Join |

字段存在性规则（实现必须遵守）：`postBeta2ColorDepth` 缺失 ⇒ 其后全部缺失；`clientProductId` 需要前一项存在；依此类推逐级串联，最后 `deviceScaleFactor` 需 `desktopScaleFactor` 存在。

#### 1.4.2 TS_UD_CS_SEC / TS_UD_CS_NET / TS_UD_CS_CLUSTER

`TS_UD_CS_SEC`（固定 12 字节）：

| 字段 | 类型 | 长度 | 取值 |
| --- | --- | --- | --- |
| `header` | TS_UD_HEADER | 4 | `type=0xC002` |
| `encryptionMethods` | u32 | 4 | `40BIT_ENCRYPTION_FLAG 0x00000001`、`128BIT 0x00000002`、`56BIT 0x00000008`、`FIPS 0x00000010` |
| `extEncryptionMethods` | u32 | 4 | 仅 French locale 使用，其余置 0 |

`TS_UD_CS_NET`：`header`(4) + `channelCount`(u32, ≤31) + `channelDefArray`：

`CHANNEL_DEF`：`name`(8B ASCII，不足补 `0x00`) + `options`(u32)：`CHANNEL_OPTION_INITIALIZED 0x80000000`、`CHANNEL_OPTION_ENCRYPT_RDP 0x40000000`、`CHANNEL_OPTION_ENCRYPT_SC 0x20000000`、`CHANNEL_OPTION_ENCRYPT_CS 0x10000000`、`CHANNEL_OPTION_PRI_HIGH 0x08000000`、`PRI_MED 0x04000000`、`PRI_LOW 0x02000000`、`CHANNEL_OPTION_COMPRESS_RDP 0x00800000`、`CHANNEL_OPTION_COMPRESS 0x00400000`、`CHANNEL_OPTION_SHOW_PROTOCOL 0x00200000`、`REMOTE_CONTROL_PERSISTENT 0x00100000`。

`TS_UD_CS_CLUSTER`：`header`(4, `0xC004`) + `Flags`(u32) + `RedirectedSessionID`(u32)：

| 名称 | 值 | 含义 |
| --- | --- | --- |
| `REDIRECTION_SUPPORTED` | `0x00000001` | 可接收重定向包 |
| `REDIRECTED_SESSIONID_FIELD_VALID` | `0x00000002` | 会话 ID 字段有效 |
| `ServerSessionRedirectionVersionMask` | `0x0000003C` | 4 位版本域，取值 0–5 对应 `REDIRECTION_VERSION1..6` |
| `REDIRECTED_SMARTCARD` | `0x00000040` | 使用智能卡登录 |

#### 1.4.3 TS_UD_CS_MONITOR / CS_MONITOR_EX / CS_MULTITRANSPORT

`TS_UD_CS_MONITOR`：`header`(4, `0xC005`) + `flags`(u32) + `monitorCount`(u32) + `monitorDefArray`：

`TS_MONITOR_DEF`：`left`(i32)、`top`(i32)、`right`(i32)、`bottom`(i32)、`flags`(u32)：`TS_MONITOR_PRIMARY 0x00000001`。

`TS_UD_CS_MONITOR_EX`：`header`(4, `0xC008`) + `monitorAttributeSize`(u32) + `monitorCount`(u32) + `monitorAttributes`：

`TS_MONITOR_ATTRIBUTES`：`physicalWidth`(u32)、`physicalHeight`(u32)、`orientation`(u32)、`desktopScaleFactor`(u32)、`deviceScaleFactor`(u32)。

`TS_UD_CS_MULTITRANSPORT`：`header`(4, `0xC00A`) + `flags`(u32)：`MULTITRANSPORT_FLAGS_RELIABLE 0x00000001`（请求 RDP-UDP 隧道）。

`TS_UD_CS_MCS_MSGCHANNEL`：`header`(4, `0xC006`) + `MCSChannelID`(u32)。

### 1.5 Server Data Blocks（GCC Conference Create Response）

`Server_MCS_Connect_Response_PDU_with_GCC_Conference_Create_Response`：

| 字段 | 长度 | 说明 |
| --- | --- | --- |
| `tpktHeader` + `x224Data` | 7B | — |
| `mcsCrsp` | 变长 | BER `ConnectResponse`；`result = 0` 表示成功 |
| `gccCCrsp` | 变长 | PER；`userData` = `numberOfSets = 1` + Server Data Blocks |

`mcsCrsp` 的 BER 结构：

```
ConnectResponse ::= [APPLICATION 102] SEQUENCE {
  result                INTEGER,
  calledConnectId       INTEGER,
  domainParameters      SEQUENCE OF DomainParameter,
  userData              OCTET_STRING }
DomainParameter ::= SEQUENCE { maxChannelIds, maxUserIds, maxTokenIds,
  numPriorities, minThroughput, maxHeight, maxMCSPDUsize, protocolVersion }
```

`gccCCrsp` 固定前导：`00 05 00 14 7C 00 01 00 2A 14 76 0A 01 01 00 00 00 00` 之后为 `numberOfSets(2) = 0x0001` + 数据块。

#### 1.5.1 TS_UD_SC_CORE

| 字段 | 类型 | 长度 | 说明 |
| --- | --- | --- | --- |
| `header` | TS_UD_HEADER | 4 | `type=0x0C01` |
| `version` | u32 | 4 | 服务端支持的 RDP 版本（如 `0x00080004`）|
| `clientRequestedProtocols` | u32 | 4 | 可选，回显客户端 `requestedProtocols` |

#### 1.5.2 TS_UD_SC_SEC1 / TS_UD_SC_NET

| 字段 | 类型 | 长度 | 说明 |
| --- | --- | --- | --- |
| `header` | TS_UD_HEADER | 4 | `type=0x0C02` |
| `encryptionMethod` | u32 | 4 | `ENCRYPTION_METHOD_NONE 0x00`、`40BIT 0x01`、`128BIT 0x02`、`56BIT 0x08`、`FIPS 0x10` |
| `encryptionLevel` | u32 | 4 | `NONE 0x00`、`LOW 0x01`、`CLIENT_COMPATIBLE 0x02`、`HIGH 0x03`、`FIPS 0x04` |
| `serverRandomLen` | u32 | 4 | 可选；两个 method/level 均为 0 时不得出现，否则必须为 `0x00000020` |
| `serverCertLen` | u32 | 4 | 可选 |
| `serverRandom` | bytes | 变长 | 32 字节服务端随机数 |
| `serverCertificate` | bytes | 变长 | `PROPRIETARYSERVERCERTIFICATE` 或 X.509 链 |

`TS_UD_SC_NET`：`header`(4, `0x0C03`) + `MCSChannelId`(u16) + `channelCount`(u16) + `channelIdArray`(u16 × N，与客户端 `CHANNEL_DEF` 顺序一一对应)。

`TS_UD_SC_MCS_MSGCHANNEL`：`header`(4, `0x0C04`) + `MCSChannelID`(u32)。
`TS_UD_SC_MULTITRANSPORT`：`header`(4, `0x0C08`) + `flags`(u32)（`MULTITRANSPORT_FLAGS_RELIABLE 0x01`、`SOFT_SYNC 0x02`）。

### 1.6 MCS 连接阶段

- `Client_MCS_Erect_Domain_Request`：`BER` `[APPLICATION 104]` + `subHeight=1` + `subInterval=1`（全为 `0x01` 的 2 字节序列）。
- `Client_MCS_Attach_User_Request`：`[APPLICATION 101]` 空序列（`BER: 0x7F 0x65 0x00`）。
- `Server_MCS_Attach_User_Confirm`：`result=0` + `userId`(u16，MCS 用户通道)。
- `Client_MCS_Channel_Join_Request`：`initiator`(u16) + `channelId`(u16)。
- `Server_MCS_Channel_Join_Confirm`：`result`(u8) + `initiator`(u16) + `requested`(u16) + `channelId`(u16)。

用户通道 = `userId`；I/O 通道 = `1009`（`MCS_GLOBAL_CHANNEL`）；虚拟通道 ID 来自 `TS_UD_SC_NET.channelIdArray`。

### 1.7 Security Exchange / Client Info

`Client_Security_Exchange_PDU`：`tpktHeader` + `x224Data` + `mcsSDrq`(BER SendDataRequest，`channelId = MCS_GLOBAL_CHANNEL`) + `securityHeader`(可选) + `clientRandom`(32B 变长) + `padding`。`clientRandom` 前置 8 字节 `SEC_RANDOM` 结构；用服务端公钥 RSA 加密。

`Client_Info_PDU` 结构：

| 字段 | 说明 |
| --- | --- |
| `tpktHeader` + `x224Data` + `mcsSDrq` | — |
| `securityHeader` | `TS_SECURITY_HEADER`/`HEADER1`/`HEADER2`，本 PDU 恒有 |
| `infoPacket` | `TS_INFO_PACKET`（`codePage`、`flags`、`cbDomain`/`cbUserName`/`cbPassword`/`cbAlternateShell`/`cbWorkingDir`、各 UTF-16LE 串、可选 `TS_EXTENDED_INFO_PACKET`）|

`TS_INFO_PACKET.flags`：

| 名称 | 值 |
| --- | --- |
| `INFO_MOUSE` | `0x00000001` |
| `INFO_DISABLECTRLALTDEL` | `0x00000002` |
| `INFO_AUTOLOGON` | `0x00000008` |
| `INFO_UNICODE` | `0x00000010` |
| `INFO_MAXIMIZESHELL` | `0x00000020` |
| `INFO_LOGONNOTIFY` | `0x00000040` |
| `INFO_COMPRESSION` | `0x00000080` |
| `INFO_ENABLEWINDOWSKEY` | `0x00000100` |
| `INFO_REMOTECONSOLEAUDIO` | `0x00002000` |
| `INFO_FORCE_ENCRYPTED_CS_PDU` | `0x00004000` |
| `INFO_RAIL` | `0x00008000` |
| `INFO_LOGONERRORS` | `0x00010000` |
| `INFO_MOUSE_HAS_WHEEL` | `0x00020000` |
| `INFO_PASSWORD_IS_SC_PIN` | `0x00040000` |
| `INFO_NOAUDIOPLAYBACK` | `0x00080000` |
| `INFO_USING_SAVED_CREDS` | `0x00100000` |
| `RNS_INFO_AUDIOCAPTURE` | `0x00200000` |
| `RNS_INFO_VIDEO_DISABLE` | `0x00400000` |
| `INFO_COMPRESSION_TYPE_8_BIT` | `0x00000400` |
| `INFO_COMPRESSION_TYPE_6_BIT` | `0x00000800` |
| `INFO_LONG_CREDENTIALS` | `0x00000200`（`cbPassword` 等用 16 位）|

`TS_EXTENDED_INFO_PACKET`：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `clientAddressFamily` | u16 | `AF_INET 0x0002` / `AF_INET6 0x0017` |
| `cbClientAddress` | u16 | 含 NUL 的字符数 |
| `clientAddress` | UTF-16LE | 客户端 IP |
| `cbClientDir` | u16 | — |
| `clientDir` | UTF-16LE | 客户端工作目录 |
| `clientTimeZone` | `TS_TIME_ZONE_INFORMATION` | 172B |
| `clientSessionId` | u32 | 控制台会话为 0 |
| `performanceFlags` | u32 | 见下 |
| `cbAutoReconnectCookie` | u16 | 0 或 28 |
| `autoReconnectCookie` | `ARC_CS_PRIVATE_PACKET` | 28B |
| `reserved1` | u16 | — |
| `reserved2` | u16 | — |
| `cbDynamicDSTTimeZoneKeyName` | u16 | 可选 |
| `dynamicDSTTimeZoneKeyName` | UTF-16LE | 可选 |
| `dynamicDaylightTimeDisabled` | u8 | 可选 |

`performanceFlags`：`PERF_DISABLE_WALLPAPER 0x00000001`、`PERF_DISABLE_FULLWINDOWDRAG 0x00000002`、`PERF_DISABLE_MENUANIMATIONS 0x00000004`、`PERF_DISABLE_THEMING 0x00000008`、`PERF_ENABLE_FONT_SMOOTHING 0x00000010`、`PERF_ENABLE_DESKTOP_COMPOSITION 0x00000020`、`PERF_DISABLE_CURSOR_SHADOW 0x00000040`、`PERF_DISABLE_CURSORSETTINGS 0x00000080`、`PERF_ENABLE_CURSOR_SHADOW 0x00000100`。

---

## 2. 能力交换

### 2.1 Demand Active / Confirm Active

`Server_Demand_Active_PDU` / `Client_Confirm_Active_PDU` 共用 `TS_DEMAND_ACTIVE_PDU` / `TS_CONFIRM_ACTIVE_PDU`：

| 字段 | 类型 | 长度 | 说明 |
| --- | --- | --- | --- |
| `shareControlHeader` | `TS_SHARECONTROLHEADER` | 6 | `totalLength`(u16)、`pduType`(u16)、`PDUSource`(u16) |
| `shareId` | u32 | 4 | 会话共享 ID |
| `lengthSourceDescriptor` | u16 | 2 | — |
| `lengthCombinedCapabilities` | u16 | 2 | — |
| `sourceDescriptor` | bytes | 变长 | 如 `"RDP"` |
| `numberCapabilities` | u16 | 2 | — |
| `pad2Octets` | u16 | 2 | — |
| `capabilitySets` | `TS_CAPS_SET[]` | 变长 | — |

`pduType`（`TS_SHARECONTROLHEADER.pduType`）：`PDUTYPE_DEMANDACTIVEPDU 0x0001`、`PDUTYPE_CONFIRMACTIVEPDU 0x0003`、`PDUTYPE_DEACTIVATEALLPDU 0x0006`、`PDUTYPE_DATAPDU 0x0007`、`PDUTYPE_SERVER_STATUS 0x0008`。置 `TS_PROTOCOL_VERSION 0x0010`（低 4 位为版本号）。

`TS_CAPS_SET`：`capabilitySetType`(u16) + `lengthCapability`(u16，含本 4 字节) + `capabilityData`。

`TS_CONFIRM_ACTIVE_PDU` 独有：`shareId` 后接 `originatorId`(u16) + `lengthSourceDescriptor`(u16) + `sourceDescriptor` + `numCapabilities` + `pad2Octets` + `capabilitySets`。

### 2.2 能力集类型与 ID

| 能力集 | capabilitySetType | 结构 |
| --- | --- | --- |
| `CAPSTYPE_GENERAL` | `0x0001` | `TS_GENERAL_CAPABILITYSET` |
| `CAPSTYPE_BITMAP` | `0x0002` | `TS_BITMAP_CAPABILITYSET` |
| `CAPSTYPE_ORDER` | `0x0003` | `TS_ORDER_CAPABILITYSET` |
| `CAPSTYPE_BITMAPCACHE` | `0x0004` | `TS_BITMAPCACHE_CAPABILITYSET`（Rev1）|
| `CAPSTYPE_CONTROL` | `0x0005` | `TS_CONTROL_CAPABILITYSET` |
| `CAPSTYPE_ACTIVATION` | `0x0007` | `TS_WINDOWACTIVATION_CAPABILITYSET` |
| `CAPSTYPE_POINTER` | `0x0008` | `TS_POINTER_CAPABILITYSET` |
| `CAPSTYPE_SHARE` | `0x0009` | `TS_SHARE_CAPABILITYSET` |
| `CAPSTYPE_COLORCACHE` | `0x000A` | `TS_COLORTABLECACHE_CAPABILITYSET`（`[MS-RDPEGDI]`）|
| `CAPSTYPE_SOUND` | `0x000C` | `TS_SOUND_CAPABILITYSET` |
| `CAPSTYPE_INPUT` | `0x000D` | `TS_INPUT_CAPABILITYSET` |
| `CAPSTYPE_FONT` | `0x000E` | `TS_FONT_CAPABILITYSET` |
| `CAPSTYPE_BRUSH` | `0x000F` | `TS_BRUSH_CAPABILITYSET`（`[MS-RDPEGDI]`）|
| `CAPSTYPE_GLYPHCACHE` | `0x0010` | `TS_GLYPHCACHE_CAPABILITYSET`（同上）|
| `CAPSTYPE_OFFSCREENCACHE` | `0x0011` | `TS_OFFSCREEN_CAPABILITYSET`（同上）|
| `CAPSTYPE_BITMAPCACHE_HOSTSUPPORT` | `0x0012` | `TS_BITMAPCACHE_HOSTSUPPORT_CAPABILITYSET` |
| `CAPSTYPE_BITMAPCACHE_REV2` | `0x0013` | `TS_BITMAPCACHE_CAPABILITYSET_REV2` |
| `CAPSTYPE_VIRTUALCHANNEL` | `0x0014` | `TS_VIRTUALCHANNEL_CAPABILITYSET` |
| `CAPSTYPE_DRAWNINEGRIDCACHE` | `0x0015` | `TS_DRAW_NINEGRID_CAPABILITYSET`（`[MS-RDPEGDI]`）|
| `CAPSTYPE_DRAWGDIPLUS` | `0x0016` | `TS_DRAW_GDIPLUS_CAPABILITYSET`（同上）|
| `CAPSTYPE_RAIL` | `0x0017` | `TS_RAIL_CAPABILITYSET`（`[MS-RDPERP]`）|
| `CAPSTYPE_WINDOW` | `0x0018` | `TS_WINDOWLIST_CAPABILITYSET`（同上）|
| `CAPSTYPE_COMPDESK` | `0x0019` | `TS_COMPDESK_CAPABILITYSET` |
| `CAPSTYPE_MULTIFRAGMENTUPDATE` | `0x001A` | `TS_MULTIFRAGMENTUPDATE_CAPABILITYSET` |
| `CAPSTYPE_LARGE_POINTER` | `0x001B` | `TS_LARGE_POINTER_CAPABILITYSET` |
| `CAPSTYPE_SURFCMDS` | `0x001C` | `TS_SURFCMDS_CAPABILITYSET` |
| `CAPSTYPE_BITMAPCODECS` | `0x001D` | `TS_BITMAPCODECS_CAPABILITYSET` |

服务端在 `Demand Active` 中发送与客户端在 `Confirm Active` 中发送的能力集**不必相同**：客户端必须回显 `General`/`Bitmap`/`Order`/`Pointer`/`Input`/`VirtualChannel`/`Font`（以及自身支持的全部集合），未识别的集合直接忽略。

`TS_GENERAL_CAPABILITYSET` 关键字段：`osMajorType`、`osMinorType`、`protocolVersion`（`TS_CAPS_PROTOCOLVERSION 0x0200`）、`pad2octetsA`、`generalCompressionTypes`、`extraFlags`、`updateCapabilityFlag`、`remoteUnshareFlag`、`generalCompressionLevel`、`refreshRectSupport`、`suppressOutputSupport`。

`extraFlags`：`FASTPATH_OUTPUT_SUPPORTED 0x0001`、`NO_BITMAP_COMPRESSION_HDR 0x0400`、`LONG_CREDENTIALS_SUPPORTED 0x0004`、`AUTORECONNECT_SUPPORTED 0x0008`、`ENC_SALTED_CHECKSUM 0x0010`。

`TS_ORDER_CAPABILITYSET`：`terminalDescriptor`(16B)、`pad4octetsA`、`desktopWidth`、`desktopHeight`、`pad2octetsA`、`keyboardType`、`keyboardSubType`、`keyboardFunctionKey`、`keyboardType`、`keyboardSubType`… 以及两个 36B 的 `textFlags`/`orderSupport` 位图数组（`orderSupport[0..31]`，按 `NEGOTIATEORDERSUPPORT` 位标识支持哪些 order）。

`TS_BITMAP_CAPABILITYSET`：`preferredBitsPerPixel`、`receive1BitPerPixel`、`receive4BitPerPixel`、`receive8BitPerPixel`、`desktopWidth`、`desktopHeight`、`pad2octets`、`desktopResizeFlag`、`bitmapCompressionFlag`、`highColorFlags`、`drawingFlags`。

`TS_POINTER_CAPABILITYSET`：`colorPointerFlag`、`colorPointerCacheSize`、`pointerCacheSize`（可选）、`pad2octets`。

`TS_INPUT_CAPABILITYSET`：`inputFlags`、`pad2octetsA`、`keyboardLayout`、`keyboardType`、`keyboardSubType`、`keyboardFunctionKey`、`imeFileName`(64B)。

`TS_VIRTUALCHANNEL_CAPABILITYSET`：`flags`（`VCCAPS_NO_COMPR 0x00000000`、`VCCAPS_COMPR_SC 0x00000001`、`VCCAPS_COMPR_CS_8K 0x00000002`）、`VCChunkSize`（可选）。

`TS_MULTIFRAGMENTUPDATE_CAPABILITYSET`（`0x001A`）：`MaxPDUSize`（最大虚拟通道 PDU 大小，最小 `0x00000400`）。

`TS_BITMAPCODECS_CAPABILITYSET`（`0x001D`）：`bitmapCodecCount`(u8) + `pad`(3B) + `bitmapCodecArray`：

`TS_BITMAPCODEC`：`codecGUID`(16B) + `codecID`(u8) + `codecNameLength`(u16) + `codecName`(UTF-16LE)。

`TS_SURFCMDS_CAPABILITYSET`（`0x001C`）：`cmdFlags`（`SURFCMDS_SETSURFACEBITS 0x00000002`、`SURFCMDS_FRAMEMARKER 0x00000010`、`SURFCMDS_STREAMSURFACEBITS 0x00000040`）。

### 2.3 Deactivate-All / Synchronize / Control / Font

`Server_Deactivate_All_PDU` = `TS_DEACTIVATE_ALL_PDU`：`shareControlHeader`(`pduType=0x0006`) + `shareId`(u32) + `lengthSourceDescriptor`(u16) + `sourceDescriptor`。

`TS_SYNCHRONIZE_PDU`：`shareDataHeader`(`pduType=0x0007`, `pduType2=PDUTYPE2_SYNCHRONIZE 0x001F`) + `messageType`(u16) + `targetUser`(u16)。
`TS_CONTROL_PDU`：`shareDataHeader`(`pduType2=0x0014`) + `action`(u16) + `grantId`(u16) + `controlId`(u32)。

`action`：`CTRLACTION_REQUEST_CONTROL 0x0001`、`CTRLACTION_GRANTED_CONTROL 0x0002`、`CTRLACTION_DETACH 0x0003`、`CTRLACTION_COOPERATE 0x0004`。

`TS_FONT_LIST_PDU`：`shareDataHeader`(`pduType2=0x0022`) + `numberFonts`(u16) + `totalNumFonts`(u16) + `listFlags`(u16) + `entrySize`(u16)。
`TS_FONT_MAP_PDU`：`shareDataHeader`(`pduType2=0x0024`) + `numberEntries`(u16) + `totalNumEntries`(u16) + `mapFlags`(u16) + `entrySize`(u16) + `mapEntries`。

`TS_SHAREDATAHEADER`：`shareControlHeader`(6B) + `shareId`(u32) + `pad1`(u8) + `streamId`(u8) + `uncompressedLength`(u16) + `pduType2`(u8) + `compressedType`(u8) + `compressedLength`(u16)。

`pduType2` 取值：`PDUTYPE2_UPDATE 0x0002`、`PDUTYPE2_CONTROL 0x0014`、`PDUTYPE2_POINTER 0x001B`、`PDUTYPE2_INPUT 0x001C`、`PDUTYPE2_SYNCHRONIZE 0x001F`、`PDUTYPE2_REFRESH_RECT 0x0021`、`PDUTYPE2_PLAY_SOUND 0x0022`、`PDUTYPE2_SUPPRESS_OUTPUT 0x0023`、`PDUTYPE2_SHUTDOWN_REQUEST 0x0024`、`PDUTYPE2_SHUTDOWN_DENIED 0x0025`、`PDUTYPE2_SAVE_SESSION_INFO 0x0026`、`PDUTYPE2_FONTLIST 0x0027`、`PDUTYPE2_FONTMAP 0x0028`、`PDUTYPE2_SET_KEYBOARD_INDICATORS 0x0029`、`PDUTYPE2_BITMAPCACHE_PERSISTENT_LIST 0x002B`、`PDUTYPE2_BITMAPCACHE_ERROR_PDU 0x002C`、`PDUTYPE2_SET_KEYBOARD_IME_STATUS 0x002D`、`PDUTYPE2_OFFSCRCACHEERRORPDU 0x002E`、`PDUTYPE2_DRAWNINEGRIDCACHEPDU 0x002F`、`PDUTYPE2_GDIPLUSPDU 0x0030`、`PDUTYPE2_MEDIATYPE 0x0031`、`PDUTYPE2_SET_ERROR_INFO_PDU 0x002F`、`PDUTYPE2_STATUS_INFO_PDU 0x0036`、`PDUTYPE2_MONITOR_LAYOUT_PDU 0x0037`。

`TS_SHARECONTROLHEADER`：`totalLength`(u16) + `pduType`(u16) + `PDUSource`(u16)。

---

## 3. 图形输出（慢速通道）

### 3.1 Bitmap Update

`TS_UPDATE_BITMAP_PDU_DATA`：`updateType = UPDATETYPE_BITMAP (0x0001)` + `numberRectangles`(u16) + `rectangles`：

`TS_UPDATE_BITMAP`：`bitmapData`（`TS_BITMAP_DATA` 或 `TS_BITMAP_DATA_EX` 数组）。

`TS_BITMAP_DATA`：

| 字段 | 类型 | 长度 | 说明 |
| --- | --- | --- | --- |
| `destLeft`/`destTop`/`destRight`/`destBottom` | u16 ×4 | 8 | 目标矩形 |
| `width`/`height` | u16 ×2 | 4 | 位图尺寸 |
| `bitsPerPixel` | u16 | 2 | — |
| `flags` | u16 | 2 | 见下 |
| `bitmapLength` | u16 | 2 | 含可选压缩头 |
| `bitmapComprHdr` | `TS_CD_HEADER` | 可选 | 长度 8B |
| `bitmapDataStream` | bytes | 变长 | — |

`flags`：`BITMAP_COMPRESSION 0x0001`、`NO_BITMAP_COMPRESSION_HDR 0x0400`。未设 `NO_BITMAP_COMPRESSION_HDR` 时前置 `TS_CD_HEADER`（`cbCompFirstRowSize=0x0000`、`cbCompMainBodySize`、`cbScanWidth`、`cbUncompressedSize`）。

`TS_BITMAP_DATA_EX`：`bpp`(u8)、`flags`(u8)、`reserved`(u8)、`codecID`(u8)；`flags`：`BITMAP_EX_COMPRESSION 0x01`、`BITMAP_EX_NO_COMPRESSION_HEADER 0x02`、`BITMAP_EX_COMPRESSION_HEADER 0x04`。

### 3.2 Palette Update

`TS_UPDATE_PALETTE_PDU_DATA`：`updateType = UPDATETYPE_PALETTE (0x0002)` + `pad2Octets`(u16) + `numberColors`(u32) + `paletteEntries`。`TS_PALETTE_ENTRY`：`red`/`green`/`blue`(u8 ×3) + `pad`(u8)。`TS_UPDATE_PALETTE`：`updateType`(u16) + `pad2Octets`(u16) + `numberColors`(u32) + `paletteEntries`。

### 3.3 显示通知类 PDU

- `TS_UPDATE_SYNC`：`updateType = UPDATETYPE_SYNCHRONIZE (0x0003)`（单 PDU，无其他字段）。
- `Server_Play_Sound_PDU`（`TS_PLAY_SOUND_PDU_DATA`，`pduType2=0x0022`）：`duration`(u32, ms) + `frequency`(u32, Hz)。
- `Client_Suppress_Output_PDU`（`TS_SUPPRESS_OUTPUT_PDU`，`pduType2=0x0023`）：`suppressOutputFlags`(u32)（`SUPPRESS_DISPLAY_UPDATES 0x00000001`、`SUPPRESS_DISPLAY_POINTER_UPDATES 0x00000002`）。
- `TS_REFRESH_RECT_PDU`（`pduType2=0x0021`）：`refreshRectPDU`：`numberAreas`(u8) + `pad3Octets`(3B) + `area`（`TS_RECTANGLE16` 数组）。
- `TS_MONITOR_LAYOUT_PDU`（`pduType2=0x0037`）：`header`(8B) + `monitorLayout`（`numberMonitor` + `TS_MONITOR_DEF` 数组）。
- `Server_Heartbeat_PDU`：`shareDataHeader`(12B, `pduType2=0x0038`) + `heartbeatPDU`：`period`(u32, ms)。
- `TS_SET_ERROR_INFO_PDU`：`shareDataHeader` + `errorInfo`(u32)。
- `Server_Status_Info_PDU`：`shareDataHeader` + `statusInfo`(u32)（`RNS_STATUS_*`）。

---

## 4. FastPath Update（快速路径）

FastPath 没有 TPKT/X.224/MCS 头，直接以 `TS_FP_UPDATE_PDU` 起头：

`TS_FP_UPDATE_PDU`：

| 字段 | 类型 | 长度 | 说明 |
| --- | --- | --- | --- |
| `fpOutputHeader` | `TS_FP_UPDATE_PDU_HEADER` | 1B | `action`(2 位) + `flags`(4 位) + `length1`(1 位) + `length2`(1 位) |
| `length` | u8/u16 | 1 或 2 | 由 `length1`/`length2` 决定 |
| `fpOutputUpdates` | `TS_FP_UPDATE[]` | 变长 | 多个 update 拼接 |

`fpOutputHeader.action = FASTPATH_OUTPUT_ACTION_FASTPATH (0x0)`；`flags` 位：`FASTPATH_OUTPUT_SECURE_CHECKSUM (0x1)`、`FASTPATH_OUTPUT_ENCRYPTED (0x2)`。

`TS_FP_UPDATE`：`updateHeader`（`updateCode`(4 位) + `compression`(4 位)）+ 具体结构。

| updateCode | 值 | 结构 |
| --- | --- | --- |
| `FASTPATH_UPDATETYPE_ORDERS` | `0x0` | `TS_FP_UPDATE_ORDERS` |
| `FASTPATH_UPDATETYPE_BITMAP` | `0x1` | `TS_FP_UPDATE_BITMAP` |
| `FASTPATH_UPDATETYPE_PALETTE` | `0x2` | `TS_FP_UPDATE_PALETTE` |
| `FASTPATH_UPDATETYPE_SYNCHRONIZE` | `0x3` | `TS_FP_UPDATE_SYNCHRONIZE` |
| `FASTPATH_UPDATETYPE_SURFCMDS` | `0x4` | `TS_FP_SURFCMDS` |
| `FASTPATH_UPDATETYPE_PTR_NULL` | `0x5` | `TS_FP_POINTERATTRIBUTE`（无内容）|
| `FASTPATH_UPDATETYPE_PTR_DEFAULT` | `0x6` | `TS_FP_SYSTEMPOINTERDEFAULTATTRIBUTE` |
| `FASTPATH_UPDATETYPE_PTR_POSITION` | `0x8` | `TS_FP_POINTERPOSATTRIBUTE` |
| `FASTPATH_UPDATETYPE_COLOR` | `0x9` | `TS_FP_COLORPOINTERATTRIBUTE` |
| `FASTPATH_UPDATETYPE_CACHED` | `0xA` | `TS_FP_CACHEDPOINTERATTRIBUTE` |
| `FASTPATH_UPDATETYPE_POINTER` | `0xB` | `TS_FP_POINTERATTRIBUTE` |

`compression`：`FASTPATH_OUTPUT_COMPRESSION_USED (0x2)`。

- `TS_FP_UPDATE_ORDERS`：`updateHeader` + `compressionFlags`(u8) + `size`(u16) + `orderData`(变长)。`compressionFlags`：`FASTPATH_INPUT_COMPRESSION_USED 0x20`、`FASTPATH_OUTPUT_COMPRESSION_USED 0x20`。
- `TS_FP_UPDATE_BITMAP`：`updateHeader` + `bitmapData`（`TS_FP_UPDATE_BITMAP_DATA`：`updateType=UPDATETYPE_BITMAP`(u16) + `numberRectangles`(u16) + `rectangles`(`TS_FP_UPDATE_BITMAP_DATA` 数组）)。快速路径位图数据用 `TS_BITMAP_DATA_EX` 布局（`flags` 的 `BITMAP_EX_*`）。
- `TS_FP_SURFCMDS`：`updateHeader` + `surfaceCommands`：`cmdType`(u16) + `cmdData`，多条拼接直到 `TS_FP_UPDATE_PDU.length` 耗尽。`cmdType`：

| 名称 | 值 | 结构 |
| --- | --- | --- |
| `CMDTYPE_SET_SURFACE_BITS` | `0x0001` | `TS_SURFCMD_SET_SURF_BITS` |
| `CMDTYPE_FRAME_MARKER` | `0x0004` | `TS_SURFCMD_FRAME_MARKER`（`action`(u32)、`timestamp`(u32)）|
| `CMDTYPE_STREAM_SURFACE_BITS` | `0x0006` | `TS_SURFCMD_STREAM_SURF_BITS` |

`TS_SURFCMD_SET_SURF_BITS`：`cmdType`(u16) + `destLeft`/`destTop`/`destRight`/`destBottom`(u16 ×4) + `bpp`(u8) + `codecID`(u8) + `width`(u16) + `height`(u16) + `bitmapDataLength`(u32) + `bitmapData`(变长)。
`TS_SURFCMD_STREAM_SURF_BITS`：`bpp`(u8) + `codecID`(u8) + `blockType`(u16) + `blockLen`(u32) + `bitmapData`；`blockType`：`SURFACECMD_FRAME_BEGIN 0x0000`、`SURFACECMD_FRAME_DATA 0x0001`、`SURFACECMD_FRAME_END 0x0002`。

指针 update 结构：

| 结构 | 字段 |
| --- | --- |
| `TS_FP_COLORPOINTERATTRIBUTE` | `colorPtrAttr`(`TS_COLORPOINTERATTRIBUTE`) |
| `TS_COLORPOINTERATTRIBUTE` | `cacheIndex`(u16) + `hotSpot`(`TS_POINT16`) + `width`(u16) + `height`(u16) + `xorMaskData` + `andMaskData` + `pad` |
| `TS_FP_CACHEDPOINTERATTRIBUTE` | `cachedPtrAttr`: `cacheIndex`(u16) |
| `TS_FP_POINTERATTRIBUTE` | `pointerAttr`(`TS_POINTERATTRIBUTE`：`xorBpp`(u16) + `colorPtrAttr`) |
| `TS_FP_POINTERPOSATTRIBUTE` | `pointerPos`: `xPos`(u16) + `yPos`(u16) |
| `TS_FP_SYSTEMPOINTERDEFAULTATTRIBUTE` | 空 |
| `TS_FP_SYSTEMPOINTERHIDDENATTRIBUTE` | 空 |
| `TS_FP_COLORPOINTERATTRIBUTE` / `TS_FP_LARGEPOINTERATTRIBUTE` | 见规范；大指针走 `CAPSTYPE_LARGE_POINTER` |

---

## 5. 输入 PDU（慢速通道）

`TS_INPUT_PDU`：`shareDataHeader`(`pduType2=0x001C`) + `numberEvents`(u16) + `pad2Octets`(u16) + `eventData`（`TS_INPUT_EVENT[]`）。

`TS_INPUT_EVENT`：`eventTime`(u32) + `messageType`(u16) + 具体结构：

| messageType | 值 | 结构 |
| --- | --- | --- |
| `INPUT_EVENT_SYNC` | `0x0000` | `TS_SYNC_EVENT`（`pad2Octets`(u16) + `toggleFlags`(u32)）|
| `INPUT_EVENT_SCANCODE` | `0x0004` | `TS_KEYBOARD_EVENT` |
| `INPUT_EVENT_UNICODE` | `0x0005` | `TS_UNICODE_KEYBOARD_EVENT` |
| `INPUT_EVENT_MOUSE` | `0x8001` | `TS_POINTER_EVENT` |
| `INPUT_EVENT_MOUSEX` | `0x8002` | `TS_POINTERX_EVENT` |

`TS_KEYBOARD_EVENT`：`keyboardFlags`(u16) + `keyCode`(u8) + `pad2Octets`(u16)。
`TS_UNICODE_KEYBOARD_EVENT`：`keyboardFlags`(u16) + `unicodeCode`(u16) + `pad2Octets`(u16)。
`TS_POINTER_EVENT`：`pointerFlags`(u16) + `xPos`(u16) + `yPos`(u16)。
`TS_POINTERX_EVENT`：`pointerFlags`(u16) + `xPos`(u16) + `yPos`(u16)。

`keyboardFlags` 关键位：`KBDFLAGS_EXTENDED 0x0100`、`KBDFLAGS_EXTENDED1 0x0200`、`KBDFLAGS_DOWN 0x4000`、`KBDFLAGS_RELEASE 0x8000`。
`pointerFlags` 关键位：`PTRFLAGS_HWHEEL 0x0400`、`PTRFLAGS_WHEEL 0x0200`、`PTRFLAGS_WHEEL_NEGATIVE 0x0100`、`PTRFLAGS_MOVE 0x0800`、`PTRFLAGS_DOWN 0x8000`、`PTRFLAGS_BUTTON1 0x1000`、`PTRFLAGS_BUTTON2 0x2000`、`PTRFLAGS_BUTTON3 0x4000`。

### 5.1 FastPath 输入

`TS_FP_INPUT_PDU`：`fpInputHeader`(1B：`action`(2 位) + `flags`(4 位) + `length1`/`length2`) + `length` + `fpInputEvents`。
`action = FASTPATH_INPUT_ACTION_FASTPATH (0x0)`；`flags` 位 `FASTPATH_INPUT_SECURE_CHECKSUM (0x1)`、`FASTPATH_INPUT_ENCRYPTED (0x2)`。

`TS_FP_INPUT_EVENT`：`eventHeader`(1B：`eventCode`(5 位) + `flags`(3 位)) + 数据。

| eventCode | 值 | 结构 |
| --- | --- | --- |
| `FASTPATH_INPUT_EVENT_SCANCODE` | `0x0` | `TS_FP_KEYBOARD_EVENT` |
| `FASTPATH_INPUT_EVENT_MOUSE` | `0x1` | `TS_FP_POINTER_EVENT` |
| `FASTPATH_INPUT_EVENT_MOUSEX` | `0x2` | `TS_FP_POINTERX_EVENT` |
| `FASTPATH_INPUT_EVENT_SYNC` | `0x3` | `TS_FP_SYNC_EVENT` |
| `FASTPATH_INPUT_EVENT_UNICODE` | `0x4` | `TS_FP_UNICODE_KEYBOARD_EVENT` |
| `FASTPATH_INPUT_EVENT_QOE_TIMESTAMP` | `0x6` | QoE 时间戳 |

`TS_FP_KEYBOARD_EVENT`：`keyCode`(u8) + `eventFlags`(`TS_FP_KEYBOARD_EVENT`：`keyboardFlags`(1B) + `keyCode`(1B))；`keyboardFlags` 位 `FASTPATH_INPUT_KBDFLAGS_RELEASE 0x01`、`FASTPATH_INPUT_KBDFLAGS_EXTENDED 0x02`、`FASTPATH_INPUT_KBDFLAGS_EXTENDED1 0x04`。
`TS_FP_POINTER_EVENT`：`pointerFlags`(u16) + `xPos`(u16) + `yPos`(u16)。
`TS_FP_SYNC_EVENT`：`toggleFlags`(u32)。

---

## 6. 虚拟通道机制

### 6.1 静态虚拟通道

`CHANNEL_PDU_HEADER`（8 字节）：

| 字段 | 类型 | 长度 | 说明 |
| --- | --- | --- | --- |
| `length` | u32 | 4 | 本次 PDU 的数据字节数 |
| `flags` | u32 | 4 | `CHANNEL_FLAG_FIRST 0x00000001`、`CHANNEL_FLAG_LAST 0x00000002`、`CHANNEL_FLAG_SHOW_PROTOCOL 0x00000010`、`CHANNEL_FLAG_SUSPEND 0x00000020`、`CHANNEL_FLAG_RESUME 0x00000040`、`CHANNEL_PACKET_COMPRESSED 0x00200000`、`CHANNEL_PACKET_AT_FRONT 0x00400000`、`CHANNEL_PACKET_FLUSHED 0x00800000` |

压缩类型掩码 `CHANNEL_PACKET_COMPR_TYPE_RDP61 0x000A0000`、`RDP8 0x00100000`、`RDP8_64KPDU 0x00140000`、`RDP6 0x00080000`、`RDP5 0x00060000`。

压缩类型（compression type）：

| 值 | 名称 | 算法 |
| --- | --- | --- |
| `0x00` | `PACKET_COMPR_TYPE_8K` | RDP 5.0 历史缓冲 8 KB |
| `0x01` | `PACKET_COMPR_TYPE_64K` | RDP 5.0 历史缓冲 64 KB |
| `0x02` | `PACKET_COMPR_TYPE_RDP6` | RDP 6.0 基于 MPPC 的 bulk 压缩 |
| `0x03` | `PACKET_COMPR_TYPE_RDP61` | RDP 6.1 基于 MPPC 的 bulk 压缩 |

RDP 8.0 引入 `RDP8_BULK_ENCODED_DATA` / `RDP_SEGMENTED_DATA`（多段 + XOR 交织），`RDP_DATA_SEGMENT`：`segmentType`(1B) + `segmentLength`(u32) + `segmentData`；`segmentType`：`SINGLE 0xE0`、`MULTIPARTHEADER 0xE1`、`MULTIPARTBODY 0xE2`。

### 6.2 MPPC / 历史缓冲压缩

- 压缩数据以 `RDP_DATA_COMPRESSED` 头起：`flags`(1B) + `compressedData`。
- `flags` 位：`PACKET_COMPRESSED 0x20`、`PACKET_AT_FRONT 0x40`、`PACKET_FLUSHED 0x80`；低 4 位为 `PACKET_COMPR_TYPE`。
- 解压器持有一个 64 KB 历史缓冲（`HISTORY_BUFFER`），游标 `historyPtr`。写新数据时按 literal/match token 推进；`PACKET_FLUSHED` 表示清空历史。
- RDP 6.0/6.1 的 match token 使用 `RDP61_MATCH_DETAILS`（长度与偏移的变长编码），偏移可跨越历史缓冲边界，长度编码含 `0xF8`/`0xF9` 扩展。

### 6.3 虚拟通道 PDU 封装

`Virtual_Channel_PDU`（慢速通道）：

| 字段 | 长度 | 说明 |
| --- | --- | --- |
| `tpktHeader` + `x224Data` + `mcsSDrq`/`mcsSdi` | 变长 | MCS 通道 = 该虚拟通道 ID |
| `securityHeader` | 4/12B | 视安全层 |
| `channelPduHeader` | 8B | `CHANNEL_PDU_HEADER` |
| `channelData` | 变长 | 上层协议载荷 |

---

## 7. 断连与错误

`Client_Shutdown_Request_PDU` / `Server_Shutdown_Request_Denied_PDU`（`pduType2=0x0024`/`0x0025`）。
`MCS_Disconnect_Provider_Ultimatum_PDU`：BER `[APPLICATION 25]` + `reason`(u8)。
`TS_SET_ERROR_INFO_PDU` 的 `errorInfo`：`ERRINFO_NONE 0x00000000`、`ERRINFO_RPC_INITIATED_DISCONNECT 0x00000001`、`ERRINFO_RPC_INITIATED_LOGOFF 0x00000002`、`ERRINFO_LOGOFF_BY_USER 0x0000000C`、`ERRINFO_ACCESS_DENIED 0x00000009`、`ERRINFO_LICENSE_INTERNAL 0x00000107` 等（完整表在规范 §2.2.5.1）。

`TS_SAVE_SESSION_INFO_PDU_DATA`：`infoType`(u32) + 对应结构（`TS_LOGON_INFO`、`TS_LOGON_ERRORS_INFO`、`TS_LOGON_INFO_EXTENDED`…）。`infoType`：`INFOTYPE_LOGON 0x00000000`、`INFOTYPE_LOGON_LONG 0x00000001`、`INFOTYPE_LOGON_PLAINNOTIFY 0x00000002`、`INFOTYPE_LOGON_ERRORS 0x00000008`。

---

## 8. 自动重连（Auto-Reconnect）

`ARC_CS_PRIVATE_PACKET`（客户端在 `Client Info PDU` 的 `autoReconnectCookie` 中回传，28 字节）：

| 字段 | 类型 | 长度 | 说明 |
| --- | --- | --- | --- |
| `cbLen` | u32 | 4 | 必须为 28 |
| `Version` | u32 | 4 | 必须为 1 |
| `LogonId` | u32 | 4 | 客户端登录 ID（低 4 位）|
| `SecurityVerifier` | 16B | 16 | HMAC-MD5 |

派生：`SecurityVerifier = HMAC_MD5(AutoReconnectRandom, ClientRandom || LogonId 前 4 字节)`；`ARC_SC_PRIVATE_PACKET`（服务端下发，28 字节）字段与上表同构（`cbLen`/`Version`/`LogonId`/`SecurityVerifier`）。服务端在连接序完成前用 `TS_AUTORECONNECT_STATUS_PDU` 拒绝或允许。

---

## 9. 网络特征探测（Connect-Time Auto-Detection）

`RDP_RTT_REQUEST`（`0x0001`）：`headerLength`(u16) + `type`(u16) + `sequenceNumber`(u16) + `timeStamp`(u32) + `rttMeasureRequest`。
`RDP_RTT_RESPONSE`（`0x0002`）：同上结构。
`RDP_BW_START` / `RDP_BW_PAYLOAD` / `RDP_BW_STOP` / `RDP_BW_RESULTS` / `RDP_NETCHAR_RESULTS` / `RDP_NETCHAR_SYNC`。

`headerLength` 固定 `0x0006`（不含自身）或 `0x000E` 变体；`type` 见下：

| 名称 | 值 |
| --- | --- |
| `TYPE_ID_AUTODETECT_REQUEST` | `0x00` |
| `TYPE_ID_AUTODETECT_RESPONSE` | `0x01` |
| `RDP_RTT_REQUEST_TYPE` | `0x0001` |
| `RDP_RTT_RESPONSE_TYPE` | `0x0002` |
| `RDP_BW_START_TYPE` | `0x0003` |
| `RDP_BW_PAYLOAD_TYPE` | `0x0004` |
| `RDP_BW_STOP_TYPE` | `0x0005` |
| `RDP_BW_RESULTS_TYPE` | `0x0006` |
| `RDP_NETCHAR_RESULTS_TYPE` | `0x0007` |
| `RDP_NETCHAR_SYNC_TYPE` | `0x0008` |

`RDP_NETCHAR_RESULTS` 的 `bandwidth`(u32, 100 Kbps 单位)、`rtt`(u32, ms)、`averageRTT`(u32)、`transmitSpeed`(u32)、`packetLossRate`(u8)。

---

## 10. 服务端重定向

`RDP_SERVER_REDIRECTION_PACKET`：

| 字段 | 类型 | 长度 | 说明 |
| --- | --- | --- | --- |
| `flags` | u16 | 2 | `LB_TARGET_NET_ADDRESS 0x0001`、`LB_LOAD_BALANCE_INFO 0x0002`、`LB_USERNAME 0x0004`、`LB_DOMAIN 0x0008`、`LB_PASSWORD 0x0010`、`LB_DONTSTOREUSERNAME 0x0020`、`LB_SMARTCARD_LOGON 0x0040`、`LB_NOREDIRECT 0x0080`、`LB_TARGET_FQDN 0x0100`、`LB_TARGET_NETBIOS_NAME 0x0200`、`LB_TARGET_NET_ADDRESSES 0x0400`、`LB_CLIENT_TSV_URL 0x0800`、`LB_SERVER_TSV_CAPABLE 0x1000`、`LB_PASSWORD_IS_PK_ENCRYPTED 0x4000`、`LB_REDIRECTION_GUID 0x8000`、`LB_TARGET_CERTIFICATE 0x10000` |
| `length` | u16 | 2 | 整个包长 |
| `sessionID` | u32 | 4 | — |
| `redirFlags` | u32 | 4 | — |
| `redirectedSessionId` | u32 | 4 | 见下 |
| `pad` | 可选 | — | 视 `redirFlags` 低 2 位 |
| `targetNetAddresses` | `TARGET_NET_ADDRESSES` | 变长 | — |
| `targetNetAddressesLength` | u32 | 4 | — |
| `loadBalanceInfo` | `TS_LOAD_BALANCE_INFO` | 变长 | 即 `LoadBalanceInfo`（`msts` 前缀 + 路由串）|
| `loadBalanceInfoLength` | u32 | 4 | — |
| `userName` / `domain` / `password` | UTF-16LE | 变长 | — |
| 各长度字段 | u32 ×3 | 12 | — |
| `tsvUrl` | UTF-16LE | 变长 | — |
| `cookie` | 变长 | — | `RedirectionGuid`/`TargetCertificate` 场景 |
| `redirectionGuidLength` / `redirectionGuid` | u32 + bytes | — | — |
| `targetCertificateLength` / `targetCertificate` | u32 + `TARGET_CERTIFICATE_CONTAINER` | — | — |

`TARGET_NET_ADDRESS`：`AddressType`(u32)（`TARGET_NET_ADDRESS_FAMILY_INET 0x00000002`、`AF_INET6 0x000017`）+ `AddressLength`(u32) + `Address`。
`serverSessionRedirectionVersion`（`redirectedSessionId` 字段的高 4 位）取 1–6；v3/v4 起引入 `LoadBalanceInfo`/`UserName` 等扩展；v2 起 `TargetNetAddresses` 被 `TargetNetAddresses` 数组取代。客户端能力由 `TS_UD_CS_CLUSTER.Flags.ServerSessionRedirectionVersionMask` 宣告。

`Standard_Security_Server_Redirection_PDU` / `Enhanced_Security_Server_Redirection_PDU` 作为 `TS_SECURITY_PACKET`（`pduType=0x0007` 的安全型）承载，`pduType2`/`secFlags` 区分。

---

## 11. Multitransport 引导

`Server_Initiate_Multitransport_Request`（`TS_MULTITRANSPORT_REQUEST`）：

| 字段 | 类型 | 长度 | 说明 |
| --- | --- | --- | --- |
| `headerLength` | u16 | 2 | — |
| `requestType` | u16 | 2 | `INITIATE_REQUEST_PROTOCOL_UDP 0x00000000`、`INITIATE_REQUEST_PROTOCOL_UDP_RELIABLE 0x00000001` |
| `requestId` | u32 | 4 | — |
| `securityCookieLength` | u32 | 4 | 16 |
| `securityCookie` | 16B | 16 | 用于 UDP 握手鉴权 |

`Client_Initiate_Multitransport_Error`（`TS_MULTITRANSPORT_RESPONSE`）：`headerLength`(u16) + `responseType`(u16, 必为 `0x00000003`) + `requestId`(u32) + `HrResponse`(u32)。

---

## Rust 实现要点

**建模原则**：`pdu` 层零 IO、零分配优先。所有结构用 `#[repr(C, packed)]` 或手写 `read/write` 都行，但 MS-RDPBCGR 的字段有四处必须手写编解码：

1. **GCC userData 的 TLV 拼接**：`TS_UD_HEADER` 的 `type`/`length` 都是 `u16` **小端**，而 `gccCCrq` 的 PER 头是**大端/位对齐**语义。不要把整个 GCC 层塞进 `#[derive(Serialize)]`，用「先写 16 字节固定前导，再逐个 push 数据块」的显式 builder。

```rust
pub struct UdBuf<'a> { buf: &'a mut [u8], off: usize }
impl<'a> UdBuf<'a> {
    /// 写 CS_CORE 等数据块：先占 4 字节头，回填 length
    pub fn block(&mut self, ty: u16, f: impl FnOnce(&mut UdBuf<'_>)) {
        let at = self.off;
        self.le16(ty);
        self.le16(0);
        f(self);
        let n = (self.off - at) as u16;
        self.buf[at + 2..at + 4].copy_from_slice(&n.to_le_bytes());
    }
    pub fn le16(&mut self, v: u16) { self.buf[self.off..self.off + 2].copy_from_slice(&v.to_le_bytes()); self.off += 2; }
    pub fn le32(&mut self, v: u32) { self.buf[self.off..self.off + 4].copy_from_slice(&v.to_le_bytes()); self.off += 4; }
    pub fn utf16z(&mut self, s: &str) { /* 定长区，写满补 0x00 */ }
}
```

2. **BER definite-length 的 `mcsCi`/`mcsCrsp`**：只有长度前缀是变长整数（`0x7F 0x65` 是 `[APPLICATION 101]` 的两字节 tag）。写 `ber_len(n)` 时按 `<0x80` / `<0x100` / `<0x10000` 三档，PARSE 侧必须容忍非最小长度前缀（真实 Windows 服务端会发非最短编码）。

3. **字段存在性的链式校验**：`TS_UD_CS_CORE` 的可选尾巴不能按「剩余长度够就解析」处理，必须按规范的前置依赖链逐项判断，否则会把 `desktopPhysicalWidth` 误当成 `serverSelectedProtocol`。建议显式建模为 `Option` 字段序列的逐级 `if let`。

4. **fastPath 位域**：`TS_FP_UPDATE_PDU_HEADER` / `TS_FP_INPUT_EVENT` 的 `eventCode`+`flags` 是**跨字节位域**（`length1`/`length2` 决定 `length` 是 1 还是 2 字节）。这类结构用 `bitflags` + 手写 `<<`/`>>` 提取，不要用 `bitfield` 宏，因为位序是 MSB-first。

**no_std 适配**：协议层只需 `core`。指纹/校验（`MD5`、`HMAC-MD5`、`SHA-1`、`RC4`、`SHA-256`）放 `rusttsc-crypto`，用 `zeroize` 保护 `clientRandom`/`serverRandom`/session key。`alloc` 只在组装大 PDU（`Confirm Active` 的能力集数组、虚拟通道分片）时需要，可换成调用方提供的 `&mut [u8]` 缓冲区 + 长度返回。

**fuzz**：`mcsCi` 与 `GCC userData` 是攻击面（CVE-2019-0708 就在 `CS_NET` 的 `MS_T120` 通道），两条 entry point 都要有 `cargo-fuzz` target：`fuzz_ud_blocks(&[u8])` 与 `fuzz_mcs_ber(&[u8])`，断言不 panic 且 `off <= buf.len()`。
