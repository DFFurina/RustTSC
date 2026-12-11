# mstsc.exe 命令行参数完整表

样本：`samples/mstsc.exe`（1,523,712 字节，FileVersion 10.0.17763.1，SHA256 `7E29BEEF…C16E`）
+ `samples/mstsc.exe.mui`（35,840 字节，10.0.18362.1）。
二进制未被修改，全部结论由 `docs/re/_scripts/pe.py`、`strings.py`、`tables.py`、`final_mine.py` 可复现。

> **体量更正**：任务书与 `samples/README.md` 写的 3,690,496 / 8,909,312 字节与磁盘实测不符。
> 实测 `mstsc.exe` = 1,523,712、`mstscax.dll` = 8,013,824；两个 SHA256 与任务书**完全一致**，
> 说明是同一份文件、只是长度记错。下文所有偏移均相对于实测文件。

## 1. 证据来源

| 证据 | 位置 | 说明 |
| --- | --- | --- |
| 官方用法串 `IDS_11` | `mstsc.exe.mui` STRINGTABLE id 11（`_data/mstsc_exe_mui.rsrc.txt`） | 完整 `MSTSC [...]` 语法与逐参数说明，本机为 zh-CN 文案 |
| `IDS_12` | 同上 id 12 | 服务器重定向到场时的提示，内含 `mstsc.exe /admin` 字样 |
| 开关 token 表 | `mstsc.exe` 文件偏移 `0x1469A0..0x146BD0`（UTF-16，`_mined/tables-found.tsv`） | 大写开关名常量表，运行时按大小写不敏感比较 |
| 开关使用点 | `mstsc.exe` `.rdata` 中的 `Default.rdp`、`rdpinit.exe`、`MSTSC` 等串 | 佐证参数到内部属性的落点 |

`IDS_11` 原文（逐字，`\n` 已还原）：

```
MSTSC [<connection file>] [/v:<server[:port]>] [/g:<gateway>] [/admin] [/f[ullscreen]] [/w:<width> /h:<height>] [/public] | [/span] [/multimon] [/edit "connection file"] [/restrictedAdmin] [/remoteGuard] [/prompt] [/shadow:<sessionID> [/control] [/noConsentPrompt]]

"connection file" -- 指定用于连接的 .RDP 文件的名称。
/v:<server[:port]> -- 指定要连接到的远程 PC。
/g:<gateway> -- 指定要用于连接的 RD 网关服务器。仅当使用 /v 指定终结点远程 PC 时，才会读取该参数。
/admin -- 将你连接到会话以管理远程 PC。
/f -- 在全屏模式下启动远程桌面。
/w:<width> -- 指定“远程桌面”窗口的宽度。
/h:<height> -- 指定“远程桌面”窗口的高度。
/public -- 在公共模式下运行远程桌面。
/span -- 使远程桌面的宽度和高度与本地虚拟桌面相匹配，如有必要，跨多个监视器进行扩展。若要跨多个监视器进行扩展，必须将监视器排列成一个矩形。
/multimon -- 将远程桌面服务会话监视器布局配置为与当前的客户端配置相同。
/edit -- 打开指定的 .RDP 连接文件以供编辑。
/restrictedAdmin -- 在受限管理模式下将你连接到远程 PC。在此模式下，将不会向远程 PC 发送凭据，如果你连接到的电脑已受到安全威胁，这样做可为你提供保护。但是，从远程 PC 建立的连接可能不会由其他电脑进行身份验证，这可能会影响应用程序功能和兼容性。此参数表示 /admin。
/remoteGuard -- 使用远程防护将你的设备连接到远程设备。远程防护可防止将凭据发送到远程 PC，如果你连接到的远程 PC 已受到安全威胁，这可帮助保护你的凭据。与受限管理模式不同，远程防护还通过将所有请求重定向回你的设备来支持从远程 PC 发出的连接。
/prompt -- 在你连接到远程 PC 时提示你输入凭据。
/shadow:<sessionID> -- 指定要隐藏的会话 ID。
/control -- 允许在隐藏时控制会话。
/noConsentPrompt -- 允许在无需用户同意的情况下隐藏。
```

## 2. 参数表

`类型` 列：flag = 无值开关；`<v>` = 必带值；`<v>`(opt) = 值可省。
`对应 .rdp 键`列中的键名取自 `docs/re/rdp-settings-keys.md` 实测表（键名大小写不敏感）。

