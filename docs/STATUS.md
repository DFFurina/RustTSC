# RustTSC 当前状态与阻塞点

本文是给下一个接手的人（或下一个 agent 会话）看的现状快照。只写实测到的东西，
推测会明确标成推测。

## 已经实测跑通的部分

### 协议与库层

| crate | 测试数 | 备注 |
| --- | --- | --- |
| `rusttsc-common` | 46 | 几何、像素格式、帧池、脏区 |
| `rusttsc-pdu` | 42 | PDU 编解码 round-trip |
| `rusttsc-crypto` | 60 | RC4/3DES/CBC/MAC/密钥派生，纯手写无 unsafe |
| `rusttsc-core` | 97 | 会话状态机、能力协商、带宽分级 |
| `rusttsc-client` | 33 | 传输抽象 + 轻量探测驱动 |
| `rusttsc-cli` | 51 | 参数解析、连接计划、`/dial` |
| `rusttsc-net` | 101 | TLS + NLA + 网关 + 代理 + 通道 + 会话循环 |
| `rusttsc-security` | 127 + 6 doc | vault 用 AES-256-GCM + Argon2id |
| `rusttsc-cfg` | 149 | 104 个 `.rdp` 键、签名 12 步校验 |
| `rusttsc-platform` | 10 | DPAPI、剪贴板、显示、电源 |
| `rusttsc-gui` | 11 | 仅渲染底座，**没有窗口** |
| `rusttsc-graphics` | 134 | ROP3/位图/RFX/NSC/JPEG/缩放，稳态 0 分配 |
| `rusttsc-server` | 59 | 采集/编码/输入/会话/服务模式 |

合计 920 通过。`cargo clippy --workspace --all-targets -- -D warnings` 干净。

### 端到端连接（真的通了）

`rusttsc 127.0.0.1:PORT /dial:5 /cert:insecure /nla:off` 打到本仓库的服务端：

```
tls         TLSv1_3 / chain=1
connect     43.98ms
desktop     1920x1080
frames      34（5 秒，6.8 fps）
bytes in    450368
bytes out   110
```

服务端日志走完：`Connection Confirm (SSL)` → `ConnectInitial` → `ChannelConnection`
→ `SecureSettingsExchange` → `ClientInfoPdu (compression K64)` → `Licensing`
→ `ServerDemandActive` → `CapabilitiesWaitConfirm`，随后
`Connected with success` 与 `RDP5 (MPPC 64K) bulk decompressor` 起来。

### 服务端资源占用（无 GPU）

- 空闲 CPU **0.31% 单核**（94 ms / 30 s）
- 空闲工作集 **35.5 MB**
- `main()` 到 listening **14 ms**
- GPU 探测失败时打 `INFO gpu path unavailable, falling back to gdi software path` 并切 GDI
- 整链 1080p 约 29 ms CPU/帧（瓶颈是 GDI 整帧回读，不是编码器）

## 阻塞点：服务端采不到屏

### 现象

服务端在**无活动交互会话**时：

```
WARN capture failed error=capture error: bitblt/printwindow failed
```

来源 `crates/rusttsc-server/src/win/capture_win.rs:266`，桌面路径的 `BitBlt`
（`capture_win.rs:252`）返回失败。

### 已确认的事实

- 同一台机器上，**会话是活动的**时 GDI 采集是好的：`rusttsc-server selftest all`
  实测 `capture_frames=20`、`capture_size=1920x1080`、单帧 57.2 ms。
- 失败只出现在会话被断开成 `Disc` 之后。用
  `Get-WinEvent -LogName Microsoft-Windows-TerminalServices-LocalSessionManager/Operational`
  能看到会话断开/重连记录（事件 40 / 24 / 25）。
- DXGI Desktop Duplication 在虚拟机的 Microsoft 基本显示适配器上间歇性
  `E_INVALIDARG`，所以服务端默认走 GDI、探测失败才回退——这条回退实测有效。

### 结论

