# RustTSC

用 Rust 重写的远程桌面协议（RDP）实现。客户端跨平台，服务端 Windows，无显卡也能跑。

作者：**DFFurina**

## 定位

替代并超越系统自带的 `mstsc`。三件事必须比它好：

| 维度 | 做法 |
| --- | --- |
| **安全** | TLS 默认开、证书校验默认 strict、NLA 默认开、凭据零化不落盘、协议解析全程边界检查、`unsafe_code = deny` |
| **流畅 + 省占用** | 帧缓冲池化复用、脏区上传、热路径零分配、固定线程数、空闲 CPU < 1%、常驻内存 < 30 MB |
| **省流 + 兼容** | 能力协商优先 EGFX/H.264 → RemoteFX → NSCodec → Bitmap；体验档位自动降级；`.rdp` 文件、命令行、注册表策略与 mstsc 对齐 |

服务端（Windows）：**纯 CPU 采集与编码**，不依赖 GPU，无显卡 / 虚拟机 / 无头环境可用。

## 状态

设计与目标在上面的表里，**实测结果在 [docs/VERIFICATION.md](docs/VERIFICATION.md)**——那份文档把
「有命令有输出的证据」和「没有证据的部分」分开列。这里只放最容易被误读的几条：

| 项 | 实测 | 证据 |
| --- | --- | --- |
| 空闲 CPU | 0.31% 单核 | 94 ms / 30 s |
| 空闲工作集 | 35.5 MB | 超过上面写的 30 MB 目标，未优化 |
| 启动 | 窗口 44.9 ms，首帧 74.9 ms | GUI，连自研服务端 |
| 连接建立 | 12.7 ms | 本机到自研服务端 |
| 每帧编码 | 12~78 ms | 1280x800 桌面，**超出 30 fps 的 33 ms 预算** |
| 整链每帧 CPU | 33.6 ms | `selftest all` |

**帧率受编码限制**，这是目前离「流畅」目标最远的一项，已知原因和方向记在
`crates/rusttsc-server/GAPS.md`。静止桌面不发帧（省流，正确行为），所以「帧率低」
在桌面不动时是预期结果，不要当成故障。

还没有证据的部分：真实 Windows 桌面会话（缺口令）、macOS/Linux/Android 真机运行、
会话 0 服务态采屏、Android 装机、第三方客户端连我们的服务端。

## 平台

| 目标 | 客户端 | 服务端 |
| --- | :---: | :---: |
| Windows x64 / x86 | 是 | 是 |
| macOS arm64 / x64 | 是 | — |
| Linux x64 / x86 | 是 | — |
| Android arm64 / armv7 / x86 / x64 | 是 | — |

## 仓库结构

```
crates/
  rusttsc-common/    公共类型：错误、几何、像素、帧池、字节游标
  rusttsc-pdu/       RDP 协议数据单元编解码（无 IO，可 fuzz）
  rusttsc-crypto/    密码学：RC4/3DES、密钥派生、CredSSP、证书策略
  rusttsc-security/  加固：凭据保险箱、零化、安全策略、审计
  rusttsc-graphics/  图形编解码：RLE、RFX、NSCodec、progressive、缩放
  rusttsc-core/      会话状态机：连接序列、能力协商、PDU 分发
  rusttsc-net/       网络驱动：TCP/TLS/UDP、通道 IO、重连、网关
  rusttsc-client/    客户端会话驱动
  rusttsc-cfg/       .rdp / 命令行 / 注册表策略 / 体验档位
  rusttsc-cli/       命令行客户端
  rusttsc-gui/       跨平台图形客户端
  rusttsc-server/    Windows 服务端
docs/
  ARCHITECTURE.md    架构契约与性能预算
  proto/             协议规格（来自 Microsoft Learn 官方文档）
  re/                官方样本逆向结论
  stack/             技术栈选型与交叉编译实测
  compat/            .rdp / 注册表 / 体验档位兼容层规格
samples/             官方样本（二进制不入库，见 samples/README.md）
```

## 构建

```bash
cargo build --release -p rusttsc-cli
cargo build --release -p rusttsc-gui
cargo test --workspace
```

交叉编译矩阵见 `docs/stack/cross-compile.md`。

## 文档

- 架构与性能预算：[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- 开发约定：[AGENTS.md](AGENTS.md)
- 协议规格索引：[docs/proto/INDEX.md](docs/proto/INDEX.md)
- 逆向结论索引：[docs/re/INDEX.md](docs/re/INDEX.md)
- 兼容层规格：[docs/compat/INDEX.md](docs/compat/INDEX.md)

## 许可证

MIT，见 [LICENSE](LICENSE)。
