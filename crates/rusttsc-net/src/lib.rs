//! RDP 客户端网络驱动层：TCP/TLS、连接序列、NLA、会话循环、虚拟通道、网关、代理、重连与指标。
//!
//! 选定的协议栈与实测版本见 `docs/stack/crate-matrix.md`；最小可用骨架见 `docs/stack/client-skeleton.md`。
//!
//! # 分层
//!
//! - [`connect`]：拨号与连接序列（DNS/TCP → 代理/网关 → TLS → NLA → PDU 协商）
//! - [`tls`]：证书策略（Strict/Tofu/Insecure）、主机名匹配、公钥提取
//! - [`nla`]：CredSSP（TSRequest DER + sspi NTLM + pubKeyAuth 绑定）
//! - [`session`]：读任务 / 写任务分离的会话循环
//! - [`chan`]：静态与动态通道的注册、分发、分片重组、背压与优先级
//! - [`gateway`] / [`proxy`]：RD Gateway 隧道与 SOCKS5 / HTTP CONNECT
//! - [`reconnect`] / [`metrics`]：Auto-Reconnect Cookie、退避、性能计数
//!
//! # 最短用法
//!
//! ```no_run
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! use rusttsc_net::{ConnectOpts, CertPolicy};
//!
//! let mut opts = ConnectOpts::new("rdp.example", "alice", "s3cret").with_desktop(1920, 1080);
//! opts.tls.policy = CertPolicy::Strict;
//! let connected = rusttsc_net::connect(opts).await?;
//! println!("desktop {}x{}", connected.result.desktop_size.width, connected.result.desktop_size.height);
//! # Ok(())
//! # }
//! ```

pub mod chan;
pub mod connect;
pub mod error;
pub mod gateway;
pub mod metrics;
#[cfg(feature = "nla")]
pub mod nla;
pub mod proxy;
pub mod reconnect;
pub mod session;
pub mod tls;

pub use chan::{
    monitor_layout_bytes, ChanCfg, ChanCount, ChanEnds, ChanHub, ChanIn, ChanKind, ChanOut,
    ChanOutRx, ChanStats, DisplayChan, DisplayControlDvc, Pri, CHAN_SLOTS, DVC_DISPLAY_CONTROL,
};
pub use connect::{
    connect, connect_with_cancel, dial_tcp, probe_tls, ConnectOpts, Connected, DialOpts, NetFramed,
    NetIo, NetStream,
};
pub use error::{classify_connector, NetError, Stage, Timeouts};
pub use gateway::{GatewayCfg, GwAuth, GwTransport};
pub use metrics::{MetricsSnap, NetMetrics};
pub use proxy::ProxyCfg;
pub use reconnect::{ArcCookie, Backoff, ExpLevel, ReconnectState};
pub use session::{
    run as run_session, DisplayReq, FrameTap, SessionCfg, SessionEvent, SessionHandle, SessionIo,
};
pub use tls::{CertPolicy, TlsBackend, TlsInfo, TlsOpts};

#[cfg(test)]
mod tests {
    #[test]
    fn crate_surface_is_reachable() {
        // 公开面必须能从 crate 根拿到，上层的 cli/gui 才不需要摸内部模块。
        let _ = crate::ConnectOpts::new("h", "u", "p");
        let _ = crate::TlsOpts::default();
        let _ = crate::Timeouts::default();
        let _ = crate::ChanCfg::default();
        assert_eq!(crate::Stage::Nla.as_str(), "nla");
        assert!(crate::NetError::NlaPubKeyBind("x".into()).is_security());
    }
}
