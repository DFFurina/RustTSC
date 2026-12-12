# 第三方客户端兼容性验证：mstsc ↔ 自研服务端

本文件记录**实测输出**。没测的一律写进最后一节「未验证」，不拿推断填空。
状态用三种：**已验证**（有命令、有输出、输出能支撑结论）／**部分验证**／**未验证**。
复现命令写在每节里。原始日志一律照抄，不修饰。

## 0. 结论摘要

| 路径 | 结果 | 关键证据 |
| --- | --- | --- |
| `tls.enabled=false`（PROTOCOL_RDP） | **不可用**：mstsc 在收到 X.224 CC 后 255 ms 断开 | §3 日志：`Response { protocol: SecurityProtocol(0x0) }` 然后 10054 |
| TLS，无 NLA | **连得上、跑得动、但 15 s（或 31 s）后被服务端自己掐断** | §4／§5：连接序列 15 个阶段全部走完，`elapsed_ms=15014 ready=false` → `handshake timeout` |
| `nla.enabled=true`（HYBRID_EX） | **不可用**：服务端 `[no credentials while doing credssp]` | §6 日志 |
| 画面 | **没有拿到 mstsc 的画面像素证据**（见 §7，明说没有） | 会话窗口与 6 个子窗口 PrintWindow/BitBlt 全 0 |

**总判断：目前没有任何一条路径能让第三方客户端完成一次可用会话。** 三条路径的失败都在服务端一侧，
不是 mstsc 挑食；每条都有可定位的根因（§8）。

## 1. 环境与二进制（自己核实过，与任务描述有出入的地方写在下面）

| 项 | 实测 |
| --- | --- |
| 系统 | Windows Server 2019，`10.0.17763.1`，进程为 High Mandatory Level（已提权），有交互桌面 |
| mstsc | `C:\Windows\System32\mstsc.exe`，3,690,496 B，`CF7882E388852EB0D62C4B5B40832947D18DAFCA4D2503BB30C4C8AE53A65647`，版本 `10.0.17763.1 (WinBuild.160101.0800)` |
| 服务端二进制 | `D:\rusttsc-ci3\target\x86_64-pc-windows-msvc\release\rusttsc-server.exe`，8,522,752 B，`6D57385003B31B892A3AA079CA5DD43E859C553373A0F64A9675625B69362C9D`，mtime 2026-12-12 07:47:59，`rusttsc-server 0.1.0` |
| 第三方客户端 | 本机没有 `wfreerdp` / `xfreerdp`（`Get-Command` 计数 0），按任务要求跳过，没有去装 |
| 桌面分辨率 | 1080x2340（server 侧窗口采集报 1239x647 → 之后 1096x1061，是 PrintWindow 目标窗口的物理尺寸随会话 DPI 变化） |

两处与任务描述不符，按实测记录：

1. **`samples/mstsc.exe` 与 `samples/README.md` 对不上。** README 记 `mstsc.exe` 3,690,496 B /
   `7E29BEEF…C16E`；实测 `samples/mstsc.exe` 是 **1,523,712 B / `7E29BEEF…C16E`**，
   而 3,690,496 B 那份是 `C:\Windows\System32\mstsc.exe`（哈希 `CF7882E3…5647`）。
   即 README 的体积来自 System32、哈希来自 samples，两者不是同一个文件。本次测试**只用 System32 那份**。
2. **没有从 CI 重新下载二进制。** `gh run list` 显示最近一次成功 run 是 `48910082448`
   （`e7c70ebe…`），当前 HEAD 的 run `48913393294` 还在跑、`48912239229` 是 cancelled。
   因此**这份 ci3 二进制对应的 commit 我没能确认**，请用上面的 SHA256 核对。

服务端配置（临时文件，测完已删）关键项：`bind=127.0.0.1`、`port=39990`、
`auth.user=probe`／`auth.password=Pw39990probe`、`capture.window_title=RUSTTSC_CAP_TARGET`
（专门起的一个 cmd 窗口，走 PrintWindow 路径）、`capture.backend=gdi`。

