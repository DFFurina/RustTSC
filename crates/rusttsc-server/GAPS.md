# rusttsc-server 未实现与受限项

逐条写清「为什么不行 / 现在是什么状态 / 替代方案」。没有静默丢弃的功能，只有写在下面的差距。

## 1. 性能：无 GPU 全屏 1080p 达不到「< 15% 单核」

- **现状**：`selftest pipeline` 实测整链 35.9 ms CPU/帧（1080×2340，2.53 Mpx），折算 1080p 约 29 ms CPU/帧。30 fps 全屏变化 ≈ 87% 单核，15 fps ≈ 43%，8 fps ≈ 23%。空闲（画面静止、无会话）是 0.31% 单核，达标。
- **原因**：瓶颈不是编码器，而是无 GPU 时的 GDI 整帧回读（1080p 约 21 ms CPU）与整帧脏区扫描（约 6.7 ms）。编码器只在真有变化时被触发，空闲时完全不跑。
- **更正（@server-perf）**：上面这句只对「画面不变」的空闲路径成立。画面真变了的时候编码并不便宜：
  640x1138 整个矩形一次 RemoteFX 编码实测 29~32 ms（WARN 读数），比这一条的抓屏/脏区扫描还大。
  出处、已做的改动，以及「哪些是实测、哪些还没测」都在第 14 条。
- **做过又撤回的优化**：曾经在 `GdiSource` 里加过「缩略图变化探测」（`StretchBlt` 到 1/8 位图再
  比一次，没变就跳过整帧回读）。2026-12-12 实测后删除：取屏成本按次计，探测自己就要再取一次
  整屏，收益是负数。测量与代码证据见第 15 条。
- **更正（@server-latency，2026-12-12，实测）**：这一条的三个数字都要改：
  1. 「GDI 整帧回读 1080p 约 21 ms CPU」量错了对象。整帧 `GetDIBits` 实测 1.320~1.655 ms，
     整帧 `BitBlt` 才是大头（31.040~35.379 ms）。而且取屏成本**按次计**：同一次运行里
     一条 64 行的带 `BitBlt` 是 29.776 ms，与整帧 31.040 ms 几乎一样。明细见第 15 条。
  2. 因此「缩略图变化探测」没有收益：探测自己就要再取一次整屏，无变化的帧只省 2.1 ms，
     有变化的帧反而从 32.7 ms 翻到 63.2 ms。**已按第 15 条删除**。
  3. 「空闲 0.31% 单核」只在采屏失败时成立。采屏可用时实测 18.44%（第 19 条）。
- **替代/优化清单**（未做，按收益排序）：
  1. 把脏区计算挪到采集线程做一次，随帧广播给各会话；会话只按矩形做局部比较 → 每帧省掉一次整帧扫描（约 6.7 ms/会话）。
  3. DXGI 可用时优先走 `AcquireNextFrame` 的脏信息（超时即「没变」，不花取屏成本，且自带脏区）。这是唯一能绕开「每次取屏 65 ms」的路。
  4. 脏区块边长从 16 px 提到 32/64 px，降低合并与扫描常数。
- **不打算做的方向**：任何 GPU/硬件编码路径（与「绝不依赖 GPU」冲突）。

## 2. Desktop Duplication（DXGI）路径

- **现状（2026-12-12 定论：是环境限制，不是调用方式）**：实现完整（建 D3D11 设备 → 枚举
  adapter/output → `DuplicateOutput` → `AcquireNextFrame` → staging 纹理 `Map` → 拷 rows），
  **本机拿不到 duplication**：`DuplicateOutput` 在本机所有 (adapter, output) 组合上都失败。
- **判定依据（原始枚举见 `tools/dxgi_probe_out.txt`，脚本 `tools/dxgi_probe.py` 不依赖编译）**：
  1. 本机只有 1 个真 output，挂在 adapter 0 上，而 adapter 0 是
     `Microsoft Basic Render Driver`（`VendorId=0x1414`、`DeviceId=0x008C`、
     `Flags=0x2 DXGI_ADAPTER_FLAG_SOFTWARE`，显存 0）；adapter 1 是同一个软件适配器且
     `EnumOutputs(0)` 直接返回 `0x887A0002 DXGI_ERROR_NOT_FOUND`。也就是说**没有硬件 WDDM 显示
     适配器**，桌面由虚拟显示适配器提供（`Microsoft 基本显示适配器`，
     `Service=BasicDisplay`、`display.inf`、驱动日期 2006/6/21，即微软基本显示驱动，不带 3D）。
  2. 该 output 的 `GetDisplayModeList(B8G8R8A8)` 数量为 **0**，且只支持到 `IDXGIOutput2`
     （`IDXGIOutput3/4/5` 均 `E_NOINTERFACE`）—— 这是「不是真显示输出」的典型形态。
  3. 7 种设备组合（`NULL`/指定 adapter × `HARDWARE`/`WARP`/`UNKNOWN` × `BGRA`/无 flag ×
     单档/多档 feature level）在同一个 output 上一致返回 `0x887A0001 DXGI_ERROR_INVALID_CALL`；
     同一设备连试 5 次同样失败，换采集线程仍失败。**改参数没有任何一次能建起来**。
  4. 顺带确认调用方式本身没错：C 语义下「指定 adapter 却传 `HARDWARE`/`WARP` 档」确实是
     `E_INVALIDARG`（本机实测 `adapter0/HARDWARE` 与 `adapter0/WARP` 建设备就 `0x80070057`），
     规范做法是 `adapter + D3D_DRIVER_TYPE_UNKNOWN` —— 这条在本机**建设备成功**，但
     `DuplicateOutput` 仍是同一个 `DXGI_ERROR_INVALID_CALL`。
