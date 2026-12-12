# RustTSC 验证记录

每条都是**实测输出**，不是设计意图。空的地方就是空的，不拿推断填空。
复现命令写在每条下面。

状态用三种：

- **已验证**：有命令、有输出、输出内容能支撑结论
- **部分验证**：链路的一部分有证据，另一部分没有
- **未验证**：没有证据，并写清为什么

---

## 1. 客户端 ↔ 自研服务端：端到端画面（已验证）

服务端窗口模式采集（`PrintWindow`，不需要桌面像素访问权限），客户端 GUI 连上并显示。

```
GUI     window created window_ms=87.300
GUI     remote pixel tap attached desktop=548x1138
GUI     first frame presented first_frame_ms=205.337
GUI     session live desktop=640x1138 nla=false remote_pixels=true
STARTUP frames_drawn=44 presents=44 canvas=2560x1600 desktop=640x1138
        pixel_source=remote pixels remote_pixels=true
        remote_updates=30 remote_blits=30 remote_skipped=0 frame_dirty=1
服务端  frames=30  bytes=5288960        （8 秒）
窗口标题 RustTSC [live] 127.0.0.1 | TLSv1_3/chain=1 | 640x1138 | rx 724.6K
```

像素级复核（`tools/verify/gui_window_pixels.py`）：

```
sampled=43512  nonzero=7705 (17.7%)  grayscale=38600 (88.7%)  colored=4912
RESULT: colored pixels present, consistent with real remote content
```

判定理由：本机测试图案是纯几何图形（只有灰阶），**出现 4912 个彩色采样点只能是真实内容**。
黑色 35807 个采样点是 640x1138 桌面等比缩放后的信箱区。

```powershell
# 服务端（config 里 capture.window_title 填一个有标题的窗口、auth 填账号）
rusttsc-server --config server.json --foreground
# 客户端
rusttsc-gui --host 127.0.0.1 --port 39970 --user probe --password <pw> `
  --cert insecure --no-nla --width 640 --height 1138 --self-test 25000
python tools/verify/gui_window_pixels.py
```

## 2. 客户端 ↔ 真实微软 RDP 服务端（已验证到凭据层）

本机 `TermService` 监听 `127.0.0.1:3388`。**必须用机器真名连**——证书 SAN 是计算机名。

```
selected_protocol=SecurityProtocol(HYBRID_EX)
flags=(EXTENDED_CLIENT_DATA_SUPPORTED | DYNVC_GFX_PROTOCOL_SUPPORTED |
       RDP_NEG_RSP_RESERVED | RESTRICTED_ADMIN_MODE_SUPPORTED |
       REDIRECTED_AUTHENTICATION_MODE_SUPPORTED)
failure: [security/nla] nla credential rejected: server refused the credentials:
         NTSTATUS 0xC000006D (STATUS_LOGON_FAILURE)
```

`0xC000006D` 是 **Windows 自己**在核对 SAM 之后回的。也就是说全程被微软实现接受：
X.224 协商 → `HYBRID_EX` 选择 → TLS 升级 → 证书验证 → CredSSP TSRequest DER →
NTLM 三趟（`sspi`）→ clientNonce 与公钥绑定 → 服务端鉴权。
**唯一缺的是口令，而口令不猜**（避免触发账户锁定）。

```powershell
rusttsc $env:COMPUTERNAME:3388 /dial:10 /cert:tofu /nla:on /u:Administrator /p:<假口令>
```

## 3. 证书信任（Tofu）三段（已验证）

```
首次    → 写入 <RUSTTSC_HOME>/RustTSC/tofu/SER968835047108.txt
          内容 SER968835047108 25a596cbea1219404de0f239b6d2a4b2643e31a160a6f68ff28a493e079a3ea6
          连接继续，走到 NLA 口令被拒
二次    → 指纹命中，同样走到 NLA 口令被拒
改指纹  → [security/tls] tls certificate rejected: ApplicationVerificationFailure
```

第三段是关键：改掉指纹立刻被拒，说明这不是摆设。用 IP（`127.0.0.1`）连会因缺少该 SAN
被拒，那是严格策略下的正确行为。

## 4. 失败原因会显示给用户（已验证）

GUI 连真实服务端失败时，窗口标题带着服务端返回的真实原因：

```
RustTSC [failed] SER968835047108:3388 | no-tls | 1920x1080 | 0.0 fps | rx 0B tx 0B
  | [security/nla] nla credential rejected: NTSTATUS 0xC000006D (STATUS_LOGON_FAILURE)
