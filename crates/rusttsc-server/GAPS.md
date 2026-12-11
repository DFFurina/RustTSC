# rusttsc-server 未实现与受限项

逐条写清「为什么不行 / 现在是什么状态 / 替代方案」。没有静默丢弃的功能，只有写在下面的差距。

## 1. 性能：无 GPU 全屏 1080p 达不到「< 15% 单核」

- **现状**：`selftest pipeline` 实测整链 35.9 ms CPU/帧（1080×2340，2.53 Mpx），折算 1080p 约 29 ms CPU/帧。30 fps 全屏变化 ≈ 87% 单核，15 fps ≈ 43%，8 fps ≈ 23%。空闲（画面静止、无会话）是 0.31% 单核，达标。
- **原因**：瓶颈不是编码器，而是无 GPU 时的 GDI 整帧回读（1080p 约 21 ms CPU）与整帧脏区扫描（约 6.7 ms）。编码器只在真有变化时被触发，空闲时完全不跑。
- **更正（@server-perf）**：上面这句只对「画面不变」的空闲路径成立。画面真变了的时候编码并不便宜：
  640x1138 整个矩形一次 RemoteFX 编码实测 29~32 ms（WARN 读数），比这一条的抓屏/脏区扫描还大。
  出处、已做的改动，以及「哪些是实测、哪些还没测」都在第 14 条。
- **已做的优化**：
  1. **缩略图变化探测（已实现，待实测）**：`GdiSource` 先在缩小到 1/8 的探测位图上
     比一次（1080p 下约 13 万字节，数据量 1/64），与上一帧一致就直接返回
     `Captured::Unchanged`，**整段跳过约 21 ms 的整帧 `GetDIBits` 回读**。探测本身
     是 `StretchBlt` + `GetDIBits` 各一次，估计 0.3 ms 量级。
     注意：这是**代码路径上的改进，不是实测数字**——本机会话拒绝桌面采集，跑不出
     真实的全屏变化场景，`selftest pipeline` 的旧数字（35.9 ms/帧）没有被重新测量，
     因此这里不写新的耗时。要拿到真数字需要在有交互桌面的机器上跑
     `rusttsc-server selftest pipeline`。
     边界：探测位图建不起来时打 warning 并退回全量路径（不是静默降级）；
     换分辨率会重建探测位图并作废基准，保证下一帧整帧走一次。
- **替代/优化清单**（未做，按收益排序）：
  1. 把脏区计算挪到采集线程做一次，随帧广播给各会话；会话只按矩形做局部比较 → 每帧省掉一次整帧扫描（约 6.7 ms/会话）。
  3. DXGI 可用时优先走 `AcquireNextFrame` 的脏信息（探测成功时抓屏成本几乎为 0，且自带脏区）。
  4. 脏区块边长从 16 px 提到 32/64 px，降低合并与扫描常数。
- **不打算做的方向**：任何 GPU/硬件编码路径（与「绝不依赖 GPU」冲突）。

## 2. Desktop Duplication（DXGI）路径

- **现状**：实现完整（建 D3D11 设备 → `DuplicateOutput` → `AcquireNextFrame` → staging 纹理 `Map` → 拷 rows），但**本机不稳定**：同一台机器上 `DuplicateOutput` 时而成功、时而 `E_INVALIDARG(0x80070057)`。默认 `capture.backend = gdi`，`auto` 才会探测。
- **回退**：探测失败时打 `INFO gpu path unavailable, falling back to gdi software path reason=…` 并改用 GDI；单测 `capture::tests::fallback_logs_and_uses_gdi` 覆盖该分支，`selftest gpu` 用注入失败探测复现了规定日志。
- **未做**：DXGI 路径的长稳验证（连续多小时、分辨率切换、会话锁定/解锁、`DXGI_ERROR_ACCESS_LOST` 后重建 duplication）。目前 `ACCESS_LOST` 会直接冒泡成采集错误并重试下一轮，没有重建 duplication 对象。

