# rusttsc-server 设计说明

作者：DFFurina　｜　写范围：`crates/rusttsc-server/**`

## 1. 路线与实测依据

### 1.1 依赖核实（crates.io API 实测，2026-12-11）

| crate | crates.io 最新 | 本 crate 采用 | 说明 |
| --- | --- | --- | --- |
| ironrdp-server | **0.13.0** | 0.13，`default-features=false` + `helper`、`nscodec` | 服务端骨架。注意：`ironrdp-server` 并没有 0.17，最新就是 0.13.0 |
| ironrdp | **0.17.0** | 0.17，`default-features=false` + `core`、`pdu`、`cliprdr`、`rdpsnd` | 元 crate，用来拿 pdu 的能力集类型、cliprdr 后端类型、rdpsnd 音频格式、AsAny |
| windows | **0.101.0** | 0.101 | Win32 API |
| rcgen | **0.14.12** | 0.14（`crypto`/`pem`/`ring`） | 自签证书 |
| windows-service | **0.8.1** | 0.8 | 服务控制 |
| rustls | **0.23.48** | 0.23（`ring`） | TLS |
| tokio-rustls | **0.26.6** | 0.26 | TLS over tokio |
| tokio / clap / bytes / serde / serde_json / thiserror | 1.54.1 / 4.6.10 / 1.12.2 / 1.0.230 / 1.x / 2.0.21 | 同 | 运行时、CLI、缓冲、配置 |

额外引入 `anyhow` 与 `async-trait`：ironrdp-server 的显示/剪贴板/音频处理器 trait **就是以 `anyhow::Result` 与 `#[async_trait]` 声明的**，实现它们必须用同一组类型；两者本来就在 ironrdp-server 的依赖树里，没有新增第三方代码。

关掉 ironrdp-server 的默认特性（`rayon`、`qoi`、`qoiz`）后，依赖树里少了 zstd、qoi 编解码与 rayon 线程池；RemoteFX 编码改为单线程（多会话下更省 CPU，也不会有后台常驻池）。`nscodec` 特性能让 macOS / Windows App 这类只广告 NSCodec 的客户端也走压缩路径。

### 1.2 Windows API 可行性实测（本机 Windows Server 2019 x64 虚拟机，仅 Microsoft 基本显示适配器）

| 能力 | 入口 | 实测结论 |
| --- | --- | --- |
| 采屏 | `GetDC`/`CreateCompatibleDC`/`CreateCompatibleBitmap`/`BitBlt`/`GetDIBits` | 可用。实测抓 540×1170 与 1080×2340 整帧，BGRA 直接落 `Frame` |
| 窗口渲染 | `PrintWindow` | windows 0.101 把它放在 `Win32::Storage::Xps`；本 crate 用 `link!("user32.dll")` 直接声明，编译通过。窗口模式默认关闭 |
| 输入注入 | `SendInput`（键鼠/滚轮/扩展键/Unicode） | 可用。自检把光标从 (540,1170) 移到 (120,120) 并读回成功 |
| 会话枚举 | `WTSEnumerateSessionsW` / `WTSGetActiveConsoleSessionId` | 可用（本机 4 个会话；活动控制台会话 = 1） |
| 会话内拉起进程 | `WTSQueryUserToken` + `CreateProcessAsUserW` | `CreateProcessAsUserW` 可调用；`WTSQueryUserToken(0)` 在无用户的会话 0 上按预期失败 |
| 账号校验 | `LogonUserW` | 可用（`Win32::Security`），配置项 `auth.verify_local_account` 触发 |
| 音频 | `waveOutOpen`/`waveOutWrite`/`waveOutClose` | 可用（本机有音频设备） |
| 剪贴板 | `OpenClipboard`/`GetClipboardData`/`SetClipboardData` | 可用（文本读写往返自检） |
| Desktop Duplication | `CreateDXGIFactory1` + `D3D11CreateDevice` + `IDXGIOutput1::DuplicateOutput` | **不稳定**：同一台机器上时而成功、时而 `E_INVALIDARG(0x80070057)`。因此必须探测 + 回退，且不能作为主路径 |

### 1.3 选定路线

