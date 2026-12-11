# mstsc 注册表策略规格

RustTSC 客户端在 Windows 上必须读取同样的位置与值名，才能与既有组策略/Intune 基线兼容。
来源：官方 ADMX/CSP 文档 + 本地样本实证（`samples\mstsc.exe` 10.0.18362.1316、`samples\mstscax.dll`）。

## 1. 位置总览

| 位置 | 作用域 | 语义 |
| --- | --- | --- |
| `HKLM\SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services` | 机器策略 | 服务端与客户端共用的组策略根 |
| `HKLM\SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services\Client` | 机器策略 | **客户端侧**策略。由扩展设置接口单独读取 |
| `HKCU\SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services\Client` | 用户策略 | 用户侧客户端策略 |
| `HKCU\Software\Microsoft\Terminal Server Client\Default` | 用户设置 | MRU 历史、默认用户名/域 |
| `HKCU\Software\Microsoft\Terminal Server Client\Servers\<host>` | 用户设置 | 每主机单独保存的设置 |
| `HKCU\Software\Microsoft\Terminal Server Client\Default\AddIns\RDPDR` | 用户设置 | `rdpdr` 插件配置 |
| `HKCU\Software\Microsoft\Terminal Server Client\RADC` | 用户设置 | 远程应用与桌面连接（RADC） |
| `SOFTWARE\Microsoft\Terminal Server Client\RedirectDevices` | 用户设置 | 设备重定向 |
| `HKLM\SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations\RDP-Tcp` | 服务端 | 服务端策略（客户端可请求项由它裁决） |

