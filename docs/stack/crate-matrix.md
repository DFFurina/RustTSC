# 栈选型与实测版本矩阵

作者：DFFurina

本文是 `rusttsc-net` 的依赖台账：每个 crate 的**实测版本**、用途、平台与许可证。
版本号全部来自本机 `Cargo.lock`（即真正参与编译的那一份），不是照抄文档。

## 1 结论先说

- RDP 协议栈用 **IronRDP**，但只能用 **0.10/0.11 那一代**（connector 0.10 / session 0.11）。
- 用不了 0.12/0.13 那一代，原因是 `picky` 被 `=` 钉死，见 §3。
- TLS 用 `rustls` + **ring**（不用 aws-lc-rs，Windows 上不必装 cmake/nasm）。
- NLA/CredSSP 的 NTLM 原语用 `sspi`；TSRequest 的 DER 与 pubKeyAuth 绑定是本仓库自己实现的。

## 2 crate 矩阵

| crate | 实测版本 | 用途 | 平台 | license |
| --- | --- | --- | --- | --- |
| ironrdp-pdu | 0.9.0 | RDP PDU 编解码（X.224 / MCS / GCC / 能力集 / FastPath 输入） | 全平台 | MIT OR Apache-2.0 |
| ironrdp-core | 0.2.1 | `WriteBuf` / `Encode` / `Decode` / `MonotonicInstant` | 全平台 | MIT OR Apache-2.0 |
| ironrdp-connector | 0.10.0 | 连接序列状态机、`ClientConnector`、CredSSP 客户端 | 全平台 | MIT OR Apache-2.0 |
| ironrdp-session | 0.11.0 | `ActiveStage`：FastPath/SlowPath 分发、桌面图像、指针 | 全平台 | MIT OR Apache-2.0 |
| ironrdp-async | 0.10.0 | `Framed` / `FramedRead` / `FramedWrite`、连接序列的 async 驱动 | 全平台 | MIT OR Apache-2.0 |
| ironrdp-tokio | 0.10.0 | tokio 上的 `TokioFramed`、读写半句切分 | 全平台 | MIT OR Apache-2.0 |
| ironrdp-svc | 0.8.0 | 静态虚拟通道：`SvcProcessor` / `SvcMessage` / 分片编码 | 全平台 | MIT OR Apache-2.0 |
| ironrdp-dvc | 0.8.0 | DRDYNVC：动态通道客户端、通道创建与重组 | 全平台 | MIT OR Apache-2.0 |
| ironrdp-input | 0.7.0 | 输入状态库（键盘/鼠标状态、`release_all`） | 全平台 | MIT OR Apache-2.0 |
| ironrdp-graphics | 0.9.0 | 指针解码结果、`PixelFormat`、图像区域 | 全平台 | MIT OR Apache-2.0 |
| ironrdp-tls | 0.2.2 | `negotiated()` 读协商版本与套件（0.2.2 没有证书策略钩子） | 全平台 | MIT OR Apache-2.0 |
| rustls | 0.23.48 | TLS 1.2/1.3、自定义证书校验器 | 全平台 | Apache-2.0 OR ISC OR MIT |
| tokio-rustls | 0.26.6 | tokio 上的 rustls 客户端流 | 全平台 | MIT OR Apache-2.0 |
| rustls-native-certs | 0.8.5 | 读平台根证书库（Strict 策略的信任锚） | 全平台 | MIT OR Apache-2.0 |
| sspi | 0.21.3 | NTLM 的 SSP 原语（消息生成、封包/解包），可选 feature `nla` | 全平台（Windows 上走系统根证书） | MIT |
| sha2 | 0.10.9 | SHA-256：Tofu 指纹、CredSSP binding hash | 全平台 | MIT OR Apache-2.0 |
| getrandom | 0.3.4 | clientNonce / WebSocket mask / 退避抖动的系统熵 | 全平台 | MIT OR Apache-2.0 |
| hex | 0.4.3 | 指纹与 GUID 的十六进制输出 | 全平台 | MIT OR Apache-2.0 |
| tokio | 1.54.1 | 运行时、TCP、定时器、有界通道、取消 | 全平台 | MIT |
| tokio-util | 0.7.x | `CancellationToken`（feature `rt`） | 全平台 | MIT |
| bytes | 1.12.2 | `Framed` 内部缓冲类型 | 全平台 | MIT |
| tracing | 0.1.44 | 结构化日志 | 全平台 | MIT |
| thiserror | 2.0.21 | `NetError` 的 `Display`/`Error` 派生 | 全平台 | MIT OR Apache-2.0 |
| tokio-native-tls | 0.3.1 | 可选 TLS 后端（feature `native-tls`，默认关） | 全平台 | MIT OR Apache-2.0 |