这不是代码缺陷，是**运行环境限制**：会话 0 或无桌面会话的进程拿不到交互桌面的
像素。要在这种形态下采屏，必须走会话内代理：`WTSQueryUserToken` 取到活动会话的
用户令牌，`CreateProcessAsUserW` 在该会话里起一个采集进程，再把帧回传。
服务端已实测这两个 API 可调用（见 `crates/rusttsc-server/GAPS.md`），但代理进程
本身还没实现。

### 复现与恢复步骤

```powershell
# 1) 确认会话状态：Disc 就是干净的坏情况
qwinsta
# 2) 服务端自检（会话活动时应当通过）
D:\rusttsc-build\target\debug\rusttsc-server.exe selftest capture --frames 20
# 3) 客户端连通性（不依赖采集）
D:\rusttsc-build\target\debug\rusttsc.exe 127.0.0.1:PORT /dial:5 /cert:insecure /nla:off
```

会话恢复后再跑第 2 步即可看到采集正常。

## 还没做的部分

### 客户端

- **画面链路已打通**：`SessionIo` 上有 `FrameTap` 钩子，会话循环每次
  `GraphicsUpdate` 后回调；`DecodedImage` 尺寸改用 `cfg.width/height`（竖屏 1080x2340
  有专测）。CLI 用 `/capture:<path>` 把累积画布落成 PNG（自实现最小 PNG 编码器，
  无新依赖）。
- **实测证据**：`/dial:6 /cert:insecure /nla:off /capture:_cap.png` 产出
  6,222,418 字节 PNG，IHDR=1920x1080 colortype=2，三块 CRC 自校验通过，
  `zlib.decompress` 裸行长度 = `(1920*3+1)*1080`，首像素 `(42,42,42)`。
- **注意**：这一帧的内容是服务端发的**占位帧**（深灰斜条纹，36 种灰度），
  不是真实桌面——原因见上面的采集阻塞点。链路本身是真的。
- GUI 只有 `dirty/geom/pixfmt/simd` 四个渲染底座模块，**没有窗口、没有会话、没有输入**。
- 1080p 位图解码 5.57 ms，没进 1.2 ms 预算（瓶颈在转换循环，不在分配）。

### 服务端

- Progressive / EGFX / H.264 未实现（`ironrdp-server` 无该路径）。
- 音频只做 RDPSND 协商，无音源（WASAPI loopback 未接）。
- 剪贴板只接 `CF_UNICODETEXT`。
- NLA 校验对象是**配置账号**，不是本机 SAM/AD。
- 服务模式代码完整但**未在真实 SCM 下 install/start**（本会话拿不到提权确认）。
- 持续全屏变化下 1080p 折合约 87% 单核（30 fps），远未达到「< 15%」的目标。

### 分发

- 零打包：没有 MSI / APK / DMG / AppImage。
- macOS、Linux、Android 从未真机运行过；只在 CI 里做交叉编译验证。

### 安全 / 合规上的已知缺口

- 凭据默认不落地；`/p:` 传的口令只在 NLA 期间驻留，`ConnectOpts` drop 时清零。
- Tofu 指纹库路径默认落在用户配置目录，尚未做文件权限收紧。

## CI 全绿（15/15）

最近一次流水线（run 48871591886）全部通过：

```
fmt + clippy            通过
test linux x64          通过
test windows x64        通过
test macos arm64        通过
build linux-x64         通过
build linux-x86         通过
build windows-x64       通过
build windows-x86       通过
build macos-arm64       通过
build macos-x64         通过
build android arm64-v8a 通过
build android armeabi-v7a 通过
build android x86       通过
build android x86_64    通过
package release binaries 通过
```

**注意「通过」的含义**：构建矩阵证明的是「这 10 个目标能编出来」，也就是
AGENTS.md 要求的平台覆盖；它不等于「在这些平台上跑过、连过、显示过画面」。
目前只有 Windows 做过真实的端到端连接与抓帧（见上文的实测记录）。

### 是 CI 逼出来的真 bug（本机单平台测不出来）