实证：`mstscax.dll` 中同时存在 `Software\Policies\Microsoft\Windows NT\Terminal Services`、
`Software\Policies\Microsoft\Windows NT\Terminal Services\`、`Software\Policies\Microsoft\Windows NT\Terminal Services\Client`
三条路径串，以及 `SOFTWARE\Microsoft\Terminal Server Client\`、`SOFTWARE\Microsoft\Terminal Server Client\%s`。

> 注：`\Client` 子键的存在有二进制实证，但 Microsoft 的 ADMX 文档把客户端策略的注册表位置写成
> `SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services`（详见 [ADMX_TerminalServer](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-terminalserver) 各条的 "Registry Key Name"）。
> 两处都要读：先 `\Client` 后父键，子键优先。RustTSC 用 Windows API `IMsRdpExtendedSettings` 的
> `put_Property(TS_PROP_URS_EXTENDED_SETTINGS)` 路径时实际落在 `\Client`。

## 2. 客户端策略（HKLM/HKCU\...\Terminal Services\Client）

| 值名 | 类型 | 含义 | 默认 | 来源 |
| --- | --- | --- | --- | --- |
| `AllowSignedFiles` | REG_DWORD | 是否允许来自有效发布者的已签名 `.rdp`，并控制能否直接开 RDC 界面连接。0=阻止（提示 publisher has been blocked） | 未配置=允许 | [TS_CLIENT_ALLOW_SIGNED_FILES_2](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-terminalserver) |
| `AllowUnsignedFiles` | REG_DWORD | 是否允许未签名文件与未知发布者文件。0=阻止 | 未配置=允许（但弹警告） | [TS_CLIENT_ALLOW_UNSIGNED_FILES_2](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-terminalserver) |
| `TrustedCertThumbprints` | REG_SZ | 可信发布者证书指纹，**大写、无空格、分号分隔**；命中则免警告并自动启用文件请求的重定向 | 未配置 | 实证（`mstscax.dll` 存在该串）+ [Signotaur 部署说明](https://docs.finalbuilder.com/sn/2.1/client/signing-rdp-files.html) |
| `RdpSignCertChainRevocationCheck` | REG_DWORD | 验签时做证书链吊销检查 | 未配置 | 实证（`mstsc.exe` / `mstscax.dll` 均存在该串） |
| 同名值同时在 HKLM 与 HKCU 存在时 | — | 机器策略优先于用户策略（ADMX 语义） | — | ADMX 文档 |

**机器与用户双写说明**：三个 RDP 文件安全策略各有 `_1`（User）与 `_2`（Device）两份 CSP，
注册表值名相同、路径不同。RustTSC 读策略时必须两处都查。

### 2.1 策略判定结果枚举

`mstscax.dll` 实证的判定结果串：

`ALLOW` | `BLOCK` | `PROMPT` | `UNSIGNED` | `BLOCKED` | `USER` | `THIRD_PARTY`

语义推断：

| 串 | 含义 |
| --- | --- |
| `ALLOW` | 放行，不弹警告（指纹命中可信列表） |
| `PROMPT` | 放行但弹确认框 |
| `BLOCK` | 因机器策略阻止 |
| `BLOCKED` | 已被阻止（终态） |
| `UNSIGNED` | 文件未签名 |
| `USER` | 由用户选择（弹框后用户点了允许） |
| `THIRD_PARTY` | 第三方证书签名 |

标注：**枚举值与语义的对应为推断**（串本身有实证，语义未在官方文档明确）。

### 2.2 推荐部署配置

| 场景 | `AllowSignedFiles` | `AllowUnsignedFiles` | `TrustedCertThumbprints` |
| --- | --- | --- | --- |
| 高安全（官方推荐） | 0 | 0 | 列出本组织签名证书指纹（优先 SHA-2） |
| 宽松（过渡） | 1 | 1 | 列出或留空 |

高安全配置下，所有未由显式可信发布者签名的 `.rdp` 一律被阻止，**包括直接从 RDC 界面发起的连接**。

## 3. 服务端策略（HKLM\SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services）

客户端可通过 .rdp 文件**请求**这些能力，但最终由服务端策略裁决。RustTSC 客户端应在连接前读取本地策略、
连接后以服务端协商结果为准。

| 值名 | 类型 | 含义 | 默认 | 来源 |
| --- | --- | --- | --- | --- |
| `fDisableAutoReconnect` | REG_DWORD | 禁止客户端自动重连 | 0（允许，最多 20 次、间隔 5 秒） | [TS_AUTO_RECONNECT](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-terminalserver) |
| `fDisableCameraRedir` | REG_DWORD | 禁止视频采集设备重定向 | 0 | TS_CAMERA_REDIRECTION |
| `fDisableCam` | REG_DWORD | 禁止音频与视频播放重定向 | 0 | TS_CLIENT_AUDIO |
| `fDisableAudioCapture` | REG_DWORD | 禁止音频录制重定向 | 0 | TS_CLIENT_AUDIO_CAPTURE |
| `fEnableVirtualizedGraphics` | REG_DWORD | 配置 RemoteFX | 未配置 | TS_EnableVirtualGraphics |
| `bEnumerateHWBeforeSW` | REG_DWORD | 所有会话使用硬件图形适配器 | 未配置 | TS_DX_USE_FULL_HWGPU |
| `UseProxy` | REG_DWORD | 启用经 RD Gateway 连接 | 未配置 | TS_GATEWAY_POLICY_ENABLE |
| `UseUniversalPrinterDriverFirst` | REG_DWORD | 优先用 Easy Print 驱动 | 1 | TS_EASY_PRINT |
| `fPolicyFallbackPrintDriver` | REG_DWORD | 回退打印驱动行为 | 0（关闭） | TS_FALLBACKPRINTDRIVERTYPE |
| `fDisableForcibleLogoff` | REG_DWORD | 拒绝把控制台管理员强制注销 | 0 | TS_FORCIBLE_LOGOFF |
| `fEnableVirtualizedGraphics` | REG_DWORD | RemoteFX 开关 | 见上 | TS_EnableVirtualGraphics |

> RD Gateway 的 `TS_GATEWAY_POLICY_SERVER`（Set RD Gateway server address）与
> `TS_GATEWAY_POLICY_AUTH_METHOD`（Set RD Gateway authentication method）在 ADMX 表中
> **没有列出 Registry Value Name**，即只经 ADMX 机制落盘、无独立值名可读。标注：**未证实**。

策略可被"Allow users to change this setting"放宽；放宽后用户可在 .rdp 文件里覆盖。

## 4. 用户设置（HKCU\Software\Microsoft\Terminal Server Client）

### 4.1 `Default` 子键

| 值名 | 类型 | 含义 | 默认 | 来源 |
| --- | --- | --- | --- | --- |
| `MRU0` … `MRUn` | REG_SZ | 最近使用的主机（FQDN 或 IP）。新连接写入 `MRU0`，其余依次后移 | 无 | [KB312169](https://learn.microsoft.com/en-us/troubleshoot/windows-server/remote/remove-entries-from-remote-desktop-connection-computer) |
| 历史上限 | — | mstsc 保留约 10 条 MRU | 10 | [Devolutions：MSTSC public mode](https://devolutions.net/blog/using-rdp-without-leaving-traces-the-mstsc-public-mode/)（非官方） |
| `DefaultUserName` | REG_SZ | 默认用户名 | 无 | 未证实（键名未在官方页确认） |
| `DefaultDomain` | REG_SZ | 默认域 | 无 | 未证实（键名未在官方页确认） |
| `UsernameHint` | REG_SZ | 凭据管理器里的用户名提示 | 无 | 实证（`mstscax.dll` 存在 `UsernameHint`、`UsernameHintType`、`PersistTsCredentialsAndUsernameHint failed!`） |
| `DesktopWidth` / `DesktopHeight` | REG_DWORD | 上次使用的分辨率 | 无 | 实证（`mstscax.dll` 存在这两个值名） |
| `AudioMode` | REG_DWORD | 上次使用的音频模式 | 无 | 实证（同上） |
| `certHash` | REG_BINARY | 上次接受的服务端证书哈希 | 无 | 实证（`mstsc.exe` 存在 `CertHash` 与 `GetCertContextFromCertHash`） |

`MRU#` 的 `#` 是 `[0-9]+` 形式的字符串（[winreg-kb](https://winreg-kb.readthedocs.io/en/latest/sources/application-keys/Terminal-server-client.html)）。
`full address` 决定列表内容；`Default\` 下的 `MRU*` 与该列表一一对应。

### 4.2 `Servers\<host>` 子键

每台主机单独保存连接的各项设置。RustTSC 需按主机名做 key 归一化（FQDN/IP 区分，与 `MRU` 一致）。

| 值 | 类型 | 含义 |
| --- | --- | --- |
| 与 `.rdp` 键同名的项 | REG_DWORD / REG_SZ | 该主机的桌面宽高、色深、重定向开关等 |
| `UsernameHint` | REG_SZ | 该主机的用户名提示（实证） |

标注：`Servers\` 下具体值集**未在官方文档完整列出**，各 Windows 版本有差异。RustTSC 策略：读不到就用
`.rdp` 文件与 `Default\` 推导，不假设固定值集。

### 4.3 其他客户端键

| 路径 | 值名 | 含义 | 实证 |
| --- | --- | --- | --- |
| `...\Terminal Server Client\Default\AddIns\RDPDR` | — | `rdpdr` 插件配置 | ✅ |
| `...\Terminal Server Client\RADC` | `Software\Microsoft\RdClientRadc.msrdc.exe` | RADC 客户端路径 | ✅ |
| `...\Terminal Server Client\` | `C:\Logs`（`TLSLoggerOutputDirectory`） | TLS 日志目录 | ✅ |
| `...\Terminal Server Client\` | `fEnableTLSLogger` | TLS 日志开关 | ✅ |
| `...\Terminal Server Client\` | `TLSLoggerNumRecordsToSave` | TLS 日志条数上限 | ✅ |
| `...\Terminal Server Client\` | `MonitorConfigSource` | 显示器配置来源 | ✅ |
| `...\Terminal Server Client\` | `JitterBufferSize`、`AVSyncDisable` | 音频抖动缓冲与音视频同步 | ✅ |
| `...\Terminal Server Client\` | `ePCBFilter` | 预连接 Blob 过滤 | ✅ |
| `...\Terminal Server Client\` | `sUsbRedirectionActivated` | USB 重定向是否已激活 | ✅ |
| `...\Terminal Server Client\` | `ShadowSmartSizing` | 会话阴影时的智能缩放 | ✅（`mstsc.exe`） |
| `...\Terminal Server Client\` | `DefaultConfig` | 默认配置节 | ✅ |
| `...\Terminal Server Client\Cache\` | — | 位图缓存文件目录（`%wsCache%04u.bin`） | ✅ |
| `SYSTEM\CurrentControlSet\Services\TScPubRPC` | `HashAlgorithm` | 发布/签名哈希算法 | ✅ |
| `SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations\RDP-Tcp` | `fEnableTLSLogger` 等 | 服务端 TLS 日志 | ✅ |

## 5. 签名与信任相关的服务/进程侧取值

| 值/项 | 位置 | 含义 |
| --- | --- | --- |
| `RdpSignCertChainRevocationCheck` | 客户端策略键 | 验签时是否做吊销检查 |
| `CertHash` / `GetCertContextFromCertHash` | `...\Terminal Server Client\` | 上次接受证书的哈希，避免重复弹警告 |
| `TScPubRPC.HashAlgorithm` | `SYSTEM\CurrentControlSet\Services\` | 发布服务写签名用的哈希算法 |
| `CertChainRevocationCheck` | 客户端策略键（与 `RdpSignCertChainRevocationCheck` 并存） | 链吊销检查开关；二者关系**未证实** |

## 6. RustTSC 侧接口建议

```rust
// 键路径常量集中在一处，避免散落字面量
pub const POL_TS: &str = r"SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services";
pub const POL_TS_CLIENT: &str = r"SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services\Client";
pub const HKCU_TSC: &str = r"Software\Microsoft\Terminal Server Client";
```

读取顺序（与 mstsc 一致）：

1. `HKLM\...\Terminal Services\Client`（机器客户端策略）
2. `HKCU\...\Terminal Services\Client`（用户客户端策略）
3. `HKLM\...\Terminal Services`（机器通用策略，仅取 §3 项）
4. `HKCU\Software\Microsoft\Terminal Server Client\Servers\<host>`
5. `HKCU\Software\Microsoft\Terminal Server Client\Default`

按 AGENTS.md 的「证书校验默认 strict」，`RdpSignCertChainRevocationCheck` 缺失时
RustTSC 按**开启**处理，与 mstsc 的宽松默认不同——这是有意的偏离，需在
[docs/KNOWN-ISSUES.md](../KNOWN-ISSUES.md) 记录。

## 参考来源

- [ADMX_TerminalServer Policy CSP（各策略的注册表值名与路径）](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-terminalserver)
- [RDP file security settings in Group Policy](https://learn.microsoft.com/en-us/windows-server/remote/remote-desktop-services/remotepc/manage-rdp-file-security-settings-with-group-policy)
- [How to remove entries from the Remote Desktop Connection Computer box（KB312169）](https://learn.microsoft.com/en-us/troubleshoot/windows-server/remote/remove-entries-from-remote-desktop-connection-computer)
- [Terminal server client 键（winreg-kb）](https://winreg-kb.readthedocs.io/en/latest/sources/application-keys/Terminal-server-client.html)
- [Signotaur：RDP File Signing（指纹策略落盘方式）](https://docs.finalbuilder.com/sn/2.1/client/signing-rdp-files.html)
- [Performance Tuning Remote Desktop Session Hosts](https://learn.microsoft.com/en-us/windows-server/administration/performance-tuning/role/remote-desktop/session-hosts)