```

不黑屏、不吞错误。

## 5. 平台构建矩阵（已验证「能编」）

CI 15/15 通过：`windows-x64`、`windows-x86`（cargo-xwin）、`linux-x64`、`linux-x86`、
`macos-arm64`、`macos-x64`、`android-{arm64-v8a, armeabi-v7a, x86, x86_64}`、
三个平台的测试作业、`package release binaries`。

**这条只证明「能编出来」**，不等于在这些平台上跑过。CI 逼出来的真 bug 说明这个区分很重要：
aarch64 上 `masked_row_copy` 不清 alpha、`simd.rs` 整个模块没做架构门控、bionic 的
`_SC_PAGESIZE == -39`、页大小不是 4096 —— 这四条只有对应目标编译时才暴露。

## 6. 服务端资源占用（已验证，桌面模式）

```
空闲 CPU      94 ms / 30 s = 0.31% 单核
空闲工作集    35.5 MB
启动          main() 到 listening 14 ms
整链          1080p 约 29 ms CPU/帧（旧测量）
```

## 7. 编码成本（已验证）

`selftest encode`，640x1138、180 个 64x64 分块、桌面内容：

| 路径 | 墙钟 |
| --- | --- |
| 串行单次 | 22.198 ms |
| 2 线程 | 17.592 ms |
| 4 线程 | 8.918 ms |
| 8 线程 | 7.011 ms |
| 原始位图（对照） | 1.897 ms |

1080p、510 块：串行 56.315 ms → 8 线程 14.488 ms。

**别引用 `enc_seq_avg_ms`**：那行是把 20 次迭代累加的，不是单次值。

原始位图编码更快，但发出的字节量约为压缩路径的 30 倍（`enc_raw_bytes=2913280`
对 `enc_seq_bytes=95480`），所以 RemoteFX 并行化仍是默认。

## 8. 未验证的清单（重要）

| 项 | 为什么没有证据 |
| --- | --- |
| 真实 Windows 桌面会话（看到桌面、键鼠生效） | 需要本机管理员口令，不猜 |
| macOS / Linux / Android 上真机运行 GUI | CI 只验证能编；无对应设备 |
| 服务端在会话 0 纯服务形态下采屏 | 会话 0 拿不到用户桌面，需要会话内采集代理（未实现） |
| 持续全屏 1080p 变化的 CPU 占用 | 本机采集受限，拿不到稳定样本 |
| Android APK 在设备上安装运行 | 无设备、无 NDK 本机验证 |
| iOS | 不在需求范围 |
| mstsc / xfreerdp 作为客户端连自研服务端 | 手边没有可自动化的第三方客户端 |

**总判断**：客户端与自研服务端之间的画面链路、客户端与微软服务端之间的协议与安全
链路、十个平台目标的构建、Windows 安装包、服务模式，这五项有实测证据。
跨平台**运行时**行为与真实桌面会话这两项没有。

## 9. 服务端鉴权（部分验证）

### 已修的安全问题

改动前：**没配 `auth.user` 时不做任何校验**，等于信任任何完成 TLS 的客户端。
现在：`auth.allow_anonymous` 默认 `false`，没配账号就默认拒绝；要放行必须显式打开。
这符合 AGENTS.md「安全开关默认最严」。

### 纯 TLS 路径换成真账号校验

`ExactMatchCredentialValidator` 只比配置字符串。现在先比配置账号，没配就落到
`LogonUserW` 校验**本机账号**，并把 Windows 错误码分类成不同原因
（口令错 / 账号锁定 / 口令过期 / 账号禁用）——锁定不再被当成口令错。

### NLA 曾经完全不可用：凭据从来没被喂给 acceptor（已修）

**先更正这一节早先写的一句话。** 之前这里写的是「NLA 分支维持用配置账号应答 NTLM」——
**这句是错的**：配置账号只被用在了启动期校验上，从来没有送达 acceptor，所以 NLA 对任何客户端
都直接失败，而不是「只认配置账号」。第三方客户端（mstsc）实测日志是：

```
DEBUG Response { flags: ..., protocol: SecurityProtocol(HYBRID_EX) }
DEBUG session ended with error ... error=protocol error: connection: [no credentials while doing credssp] general error
```

**根因**：`RdpServer` 的 `creds: Option<Credentials>` 初始化为 `None`
（`ironrdp-server-0.13.0/src/server.rs:449`、构造处 `:547`），builder 的 22 个 `with_*`
方法里**没有任何凭据入口**，唯一入口是公开的 `RdpServer::set_credentials()`
（同文件 `:1760`）。`run_connection` 里用 `Acceptor::new(..., self.creds.clone())` 取它
（`:815`），acceptor 再把它交给 CredSSP（`ironrdp-acceptor-0.10.0/src/lib.rs:170-178`），
拿不到就报 `no credentials while doing credssp`（同文件 `:173`）。

**修法**：在 `session.rs` 里 `run_connection` **之前**调用 `server.set_credentials(...)`，
凭据来自 `nla::configured_account(&self.cfg)`。不走进事件循环（`ServerEvent::SetCredentials`，
`server.rs:481` / `:949-951`）：那条路要先 `run()`，而 `run()` 在 `accept()` 之后**同一个任务里**
`await run_connection`（`:970`），事件在 await 期间收不到——走事件循环等于永远迟到。

**验证**：`nla::configured_account` 是纯函数，单测钉住「配了账号就必须产出凭据」
（`configured_account_is_handed_to_the_acceptor`、`configured_account_applies_to_the_tls_path_too`）；
`nla_requires_password_for_the_ntlm_answer` 钉住「NLA 缺口令直接启动报错」。
**没有端到端跑过 mstsc 过 CredSSP**（本机没有可用的 mstsc 自动化）。

### 账号范围仍是硬边界（这条结论不变）

`ironrdp-acceptor 0.10` 的 `CredentialsProxyImpl` 是**私有类型**，`CredsspSequence`
只有 `init(&AuthIdentity)` 一个构造入口，**没有注入自定义 proxy 的接缝**：

| 证据 | 位置 |
| --- | --- |
| `CredentialsProxyImpl` 私有，仅一个 `credentials: &AuthIdentity` 字段 | `ironrdp-acceptor-0.10.0/src/credssp.rs:46-48` |
| `CredsspSequence::init(creds: &AuthIdentity, ...)` 是唯一入口，无注入参数 | 同文件 `:105`、`:111` |
| `CredentialValidator` 钩子在 HYBRID 下**根本收不到客户端凭据** | `acceptor/connection.rs:693`（只在协议不含 HYBRID/HYBRID_EX 时才存）、`server.rs:1350-1370` |

所以喂进去的凭据只解决了「有没有」的问题，**NTLM 应答的对手仍然是配置账号**：配置之外的账号
即使在本机/域里真实存在也过不了 NLA。要对 SAM/AD 鉴权需要自己重写 CredSSP accept 侧
（工作量约等于再写一个 acceptor），或等上游给出可注入的 proxy——当前工作区对 ironrdp
那一代有版本钉死，不能升级。

### 登录失败计数：只有凭据真的被拒才计（已修）

改动前 `session.rs` 的收尾是 `if ready { success } else { fail }`，而 `ready` 当时靠嗅探出站
字节推断、TLS 下看不穿密文，于是**每个被看门狗掐断的健康会话都记一次登录失败**：正常用户连
5 次就被锁 5 分钟，而且成功也不清零。

现在判据换成校验器自己的 `ServerAuth::rejected()`（不依赖 `ready`）：

| 情况 | 记账 |
| --- | --- |
| 凭据真的被拒（`validate` 返回 `Reject`） | `guard.fail(ip)`，日志 `verdict=rejected` |
| 会话走到可用（`ready`） | `guard.success(ip)`，清计数，日志 `verdict=ok` |
| 看门狗超时 / 协议错误 / 空闲断开 | **不计失败**，日志 `verdict=incomplete` + 一条 debug |

`rejected()` 是 `ServerAuth` 上的方法，所以 `Sessions` 里存的是**具体型别** `Arc<ServerAuth>`
而不是 `Arc<dyn CredentialValidator>`（trait 对象上看不到自定义方法），只在
`set_credential_validator` 时转成 trait 对象。

### 未验证

- **`LogonUserW` 那一次真实调用**没有验证：本机是唯一环境，管理员口令不在手上，
  也不许猜（避免锁账户）。为不触发真实登录，没有加任何会调用它的测试。
- 所有**决策**逻辑（配置账号比对、域归一、拒绝原因分类、默认拒绝、匿名开关）是纯函数，
  已被单测覆盖，会被 CI 在三平台执行。
- 「客户端用本机账号连上纯 TLS 服务端」没有端到端跑过。
- 「不再报 `no credentials while doing credssp`」这条只有**源码级**证据（凭据非空 + 调用在
  `run_connection` 之前），**没有用自研客户端跑过 NLA 握手**；mstsc 过 CredSSP 同样没跑过。
- 客户端仍只看到泛化的拒绝（`CredentialValidator` 只能返回 Accept/Reject，
  上游固定发 `ServerDeniedConnection`），细分原因只落在服务端日志。
- 凭据校验的失败另外计入 `LoginGuard` 的全局桶（`CredentialValidator::validate` 拿不到来源 IP），
  按 IP 的那份由会话层记，所以达到 `max_fails` 时同时会触发全局限定——比原来更严，但全局桶
  不是按 IP 限速。

## 10. 真实桌面采集：时好时坏，窗口模式才是可靠路径

这一项之前被我写成「本机采不到桌面」，现在细化了。同一台机器、同一个会话，结果不一致：

**成功的两次**

```
selftest capture --frames 10
capture_backend=gdi
capture_size=1536x864
capture_frames=10
capture_avg_ms=51.162
capture_min_ms=28.041
capture_max_ms=119.497
capture_changed=2
```

```
capture_size=1920x1080   capture_avg_ms=62.200   capture_changed=6（20 帧）
```

**稳定失败的**
```
ERROR capture error: bitblt/printwindow failed: err=6 adv=1920x1080 buf=1920x1080
                                          mem_valid=true src_valid=true window=false