```powershell
# 采集目标窗口（窗口模式唯一稳定，见 docs/VERIFICATION.md §10）
Start-Process cmd.exe -ArgumentList '/c','start "RUSTTSC_CAP_TARGET" cmd /k "cls & color 1E & echo RUSTTSC-COMPAT-MARKER & dir C:\Windows\System32"'
# 服务端
rusttsc-server.exe --config <cfg>.json --foreground --log-level debug --log-file <log>
# 客户端
mstsc /v:127.0.0.1:39990
```

## 2. 实验 A：关 TLS（`tls.enabled=false`, `nla.enabled=false`）

mstsc 前台起、给足 15 s，服务端日志全文如下（未删行）：

```
INFO listening local=127.0.0.1:39990
INFO foreground server started local=127.0.0.1:39990 startup_ms=8
INFO session accepted peer=127.0.0.1:53189
DEBUG Wait for PDU connector.state=InitiationWaitRequest hint=X224Hint
DEBUG ConnectionRequest { nego_data: None, flags: RequestFlags(0x0), protocol: SecurityProtocol(SSL | HYBRID | HYBRID_EX) }
DEBUG Response { flags: ResponseFlags(EXTENDED_CLIENT_DATA_SUPPORTED), protocol: SecurityProtocol(0x0) }
DEBUG  requested_protocol=SecurityProtocol(SSL | HYBRID | HYBRID_EX)
DEBUG Wait for PDU connector.state=BasicSettingsWaitInitial hint=X224Hint
INFO session closed peer=127.0.0.1:53189 elapsed_ms=255 ready=false frames=0 bytes=0
DEBUG session ended with error peer=127.0.0.1:53189 error=protocol error: connection: failed to accept client during finalize: [read frame by hint] custom error: 远程主机强迫关闭了一个现有的连接。 (os error 10054)
```

判定：mstsc 只 offer `SSL | HYBRID | HYBRID_EX`，服务端回了它**没 offer 过的** `0x0`（标准 RDP 安全），
客户端 255 ms 内 RST。**这不是服务端 bug**——按 MS-RDPBCGR 2.2.1.4.1，服务端只能从客户端 offer 的集合里选，
选未 offer 的值是协议违规。**结论：`tls.enabled=false` 的服务端 mstsc 永远连不上**，
这条路径对第三方客户端等于不存在（自研客户端能连是因为它接受 `0x0`）。

## 3. 实验 B：TLS（证书导入本机受信任根），无 NLA

证书处理用的是**导入根证书**这条：服务端第一遍启动生成 `certs\server.crt`（`tls.rs:98-105` 的默认 SAN 就含
`127.0.0.1`，不需要额外配），然后

```powershell
certutil -addstore -f Root <cfg 目录>\certs\server.crt   # 成功后 mstsc 全程无证书告警
```

导入理由：mstsc 对「自动检测」的服务端身份校验策略是「连不上就降级为警告」，但告警对话框会拦住自动化；
把自签证书放进 `LocalMachine\Root` 后 TLS 一路无弹窗，且能证明 `tls.cert`/SAN 是能被第三方栈接受的。
（关 TLS 那条路已在 §2 判死，所以这里是唯一可用的证书方案。测完已 `certutil -delstore Root` 移除。）

```
INFO tls certificate generated path=...\certs\server.crt sha256=c1c275a74626b927c8e1342dfd88370897e5b5467de218f6c0cfa3775bfce3bd
INFO listening local=127.0.0.1:39990
INFO session accepted peer=127.0.0.1:53240
DEBUG ConnectionRequest { nego_data: None, flags: RequestFlags(0x0), protocol: SecurityProtocol(SSL | HYBRID | HYBRID_EX) }
DEBUG Response { flags: ResponseFlags(EXTENDED_CLIENT_DATA_SUPPORTED), protocol: SecurityProtocol(SSL) }
DEBUG Wait for PDU connector.state=BasicSettingsWaitInitial hint=X224Hint
INFO session closed peer=127.0.0.1:53240 elapsed_ms=563 ready=false frames=0 bytes=0
DEBUG session ended with error peer=127.0.0.1:53240 error=protocol error: connection: failed to accept client during finalize: [decode error] decode error: [<ironrdp_pdu::gcc::core_data::client::ClientCoreData as ironrdp_core::decode::Decode<'_>>::decode::{{closure}}] invalid `keyboardType`: invalid keyboard type
```