- **协议与连接序列**交给 `ironrdp-server` 0.13：X.224 协商、MCS、能力协商、编码器选择与分片、FastPath、指针、CLIPRDR、RDPSND、TLS/Hybrid(CredSSP) 都已实现且有测试。
- **本 crate 负责**：GDI/DXGI 采集与回退、脏区与缩放、CPU 编码策略与缓冲池、SendInput 注入、会话管理（并发上限、单 IP 上限、空闲超时、失败登录限速）、TLS 身份与指纹、NLA 配置与账号校验、剪贴板文本、音频协商、Windows 服务模式、自检与实测命令。
- **不依赖 GPU**：默认 `capture.backend = gdi`；`auto` 才会去探测 Desktop Duplication，失败时打 `INFO gpu path unavailable, falling back to gdi software path` 并继续走 GDI。编码侧完全没有 GPU 代码路径。
- **纯净**：不写注册表、不建自启动项、无遥测、无外连；只有 `--init-config`、生成证书、`--log-file` 三种情况会写盘。

## 2. 服务端连接序列实现清单

`handshake::Tap` 在出站字节流上核对服务端确实按序应答，阶段与发出者如下（PDU 由 ironrdp-server 的 acceptor 生成）：

| 阶段 | 方向/PDU | 发出者 | 本 crate 的可见证据 |
| --- | --- | --- | --- |
| 1 | X.224 Connection Confirm（含 RDP_NEG_RSP） | acceptor | `Stage::X224Cc`；实测回包 `03 00 00 13 0e d0 … 02 01 08 00 01 00 00 00`（选中 SSL） |
| 2 | MCS Connect Response（GCC 服务端数据块） | acceptor | `Stage::ServerMcs` |
| 3 | MCS Attach User Confirm / Channel Join Confirm | acceptor | 同上 |
| 4 | Security Exchange / TLS 升级（HYBRID 时再叠 CredSSP） | acceptor + rustls | 集成测试 `tests/handshake_tls.rs` 用 rustls 客户端完成握手 |
| 5 | Licensing | acceptor | 服务端直接放行并进入 Demand Active |
| 6 | Demand Active（能力集按客户端请求裁剪） | acceptor + `caps::plan` | `Stage::DemandActive` |
| 7 | Confirm Active（客户端回） | 客户端 | — |
| 8 | Synchronize / Control Cooperate / Request Control | acceptor | `Stage::Synchronize` |
| 9 | Ready：FastPath 更新、输入、指针 | 采集 → `DisplayUpdate::Bitmap` | `Stage::Ready`（要求前两步都出现过，避免把失败告警误判成 Ready） |

`SeqTrace` 记录每段耗时，会话结束时打 `INFO connection sequence ready stages=[…] setup_ms=…`。

## 3. 无 GPU 采集与 CPU 编码方案

### 3.1 采集

- **一条采集线程**（`std::thread`，只在有会话时存在）：三缓冲轮询，取块时检查 `Arc::strong_count == 1`，复用不分配。
- **三档轮询**：活动 `16 ms` → 空闲 `200 ms` → 深空闲 `1000 ms`；任何输入事件都 `Condvar::notify_all` 立刻唤醒，交互延迟不受空闲档影响。
- **变化判定**：GDI 路径整帧比较（`memcmp`，1080p 约 1.5 ms）；DXGI 路径直接拿 `AcquireNextFrame` 的超时/脏信息，未变化时 `Captured::Unchanged`，整条链路零拷贝零编码。
- **会话侧**：按协商出的桌面尺寸缩放（默认最近邻；`capture.scale=bilinear` 可切），再按 16 px 块比较得到脏区、合并成行带矩形，只把脏区切出来发给编码器。
- **客户端最小化**（`SuppressOutput`）时不采帧：`display_suppressed` 标志由 ironrdp-server 维护，采集线程读到就跳过该轮。
- **分辨率自愈**：桌面尺寸中途变化时（虚拟显示器会来回跳）采集端重建内存位图并把重叠区域裁进目标帧，打一条 `WARN display size changed, retargeting capture buffer`；客户端继续看到原尺寸桌面。
- **前提**：采屏要求当前会话是**已连接的活动会话**。会话断开（RDP `Disc`）时 `BitBlt` 会失败，服务端只打 `WARN capture failed …` 并继续服务，不会崩；这是会话 0 服务必须配会话内采集代理的原因（见 GAPS.md 第 9 条）。
- **缓冲**：采集帧、缩放目标帧走 `rusttsc-common::FramePool`，稳态复用（自检 `pipe_pool` 显示 39 复用 / 1 次分配）。