- **windows 0.58 与 Python ctypes 都会失败，只有错误码不同**：`selftest gpu` 连跑 5 次稳定报
  `duplicate output: 参数错误。 (0x80070057)`，而同一时刻 Python ctypes 精确复刻同一调用参数
  （FL 11_0 单档、`BGRA_SUPPORT`、`NULL` adapter）稳定拿到 `0x887A0001`。两者都是失败，
  结论不依赖具体码值；**Rust 侧那个 `0x80070057` 的来源没有查清**（见下「未查清」）。
- **已做（本次，@dxgi-capture）**：
  1. `DxgiSource::open` 改成**枚举全部 adapter/output、逐组合试 `DuplicateOutput`**，
     而不是只看 `adapter 0 / output 0`；第一个建起来的组合就用来采集（顺带修掉了
     「多显示器机器上只认 adapter 0 output 0」的隐患）。
  2. 失败信息**改成可诊断**：报出本机有几个 adapter/output、各自是什么、每个组合的错误码。
     实测输出（`selftest dxgi`，见下）把 adapter 名、`VendorId`、`Flags`、output 名、分辨率、
     `AttachedToDesktop` 与每个组合的 HRESULT 都写进 `dxgi_error=` 一行。
  3. 新增 `selftest dxgi`：只用现成的二进制就能打出上面那份枚举证据（不用编译、不用装工具）。
- **回退**：探测失败时打 `INFO gpu path unavailable, falling back to gdi software path reason=…`
  并改用 GDI；单测 `capture::tests::fallback_logs_and_uses_gdi` 覆盖该分支，`selftest gpu` 用注入
  失败探测复现了规定日志；新增单测 `dxgi_probe_error_names_the_adapter` 钉住「报错必须带 adapter」。
- **未做**：DXGI 路径的长稳验证（连续多小时、分辨率切换、会话锁定/解锁、
  `DXGI_ERROR_ACCESS_LOST` 后重建 duplication）。目前 `ACCESS_LOST` 会直接冒泡成采集错误并重试
  下一轮，没有重建 duplication 对象。**没有在真硬件/WDDM 机器上验证过这条路径能跑起来**。
- **未查清**：为什么仓库二进制报 `E_INVALIDARG(0x80070057)`、而 Python 复刻同一调用报
  `DXGI_ERROR_INVALID_CALL(0x887A0001)`。已排除：IID（用仓库依赖 windows-0.58 里的真值
  `{00CDDEA8-939B-4B83-A340-A685226666CC}`）、COM 套间（STA/MTA 都试过）、线程、feature level
  数组、device flag、adapter 参数。两者都失败，故不影响本条的结论；但下次在别的机器上再看到
  这个码时，别把它当成「语法错」。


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
- **已修：抢不到剪贴板会堵住整个会话约 30 秒**。`OpenClipboard(None)` 在别的进程占着剪贴板时会在调用线程里内部等约 30 秒才返回 `ERROR_TIMEOUT`（实测
  `read local clipboard failed error=… 由于超时时间已过 (0x800705B4)`），而两个调用点
  （`clip.rs` 的 `on_format_data_request` / `on_format_data_response`）跑在会话任务上、会话用的是
  `listener.rs:116` 的 `new_current_thread` 运行时。
  修法不是 `spawn_blocking` 也不是换多线程运行时（两者都不解决：`CliprdrBackend` 的回调是**同步**方法、
  必须当场回包，且同步阻塞调用不释放执行器），而是在 `win/clip_win.rs` 里自己定预算：
  `open_within_budget()` 以 10 ms 间隔重试，总预算 400 ms，到点立刻返回
  `clipboard busy: OpenClipboard timed out`。边界：真·被占用时的行为没有实测（见
  `docs/VERIFICATION.md` 第 13 条）。

## 6. NLA / CredSSP 的账号范围

### 已做

- **纯 TLS 路径改成真鉴权 + 默认拒绝**（`auth.rs` 的 `ServerAuth`，由 `nla::validator` 装配）。
  校验顺序（**互斥**，不叠加）：
  1. `auth.user` 非空 → **只比配置账号**（沿用原来的精确匹配；用户名按 ASCII 大小写不敏感比，
     域仍然精确、空域归一成 `None`，客户端侧的空域串也归一）。此时不再回落到本机校验：
     否则匹配失败会被本机校验的失败覆盖，日志会指向错的原因，而且等于拿没配过的账号去试一次
     真实登录；老部署（配了单一账号）的行为因此保持不变。
  2. `auth.user` 为空 → 只有 `auth.check_local_account = true` 时才走 `LogonUserW`
     （`logon::logon_check` → `win::account_win::logon_user`）对本机账号鉴权。
     默认 `false`：一台没配账号的机器不该对外表现为可尝试登录的入口。
  3. 上面都没过时，只有 `auth.allow_anonymous = true` 才放行，日志记 `anonymous login allowed by config`。