这一条是**只出现过一次**的解码失败（§9 单独分析，之后 7 次直连都没复现）；同一份二进制的后续连接全部走通：

```
INFO session accepted peer=127.0.0.1:53629
DEBUG Wait for PDU connector.state=InitiationWaitRequest hint=X224Hint
DEBUG Wait for PDU connector.state=BasicSettingsWaitInitial hint=X224Hint
DEBUG Wait for PDU connector.state=ChannelConnection hint=X224Hint        (×10)
DEBUG Wait for PDU connector.state=SecureSettingsExchange hint=X224Hint
DEBUG Wait for PDU connector.state=CapabilitiesWaitConfirm hint=X224Hint
DEBUG Wait for PDU connector.state=ConnectionFinalization hint=X224Hint   (×3)
DEBUG Wait for PDU connector.state=ConnectionFinalization hint=RdpHint
INFO session closed peer=127.0.0.1:53629 elapsed_ms=3635 ready=true frames=6 bytes=53913600
```

即 X.224 → MCS Connect → Channel Join → 安全交换 → 能力协商 → Connection Finalization **全部通过**，
`Starting client loop` 之后 mstsc 已经在收数据。**mstsc 能连上自研服务端**——这是本次验证唯一的好消息。

## 4. 明文证据：mstsc 发给服务端的到底是什么

为了拿到 TLS 里的明文，做了一次中间人：用**服务端自己的证书**终止 mstsc 的 TLS，再用 TLS 转给真服务端，
两个方向都记明文（`tls-relay.js`，Node 26 的 `tls.TLSSocket` / `tls.connect({socket})`）。
两个方向的 X.224 与后续报文原样转发。

```
01:32:31.806 S->C x224 19B 030000130ed000000000000201080001000000
01:32:31.823 relay<->server TLS up TLSv1.3
01:32:31.825 mstsc<->relay TLS up TLSv1.2
01:32:31.864 C->S plaintext 462B 030001ce02f0807f658201c20401010401010101ff3019020122020102...
   [plaintext to server] ClientCoreData@132 version=0x8000b desktop=1080x2340 colorDepth=0xca01 sas=0xaa03 keyboardLayout=0x804 clientBuild=17763 keyboardType=4 subType=0 fkeys=12
```

（mstsc 只谈 TLS 1.2——本机 schannel 没开 TLS 1.3；服务端 rustls 与它协商到的是 TLS 1.2。）

字段逐项（用 `0xCA01`(colorDepth) + `0xAA03`(SASSequence) 当锚点定位，Client Core Data 起点 132）：

| 字段 | 值 | 说明 |
| --- | --- | --- |
| version | `0x0008000b` | RDP 10 |
| desktopWidth x Height | 1080 x 2340 | 与本机桌面一致 |
| colorDepth | `0xCA01` | 8 bpp |
| secAccessSequence | `0xAA03` | RNS_UD_SAS_DEL |
| keyboardLayout | `0x00000804` | 简体中文 |
| clientBuild | 17763 | 与本机 build 一致 |
| clientName | `SER968835047108` | 本机名 |
| **keyboardType** | **4** | IBM enhanced，**合法值** |
| keyboardSubType / keyboardFunctionKey | 0 / 12 | |
| Client Core Data 声明长度 | 234 | 132 + 102 字节可选数据 |

两个版本对照：服务端 CC 带 `EXTENDED_CLIENT_DATA_SUPPORTED` 时 mstsc 发 462 B 的 Connect Initial；
不带（用假服务端测的 `flags=0x00`）时发 446 B，多出来的 16 B 在尾部可选数据里，
**keyboardType 的位置与取值两边都一样（132 / 4）**。

服务端侧同一次连接（经中间人）走到：

```
DEBUG Got DVC Create Response PDU: ... channel_id: 1, creation_status: CreationStatus(0)
DEBUG cliprdr capabilities negotiated
DEBUG Clipboard virtual channel initialized
WARN Encoding bitmap took 31 ms! (count: 7)
INFO session closed peer=127.0.0.1:53574 elapsed_ms=11582 ready=false frames=1 bytes=8985600
```

## 5. 实验 D：会话被服务端自己掐断（两条根因分开验证）

