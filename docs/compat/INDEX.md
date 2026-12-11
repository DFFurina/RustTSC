# RustTSC 配置与兼容层规格

Rust 重写 mstsc 时，配置层与兼容层需要的全部规格。作者署名：DFFurina。

## 文件导航

| 文件 | 内容 | 何时读 |
| --- | --- | --- |
| [rdp-file-format.md](rdp-file-format.md) | `.rdp` 容器格式、全部设置键（类型/取值/默认/语义/协议行为）、RDP file signature 机制（signscope 白名单、12 字节头、CMS、12 步校验流程） | 实现 `settings` 解析/序列化/签名/验签时**必读** |
| [registry-policy.md](registry-policy.md) | HKLM/HKCU 策略键、`\Client` 子键、`Default\`/`Servers\` 历史记录、签名信任策略值 | 实现 Windows 策略读取时必读 |
| [experience-autodetect.md](experience-autodetect.md) | `connection type` 1–7 × 体验开关矩阵、`PerformanceFlags` 位定义、自动检测协议时序、服务端降级 | 实现体验层与带宽自适应时必读 |
| [remoteapp.md](remoteapp.md) | RemoteApp（RAIL）启动键、RAIL 能力集位定义、11 步启动 PDU 顺序、`alternate shell` 的特殊处理 | 实现 RemoteApp 模式时必读 |
| [compatibility-matrix.md](compatibility-matrix.md) | 设置键 × 客户端/服务端版本、官方 `Applies to` 解码、弃用与移除清单 | 定版本支持范围时读 |

## 建议实现顺序

```
rdp-file-format.md §1 §2   ->  rusttsc-common::settings::parse
rdp-file-format.md §3      ->  rusttsc-crypto::rdpsign（签名 + 验签）
registry-policy.md         ->  rusttsc-common::policy（仅 Windows）
experience-autodetect.md   ->  rusttsc-core::perf
remoteapp.md               ->  rusttsc-pdu::rail + rusttsc-core::rail
```

按 [AGENTS.md](../../AGENTS.md) 的分层约束：`pdu` 层只做编解码、不依赖 IO 运行时；
平台相关代码只在 `rusttsc-platform` 与 `rusttsc-gui` 出现；证书校验默认 `strict`。

## 实证基线

两份样本可直接核对该规格：

| 样本 | 版本 | 用途 |
| --- | --- | --- |
| `samples\mstsc.exe` | 10.0.18362.1316（Win10 1903） | 签名/验签代码路径与其错误串 |
| `samples\mstscax.dll` | 同批 | 设置显示名表、注册表路径、通道名、RAIL order 名 |
| `samples\mstsc.exe.mui` / `mstscax.dll.mui` | 同批 | 本地化串（已查，无新增键名） |

抽取方法见 [rdp-file-format.md](rdp-file-format.md) 附录 A。核心发现：

1. **`.rdp` 键名不落盘**。`mstscax.dll` 里只有显示名表（`Full Address`、`connection type`、
   `BitmapCachePersistEnable` …），小写的文件键名不以明文存在。键名 ↔ 显示名的映射结合了
   二进制显示名表与公开的 rdpsign 逆向实现。
2. **验证逻辑的 12 步顺序可从错误串还原**，不需要反汇编。见
   [rdp-file-format.md](rdp-file-format.md) §3.5。
3. **`\Client` 子键确实存在**（`Software\Policies\Microsoft\Windows NT\Terminal Services\Client`），
   但 ADMX 文档把客户端策略的注册表位置写成父键。两处都要读。
4. **签名相关的独立策略值**：`RdpSignCertChainRevocationCheck`、`CertHash`、
   `TScPubRPC.HashAlgorithm`。

## 签名机制速查（最容易实现错的部分）

| 步骤 | 要点 |
| --- | --- |
| 1 | 剔除已存在的 `signature:s:` 与 `signscope:s:` 两行 |
| 2 | 按**保护设置白名单顺序**（不是文件顺序）挑出行 |
| 3 | 若缺 `alternate full address` 而有 `full address`，签名时**临时补一条**（防劫持），不写回文件 |
| 4 | 被签内容 = 保护行 + `\r\n` + `signscope:s:<显示名逗号连接>` + `\r\n` + `\0` |
| 5 | 编码 UTF-16LE，行分隔 CRLF |
| 6 | CMS 为**分离式**（detached），含整条证书链 |
| 7 | `signature` 值 = base64(12 字节头 + CMS)，头部为 `01 00 01 00 | 01 00 00 00 | <CMS 长度 u32 LE>` |
| 8 | base64 每 64 字符插空格；读入时先剥掉所有空白 |
| 9 | **mstsc 不认 RFC 3161 时间戳**：证书过期即降级，带时间戳也一样 |

## 全局未证实项

以下项在本次调研中无法从官方文档或本地样本得到确定结论，实现前需实测：

- `.rdp` 的注释语法（推定不存在）
- `b:` 类型在真实 `.rdp` 中的使用（解析器识别该标记，但官方文档只用 `i`/`s`）
- `disableremoteappcapscheck`、`autoreconnect max retries`、`remoteprogramflags`、`pinconnectionbar` 四个键的存在性
- `TrustedCertThumbprints` 判定结果枚举（`ALLOW`/`BLOCK`/`PROMPT`/`BLOCKED`/`USER`/`THIRD_PARTY`）与语义的一一对应
- RD Gateway 两条策略（server address / auth method）的独立注册表值名（ADMX 表中留空）
- Win7/Win8 客户端对 `use multimon`、`selectedmonitors` 等键的支持粒度

## 关键外部来源

- [Supported DS properties（`.rdp` 属性全表）](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-properties)
- [RDP file security settings in Group Policy](https://learn.microsoft.com/en-us/windows-server/remote/remote-desktop-services/remotepc/manage-rdp-file-security-settings-with-group-policy)
- [rdpsign](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/rdpsign)
- [ADMX_TerminalServer Policy CSP](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-terminalserver)
- [Performance Tuning RDSH（连接速度档位表）](https://learn.microsoft.com/en-us/windows-server/administration/performance-tuning/role/remote-desktop/session-hosts)
- [MS-RDPERP（RAIL）](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdperp/a70d0068-56d6-48af-a129-9a9f2e1852c6)
- [MS-RDPBCGR 1.3.9 网络特征检测](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/dc672839-4f4e-40b1-a71c-cd6a959baa38)