- **默认行为改严**：`auth.allow_anonymous` 默认 `false`、`auth.check_local_account` 默认 `false`。
  改动前「没配账号 = 不校验 = 信任任何完成 TLS 的客户端」，现在没配账号会默认拒绝。
- **失败原因分类**（`logon.rs` 的 `classify`，纯函数，任何平台可测）：
  `ERROR_LOGON_FAILURE` / `ERROR_ACCOUNT_LOCKED_OUT` / `ERROR_PASSWORD_EXPIRED` /
  `ERROR_PASSWORD_MUST_CHANGE` / `ERROR_ACCOUNT_DISABLED` / `ERROR_ACCOUNT_RESTRICTION` /
  `ERROR_INVALID_LOGON_HOURS` / `ERROR_LOGON_TYPE_NOT_GRANTED` /
  `ERROR_INVALID_LOGON_TYPE`，其余原样带 `Other(code)`。
  **锁定、过期、禁用不再混进「口令错」**：`classify(1909) != classify(1326)`，且有单测钉住。
- **限速接到新路径上**：`ServerAuth` 与连接层共用同一个 `Arc<LoginGuard>`（`Sessions::with_hub`
  里只建一次），接受即 `success`、拒绝即 `fail`，判定口径就是 `auth.max_fails` /
  `fail_window_sec` / `lock_sec`，没有新增一套计数。
- **NLA 启动期提示**：`nla.enabled` 时若 `auth.verify_local_account` 为真，用同一套分类校验
  配置账号（早失败）；无论是否校验都打一条 `nla enabled: credssp answers ntlm with the
  configured account only`，避免运维以为它认本机账号库。
- **NLA 之前对外完全不可用：凭据从来没被喂给 acceptor（已修）**。
  `RdpServer` 的 `creds` 初始化为 `None`（`ironrdp-server-0.13.0/src/server.rs:449`、构造 `:547`），
  builder 没有凭据入口，唯一入口是公开的 `set_credentials()`（同文件 `:1760`）。没人调它，
  acceptor 就报 `no credentials while doing credssp`（`ironrdp-acceptor-0.10.0/src/lib.rs:173`），
  第三方客户端（mstsc）实测即 `protocol: SecurityProtocol(HYBRID_EX)` 之后立刻
  `error=protocol error: connection: [no credentials while doing credssp]`。
  现在 `session.rs` 在 `run_connection` **之前**调 `server.set_credentials(nla::configured_account(&cfg))`。
  不走进事件循环（`ServerEvent::SetCredentials`）：那条路要先 `run()`，而 `run()` 在 `accept()`
  之后同一个任务里 `await run_connection`（`server.rs:970`），事件在 await 期间收不到，等于永远迟到。
- **登录失败计数只在凭据真被拒时记（已修）**：收尾原来写 `if ready { success } else { fail }`，
  而 `ready` 当时靠嗅探出站字节推断、TLS 下看不穿密文，于是每个被看门狗掐断的健康会话都记一次
  失败，正常用户连 5 次就被锁 5 分钟且成功不清零。现在判据是校验器自己的
  `ServerAuth::rejected()`（不依赖 `ready`）：被拒 → `fail(ip)`；走到可用 → `success(ip)`；
  看门狗超时/协议错误/空闲断开 → 不计失败，只打 `verdict=incomplete`。

### 仍受限（NLA 路径），证据见上一节的仓库证据

- **NLA（HYBRID）路径本来想接 SSPI accept 侧，结论是接不上**，证据：
  - `ironrdp-acceptor-0.10.0/src/credssp.rs:46` 的 `CredentialsProxyImpl<'a>` 是**私有**类型，
    只有 `credentials: &'a AuthIdentity` 一个字段；`:105` 的 `CredsspSequence::init` 是唯一构造
    入口，`:111` 直接 `CredentialsProxyImpl::new(creds)`，**没有任何注入自定义 CredentialsProxy
    的参数或 trait 对象**。`CredsspSequence` 本身是公有的，但字段私有、也没有 `new`，
    外部无法换掉里面的 proxy。
  - `:59` 的 `auth_data_by_user` 就是从预置 `AuthIdentity` 里掏口令，`sspi-0.23.0` 是纯 Rust NTLM
    （`credssp/mod.rs:42` 的 `CredentialsProxy` 拿到的就是明文口令），**不碰本机 SAM/AD**。
  - 上层 `ironrdp-server-0.13.0/src/server.rs:815` 用 `Acceptor::new(..., self.creds.clone())` 把
    配置账号喂给 acceptor，`:877` 的 Hybrid 分支自己调 `accept_credssp`，**这条链路没有可插的钩子**；
    `credssp.rs` 里也没有公开的 accept 侧 context 接口，只有 `CredSspServer::new` 这一个入口，
    而它要的就是一组 `AuthIdentity`。
- 因此 **喂进去凭据只解决了「有没有」，NTLM 应答的对手仍然是配置账号**：配置之外的账号即使在本机
  真实存在也过不了 NLA，配置账号的口令也必须与客户端输入一致。`auth.user` / `auth.password`
  在 NLA 下是**必需项**，缺了直接启动报错（错误文案已说明原因：acceptor 拿它做 NTLM 应答）。