**开剪贴板**（默认配置），时间戳是轮询日志文件时的墙上时间：

```
t=2.13  INFO session accepted peer=127.0.0.1:53751
t=2.14  DEBUG Wait for PDU connector.state=BasicSettingsWaitInitial hint=X224Hint
t=2.14  DEBUG Wait for PDU connector.state=ChannelConnection hint=X224Hint       (×10)
t=2.14  DEBUG Wait for PDU connector.state=SecureSettingsExchange hint=X224Hint
t=2.55  DEBUG Wait for PDU connector.state=CapabilitiesWaitConfirm hint=X224Hint
t=2.55  DEBUG Wait for PDU connector.state=ConnectionFinalization hint=RdpHint
        ← 中间 30.7 秒一条日志都没有
t=33.27 WARN read local clipboard failed error=clipboard error: GetClipboardData: 由于超时时间已过，该操作返回。 (0x800705B4)
t=33.27 WARN handshake deadline exceeded before ready peer=127.0.0.1:53751
t=33.27 INFO session closed peer=127.0.0.1:53751 elapsed_ms=31038 ready=false frames=1 bytes=10108800
t=33.28 DEBUG session ended with error peer=127.0.0.1:53751 error=protocol error: handshake timeout
```

**关剪贴板**（`clip.enabled=false`，其他不变），会话在 15.0 s 被杀：

```
t=2.55  DEBUG Wait for PDU connector.state=ConnectionFinalization hint=RdpHint
t=2.55  DEBUG Starting client loop
t=16.93 WARN handshake deadline exceeded before ready peer=127.0.0.1:53786
t=16.93 INFO session closed peer=127.0.0.1:53786 elapsed_ms=15014 ready=false frames=1 bytes=10108800
t=16.93 DEBUG session ended with error peer=127.0.0.1:53786 error=protocol error: handshake timeout
```

判定：连接序列在 2.55 s 就走完了（`Starting client loop`），会话是健康的，**是服务端在
`handshake_timeout_sec`（配置 15）到期时把它当成「握手没完成」掐掉的**。关剪贴板后断开时间正好回到 15 s，
说明剪贴板那条阻塞把同一个看门狗从 15 s 推迟到了 31 s。

`ready` 在 TLS 下还是个**随机值**：同一份配置连 4 次，`ready` 依次是 `false / true / false / false`：

```
INFO session closed peer=127.0.0.1:53825 elapsed_ms=1907 ready=false frames=1 bytes=10108800
INFO session closed peer=127.0.0.1:53828 elapsed_ms=1789 ready=true  frames=2 bytes=20217600
INFO session closed peer=127.0.0.1:53835 elapsed_ms=1823 ready=false frames=3 bytes=30326400
INFO session closed peer=127.0.0.1:53836 elapsed_ms=1800 ready=false frames=4 bytes=40435200
```

mstsc 侧看到的（UIAutomation 读到的对话框正文，`#32770`「远程桌面连接」）：

```
你的远程桌面服务会话已结束。
到远程计算机的连接已丢失，可能是因为网络连接问题。请尝试重新连接到远程计算机。如果问题仍然存在，请联系网络管理员或技术支持。
```

## 6. 实验 F：NLA（`nla.enabled=true`）

```
INFO session accepted peer=127.0.0.1:53888
DEBUG ConnectionRequest { nego_data: None, flags: RequestFlags(0x0), protocol: SecurityProtocol(SSL | HYBRID | HYBRID_EX) }
DEBUG Response { flags: ResponseFlags(EXTENDED_CLIENT_DATA_SUPPORTED), protocol: SecurityProtocol(HYBRID_EX) }
INFO session closed peer=127.0.0.1:53888 elapsed_ms=48 ready=false frames=0 bytes=0
DEBUG session ended with error peer=127.0.0.1:53888 error=protocol error: connection: [no credentials while doing credssp] general error
INFO session accepted peer=127.0.0.1:53889
DEBUG ConnectionRequest { nego_data: Some(Cookie(Cookie("probe"))), flags: RequestFlags(0x0), protocol: SecurityProtocol(SSL) }
DEBUG Failure { code: FailureCode(5) }
INFO session closed peer=127.0.0.1:53889 elapsed_ms=0 ready=false frames=0 bytes=0
DEBUG session ended with error peer=127.0.0.1:53889 error=protocol error: connection: accept_begin failed: [security protocol mismatch] reason: server requires SecurityProtocol(HYBRID | HYBRID_EX) but client only offered SecurityProtocol(SSL)
```

