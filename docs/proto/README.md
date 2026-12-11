# 官方规范原件的获取方式

作者：DFFurina

`docs/proto/_raw/` 放的是从 Microsoft 官方站点抓下来的规范正文（PDF / DOCX / 纯文本），
约 200 个文件、70 MB。它**不入库**（见根 `.gitignore` 的 `/docs/proto/_raw/`）：

- 体积过大，会让每次 clone 都背上 70 MB；
- 内容是微软版权文档，仓库不是合适的再分发渠道。

已整理成规格的结论都在 [MS-RDPBCGR.md](MS-RDPBCGR.md) 与 [security.md](security.md) 里，
日常开发只读那两份就够；只有需要核对规范原文时才按下面步骤重新拉。

## 在哪拿官方原件

规范页在 `learn.microsoft.com/openspecs/windows_protocols/` 下，每个协议一个短名（`ms-rdpbcgr` 等）。
页面上有 "Download PDF" 与 "Download DOCX" 按钮。本仓库实际用到的协议：

| 短名 | 文档 | RustTSC 用途 |
| --- | --- | --- |
| `ms-rdpbcgr` | Remote Desktop Protocol: Basic Connectivity and Graphics Remoting | 连接序列、能力集、安全层、输入、位图更新 |
| `ms-rdpnsc` | Remote Desktop Protocol: NSCodec Extension | NSCodec 解码 |
| `ms-rdpegfx` | Remote Desktop Protocol: Graphics Pipeline Extension | EGFX 通道 |
| `ms-rdprfx` | Remote Desktop Protocol: RemoteFX | RemoteFX 编解码 |
| `ms-rdpegdi` | Remote Desktop Protocol: GDI Acceleration Extension | GDI+ orders |
| `ms-rdpele` | Remote Desktop Protocol: Licensing Extension | 授权阶段 |
| `ms-rdpei` | Remote Desktop Protocol: Input Virtual Channel Extension | 触摸/笔输入 |
| `ms-rdpeclip` | Remote Desktop Protocol: Clipboard Virtual Channel Extension | 剪贴板 |
| `ms-rdpdr` | Remote Desktop Protocol: Device Redirection Extension | 驱动器/打印机/智能卡 |
| `ms-rdpeudp` | Remote Desktop Protocol: UDP Transport Extension | UDP Shortpath |
| `ms-rdperp` | Remote Desktop Protocol: Remote Programs（RAIL） | RemoteApp |
| `ms-rdpedyc` | Remote Desktop Protocol: Dynamic Virtual Channel Extension | DRDYNVC |
| `ms-rdpedisp` | Remote Desktop Protocol: Display Control | 动态分辨率 |
| `ms-rdpepc` / `ms-rdpefs` / `ms-rdpevor` / `ms-rdpea` / `ms-rdpemt` / `ms-rdpepnp` | 播放/文件系统/视频捕获/音频/多传输/PnP | 各重定向子协议 |
| `ms-tsgu` | RD Gateway Usage | 网关 |
| `ms-cssp` | Credential Security Support Provider | CredSSP / NLA |
| `ms-nlmp` | NT LAN Manager Authentication Protocol | NTLM |
| `ms-rdsod` | Remote Desktop Services Open Specifications Overview | 总览 |

## 抓取步骤

仓库带一个抓正文的脚本 `tools/fetch/fetch.ps1`，它把 HTML 去噪后写成纯文本，
用于对照检索（不是标准件，只是便于 grep）：

```powershell
# 从仓库根运行
pwsh -File tools/fetch/fetch.ps1 -Urls `
  "https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/<页面ID>", `
  "https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpemc/<页面ID>"
# 默认落到 docs/proto/_raw/，可用 -Out 改
```

脚本会跳过已存在的同名文件，因此可以反复跑补齐缺的页。

PDF / DOCX 需要手动下载并放进对应子目录（按钮是页面上的直接下载，脚本不处理二进制）：

```
docs/proto/_raw/
├── pdf/        官方 PDF
├── _docx/      官方 DOCX
├── txt/        脚本抓的正文纯文本
├── notes/      按节切开的手工摘录
└── _toc.txt    目录索引
```

## 抽取工具

`docs/proto/_raw/` 里的东西由 `tools/re-tools/` 下的脚本产生，全部从仓库根运行：

| 脚本 | 作用 |
| --- | --- |
| `pdftxt.py` | PDF → txt |
| `mine.py` | 从 txt 里挖表格与字段定义 |
| `cut.py` | 把长 txt 按节切开，产出 `notes/` |
| `dump.py` | 导出章节标题与页码对照 |

这些脚本的路径基准统一在 `tools/re-tools/_paths.py`，不再硬编码 `D:\RustTSC`。

## 与规格文档的关系

`docs/proto/` 里入库的是**已整理的规格**（人工校对、带节号定位），
`_raw/` 只是核对用的原始材料。改规格结论时以官方文档为准，不要以 `_raw/` 里的抓取结果为准
（脚本去噪可能丢表格结构）。