- 改不动的条件：ironrdp 那一代（acceptor 0.10 / server 0.13 / connector 0.10）版本钉死，
  picky 冲突，不能靠升级依赖拿接缝；在 `crates/rusttsc-server/**` 范围内也没有绕过它的办法
  ——要让 NLA 认本机账号，只能等上游给出可注入的 CredentialsProxy，或本 crate 自己重写
  CredSSP accept 侧（工作量等于再实现一个 acceptor）。
- **客户端看到的错误文本仍然只是泛化的拒绝**：`CredentialValidator`（`ironrdp-server-0.13.0/
  src/server.rs:190`）只允许返回 `Accept/Reject`，拒绝路径固定发
  `ServerSetErrorInfoPdu(ServerDeniedConnection)`（同文件 `:1356`），没有携带原因的位置；
  纯 TLS 路径的细分原因（账号不存在 / 口令错 / 锁定 / 过期 / 禁用）落在**服务端 warn 日志**里
  （`credentials rejected: … win32=…`），不是线路上的文本。NLA 路径由 sspi 决定 NTSTATUS，
  本 crate 也改不了。
- **`auth.max_fails` 的计数口径**：`CredentialValidator::validate` 只拿到
  `Credentials { username, password, domain }`，**拿不到客户端来源 IP**。所以按来源 IP 的那份
  由会话层记（读 `ServerAuth::rejected()`），校验器另外记一个全局桶（键是 `IpAddr::UNSPECIFIED`）
  兜底；达到 `max_fails` 时两条都会触发，即**同时有全局限定**，比按 IP 更严。

### 已做的替代/落点

- 纯 TLS 路径已经能对**本机真实账号**鉴权（第 1 条），这是能在本 crate 范围内拿到的最大范围。
- `auth.verify_local_account` 保留，作用从「配置账号存在性校验」细化为「按错误码分类的启动期校验」，
  日志会写清是锁定还是口令错。
- 要全域账号鉴权（含 NLA）需要服务端 `AcquireCredentialsHandleW` / `AcceptSecurityContext`（SSPI）
  或上游可注入的 `CredentialsProxy`；本 crate 已把凭据决策集中到 `auth::ServerAuth`，
  将来换实现只动这一个文件。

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
- **补充（2026-12-13，第 23 条）**：现在「屏幕 DC 取不到画面」会先自动切到合成式采集
  （逐窗口 `PrintWindow` 拼整屏）。本机实测（无真实显示适配器）这条兜底能出真帧；
  **会话 0 / 锁屏下能不能出画面没有实测**，那两种环境里可能连可打印的窗口都没有。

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

## 15. 取屏成本按次计：变化探测已删除，行段回读与 DIB 段都没有收益

- **改动**：删掉 `GdiSource` 的变化探测（`probe_dc` / `probe_bmp` / `probe_base` / `probe_buf`、
  `grab_probe` / `probe_changed` / `retarget_probe`），`capture()` 回到「每帧一次整帧
  `BitBlt` + `GetDIBits`」，画面有没有变由 `Hub` 比一次整帧决定（`capture.rs:504`）。
- **测量方法**：本机不允许编译，所以取屏原语用 PowerShell + P/Invoke（`BitBlt` /
  `StretchBlt` / `GetDIBits` / `CreateDIBSection`）直接计时，同一台机器、同一个会话；
  Rust 侧的数字取自上一版 release 二进制（HEAD@8dd4101，即没有探测的那版）的 `selftest capture`。
- **原语（540x1170，两次独立运行，单位 ms）**：
  | 做法 | 第一次 | 第二次 |
  | --- | --- | --- |
  | 整帧 BitBlt | 31.040 | 35.379 |
  | 1/8 StretchBlt（探测） | 30.500 | 35.321 |
  | 单条 64 行带 BitBlt | 29.776 | 33.573 |
  | 19 条 64 行段全做 | 582.175 | 665.662 |
  | 整帧 GetDIBits | 1.655 | 1.320 |
  | 64 行带 GetDIBits | 0.046 | 0.042 |
  | DIB 段 BitBlt | 30.236 | 33.187 |
  | DIB 段指针直拷（`RtlMoveMemory`） | 1.442 | 1.296 |
  | 同字节数 `BlockCopy`（对照） | 0.288 | — |
- **Rust 侧对照**：`selftest capture`（1080x2340）：`capture_avg_ms=65.177`、
  `min 44.870`、`max 121.202`；`selftest pipeline` 的整链 `chain_cpu_ms_per_frame=47.65`。
- **结论**：
  1. 一次取屏的成本与面积基本无关（64 行的带 ≈ 整帧），所以「按脏区行段分段
     `GetDIBits`」不成立：19 段 BitBlt 比整帧慢 19 倍。
  2. `CreateDIBSection` + 指针直拷只能省下 `GetDIBits` 的 1.3~1.7 ms，占一次取屏的 4~5%，
     不值得为它引入裸指针生命周期管理。
  3. 1/8 探测省的是「写 1/64 + 回读 1/64」，但 `StretchBlt` 仍要读整个源区域，所以它的价格
     跟整帧取屏一样：无变化的帧省 2.1 ms（32.7→30.6），有变化的帧多花 30.5 ms（32.7→63.2）。
     交互场景下帧基本都是有变化的，净收益是负的。