## 3. 多显示器、动态分辨率、RemoteApp

- 只采主显示器（`GetSystemMetrics(SM_CXSCREEN/SM_CYSCREEN)`），没有多显示器拼接，也没有 `MS-RDPEDISP` 动态分辨率联动。
- 注：ironrdp-server 已挂 `DisplayControl` DVC，客户端请求的分辨率会进到 `request_initial_size`，本 crate 会按 `capture.min_*/max_*` 夹紧并缩放成全屏对应尺寸（默认 `capture.honor_client_size = true`）。会话中途改分辨率（Deactivation-Reactivation）没有做额外的池重建，靠编码器自身的 `set_desktop_size`。
- RemoteApp / RAIL 未实现。

## 4. 音频（RDPSND）

- **现状**：通道协商与格式选择已实现（广告 44.1k/2ch 与 22.05k/1ch 的 16 位 PCM），配置默认 `audio.enabled = false` 不挂该通道。
- **未做**：音频源。服务端没有任何采集本地音频输出的实现（WASAPI loopback 未接），因此不会主动产生 Wave 数据；`RdpsndServerMessage::Wave` 的发送路径留空。
- **替代**：`win::audio_win` 提供 `waveOut` 同步回放与设备可用性探测（自检可跑），是后续接音源的落点。

## 5. 剪贴板（CLIPRDR）

- **现状**：只实现 `CF_UNICODETEXT` 双向同步；位图与文件列表未实现，配置默认也关着（`clip.bitmap=false`、`clip.files=false`），不给客户端广告做不到的格式。
- **未做**：`CF_DIB`/`CF_HDROP`（文件内容传输需要临时目录、锁定协议、文件大小与保留设备名校验），`FileContentsRequest/Response` 只记日志并计入 `unsupported` 统计。

## 6. NLA / CredSSP 的账号范围

- **现状**：`nla.enabled=true` 时广告 HYBRID，走 TLS + CredSSP（NTLM）。`ironrdp-acceptor` 的服务端 CredSSP 用**预置 AuthIdentity** 做 NTLM 应答，也就是「配置账号」而不是本机 SAM/AD。
- **后果**：配置之外的账号即使在本机存在也过不了 NLA；反过来，配置账号的口令必须与客户端输入一致。
- **替代**：要对全域账号鉴权需要服务端 `AcquireCredentialsHandle`/`AcceptSecurityContext`（SSPI）或 `LogonUser` + 自定义 credential validator，本 crate 目前只做了 `LogonUserW` 的启动期账号存在性校验（`auth.verify_local_account`）。
- 纯 TLS 模式下用 `ExactMatchCredentialValidator` 做用户名/口令精确匹配；**未配置账号时不校验**（等同于信任任何完成 TLS 的客户端），要严格请配 `auth.user` 或开 NLA。

## 7. Progressive / EGFX / H.264 编码器

- `ironrdp-server` 0.13 没有 Progressive 与 EGFX 的**服务端**实现路径（本 crate 关闭了 `egfx` 特性），所以线路上只有 RemoteFX / NSCodec / 位图 RLE / 原始位图四条路。低带宽档只能靠帧率、脏区合并与分片限流降级，不能切 Progressive。
- 因此「按客户端能力选择、按带宽降级」中的**编码器选择**交给了能力协商结果，**降级**只体现在帧率/合并/上限（配置 `codec.tier`、`codec.max_fps`、`codec.max_update_kb`），不是切换编码器。

## 8. 端到端互通验证只做到前两步

- 已验证：X.224 CR→CC（选中 SSL）、rustls 客户端完成 TLS 握手、TLS 建立后灌非法 MCS 被拒（`tests/handshake_tls.rs`，可重复）。
- 未验证：mstsc / xfreerdp / Windows App 实际连上并能看到桌面、键鼠生效。缺少可自动化的 RDP 客户端（`rusttsc-client` 目前还是空壳，`ironrdp-client` 是 GUI 示例，不适合放进本 crate 的测试）。
- 风险：能力协商后的画面尺寸/像素格式（`BgrX32`）与真实客户端解码器的匹配没有跑过真机；一旦不符，表现是黑屏或花屏。

