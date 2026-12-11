# RustTSC 架构蓝图

作者：DFFurina

本文是全仓库的实现契约。所有 crate 的边界、数据结构与性能预算以此为准。

## 1. 目标与验收

| 维度 | 目标 | 验收方式 |
| --- | --- | --- |
| 功能 | 覆盖 mstsc 的 P0 功能集（连接、显示、输入、剪贴板、音频、重定向、RemoteApp、多显示器、动态分辨率、自动重连、网关、服务器重定向） | `docs/re/feature-matrix.md` 逐条打勾 |
| 协议 | RDP 10.x（MS-RDPBCGR），支持 EGFX / RemoteFX / NSCodec / Bitmap / GDI+ orders | 与 Windows Server 2019/2022 实连成功 |
| 启动 | 冷启动到窗口可见 < 150 ms（release）；进程常驻内存 < 30 MB | `rusttsc-bench` 计时 |
| 流畅 | 1080p 桌面滚动 ≥ 30 FPS，端到端延迟 < 60 ms（同城 LAN） | 内置性能计数器 |
| 省流 | 交互式场景带宽比 mstsc 低 ≥ 20%（同分辨率同内容） | 流量计数对照 |
| 省占用 | 解码路径零额外分配；空闲 CPU < 1% | `allocation_counter` + 采样 |
| 安全 | 证书 `strict` 校验默认开；NLA 默认开；凭据零化；无 `unsafe` 逃逸 | `cargo clippy -D warnings` + 审计清单 |
| 兼容 | 客户端：Windows x86/x64、macOS arm64/x64、Linux x86/x64、Android arm64/armv7/x86/x64 | CI 交叉编译矩阵 |

## 2. 分层

```
rusttsc-common      公共类型：错误、几何、时间、字节缓冲、分配计数
   │
rusttsc-pdu         协议编解码，无 IO，可 fuzz
   │
rusttsc-crypto      密码学原语 + 密钥派生 + 证书校验
   │
rusttsc-graphics    位图/编码器解码、色彩转换、缩放、脏区合成
   │
rusttsc-core        会话状态机：连接序列、能力协商、PDU 分发、通道调度
   │
   ├── rusttsc-client   客户端驱动（net/tokio）
   ├── rusttsc-server   Windows 服务端
   │
rusttsc-platform    平台能力：剪贴板、音频、显示枚举（不在此仓库阶段 1）
rusttsc-security    加固：凭据保险箱、零化、策略
rusttsc-cli         rusttsc 命令行
rusttsc-gui         跨平台图形客户端
```

依赖方向单向向下，任何反向依赖都是 bug。

## 3. 关键数据结构

### 3.1 像素缓冲

```rust
/// 一张桌面帧。stride 可能大于 width*4（对齐或裁剪）。
pub struct Frame {
    pub w: u16,
    pub h: u16,
    pub stride: usize,
    pub fmt: PixelFmt,
    pub data: Box<[u8]>,
}
```

约定：
- 只允许 BGRA8888 与 RGB565 两种格式进入渲染层，其余在解码出口转好。
- `Frame` 复用池 `FramePool`，按尺寸复用，避免每帧分配。
- 脏区 `Rect { x, y, w, h }` 列表随帧一起返回，渲染层只上传脏区。

### 3.2 PDU 编解码

- 手写 `Decode`/`Encode` trait，输入输出都是 `&mut impl ReadCursor`，不分配。
- 每个 PDU 类型有 `parse` 与 `write` 对，单测做 round-trip。
- 长度前置与边界检查必须在解析入口完成，禁止解析中途越界。

### 3.3 会话状态机

```
Connected → X224 → MCS(c,g) → SecurityExchange → ClientInfo
   → Licensing → DemandActive → ConfirmActive → DeactivateAll
   → Synchronize → ControlCooperate → ControlRequestControl
   → Ready(FastPath 数据流)
```

状态机是纯函数：`step(state, input) -> (state', Vec<Action>)`，IO 在 `rusttsc-client` 里做。

## 4. 性能预算

| 路径 | 预算 | 手段 |
| --- | --- | --- |
| 启动 | < 150 ms | 静态注册表、懒加载编解码器、不预建 tokio 多线程运行时（按需 `current_thread` + 专用解码线程） |
| 位图解码 | < 1.2 ms / 1080p 帧 | 手写 interleaved RLE（SIMD 友好循环）、无分支拷贝 |
| RFX 解码 | < 3 ms / tile 集 | SRL/RLGR 查表解码，tile 缓冲池复用 |
| H.264 | 硬解优先 | Windows MediaFoundation、macOS VideoToolbox、Linux VAAPI/openh264 软解兜底 |
| 像素上传 | 零拷贝 | 直接写映射纹理；不可映射时用 persistent staging buffer |
| 网络 | 单次 syscall 尽量多帧 | FastPath 批量读 + `MSG_WAITALL` 语义的 `read_exact` 复用缓冲 |
| 内存 | 常驻 < 30 MB | `mimalloc`/`jemalloc` 按平台选，帧池上限 = 2 × 屏幕尺寸 × 1.5 |

## 5. 省流策略