- **口径说明**：本机显示器尺寸会在 540x1170 与 1080x2340 之间跳变（见第 12 条），
  所以 540x1170 的原语数字（31~35 ms）与 1080x2340 的 Rust 数字（65 ms）不能直接比。
  「成本按次计」这个结论只在同一尺寸内比较得出（同一轮里的整帧与单带几乎相等），
  两次独立运行都在各自尺寸内成立。
- **未实测**：删除后在真实会话里的 `capture_avg_ms` 与帧率（需要 CI 出包后跑
  `rusttsc-server selftest capture`，或连一次真实会话看日志）。

## 16. `codec.max_fps` / `codec.dirty_merge_ms` 之前不生效

- **改前的证据**：全 crate 只有 `session.rs` 读了 `profile.dirty_merge_ms`；
  `EncoderProfile::frame_interval()`（由 `codec.max_fps` 折算）与 `max_update_bytes`
  （由 `codec.max_update_kb` 折算）没有任何读取点，`grep -rn "frame_interval\|max_update_bytes"`
  只命中 `codec.rs` 自己。另外 `CodecCfg::dirty_merge_ms` 这个配置字段从头到尾没被读过——
  `profile()` 里用的是 `TierPolicy::dirty_merge_ms`。
- **已做**：新增 `EncoderProfile::send_gap()` = `max(帧间隔, 合并窗口)`，`Pump` 的 `min_gap`
  改用它（初始化与分辨率变化两处）。`codec.max_fps` 现在真的限制发帧上限。
- **本机的实测结论（重要）**：接上之后**本机行为不变**。抓屏一次 65 ms（1080x2340），
  采集线程的发帧节奏本来就低于 30 fps，`min_gap` 从 24 ms 提到 33 ms 不丢任何一帧。
  这是配置语义的修正，不是性能改进；真正的帧率上限是 `1 / 抓屏耗时`。
- **还没做**：`codec.max_update_kb` 仍未接（要按 KB 把一个大矩形切成多块 `BitmapUpdate`，
  改变线路形态，需要真机验证）；目前只有 `caps.max_request_size`（8 MB）在兜底。

## 17. 客户端要的桌面比本机大时不再放大

- **事实**：`request_initial_size` 之前按 `min_*`/`max_*` 夹紧后直接采纳客户端尺寸，
  客户端窗口大于本机桌面时会真的放大。`selftest pipeline` 实测双线性放大
  540x1170 → 1920x1080 是 33.171 / 37.921 ms/帧，同尺寸拷贝是 3.089 / 5.239 ms/帧；
  原始字节数从 2.53 MB 涨到 8.29 MB（3.3 倍）。
- **已做**：`honor_client_size = true` 时尺寸上限改成「本机桌面」（`min_*` 配置强制更大时除外），
  命中就按本机桌面发并打一条 `debug` 日志。
- **未验证（这次改动的唯一体验风险）**：客户端窗口比远端桌面大时会怎么画没有验证过。
  `crates/rusttsc-gui` 不在本次改动范围，有没有做本地放大没检查。

## 18. `selftest pipeline` 的脏区两项之前互相包含

- **改前**：`pipe_dirty_copy_avg_ms` 的计时循环里又跑了一遍 `diff_blocks` + `merge_blocks`，
  所以 6.268（diff）与 5.844（copy）不是两个独立成本，相加会重复算一次整帧扫描。
- **已做**：矩形先算一次，计时里只做「按矩形拼更新载荷」；链路的逐帧循环仍是
  diff + merge + copy（与 `Pump` 一致）。
- **顺带更正**：`docs/VERIFICATION.md:128` 说 `enc_seq_avg_ms` 是 20 次迭代的累加值，
  这条警告对当前实现已经过期（`avg_us` 除以了次数）。

## 19. 「空闲 0.31% 单核」只在采屏失败时成立

- **实测（2026-12-12，release 二进制 HEAD@8dd4101，1080x2340，采屏可用）**：
  `selftest idle --secs 5` →
  `idle_grabs=27`、`idle_grab_avg_ms=75.550`、`idle_cpu_ms=922`、`idle_cpu_pct_of_core=18.44`、
  `idle_working_set_mb=47.5`。
- **为什么和 `docs/VERIFICATION.md:108` 的 0.31% 差这么多**：那条是同机同代码在
  **采屏失败**时的读数——那时 `BitBlt` 返回 err=6，采集路径几十微秒就返回并
  `sleep(250ms)`（`capture.rs:495`），没有像素搬运，所以接近 0。
- **含义**：桌面可用时，空闲轮询本身就是成本：`idle_poll_ms=200` 下每次取屏 75 ms；
  一次变化还会把循环打回 `active_poll_ms=16` 的节奏并持续 `idle_after_ms=1500` 毫秒
  （每次仍是 75 ms），所以「静止桌面 + 偶尔有一个像素变」会稳定在十几个百分点。
- **可以调的方向（都已存在，不用改代码）**：`capture.idle_poll_ms`、
  `capture.deep_idle_poll_ms`、`capture.active_poll_ms`；或者走 DXGI（`AcquireNextFrame`
  超时即「没变」，不花取屏成本）。