## 9. Windows 服务模式未在真实 SCM 下跑通

- 代码路径完整（`service_dispatcher` + 控制处理器 + 停止信号 + `hubs/listener`），编译与 API 调用形态已验证，但**没有真的 `install` 再 `start`**：本会话拿不到安装服务所需的交互式提权确认。
- 未做：服务态下的**会话内采集代理**。服务跑在会话 0，`GetDC(NULL)` 拿不到用户桌面，要采屏必须用 `WTSQueryUserToken` + `CreateProcessAsUserW` 拉起一个会话内小进程、通过命名管道回传帧（这两个 API 已实测可调用，代理本身未实现）。因此服务模式目前只适合「有交互桌面的场合」，纯会话 0 服务会抓到空/黑屏。

## 10. 会话与运维层面

- 未做断线重连、会话接管、多会话共享同一桌面坐标映射（每会话独立缩放，指针位置不做偏移校正）。
- 单 IP 上限、总上限、空闲超时、失败锁定都实现了；但**失败计数**的判据是「握手没走到 Ready」（含 TLS 失败、协议错误），不是精确的「口令错误」——因为拿不到 acceptor 的认证结果回调。
- 未做审计日志脱敏细节（只保证不打印口令；`auth.password` 不落日志，因为日志只记用户名与来源 IP）。
- 空闲超时默认关闭（`idle_timeout_sec = 0`）；开启后最小检查粒度 1 秒。

## 11. 跨平台编译验证

- 设计上所有 Windows API 都在 `#[cfg(windows)]` 的 `win/` 模块里，其余代码是纯 Rust + tokio；非 Windows 上走桩并返回 `Unsupported`。
- 但**本机无法完成 `cargo check --target x86_64-unknown-linux-gnu`**：传递依赖里的原生库（`aws-lc-sys`、`libz-sys`，后者来自 reqwest/flate2）需要 Linux 交叉 C 工具链（`x86_64-linux-gnu-gcc`），本机没有。要在 CI 里补这一步，或给目标平台配 sysroot。
- 已做的替代验证：Linux 目标上的失败点全部发生在 C 依赖的构建脚本阶段，不是本 crate 的源码；本 crate 对非 Windows 的每个入口都有桩实现与 `Unsupported` 返回。

## 12. 环境噪声（影响实测读数）

- 本机虚拟显示器尺寸在 540×1170 与 1080×2340 之间跳变，DESIGN.md 里每条实测都标注了当时的尺寸。
- DXGI 探测结果在同一台机器上不稳定（见第 2 条），因此「实测回退」的证据是用注入失败探测复现的，而不是靠碰运气等真实失败。
- 服务端音视频与剪贴板的真实客户端行为未验证（见第 4、5、8 条）。

## 13. 采屏依赖活动会话（实测踩到）

- 现象：本机 RDP 会话被断成 `Disc` 之后，`BitBlt(desktop)` 直接失败，采集报 `capture error: bitblt/printwindow failed`；服务端本身正常，只打 `WARN capture failed …` 并继续监听（实测日志见会话 `elapsed_ms=298 ready=false`）。
- 影响：无桌面（会话 0 服务、锁屏、断开）时抓不到画面。**这不是配置能绕过的**，需要第 9 条的会话内采集代理，或让服务在被断开时主动降级（当前行为：只打告警、不出帧）。
- 已做：会话恢复（重新连接）后采集自动恢复；分辨率变化时缓冲自愈（重建 + 裁剪重叠区）。

## 14. 每帧编码成本的出处（`WARN Encoding bitmap took 29 ms!`）

- **那条 WARN 是谁打的**：`ironrdp-server 0.13.0/src/encoder/mod.rs:339` 的
  `time_warn!("Encoding bitmap", 10, updater.handle(&bitmap))`；宏在同一个 crate 的 `src/macros.rs`，
  阈值 10 ms，`(count: N)` 是宏内静态计数器（两次日志都从 0 开始 = 两次不同的进程）。
  计时只包住 `BitmapUpdater::handle`，采集、缩放、脏区、逐行拷贝都不在里面。
