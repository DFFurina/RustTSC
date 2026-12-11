# 兼容性矩阵

RustTSC 客户端与服务端的版本兼容边界。矩阵按「客户端最低可用版本」与「服务端最低可用版本」两轴给出。

来源：Microsoft 官方文档 + 本地样本实证。
**标注约定**：`✅` 官方文档确认；`≈` 由官方文档间接推出（标注为**推断**）；`—` 该版本不存在此能力；`?` **未证实**。

## 1. 全局版本基线

| 版本 | 发布年份 | 说明 |
| --- | --- | --- |
| Windows 7 / Windows Server 2008 R2 | 2009 | RDP 7.1；引入 `allow desktop composition` 的最低服务端要求 |
| Windows 8 / Windows Server 2012 | 2012 | RDP 8.0；引入 H.264 之外的动态显示处理、RemoteFX vGPU DX11.1 |
| Windows 8.1 / Windows Server 2012 R2 | 2013 | RDP 8.1；RemoteApp 透明/实时缩略图/无缝移动；Quick Reconnect；RestrictedAdmin |
| Windows 10 / Windows Server 2016 | 2015–16 | RDP 10；`/sha256` 版 rdpsign |
| Windows 11 / Windows Server 2022 | 2021–22 | 本文档主要目标 |
| Windows Server 2025 | 2024 | 本文档主要目标 |

## 2. 设置键 × 客户端版本