- **还没做**：没有把空闲轮询改成事件驱动（WinEvent 钩子一类），因为本机测不了它的效果。

## 20. 编码成本的出处与拆解（第 14 条的续）

- **78 ms 那帧是哪一帧**：`docs/VERIFICATION.md:242-245` 的原始日志是
  `(count: 0)`=12 ms、`(count: 1)`=78 ms、`(count: 2)`=15 ms、`(count: 3)`=35 ms。
  `count` 是 ironrdp-server 宏内的静态计数器，从 0 开始，所以 78 ms 是**进程里第 2 次编码**，
  12/15/35 都在它后面；这 4 帧都落在会话开头。结论：12~78 ms 的上界是**冷帧**
  （首次分配、rayon 线程池启动、代码页还没热），稳态量级在 12~35 ms，不是每一帧都 78 ms。
- **已做（本次）**：`selftest encode` 增加两项：
  1. `enc_live_*`：抓一帧**真屏幕**（`--window 标题` 走窗口模式，桌面 BitBlt 在本机时好时坏）
     跑同一条分块路径，输出分块数、每块微秒、`enc_live_series_ms` 逐帧序列，
     用来把冷帧与稳态分开；
  2. 四段拆解：`rfx_encode_component` 内部就是 `dwt::encode` → `quantization::encode` →
     `subband_reconstruction::encode` → `rlgr::encode` 四个**公开**函数
     （`ironrdp-graphics-0.9.0/src/lib.rs:37-40`），自检现在按同样顺序各调一次并分别计时，
     输出 `enc_seq_dwt_ms` / `enc_seq_quant_ms` / `enc_seq_subband_ms` / `enc_seq_rlgr_ms`；
     旧的 `enc_seq_codec_ms` 保留为四段合计。
- **未实测**：上面这些新数字本机跑不出来（不允许编译），要 CI 出包后在目标机跑
  `rusttsc-server selftest encode --frames 30`。此前四段占比只能靠读代码推断，现在有现成入口。
- **同一个问题的另一条路（不需要改代码）**：`codec.rfx=false` + `codec.image_rfx=false` +
  `codec.nsc=false` 会把编码器落到原始位图（`NoneHandler` 只做行倒序拷贝）。第 14 条记的对照是
  1.897 ms 对 22.198 ms（640x1138），字节量 2.91 MB 对 95 KB。

## 21. 脏区路径的每帧分配（`RectScratch`）

- **改前**：`merge_blocks` 每次调用新建 3 个 `Vec`（`sorted` = `rects.to_vec()`、`rowband`、
  `out`），`diff_blocks` 每次调用新建 1 个。`Pump::run` 每帧调用两者，而 `Pump` 传的块边长是
  **16**（不是编码器的 64），所以 1080p 整屏变化时块列表是 1920/16 × ⌈1080/16⌉ = **8160 项**，
  每帧要新建 4 个 `Vec`、做两轮最多 8160 个 `Rect` 的拷贝、再加稳定排序自己申请的临时缓冲。
  这条属于 AGENTS.md「性能关键路径不许有堆分配」。
  （顺带纠正一个数：合并**之后**传给发送循环的矩形数在整屏变化时是 1，散布变化时最多是行带数
  ——1080p 最多 68 条。所以「每条矩形一个 `Vec`」那条循环的分配量是 1~几十次/帧，
  上千次拷贝的分配在 diff → merge 这条路里。）
- **已做**：`capture::RectScratch` 持有那四个 `Vec`，`Pump` 建一份跨帧复用容量；
  `diff_blocks` / `merge_blocks` 保留原签名，改成内部新建一份 scratch 的薄封装（自检与单测用）。
  **合并算法逐行未动**（排序 → 同行带相邻合并 → 列向纵向合并），语义判据两条：
  旧实现原样留在测试里当参照（`merge_blocks_reference`），
  `scratch_merge_matches_the_old_implementation` 用 128 组乱序随机输入逐项对比。
- **零分配的前提与例外**：`run_merge` 在序列已按排序键有序时**跳过排序**（稳定排序对已有序
  序列是恒等变换），而 `diff_blocks` 的输出正好是 `(y,h,x)` 有序的，所以稳态不分配。
  例外：输入无序时仍走一次稳定排序，而 std 的稳定排序自己会申请 n/2 的临时缓冲
  （`slice::sort_by_key` 的行为，本 crate 改不掉）。要消掉它只能换成不稳定排序或自写稳定排序，
  那会改变同键元素的相对顺序，超出「语义保持一致」的范围。
- **实测**（`cargo test -p rusttsc-server --lib -- --nocapture`，测试期的计数分配器
  `src/test_alloc.rs`，`lib.rs` 里 `#[cfg(test)] #[global_allocator]`，线程本地计数避免并行测试
  互相污染）：

  ```
  full_frame_reuse blocks=8160 first_allocs=20 again_allocs=0 caps=[8192, 8160, 128, 4]
  frame_reuse size=256x256 first_allocs=4 again_allocs=0 caps=[4, 4, 4, 4]
  merge_reuse blocks=256 first_allocs=4 again_allocs=0 caps=[0, 256, 8, 4]
  ```

  即：冷帧 20 次分配（四个缓冲按倍增扩容），**预热后同样规模的整帧 diff + merge 是 0 次分配**，
  四个缓冲容量不再变化。内存代价是这四份容量被会话长期持有，1080p 最坏情况
  (8192+8160+128+4) × 16 字节 ≈ **263 KB/会话**（原来是每帧临时分配、每帧释放）。
