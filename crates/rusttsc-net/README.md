# rusttsc-net

RDP 客户端的网络驱动层：拨号、TLS、NLA、连接序列、会话循环、虚拟通道、网关、代理、重连与指标。

作者：DFFurina

## 选定的协议栈与实测版本

| 分工 | crate | 实测版本 |
| --- | --- | --- |
| 连接序列状态机 | ironrdp-connector | 0.10.0 |
| 会话（FastPath/SlowPath 分发、图像） | ironrdp-session | 0.11.0 |
| async 分帧框架 | ironrdp-async / ironrdp-tokio | 0.10.0 / 0.10.0 |
| PDU 编解码 | ironrdp-pdu | 0.9.0 |
| 静态通道 / 动态通道 | ironrdp-svc / ironrdp-dvc | 0.8.0 / 0.8.0 |
| 输入状态 | ironrdp-input | 0.7.0 |
| TLS | rustls + ring / tokio-rustls | 0.23.48 / 0.26.6 |
| NTLM（CredSSP 用） | sspi | 0.21.3 |

**为什么不是 ironrdp-connector 0.12 / session 0.13**：0.12 把 `picky` 钉成 `=7.0.0-rc.26`，
而工作区里 `rusttsc-server` 依赖的 `ironrdp-server 0.13 → ironrdp-acceptor 0.10 → ironrdp-connector 0.10`
把 `picky` 钉成 `=7.0.0-rc.25`，两个 `=` 在同一份 `Cargo.lock` 里互斥，cargo 直接解析失败。
要换代必须先让服务端那边换掉 `ironrdp-server 0.13`。详见 [`docs/stack/crate-matrix.md`](../../docs/stack/crate-matrix.md) §3。

## feature 开关

| feature | 默认 | 作用 |
| --- | --- | --- |
| `nla` | 开 | CredSSP/NLA（依赖 `sspi`）。关掉后只能连允许 TLS 图形登录的服务端 |
| `native-tls` | 关 | 用系统 TLS 栈替 rustls；该后端没有证书回调，所以 `CertPolicy::Tofu` 不可用 |
| `alloc-count` | 关 | 打开全局分配计数（缓冲复用相关的基准测试用） |

## 给 rusttsc-cli / rusttsc-gui 的 API

```rust
use rusttsc_net::{CertPolicy, ConnectOpts, NetMetrics, ChanCfg, SessionEvent};

// 1) 连接：证书策略是参数，默认 Strict
let mut opts = ConnectOpts::new(host, user, password)
    .with_port(port)
    .with_desktop(1920, 1080)
    .with_domain(domain);
opts.tls.policy = CertPolicy::Tofu { store: dir.join("tofu.txt") };

let connected = rusttsc_net::connect(opts).await?;
let cfg = connected.session_cfg();

// 2) 会话：通道中枢 + 出站接收端 + 事件/输入两端
let metrics = NetMetrics::new();
let (hub, chans, out_rx) = connected.channels(ChanCfg::default());
let (mut session, io) = rusttsc_net::session::session_io(&cfg, metrics.clone(), Default::default());
let cancel = session.cancel.clone();
let runner = tokio::spawn(rusttsc_net::run_session(
    connected.framed, connected.result, cfg, hub, out_rx, io, metrics.clone(), cancel.clone(),
));

// 3) 收事件 / 发输入
while let Some(ev) = session.next_event().await {
    match ev {
        SessionEvent::Graphics(rect) => { /* 上传脏区 */ }
        SessionEvent::Terminate(reason) => { break }
        _ => {}
    }
}
session.input.send(vec![/* FastPathInputEvent */]).await?;
```

要点：

- `net` 层不做解码与渲染：`SessionEvent::Graphics(rect)` 只给脏区，帧缓冲在 `DecodedImage` 里，
  解码耗时由上层回调 `metrics.on_decode_us(us)` 上报，HUD 用 `metrics.snap()` 读。