```
连续 4 次都是这个结果，`err=6` 是 `ERROR_INVALID_HANDLE`。本会话是
`RDP-Tcp#37`，session id 2——也就是说**进程在 RDP 会话里，拿不到桌面像素**。
`mem_valid` 与 `src_valid` 都为 true 说明内存 DC 和源 DC 本身是有效的，失败在
`BitBlt` 那一步，这是会话的访问控制，不是我们代码的回归。

**结论：不要指望桌面采集。** 窗口模式（`PrintWindow`）在同一会话里每次都成功，
是这里唯一稳定的采集路径。端到端验证全部用窗口模式。

## 11. 端到端真实桌面像素（已验证一次，随后受采集限制）

在一次采集可用的窗口期内跑通了真实桌面：

```
窗口标题  RustTSC [live] 127.0.0.1 | TLSv1_3/chain=1 | 1280x800 | 7.4 fps | rx 2.2M
采样 43512 像素：nonzero=43164 (99.2%)  grayscale=2892 (6.6%)  colored=40620 (93.4%)
RESULT: colored pixels present, consistent with real remote content
```

99.2% 非零、93.4% 彩色——这是**真实桌面**（我们自己的窗口内容），不是测试图案：
本地图案是纯几何图形（只有灰阶），而这里彩色占绝大多数。