mstsc 侧：`此计算机无法连接到远程计算机。请尝试重新连接。如果问题仍然存在，请联系远程计算机的所有者或网络管理员。`

细节：第二次连接里 mstsc 的 X.224 请求带了 `Cookie: mstshash=probe`（`cmdkey` 里存的账号），
而且**退回了只 offer SSL**——即 NLA 失败后 mstsc 的重试不再谈 CredSSP，服务端又因为「要求 HYBRID」把它拒了。

## 7. 画面：**没有拿到像素证据，明说没有**

留住一个已连上的 mstsc，逐个窗口抓像素（PrintWindow 带 `PW_RENDERFULLCONTENT` 与不带两种旗标、以及
`BitBlt(GetWindowDC)`）：

| 窗口 | 类 | 尺寸 | PrintWindow | BitBlt |
| --- | --- | --- | --- | --- |
| 会话顶层 | `TscShellContainerClass` | 540x1170 | ok=1，全 0 | ok=1，全 0 |
| 子窗口 ×6 | `TscShellAxHostClass` / `ATL:…` / `UIMainClass` / `UIContainerClass` / `OPContainerClass` / `OPWindowClass` | 540x1170 | ok=1，全 0 | ok=1，全 0 |
| 对照：mstsc 自己的对话框 | `#32770` | 540x169 | 95.5% 非零、colored=7366 | 97.6% 非零、colored=36873 |

同一个脚本能抓到对话框（连文字图标都在），**抓 mstsc 的绘制窗口（含 Output Painter 的 `OPWindowClass`）却全是 0**，
这与 `docs/VERIFICATION.md` §10 记的本机「桌面级 BitBlt err=6」是同一类限制：这台机器上拿不到这个会话的显示像素。
所以**画面有没有显示出来，本次没有直接证据**。

有的只有间接证据（都标为**推断**，不是实测像素）：
- 服务端确实编码并下发了位图：每个会话 `frames` 增量 1、`bytes` 增量约 8.99 MB（见 §8 的观测陷阱说明）；
- 客户端没有报协议错误（mstsc 一直保持连接，直到服务端自己掐断才弹「会话已结束」）；
- mstsc 在会话里持续发输入（中间人抓到大量 FastPath 输入 PDU，如 `2816010f012a0136011d031d010f01380138010f0338010f`）。

## 8. 根因清单（按影响排序，都带 file:line）

### F1（阻断）TLS 下 `SeqTrace.ready` 不可信 → 每个会话都被握手看门狗杀死

- `crates/rusttsc-server/src/handshake.rs:189-235` `classify()` 只认**明文**：TPKT 首字节 `0x03`、
  X.224 CC 判据 `body[1] == 0xd0`。TLS 打开后 `Tap` 看到的是密文（首字节 `0x16`/`0x17`），
  走到 FastPath 分支，把 `0x16 0x03` 当成 2 字节长度 → 每 5632 字节切一块，`Stage::X224Cc` 永远不出现；
- `handshake.rs:97-110` `handshake_seen()` 要求出现过 `X224Cc`，于是 `ready` 永远为 false；
  偶尔密文里撞出「像 TPKT X.224 CC」的字节片段，`ready` 就变成 true（§5 的 `false/true/false/false` 就是这个）；
- `crates/rusttsc-server/src/session.rs:238-247` 用 `ready` 决定 `guard.success`/`guard.fail`；
  `session.rs:282-301` 的 `handshake_watchdog` 只有在 `ready` 为真时才 `pending` 掉自己，
  否则在 `handshake_timeout_sec` 到期时返回 → `Err(protocol error: handshake timeout)` → 会话被掐（§5 实测）。

建议方向：TLS 路径不要用出站明文 Tap 判 ready（把 ready 的判据换成连接序列最后一个状态的完成事件，
或把 Tap 移到 TLS 之内），并且看门狗只用于「连协议都没谈完」的连接。

