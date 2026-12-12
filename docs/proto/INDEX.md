# 协议规格索引

作者：DFFurina

本目录是 RustTSC 的协议实现依据。每份文档只收录实现真正需要的结论，
定位一律给「版本号 + 节号」，便于回查官方原文。

## 文件

| 文件 | 覆盖内容 | 何时读 |
| --- | --- | --- |
| [MS-RDPBCGR.md](MS-RDPBCGR.md) | 基础连接与图形远程处理：10 阶段连接序列（X.224 → MCS → 安全交换 → Client Info → Licensing → Demand/Confirm Active → 同步）、能力集类型与 ID、慢速通道图形输出（Bitmap/Palette/显示通知）、FastPath Update、输入 PDU、虚拟通道与 MPPC 压缩、断连与错误、自动重连、网络特征探测、服务端重定向、Multitransport | 写 `rusttsc-pdu` / `rusttsc-core` 的编解码与会话状态机时**必读** |
| [MS-RDPEDISP.md](MS-RDPEDISP.md) | 动态分辨率：DisplayControl 动态通道的 `CAPS` / `MonitorLayout` 报文格式、字段单位与取值约束、客户端与服务端行为 | 动「窗口缩放改远端分辨率」时**必读** |
| [security.md](security.md) | 安全层：Standard RDP Security 的加密等级与算法表、Non-FIPS 与 FIPS 密钥派生、MAC 与加密、会话密钥更新、安全包头、Client Random 加密、自动重连 cookie、专有证书签名；Enhanced Security 的 CredSSP 消息与时序；NTLM 原语 | 写 `rusttsc-crypto` 与 NLA 路径时必读 |
| [README.md](README.md) | `_raw/` 为何不入库、官方原件怎么重新获取、抓取与抽取工具在哪 | 需要核对规范原文时读 |

## 两份文档的边界

- `MS-RDPBCGR.md` 管**连接与数据流**：一个字节在哪个阶段以什么结构收发。
- `security.md` 管**加密与认证**：密钥从哪来、怎么算 MAC、CredSSP 谈什么。
- 重叠处（5.3 Standard RDP Security）以 `security.md` 为准，`MS-RDPBCGR.md` 只引用不重复。

## 已覆盖 / 仍缺

已整理的只是 `ms-rdpbcgr` 主干与安全层。以下子协议各有独立官方文档，本目录**尚未**出摘要：

| 缺失 | 影响 | 优先级 |
| --- | --- | --- |
| `ms-rdpegfx`（Graphics Pipeline） | 阶段 2 的 EGFX 通道无法开工 | **P0**，省流目标的主要手段 |
| `ms-rdprfx`（RemoteFX） | RFX 解码器无规格依据 | P1（EGFX 不支持时的回退） |
| `ms-rdpnsc`（NSCodec） | NSCodec 解码无依据 | P1 |
| `ms-rdpegdi`（GDI Acceleration） | GDI+ orders 解码无依据 | P1（阶段 1 就要） |
| `ms-rdpele`（Licensing） | 授权阶段字段无逐条依据 | P1（连接序列必经） |
| `ms-rdpeclip`（Clipboard） | 剪贴板通道 | P2 |
| `ms-rdpdr`（Device Redirection） | 驱动器/打印机/智能卡重定向 | P2 |
| `ms-rdpedyc`（Dynamic VC） | DRDYNVC，EGFX 与 Input 的载体 | **P0**，EGFX 依赖它 |
| `ms-rdpei`（Input VC） | 触摸/笔 | P3 |
| `ms-rdpeudp`（UDP Transport） | UDP Shortpath | P3 |
| `ms-rdperp`（RAIL） | RemoteApp | P2（已在 `docs/compat/remoteapp.md` 覆盖配置侧） |
| `ms-tsgu`（RD Gateway） | 网关 | P2 |
| `ms-rdpevor` / `ms-rdpefs` / `ms-rdpea` / `ms-rdpepc` / `ms-rdpemt` / `ms-rdpepnp` | 视频捕获 / 文件系统 / 音频 / 播放 / 多传输 / PnP | P3 |

## 建议实现顺序

```
MS-RDPBCGR.md §1 §2        ->  rusttsc-pdu::{x224, mcs, gcc} + rusttsc-core::handshake
security.md §1             ->  rusttsc-crypto::{rc4, keymat, mac, header}
security.md §2 §3          ->  NLA / CredSSP 路径
MS-RDPBCGR.md §3 §4 §5     ->  rusttsc-graphics + rusttsc-core::input
MS-RDPBCGR.md §6           ->  rusttsc-pdu::channel + 通道调度
ms-rdpele 摘要（待补）      ->  Licensing
ms-rdpegfx + ms-rdpedyc（待补） -> EGFX 通道（阶段 2）
```

## 实现状态对照

| 规格 | 实现位置 | 状态 |
| --- | --- | --- |
| 连接序列与 GCC | `crates/rusttsc-pdu`、`crates/rusttsc-core` | 已有实现 |
| 能力集 | `crates/rusttsc-core/src/caps.rs` | 已有实现 |
| Standard RDP Security | `crates/rusttsc-crypto` | 已有实现（RC4/3DES/MAC/密钥派生） |
| 安全策略与凭据保护 | `crates/rusttsc-security` | 已有实现（策略/保险箱/脱敏/锁页） |
| `.rdp` 与策略兼容层 | `crates/rusttsc-cfg` | 已有实现（含签名生成与校验） |
| DisplayControl（动态分辨率） | `crates/rusttsc-pdu/src/disp.rs`、`crates/rusttsc-net/src/chan.rs`、`crates/rusttsc-gui/src/resize.rs` | 已有实现（客户端发 MonitorLayout；服务端 `request_layout` 见 `crates/rusttsc-server/src/session.rs`） |

## 未证实项

见 [../KNOWN-ISSUES.md](../KNOWN-ISSUES.md)。协议侧的已知不确定点：
`connect_initial_len` 长度公式与实写一致性问题、FIPS 密钥扩展与规范示例不自洽。