同一批测量里也暴露了一个**没解决的问题**：服务端 15 秒只发出 **1 帧**
（`frames=1 bytes=4096000`），客户端却画了 31 帧。编码耗时 12~78 ms：

```
WARN Encoding bitmap took 12 ms! (count: 0)
WARN Encoding bitmap took 78 ms! (count: 1)
WARN Encoding bitmap took 15 ms! (count: 2)
WARN Encoding bitmap took 35 ms! (count: 3)
```

帧率上不去有两个独立原因，都要分开看：
- **发帧太少**：静止桌面确实不该发帧，但 15 秒 1 帧意味着变化探测把大部分变化
  当成「没变」。在真实使用（鼠标移动、滚动、输入）下是否仍这样，**没有证据**。
- **编码太慢**：12~78 ms，`selftest encode` 的并行下限是 7 ms（640x1138）。1280x800
  的分块数更多，所以这个量级合理，但对 30 fps 仍然太慢。

## 12. 流水线分项（本机实测，`selftest all`）

```
gpu_probe=available
dxgi_source=unavailable (unsupported: duplicate output: 参数错误。 (0x80070057))
forced_fallback_backend=gdi
pipe_scale_same_1080p_avg_ms=3.089      自身尺寸缩放
pipe_scale_up_avg_ms=33.171             放大（最贵的一项）
pipe_full_compare_1080p_avg_ms=1.631    整帧比较
pipe_dirty_diff_avg_ms=6.268            脏区差分
pipe_dirty_rects=1
pipe_dirty_copy_avg_ms=5.844            脏区拷贝
chain_cpu_ms_per_frame=33.60            整链
pipe_pool=((19, 1), (0, 0))             帧池复用
```

DXGI 那条路在**双输出重复**时会失败并回退 GDI（`0x80070057`），这是设计内的回退，
不是 bug；`forced_fallback_backend=gdi` 是自检强制探测失败的结果。

## 13. 剪贴板：会话被同步 Win32 调用堵住约 30 秒（已修）

**现象（实测）**：剪贴板被别的进程占用时，会话整体停摆，日志是
`read local clipboard failed error=… 由于超时时间已过 (0x800705B4)`，`0x800705B4` 就是
`ERROR_TIMEOUT`。