只作为**传递依赖**出现、本 crate 不直接调用的：`ironrdp-error` 0.2.1、`ironrdp-displaycontrol` 0.8.0、
`ironrdp-bulk` 0.1、`picky` 7.0.0-rc.25、`pick-asn1-*`、`url` 2.5.9。

## 3 为什么不能用 ironrdp-connector 0.12 / session 0.13

`rusttsc-server` 依赖 `ironrdp-server 0.13`，它链到 `ironrdp-acceptor 0.10 → ironrdp-connector 0.10`，
而 `ironrdp-connector 0.10` 把 `picky` 钉成 `=7.0.0-rc.25`；
`ironrdp-connector 0.12` 把 `picky` 钉成 `=7.0.0-rc.26`。
两个 `=` 版本在**同一份 Cargo.lock** 里互斥，cargo 解析直接失败：

```
error: failed to select a version for `picky`.
    ... required by package `ironrdp-connector v0.10.0`
    ... which satisfies dependency `ironrdp-connector = "^0.10"` of package `ironrdp-acceptor v0.10.0`
    ... `picky v7.0.0-rc.26` previously selected
```

要换到 0.12/0.13 那一代，必须先让 `rusttsc-server` 换掉 `ironrdp-server 0.13`
（或等上游把 `picky` 的等号钉去掉）。这超出 `rusttsc-net` 的写范围，已上报。

`ironrdp 0.17` 这把伞 crate 本身也还钉在 `connector ^0.10 / session ^0.11`，所以本 crate 的版本
与伞 crate 一致，不是「过时」而是「与工作区一致」。

## 4 TLS 后端选择

| 项 | 选择 | 理由 |
| --- | --- | --- |
| 库 | rustls 0.23 | 跨平台一致，能挂自定义证书校验器（Tofu 必需） |
| 密码学提供者 | `ring` | aws-lc-rs 在 Windows 上要 cmake + nasm，本机都没有 |
| 根证书 | `rustls-native-certs` | 跟随系统信任库，Windows 上是 Root 存储 |
| 协议版本 | TLS 1.2 + 1.3（可要求只 1.3） | 实测 Windows RDP 服务端协商到 TLSv1_2 |
| native-tls | feature，默认关 | macOS/Linux 上跟随系统栈；Tofu 策略在该后端不可用 |

## 5 与仓库其它 crate 的关系

`rusttsc-net` 依赖 `rusttsc-common`（分配计数与错误工具）。
按 `docs/ARCHITECTURE.md` 的分层，网络层在 `pdu`/`crypto` 之上、`client`/`gui` 之下；
本 crate 不依赖 `rusttsc-core`/`rusttsc-pdu` 的会话状态机，连接序列由 IronRDP 承担，
两者通过 `Connected`（连接结果 + 事实）交接。

## 6 许可证汇总

IronRDP 全家（pdu/core/connector/session/async/tokio/svc/dvc/input/graphics/tls）：MIT OR Apache-2.0。
rustls 生态：Apache-2.0 OR ISC OR MIT。tokio/tokio-util/tokio-native-tls/bytes/tracing：MIT。
sspi：MIT。sha2/hex/getrandom/thiserror：MIT OR Apache-2.0。
全部与仓库根 `license = "MIT"` 兼容（可再分发）。