### F2（阻断／放大）本地剪贴板读同步阻塞会话任务约 30 s

- `crates/rusttsc-server/src/clip.rs:186` `crate::clip::read_text()` → `src/win/clip_win.rs:33`
  `GetClipboardData`；这条路径由 `on_format_data_request`（`clip.rs:178-210`）**在会话任务里同步调用**，
  整个 crate 里没有 `spawn_blocking`/`block_in_place`；
- 实测该调用在这台机器上阻塞约 30 s 后返回 `0x800705B4`（ERROR_TIMEOUT）：
  `WARN read local clipboard failed error=clipboard error: GetClipboardData: 由于超时时间已过，该操作返回。 (0x800705B4)`；
- 会话跑在 `new_current_thread` 运行时（`listener.rs:113-126`），阻塞期间**整个会话停摆**
  （§5 里 30.7 s 没有任何日志），连带画面停 30 s、看门狗被推迟到 31 s。

建议方向：剪贴板读取挪到阻塞线程池（或加超时 + 独立线程），别在会话任务里调 Win32。

### F3（阻断）NLA／CredSSP 从来没被喂过凭据

- `crates/rusttsc-server/src/nla.rs:29-39` 强制要求 `auth.user` + `auth.password`，
  `nla.rs:59-62` 还会打一条 `nla enabled: credssp answers ntlm with the configured account only`；
- 但凭据只被用在**配置检查**上：`crates/rusttsc-server/src/tls.rs:39-43` 的 `acceptor()` 只做
  `TlsIdentityCtx::make_acceptor()`，`session.rs:215-217` 只调 `server.set_credential_validator(...)`，
  而 `nla.rs:72-75` 在 NLA 打开时**恰好返回 `None`**（validator 让位给 CredSSP）；
- 依赖侧证据：`ironrdp-server-0.13.0/src/server.rs:449` 的 `creds: Option<Credentials>` 字段
  （`server.rs:547` 初始化为 `None`，`server.rs:815` 交给 `Acceptor::new(..., self.creds.clone())`），
  注释 `server.rs:580`「Not used for CredSSP/Hybrid connections (those use **pre-loaded credentials**)」，
  设置入口是 `ServerEvent::SetCredentials` / `set_credentials`（`server.rs:949-950`、`1109-1110`）；
- 于是 `ironrdp-acceptor-0.10.0/src/lib.rs:170-173` 命中
  `.ok_or_else(|| general_err!("no credentials while doing credssp"))` —— §6 的报错原文。
- 注意：这与 `docs/VERIFICATION.md` §9「NLA 分支维持用配置账号应答 NTLM」的描述**不一致**，
  在当前依赖代（ironrdp-server 0.13 / ironrdp-acceptor 0.10）下凭据压根没到 acceptor。
  修法看起来是把配置账号通过 `set_credentials` 塞进 `RdpServer`（不是无法修的上游硬边界）。

### F4（连带）每个 TLS 会话都被记成一次登录失败 → 会把客户端 IP 锁掉

- `session.rs:243-247`：`ready` 为假时 `guard.fail(ip)`，而 TLS 下 `ready` 基本为假（F1）；
- 实测（`max_fails=2`、`lock_sec=60`，4 次短连接）：

```
INFO session accepted peer=127.0.0.1:53825
INFO session closed peer=127.0.0.1:53825 elapsed_ms=1907 ready=false
INFO session closed peer=127.0.0.1:53828 elapsed_ms=1789 ready=true
INFO session closed peer=127.0.0.1:53835 elapsed_ms=1823 ready=false
WARN login locked ip=127.0.0.1 fails=2 lock_sec=60
INFO session closed peer=127.0.0.1:53836 elapsed_ms=1800 ready=false
```

默认 `max_fails=5`／`lock_sec=300`，即**正常用户连 5 次就会被锁 5 分钟**，而且他一辈子登录不上（成功也不会清零）。
F1 修掉后这条自然消失。

### F5（观测陷阱，不是 bug）`frames=` / `bytes=` 是**进程累计**，不是本次会话