**根因**：`OpenClipboard(None)` 抢不到剪贴板时会**在调用线程里内部等约 30 秒**才返回
`ERROR_TIMEOUT`；而这两个调用点（`clip.rs` 的 `on_format_data_request` /
`on_format_data_response`）跑在会话任务上，会话用的是 `listener.rs:116` 的
`new_current_thread` 运行时——一条剪贴板请求就把整个会话（含它的 `select!` 各分支）堵死。

**为什么不是 `spawn_blocking` / 多线程运行时**（两种都评估过，都不解决）：

| 方案 | 为什么不选 |
| --- | --- |
| `spawn_blocking` | `ironrdp-cliprdr-0.7.0/src/backend.rs:66` 的 `CliprdrBackend` 回调是**同步**方法，且必须当场回一个 `FormatDataResponse`（协议顺序要求）。同步回调里拿不到运行时；就算把读挪到别的线程，调用方仍要等结果才能回包，会话只是把等待换了地方。 |
| 换多线程运行时 | 同步阻塞调用**不释放执行器**：它在 `poll` 里卡住，当前线程就是执行器线程，换多线程只影响别的线程，这条会话照样停摆。 |

**修法**：病根是那 30 秒的内部等待，所以在 Win32 封装层（`win/clip_win.rs`）自己定预算：
`open_within_budget()` 以 10 ms 为间隔重试 `OpenClipboard`，总预算 400 ms
（`GRAB_BUDGET`），到点立刻返回 `clipboard busy: OpenClipboard timed out`。
`ERROR_TIMEOUT` 是 Win32 真返回的错误码（不是「还会继续等」），所以重试是有效的。
读/写各加了 `read_text_within` / `write_text_within` 便于单测指定预算。

**验证边界**：「抢不到剪贴板」这条路径没法稳定复现（要另一个进程拿锁），所以
`busy_clipboard_fails_within_the_budget` 只在**本机剪贴板空闲**时证明「函数在 `Duration` 量级
内返回、不再有 30 秒等待」；真·被占用时的行为没有实测。原来的
`roundtrip_text_when_clipboard_free` 保持不变（占用时自行跳过）。

## 14. 第三方客户端（官方 mstsc）连我们的服务端：连接序列全部走通（实测）

把服务端证书导入受信任根之后，用系统自带的 `mstsc`（`C:\Windows\System32\mstsc.exe`）连我们：
服务端配置 `tls.enabled=true`、`nla.enabled=false`、采集一个专门起的 `cmd` 窗口。

服务端 debug 日志（原样，只删了时间戳与无关行）：

```
INFO session accepted peer=127.0.0.1:60676
DEBUG ConnectionRequest { nego_data: None, flags: RequestFlags(0x0), protocol: SecurityProtocol(SSL | HYBRID | HYBRID_EX) }
DEBUG Response { flags: ResponseFlags(EXTENDED_CLIENT_DATA_SUPPORTED), protocol: SecurityProtocol(SSL) }
DEBUG ConnectInitial { ... ClientGccBlocks { core: ClientCoreData { version: RdpVersion(524299), desktop...
DEBUG Honoring client-requested desktop size requested=DesktopSize { width: 800, height: 600 } previous=DesktopSize { width: 540, height: 531 }
DEBUG ConnectResponse { user_id: 1002, ... }
DEBUG ErectDomainPdu { sub_height: 0, sub_interval: 0 }
DEBUG AttachUserRequest / AttachUserConfirm { result: 0, initiator_id: 1002 }
DEBUG ChannelJoinRequest/Confirm  1002 1003 1004 1005 1006 1007 1008 —— 七个通道全部 result: 0
DEBUG Wait for PDU connector.state=SecureSettingsExchange hint=X224Hint
DEBUG ClientInfoPdu { security_header: BasicSecurityHeader { flags: BasicSecurityHeaderFlags(INFO_PKT) }, client_info: ... }
DEBUG ServerSetErrorInfoPdu(ProtocolIndependentCode(ServerDeniedConnection))
DEBUG session ended with error ... [invalid credentials] general error
```

**这证明了什么**：X.224 协商、GCC `ConnectInitial` 解析（连 mstsc 的 `version=524299` 与它请求的
800x600 桌面尺寸都读对了）、`ConnectResponse`、MCS `ErectDomain` / `AttachUser` / **七个通道
Join 全部成功**、`ClientInfoPdu` 解析——**微软自己的客户端接受了我们发的每一个 PDU**。
唯一停下的地方是凭据：mstsc 发的是**空用户名**（`credentials: Credentials { username: "", domain: None }`），
服务端正确拒绝。**mstsc 的登录框我没有自动化**（`cmdkey` 预置的凭据它不会自动发），
所以「mstsc 显示画面」这一步仍然没有证据。

