# RemoteApp（RAIL）启动规格

RAIL = Remote Applications Integrated Locally。RustTSC 的 RemoteApp 模式走
[MS-RDPERP]（Remote Programs Virtual Channel Extension）。

来源：`[MS-RDPERP]` 官方规范 + 本地样本实证（`samples\mstscax.dll`）。

## 1. .rdp 文件侧的键

| 键 | 类型 | 作用 | 受签名保护 |
| --- | --- | --- | --- |
| `remoteapplicationmode` | i | 1=RemoteApp 会话，0=桌面会话 | 是 |
| `remoteapplicationprogram` | s | 远端可执行路径 → Client Execute PDU 的 `ExeOrFile` | 是 |
| `remoteapplicationname` | s | 显示名 → `AppName` | 是 |
| `remoteapplicationcmdline` | s | 命令行参数 → `Arguments` | 是 |
| `remoteapplicationfile` | s | 打开的初始文件（需同时开驱动重定向） | 是 |
| `remoteapplicationfileextensions` | s | 文件类型关联（`;` 分隔） | 是 |
| `remoteapplicationicon` | s | `.ico` 路径，仅本地显示用 | 是 |
| `remoteapplicationguid` | s | 应用 GUID，用于窗口关联 | 是 |
| `remoteapplicationexpandcmdline` | s/i | 0=本地展开环境变量，1=远端展开（默认 1） | 是 |
| `remoteapplicationexpandworkingdir` | s/i | 0=本地，1=远端（默认 1）；工作目录取自 `shell working directory` | 是 |
| `alternate shell` | s | **RemoteApp 下不用于传初始应用**，见 §4 | 是 |
| `shell working directory` | s | 应用工作目录 | 是 |
| `disableremoteappcapscheck` | i | 跳过客户端对服务端 RemoteApp 能力集的校验 | 未证实 |

来源：[Supported DS properties — RemoteApp](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-properties)；
官方原文对 `remoteapplicationexpandcmdline` / `remoteapplicationexpandworkingdir` 标注类型为 `i`，
而 rdpsign 参考实现的保护设置表把二者写成 `s`。RustTSC 解析时**两者都接受**，序列化回写 `s:`。

> `.rdp` 里**没有**控制每窗口特性（cloaking、taskbar 集成、语言栏）的键——这些全走能力集协商。

## 2. 通道与能力协商

### 2.1 通道

| 通道 | 名称（实证） | 用途 |
| --- | --- | --- |
| RAIL 静态虚拟通道 | `RAIL` | 全部 RAIL PDU |
| `cliprdr` | `CLIPRDR` | 剪贴板（RAIL 下同样需要） |
| `rdpsnd` | `RDPSND` | 音频 |
| `rdpdr` | `RdpDr` | 设备重定向 |
| `drdynvc` | `drdynvc` | 动态虚拟通道宿主 |
| RemoteApp 图形重定向 | `RemoteAppGfxRedirChannel` | 增强 RemoteApp（Enhanced RemoteApp）图形路径 |
| 认证重定向 | `Microsoft::Windows::RDS::AuthRedirection` | 重定向认证 |

### 2.2 Remote Programs Capability Set

由服务端在 Demand Active PDU 中发送，客户端在 Confirm Active PDU 中回送。

| 字段 | 长度 | 值 |
| --- | --- | --- |
| `CapabilitySetType` | 2 | `0x0017`（`CAPSTYPE_RAIL`） |
| `LengthCapability` | 2 | 整个能力集长度（2+2+4=8 字节起） |
| `RailSupportLevel` | 4 | 位字段，见下 |

`RailSupportLevel` 各位：

| 位 | 常量 | 含义 |
| --- | --- | --- |
| S | `TS_RAIL_LEVEL_SUPPORTED` | 支持 Remote Programs（**总开关**） |
| L | `TS_RAIL_LEVEL_DOCKED_LANGBAR_SUPPORTED` | 支持停靠语言栏 |
| H | `TS_RAIL_LEVEL_SHELL_INTEGRATION_SUPPORTED` | 支持扩展 shell 集成（标签页窗口、覆盖图标） |
| I | `TS_RAIL_LEVEL_LANGUAGE_IME_SYNC_SUPPORTED` | 支持语言/IME 同步 |
| C | `TS_RAIL_LEVEL_SERVER_TO_CLIENT_IME_SYNC_SUPPORTED` | 支持服务端发起的 IME 同步 |
| M | `TS_RAIL_LEVEL_HIDE_MINIMIZED_APPS_SUPPORTED` | 支持在服务端隐藏最小化窗口 |
| K | `TS_RAIL_LEVEL_WINDOW_CLOAKING_SUPPORTED` | 支持客户端发起的每窗口 cloak 状态同步 |
| E | `TS_RAIL_LEVEL_HANDSHAKE_EX_SUPPORTED` | 支持 HandshakeEx PDU |