1. 能力协商时优先 EGFX + H.264/AVC444（服务端支持时），次选 RemoteFX，再次 NSCodec，最后 Bitmap。
2. 客户端主动上报 `RDPGFX_CAPS_FLAG_AVC_THINCLIENT`、`SMALL_CACHE` 与 `H264ENABLED`，让服务端按最小缓存发送。
3. 请求 `TS_UD_CS_CORE.supportedColorDepths` 只报确需深度：默认 32bpp，低带宽档 16bpp。
4. 桌面体验开关遵循 `connection type` 自动档（见 `docs/compat/experience-autodetect.md`），默认按探测带宽下调动画/壁纸/字体平滑。
5. 启用 Bitmap Cache + Persistent Bitmap Cache 复用重复区域。
6. 帧率自适应：渲染层回报实际消费帧率，网络层据此请求降低更新频率（DISP 动态分辨率 + 脏区合并）。
7. 合并微小脏区，避免大量小 PDU 造成的头开销。

## 6. 安全设计

| 项 | 设计 |
| --- | --- |
| 传输 | 默认协商 Enhanced Security（TLS 1.2/1.3）；仅当服务端强制时降级 Standard RDP Security，且记录告警 |
| 凭据 | 默认不落盘；NLA 走 CredSSP，密码只在内存中驻留到认证完成并立即 `zeroize` |
| 证书 | 默认 `strict`：校验链、EKU `1.3.6.1.5.5.7.3.1`、主机名匹配、有效期；`tofu` 模式需显式开启并存指纹 |
| 内存 | 所有含密钥/口令结构体 `#[derive(Zeroize)]`；禁止 `Debug` 打印 |
| 协议解析 | 所有解析入口做长度校验；`cargo fuzz` 目标覆盖 PDU 解析；`unsafe_code = "deny"` |
| 网络 | 支持 SOCKS5/HTTP 代理与 RD Gateway；TLS 下禁止明文降级；UA 与指纹最小化 |
| 审计 | 结构化日志（`tracing`），默认不记录凭据与屏幕内容；诊断包可导出但脱敏 |
| 进程 | Windows 上启用 ASLR/CFG/DEP 兼容；Linux 上 `RELRO` + `BIND_NOW`；macOS 上 hardened runtime 兼容签名 |

## 7. 跨平台矩阵

| 目标 | triple | 角色 | 状态 |
| --- | --- | --- | --- |
| Windows x64 | `x86_64-pc-windows-msvc` | 客户端 + 服务端 | 本机可编 |
| Windows x86 | `i686-pc-windows-msvc` | 客户端 + 服务端 | 需 32 位链接支持 |
| macOS arm64 | `aarch64-apple-darwin` | 客户端 | 交叉（本机已装该 target） |
| macOS x64 | `x86_64-apple-darwin` | 客户端 | 交叉 |
| Linux x64 | `x86_64-unknown-linux-gnu` | 客户端 | 本机已装该 target |
| Linux x86 | `i686-unknown-linux-gnu` | 客户端 | 交叉 |
| Android arm64 | `aarch64-linux-android` | 客户端 | NDK |
| Android armv7 | `armv7-linux-androideabi` | 客户端 | NDK |
| Android x86/x64 | `i686-linux-android` / `x86_64-linux-android` | 客户端 | NDK |

## 8. 模块所有权（并行开发约定）

| 范围 | 所有者 | 写范围 |
| --- | --- | --- |
| 协议规格文档 | proto-spec | `docs/proto/**` |
| 本地样本逆向 | mstsc-re | `docs/re/**` |
| 技术栈选型 | rust-stack | `docs/stack/**` |
| 配置与兼容层 | rdp-cfg-spec | `docs/compat/**` |
| PDU 编解码实现 | pdu-codec | `crates/rusttsc-pdu/**` |
| 连接握手与会话核心 | rdp-handshake | `crates/rusttsc-core/**` |
| 密码学与 TLS | cryptosec | `crates/rusttsc-crypto/**`、`crates/rusttsc-security/**` |
| GUI 与渲染管线 | gui-render | `crates/rusttsc-gui/**`、`crates/rusttsc-platform/**` |
| 图形编解码 | gfx-codec | `crates/rusttsc-graphics/**` |
| 客户端驱动 / 服务端 / CLI | lead（本 agent） | `crates/rusttsc-client/**`、`crates/rusttsc-server/**`、`crates/rusttsc-cli/**`、`crates/rusttsc-common/**`、根文件 |

跨范围改动必须先在本表登记。

## 9. 分期

- **阶段 1（最小可用）**：x64 Windows 客户端 + CLI，能连上 Windows Server 2019/2022 并显示桌面、发键鼠、走 TLS+NLA，Bitmap/GDI+ 解码。
- **阶段 2（流畅省流）**：EGFX + RemoteFX + H.264 硬解、脏区合并、帧池、带宽自适应。
- **阶段 3（功能齐）**：剪贴板/音频/驱动器/打印机/智能卡重定向、RemoteApp、多显示器、动态分辨率、UDP Shortpath、网关、自动重连。
- **阶段 4（全平台）**：GUI 客户端、Android、macOS/Linux 打包。
- **阶段 5（服务端）**：Windows 端 RDP 服务端。
- **阶段 6（打磨）**：性能计数、诊断、测试、CI 矩阵、发布。