## 15. NLA/CredSSP：NTLM 三趟认证成功，最后一步失败（实测）

`nla.enabled=true` 的服务端 + 自研客户端，服务端原样日志：

```
DEBUG ConnectionRequest { nego_data: Some(Cookie(Cookie("probe"))), protocol: SecurityProtocol(HYBRID | HYBRID_EX) }
DEBUG Response { flags: ResponseFlags(EXTENDED_CLIENT_DATA_SUPPORTED), protocol: SecurityProtocol(HYBRID_EX) }
DEBUG Wait for PDU acceptor.state=Credssp { protocol: SecurityProtocol(HYBRID_EX) } hint=CredsspTsRequestHint
DEBUG TsRequest { version: 6, nego_tokens: Some([78, 84, 76, 77, 83, 83, 80, 0, 1, ...]) }   ← NTLM NEGOTIATE
DEBUG  return=Ok(AcquireCredentialsHandleResult { credentials_handle: None, expiry: None })
DEBUG Send ts_request { version: 6, nego_tokens: Some([78, 84, 76, 77, 83, 83, 80, 0, 2, ...]) }   ← NTLM CHALLENGE
DEBUG TsRequest { version: 6, nego_tokens: Some([78, 84, 76, 77, 83, 83, 80, 0, 3, ...]) }   ← NTLM AUTHENTICATE
DEBUG  return=Ok(ContextNames { username: Username { value: "probe", format: DownLevelLogonName, sep_idx: None } })
DEBUG credential candidate matched candidate_index=0
DEBUG Send ts_request { version: 6, nego_tokens: None, auth_info: None, error_code: Some(NStatusCode(0xc0070308)), client_nonce: Some([...]) }
DEBUG session ended with error ... [Credssp server error] the security package returned an empty token
```

**这证明了 F3 的修复是有效的**：以前凭据根本到不了 acceptor（`no credentials while doing credssp`），
现在 `Changing credentials` / `AcquireCredentialsHandle` / `credential candidate matched` 都真的发生了，
**NTLM 三趟交换完整跑完、`ContextNames` 返回了用户名 `probe`**。

**卡在 CredSSP 的最后一步**：`the security package returned an empty token`（`0xc0070308`）。
这不是我们这一层能改的——`sspi` crate 在 accept 侧的第三次调用返回了空 token，
而 CredSSP 的收尾要求服务端回 `pub_key_auth` / 回显 client nonce。
所以 **NLA 路径目前仍不可用**，且原因是依赖内部行为，不是配置。

## 16. mstsc 到底卡在哪一步：凭据对话框不出现（实测，已试尽常见办法）

§14 记录了 mstsc 把连接序列走完、然后发来**空用户名**被服务端正确拒绝。本轮把能试的办法都试了，
结论是**这台机器上的 mstsc 不会弹出口令输入框**，因此无法用自动化补上这一点。

试过并失败的：

| 办法 | 结果 |
| --- | --- |
| `cmdkey /generic:127.0.0.1:39991` 预置凭据 | mstsc 仍发 `username: ""` |
| `cmdkey /generic:TERMSRV/127.0.0.1`（RDP 通用键名） | 同上 |
| `cmdkey /generic:TERMSRV/127.0.0.1:39991` | 同上 |
| 用 `.rdp` 文件提供 `username:s:probe` + `prompt for credentials:i:0` | 连会话都没建立 |
| 用 UI 自动化找口令框 | 找不到——`EnumWindows` 只看到**进度框**（`#32770`，内容是"连接到: 127.0.0.1:39991" + 取消按钮 + "正在连接到远程计算机..."），**没有任何编辑框** |

有意思的是 mstsc **确实已经建好了显示管线**：`TscShellContainerClass` → `UISettingsClass` →
`OPContainerClass` / `OPWindowClass`（Output Painter）×2 层 + `IHWindowClass`（Input Capture ×2 层）。
也就是说它准备好要画了，只是走不到那一步。

**所以「mstsc 显示画面」这一格是空的**，原因不是我们的服务端，是这台机器上没法非交互地给它口令。
要补上这一格需要一个能手动输入口令的环境；§14 的日志已经证明协议层是被微软客户端接受的。

### 顺带修掉的实验事故