约束：**除 S 外任何位，若 S 为 0 则必须为 0**。

同批还需交换 **Window List Capability Set** 与 **Window Capability Set**（[MS-RDPERP]）。

## 3. 启动 PDU 顺序

```
1.  Client MCS Connect Initial PDU with GCC Conference Create Request
      在 GCC 里声明 RAIL 静态虚拟通道
2.  (若服务端强制) Negotiation / NLA —— 按 MS-RDPBCGR 正常流程
3.  Client Info PDU
      置 INFO_RAIL 表示请求 RAIL 会话
      AlternateShell 字段【不】用于传初始应用
      可置 INFO_HIDEF_RAIL_SUPPORTED 请求 Enhanced RemoteApp
4.  Server Demand Active PDU
      含 CAPSTYPE_RAIL(0x0017) 的 Remote Programs Capability Set
      + Window List Capability Set
      + Window Capability Set
    -> 若不含 CAPSTYPE_RAIL：客户端必须主动断开（MS-RDPBCGR 1.3.1.4.1）
5.  Client Confirm Active PDU
      回送对应的 Remote Programs Capability Set + Window Capability Set
    -> 若客户端不回送 RAIL 能力集：服务端断开（MS-RDPBCGR 1.3.1.4.2）
6.  Server同步/授权 ... 直至连接时序完成
7.  RAIL Handshake
      服务端 -> 客户端: TS_RAIL_ORDER_HANDSHAKE_EX（若 S+E 均支持或 Enhanced 已启用）
                        否则 TS_RAIL_ORDER_HANDSHAKE
      客户端 -> 服务端: TS_RAIL_ORDER_HANDSHAKE（HandshakeEx 也必须回 Handshake）
8.  Client Execute PDU
      携带初始应用信息（remoteapplicationprogram / cmdline / file）
9.  Server -> Client: 执行结果
10. Server -> Client: TS_RAIL_ORDER_EXEC_RESULT
11. 窗口生命周期: 窗口信息 PDU / 激活 / 通知图标等
```

本地实证的 order 名：`TS_RAIL_ORDER_HANDSHAKE`、`TS_RAIL_ORDER_HANDSHAKE_EX`、
`HandshakeExRailOrderReceived`、`RemoteAppEventHandshakeReceived`、`RemoteAppEventHandshakeError`、
`RemoteAppHandshake::ReceiveHandshake failed`、`DesktopRemoteAppCore::OnHandshakeReceived failed.`、
`RemoteAppEventExecuteSent`、`RemoteAppEventExecuteConfirmReceived`、`GetAppIdRespExRailOrderReceived`、
`RemoteAppEventShellNotifyOrderDecodeFailed`。

关键点（官方原文）：

- Handshake 的作用是「标示各自已准备好在虚拟通道上收发数据」。
- **服务端发 HandshakeEx 时，客户端必须回 Handshake**（不是 HandshakeEx）。
- 服务端「should」在双方能力集都声明 E 位、或 Enhanced RemoteApp 生效时用 HandshakeEx。

### 3.1 Enhanced RemoteApp 与回退

- 客户端置 `INFO_HIDEF_RAIL_SUPPORTED` 后请求 Enhanced RemoteApp。
- 服务端不支持时**应回退到标准 RemoteApp**，而不是断连。
- 实证：`TS_PROP_CORE_REMOTEAPP_IS_HIDEFRAIL_SUPPORTED_BY_CLIENT`、
  `RemoteApplicationHiDefSupportedByClient`、`HiDefRemoteAppMode`、`TS_PROP_CORE_REMOTEAPP_HIDEF_MODE`。