| 缺陷 | 只有哪个目标能发现 |
| --- | --- |
| `masked_row_copy` 在 aarch64 上不清 alpha（转发实现漏了掩码） | macos-arm64 |
| `rusttsc-gui/src/simd.rs` 整个模块没做架构门控，SSE2 名字在 aarch64 全部未定义 | macos-arm64 |
| Android 的 bionic `_SC_PAGESIZE == -39`（不是 glibc 的 30） | android-* |
| 页大小不等于 4096（macOS arm64 是 16384） | macos-arm64 |
| 锁测试把内核的答复当成必然成功 | linux（容器 RLIMIT_MEMLOCK） |
| 帧率测试依赖 sleep 精度 | macos-arm64 |

这些都不是「配置问题」：每一条都是源码里的真实缺陷或错误假设，只有在对应的
目标上编译/运行才会暴露。

## 构建与验证的约定

**本地不编译。** 所有构建与测试由 GitHub Actions 产出，开发机上不留编译产物。

- 已删除：共享目标目录（7.0 GB）、仓库内八个探针 crate 的 `target/`（约 7.2 GB）、
  以及曾经把产物指向仓库外的 `.cargo/config.toml`。
- 现在 `D:` 从 3.36 GB 空闲回到 15.4 GB。
- 流水线 `.github/workflows/ci.yml`：`fmt` 仅提示，`clippy --workspace --all-targets
  -- -D warnings` 与三平台测试、六目标构建矩阵、四 ABI 的 Android 构建是硬门禁；
  并发组按分支取消被顶替的运行，避免白烧 runner。

因此本文件里所有「测试数」「耗时」「内存占用」都是**当时在本机实测**留下的记录，
不是当前可复现的命令输出。要复核请用 CI 日志或按需在 CI 上加作业。

## 当前唯一的阻塞点

`rusttsc-gui` 编不过，导致整条流水线的测试作业在 7–12 分钟后失败，后续构建作业被取消。
已知三类原因（来自 CI 日志）：

1. 一个 crate 只能有一个 `#[global_allocator]`，而 `lib.rs` 与 `app.rs` 各挂了一个。
2. `softbuffer 0.4.8` 的 `Surface` 要求 display 句柄是拥有者类型，
   `resize`/`buffer_mut`/`present` 的 trait bound 才成立。
3. `PointerFlags` 不在 `ironrdp-pdu`，应来自 `ironrdp-input`。

除此之外的十二个 crate 均已通过各自测试。

## 怎么继续

按收益排序：

1. **接完帧捕获钩子**（`frametap-verify` 在做），让客户端能把解码后的像素落成 PNG
   ——这是「能看见东西」的最短路径。
2. **修 `DecodedImage` 的硬编码尺寸**，用 `cfg.width/height`。
3. **GUI 接实时会话**（`gui-live` 在做）。
4. **服务端会话内采集代理**（`WTSQueryUserToken` + `CreateProcessAsUserW`），
   打通无桌面会话下的采屏。
5. **打包**（`packaging` 在做）。

## 一个必须说清的事实：手写编解码层目前没有接进产品

`rusttsc-graphics` 里有 11 个模块、约 20 万字节的手写实现：位图 RLE 与各色深
（32/24/20/16/15/8/4/1bpp）、RemoteFX tile、NSCodec（AYCoCg）、渐进式与 JPEG、
EGFX Surface Commands 的 codecId 分发、GDI ROP3 合成、缩放、统计。它有 134 个单测且
全部通过。

**但它现在在生产路径上一次都没被调用。** 全仓库对 `rusttsc_graphics` 的引用数是 **0**：
它只是 `rusttsc-gui` 的 dev-dependency（测试用）。真实的编解码走的是：

- 客户端：`rusttsc-net` 里的 `ironrdp_session::ActiveStage`，内部用 `ironrdp-graphics`；
- 服务端：`ironrdp-server` 按能力协商挑选编码器（RemoteFX → NSCodec → 位图 RLE），
  `rusttsc-server/src/codec.rs` 只做**策略**（帧率、合并、分片上限）与缓冲池。

这是当前架构的真实分叉，不是笔误：协议栈整体采用了 ironrdp，而那套栈在内部自带
编解码器，所以自研实现没有接入点。要说清楚的是**它意味着什么**：

- 我们**确实**吃透了这些格式（有实现、有单测、ROP3 表还用两条独立途径复核过）；
- 但「更省流、更流畅」这个目标的实际执行者是 ironrdp 的编解码器，不是我们的；
- 因此这 134 个测试证明的是「我们的实现是对的」，不是「产品用的是我们的实现」。