| 参数 | 类型 | 语义 | 示例 | 对应 .rdp 键 | 证据 |
| --- | --- | --- | --- | --- | --- |
| `<connection file>` | 位置参数 | 指定 .rdp 文件；省略时用 `Default.rdp` | `mstsc.exe d:\a.rdp` | 全部文件键作为基线 | `IDS_11`；`mstsc.exe` 偏移 `0x141510` 串 `Default.rdp`，`0x140E60` 串 `Default` |
| `/v:<server[:port]>` | `<v>` | 目标主机，可带端口；覆盖 .rdp 的 `full address` | `mstsc.exe /v:host:3389` | `full address`、`server port` | `IDS_11`；`put_Property(UTREG_UI_…`/`SPAN` 同表 |
| `/g:<gateway>` | `<v>` | RD 网关服务器；**仅当同时给出 `/v` 才读取** | `/v:h /g:gw.corp:443` | `gatewayhostname` | `IDS_11`；`mstscax.dl` 串 `GatewayHostname` `0x5E7048`、`put_GatewayHostname failed!` `0x6E5690` |
| `/admin` | flag | 连接到管理/控制台会话 | `mstsc.exe /v:h /admin` | `administrative session` | `IDS_11`、`IDS_12`；token 表 `ADMIN` `0x146A**`；`TS_PROP_CORE_CONNECT_TO_ADMINISTER_SERVER` `0x6DE380` |
| `/f`、`/fullscreen` | flag | 全屏启动（帮助串写作 `[/f[ullscreen]]`） | `/v:h /f` | `screen mode id`（=2） | `IDS_11`；token `FULLSCREEN` |
| `/w:<width>` | `<v>` | 远程桌面窗口宽 | `/w:1920 /h:1080` | `desktopwidth` | `IDS_11`；`WinPosStr` 模板 `%u,%u,%d,%d,%d,%d` `0x1422B0` |
| `/h:<height>` | `<v>` | 远程桌面窗口高 | 同上 | `desktopheight` | 同上 |
| `/public` | flag | 公共模式（不保存凭据/历史，退出后清理） | `/v:h /public` | `public mode`、`PinConnectionBar` | `IDS_11`；token `PUBLIC`；`TS_PROP_CORE_PUBLIC_MODE` `0x5FFB48` |
| `/span` | flag | 会话尺寸=本地虚拟桌面，跨显示器扩展（要求显示器组成矩形） | `/span` | `Span Monitors`、`desktopwidth/height` | `IDS_11`；token `SPAN`；`Span Monitors` `0x142BE0` |
| `/multimon` | flag | 会话监视器布局与本地当前配置一致 | `/multimon` | `use multimon`、`selectedmonitors` | `IDS_11`；token `MULTIMON`；`Use Multimon` `0x142C48`、`TS_PROP_CORE_USE_MULTIMON` |
| `/edit ["file"]` | `<v>`(opt) | 打开 .rdp 文件进属性对话框编辑 | `mstsc.exe /edit a.rdp` | 全键可写 | `IDS_11`；token `EDIT` |
| `/restrictedAdmin` | flag | 受限管理模式：不向远端发送凭据（同时隐含 `/admin`） | `/v:h /restrictedAdmin` | `restricted admin`、`RestrictedLogon` | `IDS_11`；token `RESTRICTEDADMIN`；`TS_PROP_CORE_RESTRICTED_LOGON` `0x6AD760` |
| `/remoteGuard` | flag | Remote Credential Guard：凭据不外发且支持从远端发起连接 | `/v:h /remoteGuard` | `remote guard`（**.rdp 键名未在样本中实测**） | `IDS_11`；token `REMOTEGUARD` |
| `/prompt` | flag | 连接时提示输入凭据 | `/v:h /prompt` | `prompt for credentials` | `IDS_11`；`Prompt For Credentials` `0x141EA8`、`Prompt For Credentials On Client` `0x142470` |
| `/shadow:<sessionID>` | `<v>` | 阴影（会话监视）指定 session id | `/shadow:2 /control` | 无对应文件键 | `IDS_11`；token `SHADOW` |
| `/control` | flag | 阴影时允许控制远端会话 | `/shadow:2 /control` | 无 | `IDS_11`；token `CONTROL` |
| `/noConsentPrompt` | flag | 阴影时不请求远端用户同意 | `/shadow:2 /noConsentPrompt` | 无 | `IDS_11`；token `NOCONSENTPROMPT` |

## 3. 未写进帮助串、但样本里存在的开关

下列 token 来自开关常量表（`mstsc.exe` `0x1469A0..0x146BD0`，UTF-16，8 字节对齐记录），
未经 `IDS_11` 公布，故「语义」列为**推断**，但 token 存在本身是实测：