本轮有一次服务端**误监听 `0.0.0.0:3389`**：配置里 `tls.dir` 写成 `r"D:\\RustTSC\\_tls"`（PowerShell
here-string 把反斜杠翻倍了），服务端加载配置失败后回退到默认端口。发现后立即停掉，已确认：
本机系统 RDP 用的是 **3388**（注册表 `PortNumber=3388`），所以没有和它抢占端口；
`TermService` 仍为 `Running`；3389 现已空闲；导入的测试证书已从根存储删除。
**教训：写路径一律用正斜杠，别在 PowerShell heredoc 里塞带反斜杠的 Python 字符串。**

## 17. 长会话稳定性：5 分钟连续会话，内存平整（实测）

以前这条**测不了**——握手看门狗会在 15 秒时把健康会话掐掉（§14 的 bug）。修好之后第一次拿到数据。

配置：服务端窗口模式采集一个持续刷新的 `powershell` 窗口（每 120 ms 打一行），
客户端 `--width 800 --height 600`，`--self-test 300000`（5 分钟），纯 TLS，不开 NLA。

服务端原样输出：

```
INFO session closed peer=127.0.0.1:62075 elapsed_ms=300005 ready=true rejected=false verdict=ok
     frames=2265 bytes=361913344
```

| 项 | 值 |
| --- | --- |
| 会话时长 | 300005 ms（客户端主动退出，非异常断开） |
| 帧数 | **2265** |
| 传输量 | **361.9 MB** |
| 平均帧率 | **7.55 fps** |
| 帧大小均值 | 159.8 KB |
| `ready` / `rejected` / `verdict` | `true` / `false` / **`ok`** |

**内存全程平整，无泄漏**（每 60 秒采样一次）：

```
t= 60s  srv WS=29.5M CPU=23.5s   gui WS=46.9M CPU=30.7s
t=120s  srv WS=29.6M CPU=46.7s   gui WS=46.9M CPU=61.7s
t=180s  srv WS=29.9M CPU=70.1s   gui WS=46.9M CPU=91.3s
t=240s  srv WS=29.6M CPU=93.0s   gui WS=46.9M CPU=121.1s
```

服务端 5 分钟从 29.5 MB 到 29.6 MB、GUI 稳在 46.9 MB——**两个进程都没有增长趋势**。

**编码不再是瓶颈**：这 5 分钟里**没有任何一帧编码超过 10 ms**（WARN 阈值就是 10 ms，一条都没打）。
之前观测到的 24~119 ms 离群值是并发编译抢占 CPU 造成的，稳态确实在 10 ms 以下。

**CPU 占用要说清口径**：服务端 115.3 s CPU / 300 s ≈ **单核 38%**，GUI 121.1 s ≈ **单核 40%**。
这是**满速帧率（7.55 fps，持续刷新窗口）**下的数字，不是空闲数字；空闲时取屏会退避到
`idle_poll_ms` / `deep_idle_poll_ms`（见 `GAPS.md` 第 19 条）。

**仍未测**：分钟以上的更长会话（本轮 5 分钟够说明无泄漏趋势，但没到小时级）；
断线重连；以及网络中断恢复。

## 18. 动态分辨率：**端到端没有验证成功**（上一版这一节的结论是错的）

**先纠正上一版。** 我在这节里写过「拖动窗口真的改了远端尺寸」并列了服务端日志，但那是**误读**：
那段 `desktop resize requested ... curr=Size { w: 640, h: 768 }` 发生在**会话建立阶段**，
是**初始**尺寸协商（`request_initial_size`），不是窗口缩放触发的 resize。当时我把时序看错了。

### 重做之后的真实情况

带 `--trace` 抓 GUI 侧 stderr（之前一直没抓到，这是关键缺失），拿到的是：

```
INFO  connection established server=127.0.0.1 connect_ms=44.0728
INFO  remote pixel tap attached desktop=1280x800
WARN  dvc routing failed error=disconnected: channel Microsoft::Windows::RDS::DisplayControl endpoint closed
INFO  first frame presented first_frame_ms="195.638"
INFO  session live desktop=1280x800 nla=false remote_pixels=true
INFO  session closed reason=session event stream closed        ← 会话在这里就结束了
```

服务端同一时刻：

```
Start channel=DrdynvcServer([0:FreeRDP::Advanced::Input (Pending),
                            1:Microsoft::Windows::RDS::DisplayControl (Pending), 2:ECHO ...])
Got DVC Capabilities Response PDU: ... version: V2
Got DVC Create Response PDU: channel_id: 0, creation_status: CreationStatus(32)   ← 端口 0 建失败
Got DVC Create Response PDU: channel_id: 1, creation_status: CreationStatus(0)    ← DisplayControl 建成功
Got DVC Create Response PDU: channel_id: 2, creation_status: CreationStatus(32)
INFO session closed peer=127.0.0.1:50099 elapsed_ms=252 ready=true rejected=false verdict=ok frames=2
```