- **实际是哪个编码器**：客户端（`rusttsc-net` → `ironrdp-connector 0.10`）在 Confirm Active 里给的
  `BitmapCodecs` 只有 RemoteFx（`ironrdp-pdu 0.9` 的 `client_codecs_capabilities(&[])` 默认就只有它），
  服务端 `caps.rs` 默认也广告 RemoteFx，于是 `UpdateEncoder::new` 落到 `RemoteFxHandler`。
  位图 RLE 那条路走不到：客户端带 `SurfaceCommands` 的 `SET_SURFACE_BITS`，`encoder/mod.rs:132`
  直接进 surface-bits 分支；NSCodec 也被 match 顺序挡在 RemoteFx 后面（qoiz → qoi → RemoteFx → NSCodec → 原始位图）。
- **29 ms 落在哪一段**：`RemoteFxHandler::handle` → `RfxEncoder::encode`（`encoder/rfx.rs`）。
  每个 64x64 分块一次 `to_64x64_ycbcr_tile`（走 `yuv` crate 的转换，我们的 BgrX32 正好命中它的
  其中一条 SIMD 分支，**没有**多出来的逐像素格式转换）+ 三次 `rfx_encode_component`
  （DWT + 标量量化 + 子带重建 + RLGR3 熵编码，每次 4096 个系数）。640x1138 = 10x18 = 180 块，
  即每帧 540 次分量编码。分块矩形由 ironrdp 自己的 64 像素脏区检测给出
  （`ironrdp-graphics 0.9/src/diff.rs`，`TILE_SIZE = 64`），所以成本只跟「变了多少个 64x64 块」有关。
- **改了什么（@server-perf）**：`Cargo.toml` 里把 `ironrdp-server` 的 `rayon` 特性打开
  （0.13.0 的默认特性里本来就有，我们之前显式关掉了）。`encoder/rfx.rs:142-150` 只在开着它的时候
  用 `par_chunks_mut` 把分块摊到多核，关掉时整帧分块循环是串行的——这就是那 29 ms 卡在单核上的原因。
  没有动任何依赖版本，rayon 1.12.0 及其传递依赖都在原来的解析范围内，`cargo check`/`clippy` 均通过。
- **未实测的部分**：本机不允许编译，也不允许起真实会话（编译交给 CI；本机会话拒绝桌面采集），
  所以「开了 rayon 之后每帧降到多少」**没有端到端数字**，只有源码证据 + 新加的 `selftest encode`
  里按 2/4/8 线程切同一批分块的墙钟对照。要拿真数字：CI 出包后在目标机跑
  `rusttsc-server selftest encode --frames 30`（看 `enc_seq_avg_ms` 与 `enc_par4_ms`），
  再连一次真实会话看 `Encoding bitmap took` 是否从 29~32 ms 降下来。
- **`selftest encode` 的边界**：复刻了 `handle` 的整块缓冲分配 + 分块缓冲分配 + 分块循环，
  没有复刻 RFX 头（只在会话第一帧，几百字节）与 `TileSetPdu` 装帧（压缩数据的一次拷贝，量级很小），
  所以 `enc_seq_avg_ms` 会略低于那条 WARN；内容也是合成帧（渐变 + 移动方块、噪声），不是真实桌面内容。
- **改不动的方向**：DWT / RLGR / 量化都在 ironrdp-graphics 里，熵算法与分块尺寸又由 RFX 线格式固定，
  只能通过配置取舍：`codec.rfx=false` + `codec.nsc=false` 会落到原始位图（`NoneHandler` 只做行倒序拷贝，
  CPU 极低，但每帧按 4 字节/像素发，字节量是 RFX 的十几倍）。开着 rayon 只降每帧墙钟，不降总 CPU。