| 键 | Win7 | Win8 | Win10 | Win11 | 依据 |
| --- | --- | --- | --- | --- | --- |
| `full address` / `alternate full address` | ✅ | ✅ | ✅ | ✅ | [KB885187](https://learn.microsoft.com/en-us/troubleshoot/windows-server/remote/remote-desktop-protocol-settings)（XP/2003 时代已有） |
| `winposstr` | ✅ | ✅ | ✅ | ✅ | 同上 |
| `desktopwidth` / `desktopheight` / `session bpp` | ✅ | ✅ | ✅ | ✅ | 同上 |
| `compression` / `keyboardhook` / `audiomode` | ✅ | ✅ | ✅ | ✅ | 同上 |
| `redirectdrives` / `redirectprinters` / `redirectcomports` / `redirectsmartcards` | ✅ | ✅ | ✅ | ✅ | 同上 |
| `displayconnectionbar` | ✅ | ✅ | ✅ | ✅ | 同上 |
| `disable wallpaper` / `disable full window drag` / `disable menu anims` / `disable themes` / `bitmapcachepersistenable` | ✅ | ✅ | ✅ | ✅ | 同上 |
| `autoreconnection enabled` | ✅ | ✅ | ✅ | ✅ | 同上 |
| `allow desktop composition` | ✅ | ✅ | ✅ | ✅ | [PERF](https://learn.microsoft.com/en-us/windows-server/administration/performance-tuning/role/remote-desktop/session-hosts)（需 Win7 及以上服务端） |
| `use multimon` / `selectedmonitors` | ≈ | ✅ | ✅ | ✅ | [DS](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-properties) 标注 `selectedmonitors` 需 inbox RDC；多显示器为 RDP 7.x 能力 |
| `dynamic resolution` | ≈ | ✅ | ✅ | ✅ | DS；Win8.1/WS2012R2 起「客户端显示变化自动反映到远端」 |
| `desktopscalefactor` | — | — | ✅ | ✅ | DS；标注为**正在弃用** |
| `maximizetocurrentdisplays` / `singlemoninwindowedmode` | ? | ? | ✅ | ✅ | DS 明确「Only available on Windows App / Remote Desktop app / inbox RDC」 |
| `enablerdsaadauth` | — | — | ✅ | ✅ | DS；取代 `targetisaadjoined` |
| `targetisaadjoined` | — | — | ✅ | ✅ | DS；**已弃用** |
| `redirectwebauthn` | — | — | ✅ | ✅ | DS；WebAuthn 重定向需较新客户端 |
| `redirectlocation` | — | — | ✅ | ✅ | DS |
| `camerastoredirect` | — | ≈ | ✅ | ✅ | DS；视频采集重定向随 RDP 8 |
| `usbdevicestoredirect` | ≈ | ≈ | ✅ | ✅ | DS |
| `devicestoredirect` | ✅ | ✅ | ✅ | ✅ | DS |
| `drivestoredirect` | ✅ | ✅ | ✅ | ✅ | DS |
| `videoplaybackmode` | ≈ | ✅ | ✅ | ✅ | DS；RDP 7 起有多媒体流 |
| `encode redirected video capture` / `redirected video capture encoding quality` | — | ? | ✅ | ✅ | DS |
| `SmartRawPrinters` | — | — | — | ✅ | DS 标注 **Applies to: Azure Virtual Desktop** 仅此 |
| `remoteapplicationmode` 及全部 `remoteapplication*` | ✅ | ✅ | ✅ | ✅ | RemoteApp 自 WS2008R2 引入 |
| `disableremoteappcapscheck` | ? | ? | ? | ? | **未证实**（键名未在官方页与本地样本确认） |
| `autoreconnect max retries` | ? | ? | ? | ? | **未证实**（键名未在官方页确认） |
| `signscope` / `signature` | ✅ | ✅ | ✅ | ✅ | `rdpsign` 随 Windows 提供；2026-04 更新加入安全对话框 |
| `usebrokercookie` / `rdgiskdcproxy` / `kdcproxyname` | ≈ | ✅ | ✅ | ✅ | RD Gateway + KDC proxy 自 WS2012 |
| `loadbalanceinfo` / `pcb` | ✅ | ✅ | ✅ | ✅ | 连接代理与预连接 Blob |

## 3. 设置键 × 服务端版本

| 键 / 能力 | WS2008R2 | WS2012 | WS2016 | WS2019 | WS2022 | WS2025 | 依据 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 桌面会话（基础） | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | — |
| `allow desktop composition` | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | `PERF`：仅 Win7/WS2008R2 及以上 |
| 音频播放重定向 | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | [TS_CLIENT_AUDIO](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-terminalserver) 注：WS2008/2003 默认**不允许** |
| 音频录制重定向 | — | ✅ | ✅ | ✅ | ✅ | ✅ | TS_CLIENT_AUDIO_CAPTURE 注：WS2008R2 **默认不允许** |
| RemoteApp（RAIL） | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | RemoteApp 随 WS2008R2 引入 |
| RemoteApp 透明/缩略图/无缝移动 | — | ✅ | ✅ | ✅ | ✅ | ✅ | [What's New WS2012R2](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2012-r2-and-2012/dn283323(v=ws.11)) |
| RestrictedAdmin 模式 | — | ✅ | ✅ | ✅ | ✅ | ✅ | 同上（需 WS2012R2+ 两端） |
| 动态显示处理 | — | ✅ | ✅ | ✅ | ✅ | ✅ | 同上 |
| H.264/AVC 硬件编码 | — | — | ✅ | ✅ | ✅ | ✅ | [RDS supported config](https://learn.microsoft.com/en-us/windows-server/remote/remote-desktop-services/rds-supported-config) |
| 多 GPU 负载均衡 | — | — | — | ✅ | ✅ | ✅ | 同上（WS2019 起） |
| H.264 4K 支持 | — | — | — | ✅ | ✅ | ✅ | 同上 |
| 带宽优化（H.264 编码优化） | — | — | — | ✅ | ✅ | ✅ | 同上 |
| GPU 用于所有会话 | — | — | ✅ | ✅ | ✅ | ✅ | 同上 |
| RemoteFX vGPU | ✅ | ✅ | ✅ | — | — | — | **已移除**：2021-04-13 安全更新起移除 |
| Easy Print | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | `PERF` |
| Web SSO | — | — | ✅ | ✅ | ✅ | ✅ | RDS supported config |

## 4. 客户端功能 × 操作系统（GPU/图形）

官方表格，直接引用 [RDS supported config](https://learn.microsoft.com/en-us/windows-server/remote/remote-desktop-services/rds-supported-config)：

| 功能 | Win7 SP1 | Win8.1 | Win10 |
| --- | --- | --- | --- |
| 所有 RDP 会话使用硬件 GPU | 否 | 是 | 是 |
| H.264/AVC 硬件编码 | 否 | 否 | Win10 1703+ |
| 多 GPU 负载均衡 | 否 | 否 | Win10 1803+ |
| H.264 带宽优化 | 否 | 否 | Win10 1803+ |
| H.264 4K 支持 | 否 | 否 | Win10 1803+ |

服务端：

| 功能 | WS2016 | WS2019 | WS2022 | WS2025 |
| --- | --- | --- | --- | --- |
| 所有会话使用硬件 GPU | 是 | 是 | 是 | 是 |
| H.264/AVC 硬件编码 | 是 | 是 | 是 | 是 |
| 多 GPU 负载均衡 | 否 | 是 | 是 | 是 |
| H.264 带宽优化 | 否 | 是 | 是 | 是 |
| H.264 4K 支持 | 否 | 是 | 是 | 是 |

## 5. 已弃用 / 已移除清单

| 项 | 状态 | 起始版本 | 说明与替代 |
| --- | --- | --- | --- |
| `desktopscalefactor` | 弃用中 | — | DS 原文：`being deprecated and will soon be unavailable`。替代：`dynamic resolution` + `desktopscalefactor` 的服务端侧等价 |
| `targetisaadjoined` | 弃用 | — | 被 `enablerdsaadauth` 取代 |
| `redirectdrives` | 事实弃用 | — | 被 `drivestoredirect` 取代；文档不再提 |
| `auto connect` | 弃用 | — | KB885187 原文：`isn't used by desktop computers or by Windows CE-based clients` |
| RemoteFX vGPU | **移除** | 2021-04-13 安全更新 | 两个反常识点：2020-07-14 起**默认禁用**，2021-04-13 起**移除**。替代：GPU 半虚拟化（GPU-P）与 DDA |
| `displayconnectionbar` 的 `pinconnectionbar` | ? | — | **未证实** |
| SHA-1 证书指纹做 `.rdp` 发布者固定 | 弃用 | 2026-07 更新后支持 SHA-2 | 官方警告：`SHA-1 thumbprints are supported for backward compatibility only`，可能在未来版本移除 |
| RFC 3161 时间戳对 `.rdp` 签名 | **不生效** | — | mstsc 不查时间戳；证书过期即降级。见 [Signotaur](https://docs.finalbuilder.com/sn/2.1/client/signing-rdp-files.html) |
| 控制台会话（`/console`） | 弃用 | — | TS_FORCIBLE_LOGOFF 文档用 `/console` 描述 Session 0；现代客户端用 `administrative session:i:1` |

## 6. 官方文档适用范围解码

Microsoft 文档里的 `Applies to` 行含义：

| 出现形式 | 含义 |
| --- | --- |
| `✅ Windows Server 2025 / 2022 / 2019 / 2016 / 2012 R2 / 2012 / ✅ Windows 11 / Windows 10` | 文档覆盖这些版本的**服务端与客户端** |
| `Applies to: Azure Virtual Desktop` | 仅该属性的连接方式；服务端与客户端版本无关 |
| `Applies to: Remote Desktop Services` / `Remote PC connections` | 该属性可用于该连接类型 |
| 无 `Applies to` | 文档未限定，需按特性本体判断 |

## 7. 对 RustTSC 的落地约束

1. **能力探测优于版本判断**。RustTSC 不按"对方是 WS2019"开关特性，一律读
   Demand Active PDU 的能力集，按位决定。版本号只用于日志与 UI 提示。
2. **降级静默**。服务端拒绝 `allow desktop composition` 等请求时不返回错误码（见
   [experience-autodetect.md](experience-autodetect.md) §5），因此必须用能力集反推实际生效项。
3. **弃用键仍要解析**。`desktopscalefactor`、`targetisaadjoined`、`redirectdrives` 在老 `.rdp` 文件里
   仍然存在。解析器接受、映射到新等价项、日志记一条 deprecation。
4. **RemoteFX 路径直接不做**。已被官方移除，实现它是纯负担。
5. **签名策略按 2026 之后的行为实现**，见 [rdp-file-format.md](rdp-file-format.md) §3.7。

## 8. 未证实项汇总

| 项 | 原因 |
| --- | --- |
| Win7/Win8 客户端对 `use multimon`、`selectedmonitors`、`devicestoredirect`、`usbdevicestoredirect` 的支持 | 官方文档未按客户端版本细分这些键 |
| `redirectwebauthn`、`enablerdsaadauth` 的具体最低内部版本 | 官方只给"Windows 10 / 11"粒度 |
| WS2016 对 `selectedmonitors` 的服务端侧支持 | 这是客户端渲染特性，服务端侧无对应文档 |
| `disableremoteappcapscheck`、`autoreconnect max retries`、`remoteprogramflags`、`pinconnectionbar` | 键名未在官方页与本地样本确认 |

## 参考来源

- [Supported configurations for Remote Desktop Services（GPU 与 4K 官方表）](https://learn.microsoft.com/en-us/windows-server/remote/remote-desktop-services/rds-supported-config)
- [Performance Tuning Remote Desktop Session Hosts（各体验项的版本适用范围）](https://learn.microsoft.com/en-us/windows-server/administration/performance-tuning/role/remote-desktop/session-hosts)
- [Supported DS properties（各属性的 Applies to 与弃用标注）](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-properties)
- [ADMX_TerminalServer Policy CSP（策略的适用 OS 版本）](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-terminalserver)
- [RDP file security settings in Group Policy（允许的版本与 SHA-2 迁移）](https://learn.microsoft.com/en-us/windows-server/remote/remote-desktop-services/remotepc/manage-rdp-file-security-settings-with-group-policy)
- [What's New in Remote Desktop Services in Windows Server（WS2012/2012R2 变更）](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2012-r2-and-2012/dn283323(v=ws.11))
- [Remote Desktop Protocol settings in Windows Server 2003 and Windows XP（KB885187）](https://learn.microsoft.com/en-us/troubleshoot/windows-server/remote/remote-desktop-protocol-settings)