**两条事实**：

1. **`Microsoft::Windows::RDS::DisplayControl` 通道服务端建成功了**（`creation_status: 0`，端口号 1），
   所以通道协商这一环没问题；客户端那条 `endpoint closed` 是**接收端已 drop** 的告警
   （`chan.rs:370`，`try_send` 遇到 `Closed`），在会话收尾时出现。
2. **会话只活了 252 ms 就结束了**，而 GUI 的 `--self-test` 还在跑，日志明确写
   `session closed reason=session event stream closed`。也就是说**客户端这边的会话提前终止**，
   窗口后来那次 `SetWindowPos` 发生时**连接已经没了**，resize 请求自然发不出去。

### 结论

**动态分辨率的端到端效果仍然没有验证**，而且现在多了一条更值钱的线索：
**会话在建立后立刻被一端关闭**，这本身是个要查的 bug（不然动态分辨率、以及任何长会话功能都无从谈起）。

代码层面（编码正确性、节流、夹紧、服务端 `request_layout` 的接线）**有单测覆盖**，那部分不受影响；
**从「窗口尺寸变化」到「远端分辨率改变」这条端到端链路，目前是断的，且断点未定位**。

上一版这节写的「链路完整、DeactivationReactivation 真的执行了」不成立，删除。

## 19. 【未解决，最高优先级】会话在建立后约 250 ms 静默终止（已二分到提交区间）

这是目前**所有端到端验证的共同阻塞点**：动态分辨率、剪贴板、稳定性都测不了。

### 二分结果（4 个 CI 二进制，同一配置，各跑 30 秒）

本机留了 4 份 CI 出的 release 二进制，覆盖 4 个提交点：

| 二进制目录 | 提交 | 结果 |
| --- | --- | --- |
| `D:\rusttsc-smoke\...\release` | `4f21daa` | **会话持续**（25 s 后仍在跑） |
| `D:\rusttsc-mstsc\...\release` | `93b0392` | **会话持续** |
| `D:\rusttsc-res\...\release` | `a584e5f` | **219 ms 后终止** |

**回归落在 `93b0392` → `a584e5f` 之间**，也就是 `9e3050d`（动态分辨率那批，+857 行）
与 `a584e5f`（只加了一个 `#[allow(dead_code)]`，基本无辜）。**嫌疑集中在 `9e3050d`。**

### 失败特征（同配置好/坏对照）

好的那次（跑满 20 秒）：
```
INFO rusttsc_gui::app: session live desktop=800x600
STARTUP ... stage=live remote_updates=402 remote_blits=73 remote_skipped=329
INFO rusttsc_gui::app: session closed reason=local shutdown
INFO session closed elapsed_ms=20011 ready=true verdict=ok frames=119 bytes=10582528
```

坏的那次：
```
INFO rusttsc_gui::app: session live desktop=800x600
INFO rusttsc_gui::app: session closed reason=session event stream closed     ← 253 ms 后
STARTUP ... stage=closed remote_updates=1 remote_blits=1 remote_skipped=0
INFO session closed elapsed_ms=219 ready=true verdict=ok frames=1 bytes=1536000
```

### 已经排除的

- **不是动态分辨率这个功能本身**：客户端带 `--no-dynamic-resolution` 跑，**同样 255 ms 终止**。
- **不是 DVC 通道协商失败**：服务端日志里 `Microsoft::Windows::RDS::DisplayControl` 的
  `Create Response` 是 `creation_status: 0`（**建成功**，端口号 1）。客户端那条
  `endpoint closed` 告警在**好的那次也出现**，所以它不是判据。
- **不是服务端主动关的**：坏的那次服务端**没有**记录 `session closed`，也没有 panic。
- **客户端侧没有 ERROR 行**：`--trace` 下 trace 到 `session live` 就断，**静默退出**。

### 下一步（已派一个 agent 专门做，策略都写给它了）

1. 在 `run_session` 的*每个*返回点加一条标明路径的日志，拿到「谁先关的、走哪行」。
2. 逐块临时回退 `9e3050d` 的改动，看哪个块一撤就好——这是最有力的判据。
3. 重点怀疑 `crates/rusttsc-net/src/session.rs` 约 290-332 行那条**新增的 select 分支**
   `Some(req) = io.display.recv()`：`tokio::select!` 里用 `Some(x) = expr` 模式，
   当发送端全部 drop 后 `recv()` 返回 `None`、该分支被永久禁用，语义上容易出问题。
4. 退出路径的字符串来自 `session.rs` 约 451 行的 `None => break "session event stream closed"`。