- **还没做（同一类问题的剩余部分，都在 `Pump::run`）**：
  1. `spans: Vec<(usize,usize,u32,u32,u32,u32)>` 每帧新建一次 → 1 次分配/帧；
  2. `frame_buf: Vec<u8>` 每帧 `Vec::new()` 后逐 `extend_from_slice`，整屏变化时按倍增扩容
     （1080p 约 20 次 realloc/帧）。要复用得换一套缓冲回收方式：`Bytes::from(frame_buf)`
     把所有权交给了 ironrdp，编码完成后才释放，泵这边同步拿不回来（`Bytes` 没有归还 `Vec`
     的接口）。
  这两条**没有实测数字**（需要跑真实会话），机制是从 `Vec` 的倍增扩容规则推的，不当作已证事实。

## 22. 配置项与实际行为不符的地方

分三类，别混：**已接上**、**暴露但未实现**、**只有默认值没有任何读取点**。
证据都是全 crate grep 的结果（`config.rs` 的定义与默认值不算「被读取」）。

| 配置项 | 状态 | 证据 |
| --- | --- | --- |
| `codec.max_fps` | **已接上**（第 16 条） | `EncoderProfile::send_gap()` 被 `Pump` 读；改前 `frame_interval()` 全 crate 零读取点 |
| `codec.dirty_merge_ms`（`CodecCfg` 的字段） | **没接上** | 合并窗口取的是 `TierPolicy::dirty_merge_ms`；`cfg.dirty_merge_ms` 只有定义与默认值，没有读取点 |
| `codec.max_update_kb` | **暴露但未实现** | 只在 `codec.rs` 里算成 `EncoderProfile::max_update_bytes`，而 `max_update_bytes` 全仓零读取点。要生效需要发送路径按字节预算真的切分更新块——那是行为变更（线路形态变了），不是清理。现在兜底的是 `caps.max_request_size`（8 MB） |
| `clip.files` | **暴露但未实现** | `ClipCfg::files`（默认 `false`）全仓零引用；文件剪贴板传输没做，`clip.rs` 的 `on_remote_file_list` 只记日志 |
| `clip.bitmap` | **暴露但未实现** | `ClipCfg::bitmap`（默认 `false`）同样零引用；`clip.rs` 只读 `self.cfg.text` 与 `self.cfg.enabled` |
| `capture.print_full_content`、`capture.scale`、`capture.honor_client_size`、`capture.idle_poll_ms`、`capture.deep_idle_poll_ms`、`capture.idle_after_ms`、`capture.active_poll_ms`、`auth.*`、`nla.*`、`tls.*`、`audio.enabled` | **已接上** | 各有一处以上真实读取点（`capture.*` 见第 15/16/19 条） |

**改这些之前要知道**：`Config` 是 `deny_unknown_fields` 的，删字段会让老配置文件直接报错，
所以上面「暴露但未实现」的三项要么补实现、要么在文档里标明无效，不能悄悄删。

## 23. 合成式全桌面采集（无屏幕表面时的兜底）

- **背景（2026-12-13 实测）**：本机没有真实显示适配器（只有 `Microsoft 基本显示适配器`，
  `Microsoft Basic Render Driver`），**「屏幕 DC 作为 BitBlt 源」一律失败**：纯 Python ctypes
  复刻同样调用得到 `err=6`（`BitBlt(screen DC) → false/6`，100x100 小块、`CreateDIBSection`、
  `GetDC(GetDesktopWindow)`、`CreateDCW("DISPLAY")` 全部一样），但**内存位图之间一切正常**、
  `PrintWindow` 对普通窗口正常（`Progman` ret=1）。本机 `selftest capture` 的改前证据：
  `ERROR capture error: bitblt/printwindow failed: err=6 adv=1728x1080 buf=1728x1080 mem_valid=true
  src_valid=true window=false`，退出码 1。
- **已做（本次，@capture-fix）**：新增 `CompositeSource`
  （`src/win/capture_win.rs`，后端名 `gdi-composite`）。做法与约束：
  1. `EnumWindows` 给的是 z-order **顶 → 底**，绘制列表存成**反序**（底 → 顶）；逐个
     `PrintWindow` 到单窗口暂存位图，再按 `GetWindowRect` 的落点 `BitBlt` 进整屏画布。
     后画的盖住先画的，对非透明窗口成立，这是方案能拼出正确画面的前提。
  2. 窗口部分出屏时用 `clip_put` 把目标矩形夹紧到画布，源偏移让开屏外部分；最大化窗口的
     外框本来就比屏幕大 8 px（DWM 不可见边框），这条夹紧是必须的。
     不用 `DWMWA_EXTENDED_FRAME_BOUNDS` 定位：`PrintWindow` 的绘制原点就是 `GetWindowRect`
     外框左上角，扩展边框是内缩后的可见框，拿它定位会让内容整体错开几像素；DWM 属性只用来
     过滤 cloaked 窗口。
  3. 跳过规则：不可见、空标题、`WS_EX_TOOLWINDOW`、零/负尺寸、完全在画布外、cloaked、
     面积小于画布千分之二、超出单帧上限（24 个，按面积取大的），以及 `PrintWindow` 返回 0 的
     窗口（标死到下一次重建，不中断整帧）。单帧画不出任何窗口时返回 `Err`（不假装出画面）。
  4. 列表缓存：每帧只做一次「只列句柄」的廉价枚举比对（数量 + 句柄序列签名），句柄序列变了或
     每 60 帧强制重建一次；标题、扩展样式、cloaked、覆盖判断都只在重建时做。热路径零分配
     （画布、单窗口位图、回读缓冲、两个 `Vec` 都跨帧复用，位图只增不减）。
  5. **完全被更高层窗口盖住的窗口不画**（GDI 区域差集 `RGN_DIFF` 判空，见 `mark_covered`）。
     这是最大的一笔成本优化：一个满屏窗口盖住一切时，单帧只 `PrintWindow` 1 个窗口。