- 通道数据走 `ChanEnds`（按种类取 `ChanIn`）与 `ChanEnds::send`（按优先级入队）。
- 取消：`session.cancel` 贯穿拨号/TLS/NLA/会话，`cancel()` 后各阶段立刻收尾。
- 证书：`CertPolicy::Strict`（默认）/`Tofu{store}`/`Insecure`，由调用方注入，不在库里硬编码。
- 凭据：`ConnectOpts` 里的口令是 `Vec<u8>`，`Drop` 时清零；NLA 期间才存在，
  也不会被复制进 IronRDP 的连接器配置（那份只留用户名做 X.224 cookie）。
- 错误：`NetError` 有 `retryable()`、`is_security()`、`is_credential()`、`stage()` 四个判定，
  重连模块只认 `retryable()`。
- `rusttsc_net::probe_tls(&opts)` 跑到 TLS 握完就返回 `TlsInfo`，适合「测试连接」按钮：
  凭据不对时也能拿到证书指纹与协商参数。

## 实测连接结果

本机是 Windows Server，RDP 服务（TermService）监听 **127.0.0.1:3388**，所以下面都是**真实对连**，
不是模拟。命令行（口令从环境变量读，日志里不出现）：

```powershell
$env:RDP_PASS = "<口令>"
cargo run -p rusttsc-net --example dial -- --host 127.0.0.1 --port 3388 --user Administrator --probe --insecure
```

### 1. TLS 握手与证书事实（`--insecure --probe`）

```
dial 127.0.0.1:3388 user=Administrator domain=- size=1280x800 policy=Insecure nla=true
tls probe ok in 145.5059ms: version=TLSv1_2 cipher=TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384 chain=1
  sha256=25a596cbea1219404de0f239b6d2a4b2643e31a160a6f68ff28a493e079a3ea6 pubkey=270B
```

- 协商到 TLS 1.2 + ECDHE-RSA-AES256-GCM-SHA384；
- `pubkey=270B`：RSA-2048 的 `subjectPublicKey` BIT STRING 内容正好 270 字节，
  说明 `subject_public_key_der` 取的是 CredSSP 需要的那一段（不是整个 SubjectPublicKeyInfo）。

### 2. 严格证书策略（默认）

```
Error: TlsCert("invalid peer certificate: UnknownIssuer")
```

Windows 的 RDP 证书是自签的，`Strict` 按设计拒绝——链校验真的在跑。

### 3. TOFU 策略（三种行为都实测）

```
# 首次：按主机名连，指纹落库
$ cargo run ... --host SER968835047108 --port 3388 --tofu D:\rusttsc-build\tofu.txt --probe
tls probe ok in 45.1572ms: ... sha256=25a596cb...ea6 pubkey=270B
$ cat D:\rusttsc-build\tofu.txt
SER968835047108 25a596cbea1219404de0f239b6d2a4b2643e31a160a6f68ff28a493e079a3ea6

# 第二次：指纹已知，直接放行（31.1463ms）

# 把库里的指纹改掉：拒绝
Error: TlsCert("invalid peer certificate: ApplicationVerificationFailure")

# 目标写成 127.0.0.1（证书里没有这个 SAN）：同样拒绝——TOFU 也要求主机名对得上
```

### 4. NLA / CredSSP 与 Windows 真机对通

```
$ cargo run ... --host 127.0.0.1 --port 3388 --user Administrator --insecure
Error: NlaCredential("server refused the credentials: NTSTATUS 0xC000006D (STATUS_LOGON_FAILURE)")
```

这条最有价值：`0xC000006D` 是**服务端**在 TSRequest 的 `errorCode` 里回的 NTSTATUS。
它同时证明：

- X.224 协商、TLS 升级、`SubjectPublicKeyInfo` 提取都对；
- 我们手写的 TSRequest **DER 编码**被 Windows CredSSP 接受（否则它不会走到校验凭据）；
- NTLM（`sspi` 的 negotiate/challenge/authenticate）跑完，`clientNonce` + pubKeyAuth 绑定被接受；
- 我们手写的 TSRequest **DER 解码**能读出 Windows 回的 `errorCode`。