- `crates/rusttsc-server/src/codec.rs:87-110` 的 `CodecStats` 是全局一份
  （`session.rs:86` 只 `Arc::new` 一次，所有会话共用），`session.rs:248-256` 的 `session closed` 打的是
  `snap.frames`/`snap.bytes` 累计值。所以**「日志里 `frames=` 非 0」不能证明这一条会话发了帧**——
  要用相邻两条 `session closed` 的差值。本次实测每条会话增量是 1 帧，`bytes` 增量 8,985,600（clip 关时 10,108,800）。
- 另外：1080×2340×4 = **10,108,800**，与单帧 `bytes` 完全相等，说明首帧很可能是**整屏裸位图**；
  同一批日志里还有 `WARN Encoding bitmap took 31 ms!` / `53 ms`。这属于性能问题，不是本次兼容性任务的范围，
  但数值对得上，值得单独查。

## 9. 一次性现象：`invalid keyboardType`（未能复现）

§3 那次唯一的失败原文（照抄）：

```
INFO session closed peer=127.0.0.1:53240 elapsed_ms=563 ready=false frames=0 bytes=0
DEBUG session ended with error peer=127.0.0.1:53240 error=protocol error: connection: failed to accept client during finalize: [decode error] decode error: [<ironrdp_pdu::gcc::core_data::client::ClientCoreData as ironrdp_core::decode::Decode<'_>>::decode::{{closure}}] invalid `keyboardType`: invalid keyboard type
```

复现尝试：同配置直连 6 次（含一次「起服务端后 1.2 s 内就连接」）、经中间人 2 次，**全部成功**，只有首测那一次失败。

判定用的两条硬证据：

1. **值本身合法。** mstsc 发的是 `keyboardType = 4`（IBM enhanced，§4 实测）。而报错来自
   `ironrdp-pdu 0.9.0`（`src/gcc/core_data/client.rs:159-162` 的 `invalid_field_err!("keyboardType", …)`；
   整个本地 registry 里只有 0.9.0 这一个版本包含该字符串），它的 `KeyboardType` 枚举是 `1..=7`（`:573-581`），4 在其中；
2. **错位也解释不了。** 拿真抓到的那 462 字节，对**所有**可能的起始偏移做穷举（`align.py`）：能让
   colorDepth 有效且 SASSequence 有效的起点只有 132（即正确起点），在 132 处 `keyboardType=4`；
   没有任何偏移能同时满足「colorDepth/SAS 有效」和「keyboardType 非法」。所以**这份报文在任何错位下都产生不了这个错误**。

结论（推断，标明）：那一次服务端解码到的**不是这一份完整、正常的 Connect Initial**（更像是一次传输/分帧抖动
把别的字节喂给了解码器）。属于偶发、低优先级，但原文留档；如果以后重现，按「解码前先把收到的 buffer dump 出来」
的方向查。它**不是**第三方兼容性的主因，主因是 §8 的 F1/F2/F3。

## 10. 我没能验证的

- **mstsc 到底有没有把画面画出来**（§7 全 0 像素）。需要一台能正常 BitBlt/合成桌面的机器，或录屏/截图能力。
- **NLA 修好之后 mstsc 能不能过 CredSSP**：现在连第一趟都进不去（F3）。
- **`required=true` 的 NLA**、以及 NLA 下用**非配置账号**连接的行为。
- **会话长期稳定性**：因为 F1，最长只观察到 31 s（被掐断），没法评估分钟级/小时级表现。
- **剪贴板双向往来**：一次都没成功过（F2 的读阻塞 + 会话 15 s 就被掐）。
- **键鼠交互是否生效**：mstsc 发了输入 PDU（§7），但服务端是否把它们落到目标窗口、目标窗口是否响应，
  没有可读的画面证据，判不了。
- **音频、多显示器、RemoteApp、动态分辨率、GFX（EGFX）**：本次一个都没测。
- **其他第三方客户端**（`wfreerdp`/`xfreerdp`/FreeRDP、mstsc 的 UWP 版、Windows App）：本机没有，按任务要求跳过。
- **`docs/STATUS.md`、`docs/KNOWN-ISSUES.md`** 没有更新：本次只被允许写 `docs/COMPAT-VERIFY.md` 与 `docs/COMPAT.md`，
  但 F1/F2/F3/F4 都是「已知问题」级别的结论，建议由仓库所有者转抄一份。
