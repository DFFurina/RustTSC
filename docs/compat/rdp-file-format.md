# `.rdp` 文件格式规格

RustTSC 配置层（`rusttsc-common` 的 settings store）以本文件为解析/序列化/签名基准。

来源基线：`samples\mstsc.exe`（10.0.18362.1316）、`samples\mstscax.dll`、`samples\mstsc.exe.mui`，以及下列官方文档。
实证抽取方法见本文件「附录 A：本地样本实证」。

## 1. 容器格式

| 项 | 规格 | 来源/证据 |
| --- | --- | --- |
| 后缀 | `.rdp` | [rdpsign](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/rdpsign) |
| 编码 | UTF-16LE（带 BOM）。纯 ASCII 内容 mstsc 也接受 | 签名规范化以 `Encoding.Unicode` 取字节（[rdpsign 参考实现](https://gist.github.com/aloraman/d60c90ffe35ab73e30dd6102d51c385d)）；`mstscax.dll` 中全部设置名以 UTF-16 存在 |
| 行分隔 | CRLF（`\r\n`） | 签名规范化 `string.Join("\r\n", …)`，同上 |
| 行格式 | `键:类型:值`，键**不区分大小写**，约定小写并含空格 | [Supported DS properties](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-properties) |
| 类型标记 | `s`=字符串，`i`=整数，`b`=布尔 | 同上 |
| 注释 | **无注释语法**。非法行会被忽略而非报错 | 未证实（无官方说明；`mstscax.dll` 无注释相关代码路径） |
| 编码探测 | 无显式版本/魔数字段；靠逐行解析 | [MS-RDPBCGR] 无关，属客户端本地格式 |

### 布尔值的两种写法

`b:` 类型在任何官方文档中都没有出现，mstsc 实际用 `i:0` / `i:1` 表达布尔。
因此 RustTSC 解析器规则：

1. 类型为 `i` 时按 32 位有符号十进制解析，允许 `0`/`1`。
2. 类型为 `b` 时接受 `0`/`1`/`true`/`false`，序列化时**必须**回写为 `i:`。
3. 未知类型标记：保留原始行，不参与语义。

标注：`b:` 的存在性为**未证实**，但 `mstscax.dll` 内可见 `":.i.:"` / `":.s.:"` / `":.b.:"` 三个类型标记串（见附录 A），说明解析器确实识别 `b`。

## 2. 设置键全表

「默认值」一栏：`—` 表示无默认（不写即不生效）；有值者为官方文档给出的默认。
「来源」栏 `DS` 指 [Supported DS properties](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-properties)；`KB885187` 指 [RDP settings in Windows Server 2003/XP](https://learn.microsoft.com/en-us/troubleshoot/windows-server/remote/remote-desktop-protocol-settings)；`PERF` 指 [Performance Tuning RDSH](https://learn.microsoft.com/en-us/windows-server/administration/performance-tuning/role/remote-desktop/session-hosts)；`BIN` 指本地二进制实证。

### 2.1 连接与身份

| 键名 | 类型 | 允许取值 | 默认 | 语义 | 对应协议行为 | 来源 |
| --- | --- | --- | --- | --- | --- | --- |
| `full address` | s | `host` 或 `host:port` | — | 目标主机。**受签名保护** | 决定 TCP 目的地址与端口（默认 3389），进入 X.224 连接请求 | DS/KB885187 |
| `alternate full address` | s | 同上 | — | RD Web Access 下发的备用地址；存在时优先用于实际连接 | 同上；签名算法在缺失时会**自动补一条等于 `full address` 的占位**，防劫持 | BIN、[rdpsign 参考实现](https://gist.github.com/aloraman/d60c90ffe35ab73e30dd6102d51c385d) |
| `server port` | i | 0–65535 | 3389 | 显式端口。**受签名保护** | 覆盖 `full address` 中的端口 | BIN |
| `username` | s | 任意用户名 | — | 预填用户名 | 进入 Client Info PDU 的 `UserName` 字段 | DS |
| `domain` | s | 域名 | — | 预填域 | 进入 Client Info PDU 的 `Domain` 字段 | DS |
| `pcb` | s | 预连接 Blob 串 | — | Pre-Connection Blob。**受签名保护** | 附加在 X.224 连接请求的 cookie 位置，供 RD 连接代理选目标 | BIN |
| `administrative session` | i | 0/1 | 0 | 连接到控制台会话（`/admin`） | 影响 Client Info PDU 与 RDP-Tcp 上的会话选择 | BIN |
| `loadbalanceinfo` | s | `tsv://…` 或 `Cookie: msts=…` | — | 连接代理负载均衡信息。**受签名保护** | 置于 X.224 cookie 字段，由 RD 连接代理解析 | BIN |
| `use redirection server name` | i | 0/1 | 0 | 服务器重定向时客户端呈现的重定向地址用服务器下发值。**受签名保护** | 影响 TS_SERVER_REDIRECTION_PDU 处理（`mstscax.dll`：`TS_PROP_USE_REDIRECTION_SERVERNAME`） | BIN |
| `support url` | s | URL | — | Gateway 支持链接。**受签名保护** | 仅本地 UI | BIN |
| `eventloguploadaddress` | s | 路径/URL | — | 事件日志上传地址。**受签名保护** | 仅本地 | BIN |
| `enableworkspacereconnect` | i | 0/1 | 0 | 工作区重连（AVD/Windows App 场景） | 仅本地 | BIN |

### 2.2 显示

| 键名 | 类型 | 允许取值 | 默认 | 语义 | 对应协议行为 | 来源 |
| --- | --- | --- | --- | --- | --- | --- |
| `screen mode id` | i | 1=窗口，2=全屏 | 2 | 启动时全屏或窗口 | 与 `use multimon:i:1` 并存时被覆盖 | DS |
| `desktopwidth` | i | 200–8192 | 匹配本地 | 分辨率宽 | 写入 Client Info PDU 的 `DesktopWidth` | DS |
| `desktopheight` | i | 200–8192 | 匹配本地 | 分辨率高 | 写入 `DesktopHeight`；与宽一起算 ClientDesktopSize | DS |
| `desktop size id` | i | 0=640×480，1=800×600，2=1024×768，3=1280×1024，4=1600×1200 | — | 预设分辨率；被 `desktopwidth`/`desktopheight` 覆盖 | 同上 | DS |
| `session bpp` | i | 8/15/16/24/32 | 32 | 色深 | 写入 Client Info PDU 的 `ColorDepth` | KB885187 |
| `desktopscalefactor` | i | 100/125/150/175/200/250/300/400/500 | 匹配本地 | 会话缩放。**已弃用** | 写入 `DesktopScaleFactor` | DS |
| `dynamic resolution` | i | 0/1 | 1 | 窗口尺寸变化时自动改会话分辨率 | 触发 `UpdateSessionDisplaySettings` | DS |
| `smart sizing` | i | 0/1 | 0 | 内容缩放至窗口 | 本地渲染；`mstscax.dll`：`TS_PROP_CORE_SMART_SIZING` | DS |
| `use multimon` | i | 0/1 | 1 | 多显示器 | `TS_MULTIFLAGS` 位 `TS_MULTI_MONITOR` | DS |
| `selectedmonitors` | s | 逗号分隔显示器 ID | 全部 | 选用哪些显示器；需 `use multimon:i:1` | 同上 | DS |
| `maximizetocurrentdisplays` | i | 0/1 | 0 | 最大化时用当前所在显示器全屏；需 `use multimon:i:1` | 同上 | DS |
| `singlemoninwindowedmode` | i | 0/1 | 0 | 退出全屏时自动降为单显示器 | 同上 | DS |
| `winposstr` | s | `WINDOWPOS` 六元组字符串形式 | — | 窗口位置。6 个数字，对应 `WINDOWPOS` 结构 | 仅本地 | KB885187 |
| `displayconnectionbar` | i | 0/1 | 1 | 全屏时显示连接栏 | 仅本地 | KB885187 |
| `pinconnectionbar` | i | 0/1 | — | 连接栏固定（不去自动隐藏） | 仅本地 | BIN：未证实 |
| `high resolution mouse` | i | 0/1 | — | 高分辨率鼠标指针位置 | `TS_PROP_CORE_HIGH_RES_MOUSE`；影响指针位置 PDU 的坐标范围 | BIN |

### 2.3 体验（本地渲染开关）

全部为 `i`，0/1，默认随 connection type 派生。语义：置 1 表示**关闭/降级**该特性。

| 键名 | 语义 | 对应协议行为 | 来源 |
| --- | --- | --- | --- |
| `disable wallpaper` | 1=不画桌面背景 | 服务端不发送壁纸位图更新 | PERF/KB885187 |
| `allow font smoothing` | 1=允许 ClearType | 影响字形渲染路径 | PERF |
| `allow desktop composition` | 1=允许 DWM 合成 | 需服务端 WS2008R2+；仅单会话桌面 | PERF |
| `disable full window drag` | 1=拖动时只画边框 | 减少窗口拖动期间的位图更新 | PERF/KB885187 |
| `disable menu anims` | 1=禁用菜单/窗口动画 | 减少动画帧 | PERF/KB885187 |
| `disable themes` | 1=禁用视觉样式（经典主题） | 简化主题绘制 | PERF/KB885187 |
| `disable cursor setting` | 1=不传光标形状 | 不发送指针形状更新 | PERF |
| `bitmapcachepersistenable` | 1=启用持久位图缓存 | 影响 Bitmap Cache capability set 与缓存落盘 | PERF/KB885187 |

这些开关最终压缩为一个 `PerformanceFlags` 位字段下发（本地实现在 `mstscax.dll`：`PerformanceFlags` / `put_PerformanceFlags`），见 [experience-autodetect.md](experience-autodetect.md)。

### 2.4 压缩与带宽

| 键名 | 类型 | 允许取值 | 默认 | 语义 | 对应协议行为 | 来源 |
| --- | --- | --- | --- | --- | --- | --- |
| `compression` | i | 0/1 | 1 | 是否启用 bulk compression | Client Info PDU 的 `CompressionType` | DS/KB885187 |
| `networkautodetect` | i | 0/1 | 1 | 是否启用网络类型自动检测 | 决定是否参与 Connect-Time Auto-Detection（RTT/BW 消息） | DS |
| `bandwidthautodetect` | i | 0/1 | 1 | 是否启用自动带宽检测 | 同上；Continuous Auto-Detection 走主连接与 sideband 通道 | DS |
| `connection type` | i | 1–7 | 7 | 连接速度档位，见第 4 节 | 影响 `PerformanceFlags` 与位图缓存策略；`mstscax.dll`：`TS_PROP_NETWORK_CONNECTION_TYPE` | PERF |
| `videoplaybackmode` | i | 0/1 | 1 | 多媒体流是否走高效通道 | 影响 `TS_PROP_CORE_VIDEO_REDIRECTION` | DS |
| `disablecodec` | i | 0/1 | 0 | 禁用 H.264/AVC 编解码 | `mstscax.dll`：`DisableCodec` | BIN |
| `encode redirected video capture` | i | 0/1 | 1 | 重定向视频是否编码 | 影响 `MS-RDPEVOR` 通道数据 | DS |
| `redirected video capture encoding quality` | i | 0=高压缩，1=中，2=低压缩高画质 | 0 | 重定向视频质量 | 同上 | DS |

### 2.5 设备与资源重定向

| 键名 | 类型 | 允许取值 | 默认 | 语义 | 对应协议行为 | 来源 |
| --- | --- | --- | --- | --- | --- | --- |
| `audiomode` | i | 0=本地播，1=远端播，2=不播 | 0 | 音频输出位置。**受签名保护** | Client Info PDU 的 `AudioMode` | DS/KB885187 |
| `audiocapturemode` | i | 0/1 | 0 | 本地麦克风重定向到远端 | Client Info PDU 的 `AudioCapture`；走 `AUDIO_INPUT`/`rdpsnd` 通道 | DS |
| `redirectprinters` | i | 0/1 | 0 | 打印机重定向。**受签名保护** | Client Info PDU 的 `RedirectPrinters`；`rdpdr` 通道 | DS/KB885187 |
| `redirectcomports` | i | 0/1 | 1 | 串口/COM 重定向。**受签名保护** | Client Info PDU 的 `RedirectPorts`；`rdpdr` 通道 | DS/KB885187 |
| `redirectsmartcards` | i | 0/1 | 1 | 智能卡重定向。**受签名保护** | Client Info PDU 的 `RedirectSmartCards`；`rdpdr` 通道 | DS/KB885187 |
| `redirectclipboard` | i | 0/1 | 0 | 剪贴板重定向。**受签名保护** | Client Info PDU 的 `RedirectClipboard`；`cliprdr` 通道 | DS/KB885187 |
| `redirectposdevices` | i | 0/1 | 0 | POS 设备重定向。**受签名保护** | Client Info PDU 的 `RedirectPOSDevices` | BIN/DS |
| `redirectdrives` | i | 0/1 | 0 | 驱动器重定向总开关（旧键，被 `drivestoredirect` 取代） | Client Info PDU 的 `RedirectDrives` | KB885187 |
| `redirectdirectx` | i | 0/1 | 1 | DirectX 重定向。**受签名保护** | `mstscax.dll`：`TS_PROP_WIN32CORE_ENABLE_DIRECTX_REDIRECTION` | BIN |
| `drivestoredirect` | s | 空=不重定向；`*`=全部含后续接入；`DynamicDrives`；`C:\;E:\;` | 空 | 具体驱动 器。**受签名保护** | Client Info PDU 的 `RedirectDrives`；`rdpdr` 通道设备列表 | DS |
| `devicestoredirect` | s | `*`；设备实例路径；`DynamicDevices` | `*` | MTP/PTP 设备重定向。**受签名保护** | `rdpdr` 通道 PnP 设备列表 | DS |
| `usbdevicestoredirect` | s | `*`；`{DeviceSetupClassGUID}`；实例 ID | 空 | USB 底层不透明重定向 | `URBDR`/`USB` 动态虚拟通道 | DS |
| `camerastoredirect` | s | `*`；`\\?\usb#vid_…`；`-` 前缀排除 | — | 摄像头重定向 | `rdpdr` + 视频捕获重定向 | DS |
| `redirectlocation` | i | 0/1 | 0 | 是否把本地地理位置重定向进会话 | `location` 动态虚拟通道 | DS |
| `redirectwebauthn` | i | 0/1 | 1 | WebAuthn 请求重定向到本地认证器。**受签名保护（新版）** | `webauthn` 动态虚拟通道；见 [讨论](https://gist.github.com/aloraman/d60c90ffe35ab73e30dd6102d51c385d) |
| `SmartRawPrinters` | s | `*`；驱动名前缀，`;` 分隔 | — | 哪些重定向打印机可用 RAW 打印 | 仅 AVD；本地打印路径 | DS |
| `use redirection server name` | i | 0/1 | 0 | 见 2.1 | — | BIN |
| `disableconnectionsharing` | i | 0=复用已断开会话，1=新建连接 | 0 | 是否复用既有会话。**受签名保护** | 影响 Client Info PDU 与会话选择 | DS |
| `disableprinterredirection` | i | 0/1 | — | 强关打印机重定向 | `mstscax.dll`：`ForceDisablePrinterRedirection` | BIN |
| `disablerdpdr` | i | 0/1 | — | 完全禁用 `rdpdr` 通道 | `mstscax.dll`：`lpDisableRdpdr` | BIN |

### 2.6 安全与认证

| 键名 | 类型 | 允许取值 | 默认 | 语义 | 对应协议行为 | 来源 |
| --- | --- | --- | --- | --- | --- | --- |
| `authentication level` | i | 0=不警告；1=失败即拒；2=失败则警告并让用户选；3=不要求认证 | 3 | 服务端认证失败时的处置。**受签名保护** | 写入 Client Info PDU 的 `AutoReconnection…` 无关字段；影响 TLS/证书校验分支 `TS_PROP_AUTHENTICATION_LEVEL` | DS |
| `prompt for credentials` | i | 0/1 | — | 是否提示输入凭据。**受签名保护** | 影响 Client Info PDU 与 NLA 流程 | BIN |
| `prompt for credentials on client` | i | 0/1 | — | 在客户端侧提示凭据 | `mstscax.dll` 属性表 | BIN |
| `promptcredentialonce` | i | 0/1 | 1 | Gateway 与会话机共用一组凭据。**受签名保护** | 影响 RD Gateway 的 `CredSharing` | DS |
| `negotiate security layer` | i | 0/1 | 1 | 允许 RDP 安全层协商。**受签名保护** | 决定 X.224 连接请求是否带 RDP Negotiation Request | BIN |
| `enablecredsspsupport` | i | 0=不用 CredSSP，1=可用则用 | 1 | CredSSP/NLA。**受签名保护** | 决定 `PROTOCOL_HYBRID`/`PROTOCOL_HYBRID_EX` 是否参与协商 | DS |
| `authentication level` | — | 见上 | — | 与上文同键 | — | DS |
| `require pre-authentication` | i | 0/1 | — | Gateway 要求预认证。**受签名保护** | RD Gateway 预认证流程 | BIN |
| `pre-authentication server address` | s | `https://…` | — | Gateway 预认证服务器。**受签名保护** | 同上 | BIN |
| `enablecredsspsupport` | — | — | — | 见上 | — | DS |
| `enablerdsaadauth` | i | 0/1 | 0 | 用 Entra ID 认证；取代 `targetisaadjoined`。**受签名保护（新版）** | AAD 认证分支 | DS |
| `targetisaadjoined` | i | 0/1 | 0 | 允许用用户名/密码连 Entra 加入的主机。**已弃用**，被 `enablerdsaadauth` 取代 | 仅非 Windows 客户端与未加入 Entra 的本地设备 | DS |
| `rdgiskdcproxy` | i | 0/1 | — | RD Gateway 充当 KDC proxy。**受签名保护** | Kerberos 走 Gateway 通道 | BIN |
| `kdcproxyname` | s | KDC proxy FQDN | — | KDC proxy 地址。**受签名保护** | 同上 | DS |
| `restricted admin` | i | 0/1 | 0 | RestrictedAdmin 模式，不向主机发送凭据 | 需 WS2012R2+ 两端 | 见 [What's New WS2012R2](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2012-r2-and-2012/dn283323(v=ws.11)) |
| `remote guard` | i | 0/1 | — | Remote Credential Guard | 需两端支持 | 未证实（键名存在性未在本地样本确认） |
| `ignore authentication level` | i | 0/1 | — | 忽略认证等级。**受签名保护** | `mstscax.dll`：`IgnoreAuthenticationLevel` | BIN |

### 2.7 RD Gateway

| 键名 | 类型 | 允许取值 | 默认 | 语义 | 对应协议行为 | 来源 |
| --- | --- | --- | --- | --- | --- | --- |
| `gatewayhostname` | s | FQDN 或 `host:443` | — | Gateway 地址。**受签名保护** | 建立 RD Gateway（`MS-RDGateway/1.0`）HTTP 隧道 | BIN/DS |
| `gatewayusagemethod` | i | 0=不使用，1=总是用，2=直连失败才用，3=用默认，4=直连失败则提示 | 3 | Gateway 使用策略。**受签名保护** | 决定先直连还是先隧道 | BIN |
| `gatewayprofileusagemethod` | i | 0/1 | — | 是否用配置文件里的 Gateway 设置。**受签名保护** | 同上 | BIN |
| `gatewaycredentialssource` | i | 0=要密码，1=智能卡，2=当前已登录凭据，3=保存的凭据，4=要凭据，5=Cookie | 0 | Gateway 凭据来源。**受签名保护** | Gateway 认证流程 | BIN |
| `gatewayaccesstoken` | s | 不透明 token | — | Gateway 访问令牌 | `mstscax.dll`：`GatewayAccessToken` | BIN |
| `gatewaybrokeringtype` | i | 枚举 | — | Gateway 代理类型 | `GatewayBrokeringType` | BIN |
| `gatewaycertificateauthorityaddress` | s | URL | — | Gateway 证书机构地址 | `GatewayCertificateAuthorityAddress` | BIN |
| `gatewayloadbalancermethod` | s | 字符串 | — | 负载均衡方式 | `gatewayLoadBalancerMethod` | BIN |
| `gatewayloadbalancedtoken` | s | 字符串 | — | 负载均衡 token | `gatewayLoadBalancerToken` | BIN |
| `auth login page` | s | URL | — | Gateway 登录网页地址 | `GatewayAuthLoginPage` | BIN |
| `auth cookie server address` | s | URL | — | 认证 Cookie 服务器地址 | `GatewayAuthCookieServerAddr` | BIN |

### 2.8 自动重连

| 键名 | 类型 | 允许取值 | 默认 | 语义 | 对应协议行为 | 来源 |
| --- | --- | --- | --- | --- | --- | --- |
| `autoreconnection enabled` | i | 0/1 | 1 | 掉线自动重连。**受签名保护** | 使用 Auto-Reconnect Cookie（`ARC_CS_PRIVATE_PACKET`）而非重新完整协商 | DS/KB885187 |
| `autoreconnect max retries` | i | 0–N | 20 | 最大重连次数 | 需 `autoreconnection enabled:i:1`；见 [TS_AUTO_RECONNECT](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-terminalserver)（服务端默认 20 次、间隔 5 秒） | 未证实（键名未在官方页确认） |
| `enableasyncinput` | i | 0/1 | — | 异步输入批处理 | `mstscax.dll`：`BeginInputBatch`/`EndInputBatch` | BIN |

### 2.9 会话启动（普通 shell）

| 键名 | 类型 | 允许取值 | 默认 | 语义 | 对应协议行为 | 来源 |
| --- | --- | --- | --- | --- | --- | --- |
| `alternate shell` | s | 可执行文件路径 | — | 会话启动时替代 explorer 运行的程序。**受签名保护** | 普通会话写入 Client Info PDU 的 `AlternateShell`；**RemoteApp 下此字段不用于传初始应用** | DS/KB885187 |
| `shell working directory` | s | 目录路径 | — | 上述程序的工作目录。**受签名保护** | Client Info PDU 的 `WorkingDir` | DS/KB885187 |

### 2.10 RemoteApp / RAIL

| 键名 | 类型 | 允许取值 | 默认 | 语义 | 对应协议行为 | 来源 |
| --- | --- | --- | --- | --- | --- | --- |
| `remoteapplicationmode` | i | 0=桌面，1=RemoteApp | 0 | 会话模式。**受签名保护** | Client Info PDU 置 `INFO_RAIL` / `CS_RAIL` | DS/BIN |
| `remoteapplicationname` | s | 显示名 | — | 应用名。**受签名保护** | Client Execute PDU 的 `AppName` | DS/BIN |
| `remoteapplicationprogram` | s | 远端可执行路径 | — | 要启动的程序。**受签名保护** | Client Execute PDU 的 `ExeOrFile` | DS/BIN |
| `remoteapplicationcmdline` | s | 命令行参数 | — | 应用命令行。**受签名保护** | Client Execute PDU 的 `Arguments` | DS/BIN |
| `remoteapplicationexpandcmdline` | s/i | 0=本地展开环境变量，1=远端展开 | 1 | 命令行环境变量展开位置。**受签名保护** | 客户端侧处理 | DS/BIN |
| `remoteapplicationexpandworkingdir` | s/i | 0=本地，1=远端 | 1 | 工作目录环境变量展开位置。**受签名保护**；工作目录由 `shell working directory` 给定 | 客户端侧处理 | DS/BIN |
| `remoteapplicationfile` | s | 远端文件路径 | — | 由应用打开的初始文件；打开本地文件还需开驱动重定向 | Client Execute PDU 的 `ExeOrFile` 分支 | DS/BIN |
| `remoteapplicationfileextensions` | s | `;` 分隔扩展名 | — | 文件类型关联。**受签名保护** | 客户端本地关联注册 | BIN |
| `remoteapplicationicon` | s | `.ico` 路径 | — | 启动时显示的图标；仅支持 `.ico`。**受签名保护** | 客户端本地 | DS/BIN |
| `remoteapplicationguid` | s | GUID | — | 应用 GUID。**受签名保护** | 用于 RAIL 窗口与应用关联 | BIN |
| `disableremoteappcapscheck` | i | 0/1 | 0 | 跳过客户端对服务端 RemoteApp 能力集的校验 | 放宽 RAIL 握手时的能力协商 | 未证实（键名未在本地样本确认） |
| `remoteprogramflags` | s | `;` 分隔标志 | — | RemoteApp 启动参数 | 未证实（键名存在性未在本地样本确认） |
| `remoteapplicationmode` | — | — | — | 见上 | — | DS |

### 2.11 签名与来源（由 mstsc/rdpsign 写入）

| 键名 | 类型 | 允许取值 | 默认 | 语义 | 来源 |
| --- | --- | --- | --- | --- | --- |
| `signscope` | s | 逗号分隔的**保护设置显示名**列表 | — | 本文件里哪些键属于签名覆盖范围 | [rdpsign](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/rdpsign) + 参考实现 |
| `signature` | s | base64（可含空格分组），内容为 12 字节头 + CMS/PKCS#7 | — | 分离式数字签名 | 同上 |
| `publisher` | s | 发布者名 | — | 由客户端从证书提取，用于警告对话框 | BIN：`mstscax.dll` 有 `PublisherName`/`PublisherThumbprint`/`PublisherNameSuffix` |

## 3. RDP file signature 机制

这是兼容层最容易实现错的一块。以下把「可验证的行为」与「实现推断」分开标注。

### 3.1 签名覆盖范围（signscope）

签名不是对整个文件做哈希，而是：

1. 逐行扫描，剔除已存在的 `signature:s:` 与 `signscope:s:` 两行。
2. 从剩余行中挑出**保护设置**（sensitive settings）对应的行。
3. 把这些行按**保护设置表顺序**（不是文件顺序）排列，作为被签名内容。
4. `signscope` 的值 = 这些保护的**显示名**（如 `Full Address`），按同一顺序用逗号连接。

关键点：**挑行是按白名单，不是按前缀排序**。参考实现用「对每个白名单键扫一遍全部行」的双层循环（[RdpSign.cs](https://gist.github.com/aloraman/d60c90ffe35ab73e30dd6102d51c385d)），因此顺序由白名单决定。

### 3.2 被签名的内容构造

```
signed_message = join("\r\n", 保护设置行...) + "\r\n"
               + "signscope:s:" + join(",", 显示名...) + "\r\n"
               + "\0"
```

- 编码：**UTF-16LE**（`Encoding.Unicode`）
- 行分隔：`\r\n`
- 结尾：单个 NUL 字符（2 个 0 字节）
- `signscope` 行本身**参与**签名内容

### 3.3 签名值编码

`signature:s:` 的值是 base64 文本，原文是：

| 偏移 | 长度 | 内容 |
| --- | --- | --- |
| 0 | 4 | 魔数 `0x00010001`（小端，字节序列 `01 00 01 00`） |
| 4 | 4 | 版本 `0x00000001`（小端，`01 00 00 00`） |
| 8 | 4 | CMS 字节长度（uint32，小端） |
| 12 | N | CMS/PKCS#7 `SignedData`（detached，被签内容不在其中） |

base64 输出后，`rdpsign.exe` 每 64 字符插一个空格。**读入时必须先去掉所有空白**再 base64 解码（`mstscax.dll` 有 `Base64StringToBinary failed` 与 `too few bytes in signature` 两条错误路径）。

CMS 细节：
- 类型为**分离式**（detached），签名内容由 §3.2 单独给出
- 证书包含**整条链**（`X509IncludeOption.WholeChain`）
- 算法无关：RSA 与 ECDSA 都可用（[Signotaur 说明](https://docs.finalbuilder.com/sn/2.1/client/signing-rdp-files.html)）

### 3.4 数值键的默认值参与签名

**容易踩的坑**：`signscope` 里某些键的值若为空，签名内容会不同。参考实现对 `alternate full address` 做了防劫持处理：若文件有 `full address` 但**没有** `alternate full address`，签名时**临时补一条** `alternate full address:s:<full address>` 参与签名（不写回文件）。

RustTSC 实现若不做这一步，产出的签名 mstsc 会验不过。

### 3.5 客户端校验流程

从 `mstsc.exe`（10.0.18362）抽取的验证错误串，可还原出校验顺序：

| 阶段 | 错误串（原文） | 含义 |
| --- | --- | --- |
| 1. 取签名 | `no signature field` / `RDP file signature is missing.` | 文件无 `signature` |
| 2. 类型检查 | `RDP file signature has a wrong type.` / `invalid signature type` | 类型标记不是 `s` |
| 3. 长度检查 | `Signature is zero-length` / `zero-length signature field` / `too few bytes in signature` / `invalid length of signature field` | 解码后长度不足或为 0 |
| 4. 版本检查 | `Failed version check on signature` / `invalid signature version` | 头部版本 ≠ 1 |
| 5. 取 signscope | `SignScope field not found in store` / `signscope field not found` | 文件无 `signscope` |
| 6. 范围检查 | `Empty signscope field` | `signscope` 为空 |
| 7. 逐项比对 | `Field in SignScope not found in store` / `Settings in signscope and file do not match up` | signscope 声明的键在文件里缺失，或保护设置与文件不一致 |
| 8. 必填保护 | `Mandatory sensitive setting not present.` / `Mandatory sensitive setting missing from file` / `Mandatory sensitive setting empty` | 强制保护设置缺失或为空 |
| 9. 密码学校验 | `Signature verification failed` / `CRdpSettingsStore::VerifySignature failed` | `CryptVerifyDetachedMessageSignature` 失败 |
| 10. 防篡改 | `Attempted override of sensitive settings for signed file` | 已签名文件里尝试覆盖保护设置 |
| 11. 证书链 | `ValidateCertificate failed` / `ConstructCertificateChain failed!` / `CertVerifyCertificateChainPolicy` | 链校验 | 
| 12. 信任策略 | `ApplyRDPSigningSettings failed!` | 把签名信息与 `AllowSignedFiles`/`TrustedCertThumbprints` 合并处理 |

内部对象与 API：`CRdpSettingsStore`、`CTsRdpSignature`、`CTsRdpCertSignature`、`ITsRdpSignature`、`ITSDeviceStore`、`CryptSignMessage`、`CryptVerifyDetachedMessageSignature`、`CertGetCertificateChain`、`CertVerifyCertificateChainPolicy`。

### 3.6 策略与信任判定

三组策略（[RDP file security in Group Policy](https://learn.microsoft.com/en-us/windows-server/remote/remote-desktop-services/remotepc/manage-rdp-file-security-settings-with-group-policy)）：

| 策略名（gpedit） | 注册表值名 | 作用 |
| --- | --- | --- |
| Allow .rdp files from valid publishers and user's default .rdp settings | `AllowSignedFiles` | 是否允许有效发布者签名的 `.rdp`，同时控制能否直接开 RDC 界面连接 |
| Allow .rdp files from unknown publishers | `AllowUnsignedFiles` | 是否允许未签名文件 |
| Specify thumbprints of certificates representing trusted .rdp publishers | `TrustedCertThumbprints` | 可信发布者证书指纹列表；命中则**不弹警告并自动启用文件请求的重定向** |

`TrustedCertThumbprints` 数据：**大写、无空格、多个分号分隔**（[Signotaur 部署说明](https://docs.finalbuilder.com/sn/2.1/client/signing-rdp-files.html)）。

策略结果枚举（`mstscax.dll` 实证）：`ALLOW`、`BLOCK`、`PROMPT`、`UNSIGNED`、`BLOCKED`、`USER`、`THIRD_PARTY`。
对应位置：Computer Configuration 与 User Configuration 的
`Windows Components > Remote Desktop Services > Remote Desktop Connection Client`。

### 3.7 2026-04 之后的行为变化

自 [CVE-2026-26151](https://msrc.microsoft.com/update-guide/vulnerability/CVE-2026-26151) 对应更新（KB5083769）起，客户端对签名文件有三档表现：

| 客户端信任状态 | 表现 |
| --- | --- |
| 签名证书链不受信任 | 红色「Caution: Unknown remote connection」，发布者显示 Unknown publisher |
| 证书链受信任 | 黄色「Verify the publisher of this remote connection」，显示发布者名 |
| 证书链受信任 + 指纹在 `TrustedCertThumbprints` 中 | **无对话框**，直接连接 |

两个反直觉但必须实现对齐的点：

1. `TrustedPublisher` 证书存储**不参与** `.rdp` 信任判定，只对 Authenticode 生效（[Signotaur](https://docs.finalbuilder.com/sn/2.1/client/signing-rdp-files.html)）。
2. **`mstsc.exe` 不认 RFC 3161 时间戳**。证书 `NotAfter` 过期后，带时间戳的签名照样降级为「Unknown remote connection」；这也解释了 `rdpsign.exe` 本身没有 `/tr` 参数（[rdpsign 文档](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/rdpsign)）。

SHA-1 指纹仅为向后兼容保留；2026-07 更新后策略支持 SHA-2 指纹，官方建议迁移到 SHA-256。

## 4. 与 RustTSC 配置层的对应

`rusttsc-common::settings` 需要一个 store，行为等价于 `CRdpSettingsStore`：

1. `load(path)`：嗅探 BOM/编码 → 逐行 `split_once(':')` 两次 → 归一化类型标记 → 存有序表（保留原始行序，便于无损回写）。
2. `sign_scope()`：按保护设置白名单顺序产出 `(显示名, 键)` 列表，见 §3.1。
3. `sign(cert)`：按 §3.2/§3.3 生成 `signscope` 与 `signature`。
4. `verify(policy)`：按 §3.5 的 12 步顺序；失败时返回**具体阶段**而非布尔，便于对齐 mstsc 的诊断串。
5. `apply_policy()`：合并 `AllowSignedFiles` / `AllowUnsignedFiles` / `TrustedCertThumbprints`，产出 `ALLOW/BLOCK/PROMPT` 三态。

按 AGENTS.md：证书校验默认 `strict`，即默认要求签名有效且指纹可信。

## 附录 A：本地样本实证

样本：`samples\mstsc.exe` 10.0.18362.1316，`samples\mstscax.dll`，`samples\mstsc.exe.mui`。

`mstsc.exe` 中与签名直接相关的 ASCII 串（等价于反汇编可读的符号）：

```
CRdpSettingsStore::GetSignature failed.
CRdpSettingsStore::VerifySignature failed
CRdpSettingsStore::InitializeSignature failed
CRdpSettingsStore::GenerateSecureSettingsBlob failed
CRdpSettingsStore::SetUnsignedBlob failed
CRdpSettingsStore::ApplyCertSignature failed
CRdpSettingsStore::CalculateSignScopeLength failed
CRdpSettingsStore::VerifySenstitiveSettings failed
CTsRdpCertSignature::GetCertificateChainContext failed
CTsRdpCertSignature::GetCertificateThumbPrint failed
CTsRdpSignature::Initialize failed
ITsRdpSignature::SetCertificate / SetUnsignedBlob / Sign / Serialize failed
ApplyRDPSigningSettings failed!
Failed GenerateSignScope
Failed version check on signature
invalid length of signature field
too few bytes in signature
CryptSignMessage / CryptVerifyDetachedMessageSignature
CertificateVerify / CertVerifyCertificateChainPolicy / CertGetCertificateChain
```

`mstscax.dll` 中的设置名表（UTF-16，NUL 分隔，共 62 项）：

```
Full Address | EnableCredSspSupport | GatewayHostname | Alternate Full Address | PCB |
Use Redirection Server Name | Server Port | PromptCredentialOnce | Require pre-authentication |
Pre-authentication server address | GatewayUsageMethod | GatewayProfileUsageMethod |
GatewayCredentialsSource | Support URL | AudioMode | RedirectPrinters | Prompt For Credentials |
Authentication Level | DesktopWidth | RedirectSmartCards | RedirectClipboard | Domain |
Administrative Session | Disable wallpaper | Allow font smoothing | DesktopHeight |
AudioCaptureMode | connection type | BandwidthAutodetect | High Resolution Mouse |
Prompt For Credentials On Client | BitmapCachePersistEnable | SetClientProtocolSpecMode |
Disable full window drag | Disable menu anims | Disable themes | Screen Mode ID |
EnableWorkspaceReconnect | Cookie based authentication server address | Login web page address |
GatewayAccessToken | ClxCommandLine | EncryptedPassword | WinRTEncryptedPassword |
WinRTPasswordEncoding | ShowPublisherWarningDialog | SettingsSourceExternal |
Allow desktop composition | Disable Cursor Setting | Test | AllowUnsignedFiles | AllowSignedFiles |
UNSIGNED | BLOCK | ALLOW | PROMPT | TrustedCertThumbprints | BLOCKED | USER | THIRD_PARTY
```

`mstscax.dll` 中可见的类型标记串：`":.i.:"`、`":.s.:"`、`":.b.:"`。

同名键在不同库里的拼写差异（RustTSC 解析需一并接受）：
- 文件键 `connection type`（全小写）↔ 内部属性名 `NetworkConnectionType`
- 文件键 `bitmapcachepersistenable` ↔ 内部名 `BitmapCachePersistEnable`
- 文件键 `autoreconnection enabled` ↔ 内部名 `AutoReconnection Enabled`
- 文件键 `kdcproxyname` ↔ 内部名 `KDCProxyName`

**未证实**：`mstscax.dll` 中未发现小写 `.rdp` 键名的明文存储；键名与内部属性的映射表疑似不落盘或以编码形式存储。上表映射结合了二进制显示名表与公开实现，逐条已标注。

## 参考来源

- [Supported DS properties（.rdp/.rdp 属性全表）](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-properties)
- [Remote Desktop Protocol settings in Windows Server 2003 and Windows XP（KB885187）](https://learn.microsoft.com/en-us/troubleshoot/windows-server/remote/remote-desktop-protocol-settings)
- [RDP file security settings in Group Policy](https://learn.microsoft.com/en-us/windows-server/remote/remote-desktop-services/remotepc/manage-rdp-file-security-settings-with-group-policy)
- [rdpsign](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/rdpsign)
- [ADMX_TerminalServer Policy CSP](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-terminalserver)
- [Performance Tuning Remote Desktop Session Hosts](https://learn.microsoft.com/en-us/windows-server/administration/performance-tuning/role/remote-desktop/session-hosts)
- [RAIL Session Connection（MS-RDPERP）](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdperp/a70d0068-56d6-48af-a129-9a9f2e1852c6)
- [Remote Programs Capability Set（MS-RDPERP）](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdperp/36a25e21-25e1-4954-aae8-09aaf6715c79)
- [RdpSign.cs 参考实现（含保护设置白名单与字节布局）](https://gist.github.com/aloraman/d60c90ffe35ab73e30dd6102d51c385d)
- [nfedera/rdpsign 原始逆向（Apache 2.0）](https://github.com/nfedera/rdpsign/blob/master/rdpsign.py)
- [Signotaur：RDP File Signing（信任链、指纹策略、时间戳行为）](https://docs.finalbuilder.com/sn/2.1/client/signing-rdp-files.html)
- [What's New in Remote Desktop Services in Windows Server（RestrictedAdmin 等）](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2012-r2-and-2012/dn283323(v=ws.11))