### 3.2 编码（全 CPU）

| 编码器 | 谁实现 | 选择方式 |
| --- | --- | --- |
| RemoteFX（图像/视频容器） | ironrdp-server（单线程，无 rayon） | 客户端在 Bitmap Codecs 里回 RemoteFx/ImageRemoteFx 时选中 |
| NSCodec | ironrdp-server（`nscodec` 特性） | 只广告 NSCodec 的老客户端 |
| Interleaved RLE / 原始 Bitmap | ironrdp-server 的 `BitmapEncoder`（RDP 6.0 RLE）与 `NoneHandler` | 客户端不支持位图编码器或未协商 Surface Commands 时 |
| Progressive / EGFX / H.264 | 未实现 | 见 GAPS.md |

本 crate 的 `codec.rs` 负责：档位换算（`rusttsc-core` 的 `ExperienceTier`/`TierPolicy` → 帧率上限、脏区合并窗口、单次更新上限）、缓冲池、统计（帧/字节/块/脏区/耗时）与合并计数。`caps.rs` 按配置广告编码器，`max_request_size` 固定 8 MB（过大 mstsc 会拒绝连接）。

### 3.3 实测数据（release，2026-12-11，本机虚拟显示器）

> 本机是虚拟机 + 基本显示适配器，虚拟显示器尺寸在 **540×1170 与 1080×2340 之间跳变**（下表标注了当时的尺寸）。数值取自 `rusttsc-server selftest …`，原始输出见 `DESIGN.md` 引用的命令。

| 项目 | 命令 | 结果 |
| --- | --- | --- |
| 空闲 CPU（无会话，30 s） | `selftest idle --secs 30` | **CPU 94 ms / 30 s = 0.31% 单核**；抓屏 3 次（画面确实变了）；单次抓屏 69 ms wall |
| 空闲内存 | 同上 | **工作集 35.5 MB** |
| 启动（进程内 `main()` → listening） | `--log-level info` | **startup_ms = 14** |
| 启动（进程创建 → TCP 可连，含系统开销） | 外部脚本 | 673–875 ms（进程创建/DLL 装载/杀软扫描为主） |
| X.224 协商往返 | 原始 socket | 19 字节 CC，选中 SSL，29.2 ms（含脚本开销） |
| GDI 抓屏 1080×2340（2.53 Mpx） | `selftest capture --frames 40` | 平均 57.2 ms wall（min 39.9 / max 92.5），抓屏本身多为等待而非 CPU |
| GDI 抓屏 540×1170（0.63 Mpx） | 同上 | 平均 31.5 ms wall（min 21.9 / max 50.9） |
| 整帧比较 1080p | `selftest pipeline` | 1.5 ms |
| 脏区提取（16 px 块 + 合并） | 同上 | 8.2 ms（整帧扫描，与改动大小无关） |
| 脏区拷贝（400×300 区域） | 同上 | ≈1.4 ms（含 6.8 ms 的脏区扫描则 8.2 ms） |
| 缩放（最近邻，同尺寸） | 同上 | ≈1 ms |
| 缩放（双线性，同尺寸 1080p） | 同上 | 2.2 ms |
| 缩放（双线性放大 540×1170 → 1920×1080） | 同上 | **37.5 ms**（这也是默认用最近邻的原因） |
| 整链 CPU 折算（抓屏+缩放+脏区+拷贝，1080×2340） | 同上 | **35.9 ms CPU/帧**；按像素折算 1080p（2.07 Mpx）≈ **29 ms CPU/帧** |

结论（必须说清）：