### 5. 未实连的部分

| 功能 | 状态 |
| --- | --- |
| 完整登录到桌面（收到第一帧图像） | **未实连**：需要该机器管理员口令，无法获取；不猜口令是为了避免触发账户锁定策略 |
| RD Gateway 隧道 | **未实连**：本机没有可用的 RD Gateway；只做了与本地假服务端的对拍与 TSG/WS 单测 |
| SOCKS5 / HTTP CONNECT | **未实连真实代理**：本机没有代理；握手逻辑用本地假服务端测过 |
| 多显示器 / 动态分辨率 / 剪贴板等业务语义 | 通道已注册并有端到端收发路径，语义解码在 `rusttsc-graphics`/`gui` 侧 |

## 模块

| 文件 | 职责 |
| --- | --- |
| `src/connect.rs` | 拨号（DNS+TCP，分阶段超时，可取消）、连接序列、TLS、NLA、`probe_tls` |
| `src/tls.rs` | `CertPolicy`、主机名匹配（含通配符）、Tofu 指纹库、`subjectPublicKey` 提取 |
| `src/nla.rs` | CredSSP：TSRequest DER、binding hash、NTLM 封装、NTSTATUS 分类 |
| `src/session.rs` | 读写任务分离的会话循环、事件/输入两端、通道出站编码 |
| `src/chan.rs` | 静态/动态通道注册与分发、分片重组、背压、优先级 |
| `src/gateway.rs` | `RDG_OUT_DATA` 请求、TSG 分帧、WebSocket 升级与帧编解码 |
| `src/proxy.rs` | SOCKS5（无认证/口令）与 HTTP CONNECT、base64 |
| `src/reconnect.rs` | Auto-Reconnect Cookie（只在内存）、指数退避、体验档位保持 |
| `src/metrics.rs` | 上下行字节、PDU 数、RTT EWMA、丢帧、解码耗时快照 |
| `src/error.rs` | `NetError` 分类、`Timeouts`、IronRDP 错误映射 |

## 验证

```powershell
cargo build  -p rusttsc-net
cargo test   -p rusttsc-net                 # 100 passed, 1 ignored（真机握手，需 RDP_HOST/RDP_USER/RDP_PASS）
cargo clippy -p rusttsc-net --all-targets -- -D warnings
cargo run -p rusttsc-net --example dial -- --help
```

`examples/dial.rs` 支持 `--proxy socks5://[user:pass@]host:port`、`--gw host:port`（RD Gateway）、
`--tofu <FILE>`、`--insecure`、`--no-nla`、`--probe`、`--seconds <N>`；口令只从 `--pass` 或
`RDP_PASS` 读，任何输出里都不出现。

## 性能约定

- 读缓冲由 `ironrdp_async::Framed` 内部复用；本层不复制入站 PDU。
- 出站字节直接用 `ActiveStage` 返回的 `ResponseFrame`，写任务只做搬运；
  出站队列深度 256，事件队列 128。
- 事件投递用 `try_send`：渲染跟不上就丢帧并计数（`metrics.dropped_frames`），不阻塞网络读。
- 通道入站用每通道有界队列 + `try_send`，满则丢包计数；出站按 `Hi/Mid/Lo` 三档用 `biased` select。
- `FragBuf` 复用同一个缓冲，连续消息不重新分配。

## 已知问题

- 换到 IronRDP 0.12/0.13 那一代需要先动 `rusttsc-server` 的 `ironrdp-server` 版本（picky 冲突）。
- `native-tls` 后端拿不到 rustls 那样的证书回调，`CertPolicy::Tofu` 在该后端下的
  `upgrade()` 会返回 `Config` 错（Strict/Insecure 正常）。
- 网关的 TSG 包类型码与握手 JSON 字段按 MS-TSGU 实现，但**没有真网关对拍过**，
  上线前必须与真实 RD Gateway 各跑一遍（这是目前最大的未验证面）。