要接进去**只有一条路**，而且只能在客户端：`rusttsc-graphics` 里没有编码器。
除 `nsc.rs` 那个「写单个像素」的辅助函数外，全部是解码方向（位图、RFX、NSC、
渐进式、JPEG、ROP3 合成、缩放）。服务端需要的是**编码**，那部分完全在
`ironrdp-server` 里（它的 `bitmap.rs`/`rfx.rs` 是 `pub(crate)`），拿不出来也替不掉，
所以「服务端先接」这条路不存在——我先前写在文档里，是错的。

客户端那条路的形状是：`rusttsc-net` 现在把整个图形处理交给
`ironrdp_session::ActiveStage`，它在内部解码并只吐出脏矩形。要换成我们的解码器，
就得自己处理 FastPath 图形更新——拿到 `TS_FP_UPDATE` 后按 `updateCode` 分发到
`rusttsc_graphics::bitmap` / `rfx` / `nsc` / `progressive`，写进 `DecodedImage`，
再由 `FrameTap` 交给上层。**`FrameTap` 这个钩子正好就是那个接入点**，不需要重写
会话层，只需要在它前面多一层自己的图形分发。

取舍没有隐藏在任何地方：要么接进去让它成为产品的一部分，要么承认它是参考实现并
把结论写进文档。当前状态是后者，这一条就写在这里。

## 端到端已打通：真实远端像素进了窗口

这是整个目标的决定性证据，全部实测。

### 做法

服务端用**窗口模式**采集：`capture.window_title` 指定一个真实窗口，走 `PrintWindow`。
这条路径**不需要桌面像素访问权限**——之前我判定"本机采不到屏"是因为只试了桌面
`BitBlt`（`CAPTUREBLT` 被拒 errno 5，退回 `SRCCOPY` 变成 errno 6）。窗口模式证明了
受限会话下仍有可用采集路径。

### 实测输出

GUI（`--host 127.0.0.1 --port 39970 --cert insecure --no-nla --width 640 --height 1138`）：

```
window created      window_ms=87.300
remote pixel tap    attached desktop=548x1138
first frame         first_frame_ms=205.337
session live        desktop=1138x640 nla=false remote_pixels=true
STARTUP ... pixel_source=remote pixels remote_pixels=true
        remote_updates=30 remote_blits=30 remote_skipped=0 frame_dirty=1
```

服务端：

```
session accepted
frames=30  bytes=5288960        （8 秒）
WARN Encoding bitmap took 32 ms!
```

窗口标题自身也带着状态：`RustTSC [live] 127.0.0.1 | TLSv1_3/chain=1 | 640x1138 | rx 724.6K`。

### 像素级确认

`tools/verify/gui_window_pixels.py` 抓窗口本身并统计：

```
sampled=43512 nonzero=7705 (17.7%)
grayscale=38600 (88.7%) colored=4912
RESULT: colored pixels present, consistent with real remote content
```

窗口画布 2560x1600，远端桌面 640x1138 等比缩放后留下黑色信箱区（奇数列的 35807 个
黑色采样点），非灰阶像素 4912 个——**本地测试图案是纯几何图形，彩色像素只能来自真实
内容**，这就是判定依据。

### 编码成本：已定位，已并行化，并实测

服务端之前每帧都打 `Encoding bitmap took 29~32 ms`（640x1138）。定位结果：这是
`ironrdp-server` 的 `RemoteFxHandler::handle`（`encoder/mod.rs:339` 计时），卡在单核
的原因是**我们自己的 manifest** 把 `ironrdp-server` 的 `rayon` 特性关掉了——那个特性
才把 `encoder/rfx.rs` 的 64x64 分块循环切到 `par_chunks_mut`。客户端又因为广告了
`SurfaceCommands`，走 surface-bits 分支，**永远到不了位图 RLE 那条路**，所以 RemoteFX
就是唯一相关的编码器。

打开 rayon 之后，用新增的 `selftest encode` 在本机（CI 出的 release 二进制）实测
640x1138 桌面内容、180 个分块：

