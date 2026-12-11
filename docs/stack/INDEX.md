# 技术栈文档索引

作者：DFFurina

本目录记录 `rusttsc-net`（RDP 客户端网络驱动层）的选型依据与实测结果。
所有版本号取自本机 `Cargo.lock`，所有连接结果取自本机实跑。

## 文件

| 文件 | 内容 |
| --- | --- |
| [crate-matrix.md](crate-matrix.md) | crate × 实测版本 × 用途 × 平台 × license；为什么用 0.10/0.11 那一代 IronRDP；TLS 后端选择理由 |
| [client-skeleton.md](client-skeleton.md) | 从实际实现抽出的最小可用客户端骨架（含 Cargo.toml 与完整 main） |

## 结论摘要

1. **协议栈**：IronRDP 的 `ironrdp-connector 0.10` / `ironrdp-session 0.11` / `ironrdp-async 0.10` /
   `ironrdp-tokio 0.10` / `ironrdp-pdu 0.9` / `ironrdp-svc 0.8` / `ironrdp-dvc 0.8`。
   不能用 `ironrdp-connector 0.12`：它与 `rusttsc-server` 已经依赖的 `ironrdp-server 0.13`
   在 `picky` 上被 `=` 钉死互斥（详见 crate-matrix §3）。
2. **TLS**：rustls 0.23 + ring。默认 `CertPolicy::Strict`；`Tofu` 把 SHA-256 指纹写到调用方给的路径；
   `Insecure` 只给本地自签环境。三种策略都在真机上验证过（见 README「实测连接结果」）。
3. **NLA**：自己实现 MS-CSSP——TSRequest 的 DER 编解码、NTLM 消息走 `sspi`、
   pubKeyAuth 公钥绑定（v5/v6 的 binding hash 与 v2–v4 的 echo 两种形式都实现）。
   对真机 Windows CredSSP 实测：TSRequest 被接受、错误凭据被正确识别为
   `NTSTATUS 0xC000006D (STATUS_LOGON_FAILURE)`。
4. **网关**：`RDG_OUT_DATA` 请求 + TSG 分帧 + WebSocket 升级（含 RFC 6455 accept-key 校验）。
   本机没有 RD Gateway 可连，只做了与假服务端的对拍与单测，见 README 的「未实连」说明。
5. **代理**：SOCKS5（无认证 / 用户口令）与 HTTP CONNECT，都有本地假服务端的握手测试。
6. **会话循环**：读任务持有 `ActiveStage`，输入与通道出站合流到一个 `select!`；写任务是纯字节搬运，
   出站经有界 `mpsc`（深度 256）。事件用 `try_send`，满则计入丢帧而不是阻塞网络读。
7. **虚拟通道**：静态 `rdpdr`/`cliprdr`/`rdpsnd`/`rail` + `drdynvc` 上的
   `Microsoft::Windows::RDS::Graphics` / `DisplayControl` / `Input` 全部注册；
   出方向按 `Hi/Mid/Lo` 三条有界队列用 `biased` select 分优先级。
8. **验证手段**：`cargo build/test/clippy -p rusttsc-net --all-targets`（`-D warnings` 干净），
   单测 100 项通过，1 项 `#[ignore]` 的真机握手测试；`examples/dial.rs` 是手动验证程序。

## 复现命令

```powershell
cd D:\RustTSC
cargo test  -p rusttsc-net
cargo clippy -p rusttsc-net --all-targets -- -D warnings
# 真机验证（本机 RDP 服务在 3388）
$env:RDP_PASS = "<口令>"
cargo run -p rusttsc-net --example dial -- --host 127.0.0.1 --port 3388 --user Administrator --probe --insecure
```

---

## 补充：全仓库栈结论（cfg-docs 补）

上面是 `rusttsc-net` 视角的栈。以下补齐全仓库层面的结论，避免只看单 crate 失焦。

### 各 crate 的依赖与地位

| crate | 关键依赖 | 是否已实现 | 备注 |
| --- | --- | --- | --- |
| `rusttsc-common` | thiserror | 已实现 | 公共类型：几何、像素格式、帧池、分配计数 |
| `rusttsc-pdu` | 无 IO 依赖 | 已实现 | 协议编解码，可 fuzz |
| `rusttsc-crypto` | ring / rustls / x509-parser / des / rc4 | 已实现 | RC4、3DES、MAC、密钥派生、证书策略 |
| `rusttsc-graphics` | — | 部分 | 位图/RLE 已有 |
| `rusttsc-core` | pdu | 部分 | 会话状态机、能力集、握手 |
| `rusttsc-net` | IronRDP 0.10/0.11 一代 + rustls + sspi | 已实现 | 见上文矩阵 |
| `rusttsc-cfg` | rsa / sha2 / base64 / regex + rusttsc-security | 已实现 | `.rdp` 解析、签名、注册表、体验档 |
| `rusttsc-security` | zeroize / subtle / aes-gcm / argon2 | 已实现 | 策略、保险箱、脱敏、锁页 |
| `rusttsc-platform` | — | 部分 | 平台能力（剪贴板/音频/显示） |
| `rusttsc-cli` | — | 已实现 | 命令行入口 |
| `rusttsc-gui` | — | 壳 | 跨平台图形客户端 |
| `rusttsc-client` | — | 壳 | 客户端驱动 |
| `rusttsc-server` | ironrdp-server 0.13 | 部分 | 仅 Windows 服务端 |

「壳」指只有 `lib.rs` 骨架、尚无实际逻辑的 crate，逐条登记在
[../KNOWN-ISSUES.md](../KNOWN-ISSUES.md)。

### 两条必须记住的版本约束

1. **IronRDP 只能用 0.10/0.11 那一代**，因为 `rusttsc-server` 用的 `ironrdp-server 0.13`
   链到 `ironrdp-acceptor 0.10 → ironrdp-connector 0.10`，而 connector 0.10 与 0.12
   把 `picky` 分别钉成 `=7.0.0-rc.25` / `=7.0.0-rc.26`，两个 `=` 在同一份 `Cargo.lock` 里互斥。
   详见 [crate-matrix.md](crate-matrix.md) §3 与第 2 节末的传递依赖清单。
2. **TLS 固定 ring**，不用 aws-lc-rs：Windows 上不必再装 cmake/nasm，交叉编译矩阵简单。

### crypto TLS feature 的现状

`crates/rusttsc-crypto/Cargo.toml` 定义了 `tls-rustls` / `tls-native` 两个 feature，
但**默认都不开**，且代码里没有对应的适配实现。也就是说证书校验的传输层绑定目前
落在 `rusttsc-net`（它自己直接用 rustls），`rusttsc-crypto` 只提供证书解析与策略类型。
这是一处结构上的缺口：如果需要 crypto 侧统一接管 TLS，需要补 feature 实现。

### 构建与产物位置

本仓库把编译产物全部落到 D 盘（`.cargo/config.toml` 的 `target-dir` 指向
`../rusttsc-build/target`），CI 上由 `CARGO_TARGET_DIR=target` 覆盖。
本地命令与 CI 触发方式见 [../BUILD.md](../BUILD.md)。