- **兜底切换**（`src/capture.rs`）：`CompositeSwitch` 数「连续失败」，到 3 次打一条带 err 的
  INFO（`configured capture path kept failing, switching to window composition`，含
  `backend=gdi-composite width=1728 height=1080`）并**就地替换后端**、同一帧立刻用新后端再抓一次；
  只切一次、不自动切回；合成式自己连败 120 次后标记放弃（只重试、不再重建后端），
  两个阈值都只对连续失败计数、成功即清零。`Hub::open` 时记录的后端名改成可更新
  （`Mutex<&'static str>`），换源后 `hub_report`/日志里看到的就是真实后端。
- **占位帧口径改了**：那条 `sent one placeholder frame` 现在只在**一次真帧都没抓到过**时发一次
  （`ever_ok` 门控）；一旦抓到过真帧（含兜底切换后的合成帧）就再也不发占位帧，失败只按
  40 次节流告警。改前是「每次失败从头开始都发一条」。
- **实测（2026-12-13，release，本机 1728x1080，无 GPU）**：
  - 改后 `selftest capture --frames 10`：`capture_backend=gdi-composite`、
    `capture_backend_initial=gdi`、`capture_switched=1`、`capture_ok=8`、`capture_failures=2`
    （前两帧是配置路径的失败）、`capture_avg_ms=64.401`、`min 45.340`、`max 99.259`，
    逐帧 `capture_series_ms=0.1,0.0,99.3,61.0,61.0,66.1,45.3,58.9,61.5,62.1`，退出码 0。
  - 覆盖优化前（同一台机、同一帧内容）：`capture_avg_ms=152.677`、`min 120.577`、`max 239.431`。
  - `selftest idle --secs 8`（走 `Hub` 采集线程的真实路径）：`idle_grabs=6`、
    `idle_published=3`、`idle_grab_avg_ms=112.480`（覆盖优化前的二进制）、
    `idle_cpu_pct_of_core=1.55`，且**没有**出现占位帧告警。
  - **独立交叉验证**（不看图，逐像素比）：另写一份不共享代码的 C# 探测（`tools/scratch/
    probe_composite.cs`），用同样的过滤条件重新枚举窗口、各自单独 `PrintWindow`，再和 Rust
    导出的 BMP(`tools/scratch/composite_probe.bmp`) 对应区域逐像素比：顶层满屏窗口
    （本机是最大化的浏览器，外框 `(-8,-8,1744x1056)`）在自己位置上 **97.81% 像素完全相同**
    （剩下 2% 是浏览器动画/光标在两次抓取之间变了）；被它盖住的另两个窗口匹配率 0.00%，
    即画面上显示的是上层窗口 —— 落点（含 8 px 夹紧）与绘制顺序都对。
- **未验证 / 已知边界**：
  1. **有真实显示适配器的机器上 BitBlt 桌面路径是否正常，本机测不了**（本机只有基本显示适配器，
     这条路径在本机必然 err=6）。合成路径只是兜底，不改变主路径行为。
  2. **没有连真实 RDP 客户端看过画面**：`rusttsc-client` 还是空壳，本机也没有可自动化的客户端，
     所以「合成帧经编码→线路→客户端上屏」这一段没验证；本轮证据到「帧内容正确」为止。
  3. 空标题窗口一律跳过，代价是**任务栏（`Shell_TrayWnd`，标题为空）不会出现在合成画面里**。
     这是既定规则（空标题多半是不可见辅助窗口），要改的话得换成更细的判据。
  4. 多显示器仍然只采主显示器（与第 3 条一致）。
  5. 单个窗口挂死会拖住整帧：`PrintWindow` 内部走 SendMessage，没有超时参数。
  6. 覆盖判断与单帧上限都是**重建时**算的，窗口移动/改大小后最多 60 帧沿用旧判断
     （句柄序列变化会立刻触发重建，z-order 切换属于这一类）。
  7. 锁屏/会话 0 下合成路径能不能出画面没有实测（那两种环境里可能连可打印的窗口都没有）。
  8. `capture.window_title` 指定的窗口路径失败时也会兜底切到整桌面合成，此时合成画布
     （桌面尺寸）比会话帧（窗口尺寸）大，按左上角裁剪——这条路径没有真机验证。
