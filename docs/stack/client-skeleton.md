# 最小可用客户端骨架

作者：DFFurina

本文是从 `crates/rusttsc-net` 的**实际实现**里抽出来的最小客户端骨架：
能连、能收图、能发键鼠，去掉通道/网关/重连等可选件。
所有类型名、方法名与 `src/connect.rs`、`src/session.rs`、`src/tls.rs` 一一对应。

## 1 依赖（Cargo.toml）

```toml
[package]
name = "rdp-skeleton"
version = "0.1.0"
edition = "2021"

[dependencies]
rusttsc-net = { path = "../rusttsc-net" }
tokio = { version = "1", features = ["rt-multi-thread", "macros", "time", "sync"] }
```

`rusttsc-net` 默认启用 `nla` feature（CredSSP 需要 sspi）。
不需要 NLA 的裁剪环境可以 `default-features = false`，但只能连「允许 TLS 图形登录」的服务端。

## 2 main：连上、跑会话、退出

```rust
use std::time::Duration;

use rusttsc_net::chan::ChanCfg;
use rusttsc_net::{CertPolicy, ConnectOpts, NetMetrics, SessionEvent};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1) 连接参数。口令从环境变量读，不落盘。
    let mut opts = ConnectOpts::new("rdp.example", "alice", std::env::var("RDP_PASS")?)
        .with_port(3389)
        .with_desktop(1920, 1080)
        .with_domain(std::env::var("RDP_DOMAIN").ok());
    // 证书策略默认 Strict；自签环境用 Tofu，把指纹存到自己选的文件。
    opts.tls.policy = CertPolicy::Tofu { store: "tofu.txt".into() };

    // 2) 拨号 + 连接序列 + TLS + NLA + 能力协商。
    let connected = rusttsc_net::connect(opts).await?;
    println!(
        "desktop {}x{} tls={:?} chain={}",
        connected.result.desktop_size.width,
        connected.result.desktop_size.height,
        connected.tls.version,
        connected.tls.chain_len
    );

    // 3) 会话：通道中枢 + 出站接收端 + 事件/输入两端。
    let cfg = connected.session_cfg();
    let metrics = NetMetrics::new();
    let (hub, _chans, out_rx) = connected.channels(ChanCfg::default());
    let (mut session, io) = rusttsc_net::session::session_io(&cfg, metrics.clone(), Default::default());

    let cancel = session.cancel.clone();
    let runner = tokio::spawn(rusttsc_net::run_session(
        connected.framed,
        connected.result,
        cfg,
        hub,
        out_rx,
        io,
        metrics.clone(),
        cancel.clone(),
    ));

    // 4) 收事件。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), session.next_event()).await {
            Ok(Some(SessionEvent::Graphics(rect))) => {
                // rect 是脏区：把该区域从帧缓冲上传到渲染层。
                let _ = rect;
            }
            Ok(Some(SessionEvent::Terminate(reason))) => {
                println!("server terminated: {reason}");
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {}
        }
    }

    // 5) 收尾。
    cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(3), runner).await;
    println!("{}", metrics.snap().one_line());
    Ok(())
}
```

## 3 发键鼠

输入走事件队列，一次一批（`Vec<FastPathInputEvent>`），由会话循环合并成 FastPath Input PDU。

```rust
use ironrdp_pdu::input::fast_path::{FastPathInputEvent, KeyboardFlags, KeyboardPdu};
use rusttsc_net::session::SessionHandle;

async fn press_a(session: &SessionHandle) -> Result<(), Box<dyn std::error::Error>> {
    let down = FastPathInputEvent::KeyboardEvent(KeyboardFlags::empty(), KeyboardPdu::from_scancode(0x1e));
    let up = FastPathInputEvent::KeyboardEvent(KeyboardFlags::RELEASE, KeyboardPdu::from_scancode(0x1e));
    session.input.send(vec![down, up]).await?;
    Ok(())
}
```

更省事的路子是 `ironrdp_input::Database`：它替你维护按下状态，`apply()` 直接吐出
`FastPathInputEvent`，断线时 `release_all()` 保证不留悬键。

## 4 发通道数据

```rust
use rusttsc_net::{ChanKind, ChanOut};

let (_hub, chans, _out_rx) = rusttsc_net::ChanHub::new(ChanCfg::default());
chans.send(ChanOut { kind: ChanKind::Cliprdr, chan_id: 0, payload: b"...".to_vec() }).await?;
```

会话循环按种类选队列（`Hi`/`Mid`/`Lo`）并把消息编码成静态通道 PDU 或 DVC 消息。
入站方向从 `ChanEnds::inbound` 里按通道取 `ChanIn`。

## 5 出错处理

`connect()` 返回 `NetError`，按变体分流：

| 变体 | 上层的动作 |
| --- | --- |
| `Dns` / `ConnectTimeout` / `Proxy` / `Disconnected` | 可重试：走 `ReconnectState::next_delay()` 退避重连 |
| `TlsCert` | 弹证书确认（把指纹给用户看），或改用 `Tofu` 策略 |
| `NlaCredential` | 弹密码框，`is_credential()` 为真 |
| `NlaPubKeyBind` | 不要重试：可能有人在中间换证书，报错并中止 |
| `GatewayAuth` | 网关凭据错 |
| `Protocol` | 协议实现问题，记录原始错误 |
| `Cancelled` | 用户取消 |

`cancel` 令牌贯穿拨号、TLS、NLA、会话四个阶段，任一时刻 `cancel()` 都会停下并释放资源。

## 6 最小依赖树

```
rdp-skeleton
└── rusttsc-net
    ├── ironrdp-connector 0.10 / session 0.11 / async 0.10 / tokio 0.10
    ├── ironrdp-pdu 0.9 / svc 0.8 / dvc 0.8 / input 0.7 / graphics 0.9
    ├── rustls 0.23(ring) / tokio-rustls 0.26 / rustls-native-certs 0.8
    ├── sspi 0.21（feature `nla`）
    └── tokio / tokio-util / bytes / tracing / thiserror / sha2 / hex / getrandom
```