- **满足**：无 GPU 依赖；空闲 CPU 0.31% 单核、内存 35.5 MB；启动 14 ms；探测失败自动回退并打出规定日志。
- **不满足**：单路 1080p **持续 30 fps 全屏变化**要在 15% 单核内完成，在本机做不到——按 29 ms CPU/帧折算，30 fps 约合 87% 单核、15 fps 约 43%、8 fps 约 23%。瓶颈是 GDI 路径的整帧回读（1080p 约 21 ms CPU）与整帧脏区扫描（约 6.7 ms），不是编码器本身；编码器只在真有变化时才被触发。
- 交互式场景（改动只占屏幕一小块、帧率由档位限制在 8–15 fps）落在 20%–40% 单核区间，仍高于 15% 目标，优化清单见 GAPS.md 第 1 条。

## 4. 资源占用预算表

| 资源 | 预算 | 实测 | 备注 |
| --- | --- | --- | --- |
| 空闲 CPU（1 路连接、画面静止） | < 1% 单核 | 0.31% | 无会话时只有监听套接字，无轮询 |
| 空闲内存 | < 60 MB | 35.5 MB | 含 tokio 运行时、rustls、证书 |
| 采集线程 | 1 条（有会话时） | 1 | 无会话即退出 |
| 会话线程 | 每连接 1 条 + current_thread 运行时 | ≤ `max_sessions`（默认 2） | ironrdp-server 的连接 future 不是 `Send`，无法放进共享多线程运行时 |
| 帧缓冲 | 采集 3 块 + 每会话 2 块（按桌面尺寸） | 三缓冲实测复用 39 / 分配 1 | 1080p BGRA ≈ 8.3 MB/块 |
| 编码缓冲 | 由 ironrdp-server 按需增长 | — | 分片上限 8 MB |
| 启动 | < 200 ms（进程内） | 14 ms | 外部测量另计系统开销 |

## 5. 启动与配置

```
rusttsc-server [--config PATH] [--bind IP] [--port N] [--no-tls] [--foreground]
               [--log-level info|debug|…] [--log-file PATH]
               [--init-config] [--gen-cert]
               {install|uninstall|start|stop|status|selftest <what>}
```

- 配置文件默认 `%ProgramData%\RustTSC\server.json`；**不存在时不创建、不写盘**，全部用内置缺省值。
- `--init-config` 显式写默认配置；`--gen-cert` 生成/复用自签证书并打印 SHA-256 指纹（证书落在 `%ProgramData%\RustTSC\server.crt|.key`）。
- 服务：`install`（默认手动启动，`service.auto_start=true` 才自动）、`uninstall`、`start`、`stop`、`status`；前台模式 `--foreground` 或直接运行。
- 自检：`selftest gpu|capture|pipeline|input|idle|all [--frames N] [--secs N]`。

安全默认值：TLS 默认开，证书首次生成并记录指纹；NLA 需要显式配置账号（`nla.enabled=true` + `auth.user/password`）；来源白名单默认不限制（`allow` 为空），可用 `deny` 精确拒绝；失败登录默认 5 次/5 分钟即锁定 5 分钟。

## 6. 文件与职责

| 文件 | 职责 |
| --- | --- |
| `lib.rs` | 模块声明与对外导出 |
| `error.rs` | `ServerError` 与 `Result` |
| `config.rs` | 配置、CIDR、路径、默认值 |
| `tls.rs` | 自签证书生成/加载、SHA-256 指纹（自带实现 + 标准向量测试） |
| `nla.rs` | 安全模式选择（TLS/Hybrid/None）、账号校验 |
| `handshake.rs` | 连接序列观察（`Tap`）、阶段记录、登录限速 |
| `caps.rs` | 位图编码器广告与裁剪 |
| `codec.rs` | 档位换算、缓冲池、统计 |
| `capture.rs` | 采集抽象、脏区、缩放、共享采集线程 |
| `input.rs` | 输入模型与坐标换算 |
| `session.rs` | 会话表、每连接装配、看门狗、帧下发泵 |
| `listener.rs` | 绑定与接受循环 |
| `clip.rs` / `audio.rs` | CLIPRDR 文本后端 / RDPSND 协商 |
| `service.rs` | Windows 服务安装/卸载/启动/停止与 SCM 入口 |
| `selftest.rs` | 实测命令 |
| `win/*.rs` | 全部 unsafe 的 Windows 封装（GDI/DXGI、SendInput、剪贴板、waveOut、账号、进程占用） |
| `main.rs` | CLI 与极简 stderr/文件日志订阅器 |