| Token | 推断语义 | 关联字符串证据 | 状态 |
| --- | --- | --- | --- |
| `CONSOLE` | `/console` 旧式别名（等价 `/admin`） | 与 `ADMIN` 同表 | 推断 |
| `APPCONTAINER` | 以 AppContainer 身份运行客户端外壳（受管应用场景） | `AppContainerID` `0x1434F8`、`TS_PROP_CORE_APPCONTAINER_ID`、`Failed to force smart sizing for AppContainerClient.` | 部分证实 |
| `DPIUNAWARE` | 进程声明 DPI 不感知（配合 `/span` 做像素级拼接） | 与 `SPAN` 同表；`imports USER32!SetProcessDPIAware` | 推断 |
| `REMOTEFILE:<path>` | 会话启动时打开的远端文件（RemoteApp 文件关联） | `RemoteApplicationFile` `0x141DB8` | 推断 |
| `REMOTECMDLINE:<s>` | 远端应用命令行 | `RemoteApplicationCmdLine` `0x141E30` | 推断 |
| `WEBFILENAME:<path>` | 由 Web 站点（RD Web Access）启动时保存/读取连接文件 | `mstscax.dll` 串 `/Web /WebFileName:"%s"` `0x6F7A30` | 证实 |
| `TRUSTEDZONE` | 把当前连接标记为受信任区域（影响安全警告） | `mstscax.dll` 串 `/TrustedZone` `0x6F7AD0`；`TS_PROP_WIN32CORE_TRUSTED_ZONE_SITE` | 证实 |
| `CLXCMDLINE:<s>` | 交给 CLX（客户端扩展）插件的命令行 | `mstscax.dll` 串 `/clxcmdline=cookie='%s'` `0x6F7B00`、`ClxCommandLine` `0x1429D0` | 证实 |
| `CLXDLL:<path>` | 加载 CLX 插件 DLL | 同表；`UseClxMirrorSurface` `0x71DA60` 区域 | 推断 |
| `EMBEDDING` | 以嵌入控件方式初始化（无外壳窗口） | 同表 | 推断 |
| `REGSERVER` / `UNREGSERVER` | 注册/反注册 .rdp 与 msrdp 协议处理器 | `mstscax.dll` 导出 `DllRegisterServer`/`DllUnregisterServer` | 部分证实 |

`mstscax.dll` 内部还会拼出 Web 启动命令行：`/Web /WebFileName:"%s" %s %s /Otpcookie:%d %s`
（UTF-16，偏移 `0x6F7A30`）与 `/clxcmdline=cookie='%s' /Web /WebFileName:"%s" %s %s /Otpcookie:%d %s`
（`0x6F7B00`）——说明 `/Web`、`/WebFileName`、`/Otpcookie`、`/clxcmdline` 是被**生成**而非人工输入的参数。

## 4. 解析行为（实测推断）

| 行为 | 依据 |
| --- | --- |
| 开关匹配大小写不敏感 | 常量表全大写（`MULTIMON`/`SPAN`/`ADMIN`），帮助串全小写（`/admin`、`/multimon`） |
| 第一个非开关参数按连接文件名处理 | `IDS_11` `<connection file>` 位置在最前 |
| 无参数启动时读取 `Default.rdp` | `mstsc.exe` `0x141510` 串 `…Default.rdp`（UTF-16，紧跟在一段 GUID 之后） |
| `/f` 与 `/span`、`/multimon` 互斥语义 | `IDS_11` 用 `|` 分隔 `[/public] | [/span] [/multimon]` |
| 单实例外壳 + ActiveX 控件 | `mstsc.exe` `.rsrc` 有 TYPELIB `ID_1`（2092 B，内容仅 `MsRdpSessionManager`）；真正控件在 `mstscax.dll` |
| 命令行开关最终走 `IMsRdpExtendedSettings` / `UTREG_UI_*` | `mstsc.exe` 串 `put_Property(UTREG_UI_MANUAL_CLI…` `0x143680`、`ZoomLevel`/`SelectedMonitors`/`ShowSessionDiagnostics` 等与 `UTREG_UI_*` 成对出现 |

## 5. 与 .rdp 键的对应总览

| CLI | .rdp 键（实测名 / 文件键） |
| --- | --- |
| `/v` | `Full Address` → `full address`；端口另见 `Server Port` → `server port` |
| `/g` | `GatewayHostname` → `gatewayhostname` |
| `/admin` | `Administrative Session` → `administrative session`；`RestrictedLogon` |
| `/f` | `Screen Mode ID` → `screen mode id` |
| `/w` `/h` | `DesktopWidth` / `DesktopHeight` → `desktopwidth` / `desktopheight` |
| `/public` | `Public Mode` → `public mode`；`PinConnectionBar` |
| `/span` | `Span Monitors` → `span monitors` |
| `/multimon` | `Use Multimon` → `use multimon`；`SelectedMonitors` → `selectedmonitors` |
| `/prompt` | `Prompt For Credentials` → `prompt for credentials` |
| `/restrictedAdmin` | `RestrictedLogon` / `restricted admin` |
| `/web` `/webfilename` | `WEBFILENAME`（生成侧）；落盘为 .rdp 文件后按文件键生效 |

## 6. 未证实清单

- `/remoteGuard` 对应的 .rdp 文件键名字符串**未**在样本中直接找到（只有 CLI token `REMOTEGUARD` 与
  `Remote Credential Guard` 语义），标「未证实」。
- `/console` 是 `/admin` 别名还是独立分支，未见分支代码，仅同表 token，标「推断」。
- `PCBP`/`/p:` 之类短开关在 `cli-args-raw.tsv` 中的命中（`-fA;`、`/fD;e` 等）经复核为**反汇编字节里的
  偶然 ASCII 串**，不是真参数，已剔除，不下结论。