- Enhanced 模式的图形走独立通道，实证：`RemoteAppGfxRedirChannel`、
  `XREMOTEAPPGFXREDIRECTION_PDU_TYPE_GRAPHICS_UPDATE_ACK`、
  `SetConfiguration failed for RDPREMOTEAPPGFXREDIRECTION_CHANNEL_NAME`。

## 4. `alternate shell` 在 RAIL 下的特殊处理

官方原文（[RAIL Session Connection](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdperp/a70d0068-56d6-48af-a129-9a9f2e1852c6)）：

> The **Alternate Shell** field of the Client Info PDU … is NOT used to communicate the initial
> application started in the session. Instead, the initial application information is communicated
> to the server via the [Client Execute PDU].

实现要点：

1. 即使 `.rdp` 里有 `alternate shell`，RAIL 会话也不靠它启动应用。
2. 初始应用必须**先完成 Handshake，再发 Client Execute PDU**。
3. `shell working directory` 仍会用于 Client Info PDU 的 `WorkingDir`（工作目录语义保留）。

## 5. RustTSC 侧状态机

`rusttsc-core::rail` 需要的状态：

| 状态 | 进入条件 | 下一状态 |
| --- | --- | --- |
| `Idle` | 会话未建立 | 收到 Confirm Active 且含 RAIL 能力集 → `CapsExchanged` |
| `CapsExchanged` | 双向 RAIL 能力集完成 | 收到 Handshake/HandshakeEx → `Handshaked` |
| `Handshaked` | 已回 Handshake | 发出 Client Execute → `Launching` |
| `Launching` | 已发 Execute | 收到 Exec Result → `Running` |
| `Running` | 应用已起 | 窗口 PDU 循环；会话结束 → `Idle` |
| `Failed` | 能力集缺失 / Handshake 失败 / Exec 失败 | 断开 |

必须处理的失败路径：

- Demand Active PDU **无** `CAPSTYPE_RAIL` → 主动断开，不能"降级成桌面会话"（官方强制断开）。
- 未收到 Handshake 就发 Execute → 服务端拒绝。
- Confirm Active PDU 能力集里的 E 位与本地实现不一致 → 记为能力差异，走标准 Handshake 路径。

能力集与状态机放在 `rusttsc-pdu`（纯编解码，无 IO），启动编排放 `rusttsc-core`。
按 AGENTS.md 的分层约束，`pdu` 层不得依赖 IO 运行时。

## 6. 未证实项

| 项 | 说明 |
| --- | --- |
| `disableremoteappcapscheck` | 键名未在本地样本与官方文档确认 |
| `remoteprogramflags` | 同上 |
| `TS_RAIL_ORDER_*` 的完整枚举值 | 本地样本只抓到 HANDSHAKE / HANDSHAKE_EX 两个名字，其余在 [MS-RDPERP] 规范正文 |
| Handshake PDU 的 `buildNumber` 语义 | 官方只给出字段存在，客户端如何使用该值无说明 |
| `RAIL_RI` / `RAIL_WI` / `RAIL_WINDOW` / `RAIL_TRAYICON` 内部结构名 | 实证存在，未对应到公开规范 |

## 参考来源

- [MS-RDPERP 1.3.2.1 RAIL Session Connection（完整启动顺序与 Handshake 规则）](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdperp/a70d0068-56d6-48af-a129-9a9f2e1852c6)
- [MS-RDPERP 2.2.1.1.1 Remote Programs Capability Set（RailSupportLevel 位定义）](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdperp/36a25e21-25e1-4954-aae8-09aaf6715c79)
- [MS-RDPERP Glossary](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdperp/d2c7f732-cbd7-483c-b409-0c7c308a9879)
- [MS-RDPERP 规范全文 PDF](https://winprotocoldoc.z19.web.core.windows.net/MS-RDPERP/%5BMS-RDPERP%5D.pdf)
- [Supported DS properties — RemoteApp 键](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-properties)
- [MS-RDPBCGR Client Info PDU（INFO_RAIL / INFO_HIDEF_RAIL_SUPPORTED）](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/732394f5-e2b5-4ac5-8a0a-35345386b0d1)
- [What's New in RDS WS2012R2（RemoteApp 透明、实时缩略图、无缝移动）](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2012-r2-and-2012/dn283323(v=ws.11))
- [FreeRDP rail.h（RAIL 回调接口参考实现）](https://github.com/FreeRDP/FreeRDP/blob/master/include/freerdp/client/rail.h)