| 路径 | 墙钟 |
| --- | --- |
| 串行（单次） | **22.198 ms** |
| 2 线程 | 17.592 ms |
| 4 线程 | 8.918 ms |
| 8 线程 | **7.011 ms** |
| 原始位图（对照） | 1.897 ms |

1080p 桌面内容、510 个分块：串行单次 56.315 ms → 8 线程 **14.488 ms**，原始位图 4.439 ms。

**两个必须说清的边界**：

1. `enc_seq_avg_ms` 那一行（20070.053）是把 20 次迭代**累加**的，不是单次值；单次是
   `enc_seq_first_ms` / `enc_par*_ms` 那个量级（22 ms）。不要引用那行。
2. 编码耗时只与**客户端能力协商选中的编码器**以及**变化了多少个 64 像素块**有关，
   与我们下发矩形的面积无关——脏区检测在 ironrdp 内部，它的 `TILE_SIZE = 64`。

**原始位图更快**（1.897 ms vs 7.011 ms），但那是**编码时间**：它发出的字节量是压缩路径的
约 30 倍（`enc_raw_bytes=2913280` 对 `enc_seq_bytes=95480`）。所以 RemoteFX 并行化仍然
是默认选择——「省流」优先于本机 CPU。

**仍未做的**：`rayon` 只降每帧墙钟（不再把帧率钉在单核上），**不降总 CPU**；要降总 CPU
只能换编码器。这个取舍写在 `GAPS.md` 第 14 条，回退方式是删掉 manifest 里一个词。

## 与真实 Windows RDP 服务端的互通（实测，含安全边界）

本机就有一个真正的微软 RDP 监听（`svchost` 的 `TermService`，监听 `127.0.0.1:3388`）。
用 RustTSC 客户端连它，**关键是用机器真名而不是 IP**——证书的 SAN 是计算机名。

```
rusttsc SER968835047108:3388 /dial:10 /cert:tofu /nla:on /u:Administrator /p:<故意写错的假口令>

connect_begin: Server confirmed connection
  selected_protocol=SecurityProtocol(HYBRID_EX)
  flags=(EXTENDED_CLIENT_DATA_SUPPORTED | DYNVC_GFX_PROTOCOL_SUPPORTED |
         RDP_NEG_RSP_RESERVED | RESTRICTED_ADMIN_MODE_SUPPORTED |
         REDIRECTED_AUTHENTICATION_MODE_SUPPORTED)
failure: [security/nla] nla credential rejected: server refused the credentials:
         NTSTATUS 0xC000006D (STATUS_LOGON_FAILURE)
```

**这条失败恰恰是成功**：拒绝来自**服务端**，是它在自己的 SAM 里核对了用户名与口令
之后回的 `STATUS_LOGON_FAILURE`（`0xC000006D` 是 Windows 的错误码）。也就是说这条
链路上全部走通了：X.224 协商 → `HYBRID_EX` 选择 → TLS 升级 → 证书验证 → CredSSP
TSRequest DER 编解码 → NTLM 三趟（`sspi`）→ clientNonce 与公钥绑定 → 服务端鉴权。
剩下的唯一障碍是**没有口令**，而口令不猜（避免触发账户锁定）。

### Tofu 证书信任的三段验证

```
首次   → 指纹写入 <RUSTTSC_HOME>/RustTSC/tofu/SER968835047108.txt
         内容：SER968835047108 25a596cbea1219404de0f239b6d2a4b2643e31a160a6f68ff28a493e079a3ea6
         连接继续 → 走到 NLA 口令被拒
二次   → 指纹命中，连接同样走到 NLA 口令被拒
改指纹 → [security/tls] tls certificate rejected: ApplicationVerificationFailure
```

第三段是重点：**把指纹库里的值改掉之后立刻被拒**，说明这不是一个摆设开关，而是真的
在做事。用 IP（`127.0.0.1`）连会因为没有该 SAN 而被拒——严格策略下的正确行为。

### 仍然没有证据的部分

没有用正确口令连到真实桌面，因此**「在真实 Windows 上看到桌面、键鼠生效」依然无证据**。
已有的证据止于「服务端认可了我们的 CredSSP 编码并给出了真实的鉴权结论」。
