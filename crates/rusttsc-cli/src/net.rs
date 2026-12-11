//! 完整协议栈拨号：走 `rusttsc-net`（TLS + NLA + 连接序列 + 会话循环）。
//!
//! 与 `run.rs` 的区别：`run.rs` 只用 `rusttsc-core` 的状态机做轻量探测，
//! 这里用完整的异步协议栈，能真正走完安全升级与协商，并跑会话循环收帧。

use std::sync::Arc;
use std::time::{Duration, Instant};

use rusttsc_net::{
    connect, run_session, session::session_io, CertPolicy, ChanCfg, ConnectOpts, NetError,
    NetMetrics, SessionEvent,
};

use crate::args::{Cli, CodecPref, ConnType};
use crate::error::{CliError, Result};

/// 一次完整拨号的结果。
#[derive(Debug, Clone)]
pub struct DialReport {
    /// 服务端地址。
    pub server: String,
    /// TLS 事实（版本、证书链长度、指纹前缀）。
    pub tls: String,
    /// 协商到的桌面尺寸。
    pub desktop: (u16, u16),
    /// 请求的编解码偏好名。
    pub codec: String,
    /// 是否完成了 NLA。
    pub nla: bool,
    /// 连接耗时。
    pub connect_ms: f64,
    /// 会话循环里收到的帧数。
    pub frames: u64,
    /// 下行字节。
    pub bytes_in: u64,
    /// 上行字节。
    pub bytes_out: u64,
    /// 实测帧率。
    pub fps: f64,
    /// 失败原因。
    pub failure: Option<String>,
}

impl DialReport {
    /// 人类可读报告。
    pub fn describe(&self) -> String {
        let mut s = String::with_capacity(320);
        s.push_str("dial report\n");
        s.push_str(&format!("  {:<16} {}\n", "server", self.server));
        s.push_str(&format!("  {:<16} {}\n", "tls", self.tls));
        s.push_str(&format!(
            "  {:<16} {}x{}\n",
            "desktop", self.desktop.0, self.desktop.1
        ));
        s.push_str(&format!("  {:<16} {}\n", "codec", self.codec));
        s.push_str(&format!("  {:<16} {}\n", "nla", self.nla));
        s.push_str(&format!("  {:<16} {:.2}ms\n", "connect", self.connect_ms));
        s.push_str(&format!("  {:<16} {}\n", "frames", self.frames));
        s.push_str(&format!("  {:<16} {:.1}\n", "fps", self.fps));
        s.push_str(&format!("  {:<16} {}\n", "bytes in", self.bytes_in));
        s.push_str(&format!("  {:<16} {}\n", "bytes out", self.bytes_out));
        if let Some(f) = &self.failure {
            s.push_str(&format!("  failure: {f}\n"));
        }
        s
    }
}

/// 把命令行翻译成协议栈连接参数。
pub fn connect_opts(c: &Cli) -> ConnectOpts {
    let password = c.password.clone().unwrap_or_default();
    let mut opts = ConnectOpts::new(c.host.clone(), c.user.clone().unwrap_or_default(), password)
        .with_port(c.port)
        .with_desktop(c.width, c.height)
        .with_domain(c.domain.clone());

    // Tofu 需要一个指纹库路径；这里按主机名落到用户配置目录下的 tofu 目录。
    opts.tls.policy = match c.cert {
        crate::args::CertPolicy::Strict => CertPolicy::Strict,
        crate::args::CertPolicy::Tofu => CertPolicy::Tofu {
            store: tofu_store_path(&c.host),
        },
        crate::args::CertPolicy::Insecure => CertPolicy::Insecure,
    };
    // /tls:1.3 表示只接受 TLS 1.3（后端没有单独的最低版本旋钮）。
    if c.min_tls.as_deref() == Some("1.3") {
        opts.tls.require_tls13 = true;
    }
    if !c.nla {
        opts = opts.without_nla();
    }
    opts
}

/// 编解码偏好对应的名字。
fn codec_name(pref: CodecPref) -> &'static str {
    match pref {
        CodecPref::Auto => "auto",
        CodecPref::Egfx => "egfx",
        CodecPref::Rfx => "remotefx",
        CodecPref::Nsc => "nscodec",
        CodecPref::Progressive => "progressive",
        CodecPref::Bitmap => "bitmap",
    }
}

/// 拨号并可选地跑一段会话循环，返回实测报告。
///
/// `session_secs` 为 0 时只建立连接并报告协商结果，不进会话循环。
pub fn dial(c: &Cli, session_secs: u64) -> Result<DialReport> {
    let opts = connect_opts(c);
    let server = format!("{}:{}", c.host, c.port);
    let codec = codec_name(c.codec).to_string();
    let desktop_req = (c.width, c.height);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| CliError::Net(format!("runtime: {e}")))?;

    rt.block_on(async move {
        let t0 = Instant::now();
        let connected = match connect(opts).await {
            Ok(v) => v,
            Err(e) => {
                return Ok(DialReport {
                    server,
                    tls: "<not established>".into(),
                    desktop: desktop_req,
                    codec,
                    nla: false,
                    connect_ms: t0.elapsed().as_secs_f64() * 1000.0,
                    frames: 0,
                    bytes_in: 0,
                    bytes_out: 0,
                    fps: 0.0,
                    failure: Some(describe_net_error(&e)),
                });
            }
        };
        let connect_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let fp: String = connected.tls.fingerprint.chars().take(17).collect();
        let tls = format!(
            "{} / chain={} / sha256={}",
            connected.tls.version.as_deref().unwrap_or("?"),
            connected.tls.chain_len,
            fp
        );
        let nla = connected.nla.is_some();
        let desktop = (
            connected.result.desktop_size.width,
            connected.result.desktop_size.height,
        );

        let mut report = DialReport {
            server: connected.server.clone(),
            tls,
            desktop,
            codec,
            nla,
            connect_ms,
            frames: 0,
            bytes_in: 0,
            bytes_out: 0,
            fps: 0.0,
            failure: None,
        };

        if session_secs == 0 {
            return Ok(report);
        }

        // 会话循环：通道端点 + session_io + run_session，统计帧与字节。
        let metrics = connected.metrics.clone();
        let (hub, _ends, out_rx) = connected.channels(ChanCfg::default());
        let cancel = tokio_util::sync::CancellationToken::new();
        // session_cfg 必须在 result 被移动之前取好。
        let cfg = connected.session_cfg();
        let (handle, io) = session_io(&cfg, metrics.clone(), cancel.clone());
        let mut events = handle.events;

        let runner = run_session(
            connected.framed,
            connected.result,
            cfg,
            hub,
            out_rx,
            io,
            metrics.clone(),
            cancel.clone(),
        );

        let collect_t0 = Instant::now();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(session_secs);
        let mut frames = 0u64;
        let mut session_task = tokio::spawn(runner);

        loop {
            tokio::select! {
                biased;
                ev = events.recv() => {
                    match ev {
                        Some(SessionEvent::Graphics(_)) => frames += 1,
                        Some(SessionEvent::Terminate(_)) | None => break,
                        Some(_) => {}
                    }
                }
                r = &mut session_task => {
                    if let Err(e) = r {
                        report.failure = Some(format!("session task: {e}"));
                    }
                    break;
                }
                _ = tokio::time::sleep_until(deadline) => break,
            }
        }
        cancel.cancel();

        let snap = metrics.snap();
        report.frames = if frames > 0 { frames } else { snap.rx_pdus };
        report.bytes_in = snap.rx_bytes;
        report.bytes_out = snap.tx_bytes;
        let secs = collect_t0.elapsed().as_secs_f64().max(1e-6);
        report.fps = frames as f64 / secs;
        Ok(report)
    })
}

/// Tofu 指纹库路径：用户配置目录下按主机名分文件。
pub fn tofu_store_path(host: &str) -> std::path::PathBuf {
    let base = std::env::var_os("RUSTTSC_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(std::path::PathBuf::from))
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    base.join("RustTSC")
        .join("tofu")
        .join(format!("{host}.txt"))
}

/// 把网络错误压成一行，保留可编程分类。
fn describe_net_error(e: &NetError) -> String {
    let kind = if e.is_security() {
        "security"
    } else if e.is_credential() {
        "credential"
    } else if e.retryable() {
        "retryable"
    } else {
        "fatal"
    };
    let stage = e.stage().map(|s| s.as_str()).unwrap_or("unknown");
    format!("[{kind}/{stage}] {e}")
}

/// 会话统计快照，避免上层直接依赖内部结构。
pub fn metrics_snapshot(m: &Arc<NetMetrics>) -> (u64, u64, u64) {
    let s = m.snap();
    (s.rx_pdus, s.rx_bytes, s.tx_bytes)
}

/// 支持的连接档位透传（GUI 用）。
pub fn conn_type_of(c: &Cli) -> ConnType {
    c.conn_type
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::Cli;

    fn cli(args: &[&str]) -> Cli {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        Cli::parse(&owned).expect("args")
    }

    #[test]
    fn connect_opts_carry_host_port_and_size() {
        let c = cli(&["rusttsc", "10.0.0.9:3390", "/w:1280", "/h:720", "/u:bee"]);
        let o = connect_opts(&c);
        assert_eq!(o.dial.host, "10.0.0.9");
        assert_eq!(o.dial.port, 3390);
        assert_eq!(o.desktop, (1280, 720));
        assert_eq!(o.user, "bee");
    }

    #[test]
    fn strict_is_the_default_cert_policy() {
        let c = cli(&["rusttsc", "h"]);
        assert_eq!(connect_opts(&c).tls.policy, CertPolicy::Strict);
    }

    #[test]
    fn insecure_policy_is_injected() {
        let c = cli(&["rusttsc", "h", "/cert:insecure"]);
        assert_eq!(connect_opts(&c).tls.policy, CertPolicy::Insecure);
    }

    #[test]
    fn tofu_policy_carries_a_store_path() {
        let c = cli(&["rusttsc", "rdp.example", "/cert:tofu"]);
        let o = connect_opts(&c);
        // ConnectOpts 实现了 Drop，不能把 policy 移出来，只能按引用匹配。
        match &o.tls.policy {
            CertPolicy::Tofu { store } => {
                let s = store.to_string_lossy().replace('\\', "/");
                assert!(s.ends_with("RustTSC/tofu/rdp.example.txt"), "got {s}");
            }
            other => panic!("expected Tofu, got {other:?}"),
        }
    }

    #[test]
    fn tls13_request_sets_the_backend_flag() {
        let c = cli(&["rusttsc", "h", "/tls:1.3"]);
        assert!(connect_opts(&c).tls.require_tls13);
    }

    #[test]
    fn nla_off_disables_credssp() {
        let c = cli(&["rusttsc", "h", "/nla:off"]);
        let o = connect_opts(&c);
        assert!(!o.enable_credssp);
        assert!(o.enable_tls, "TLS graphics login is the fallback");
    }

    #[test]
    fn domain_is_passed_through() {
        let c = cli(&["rusttsc", "h", "/d:RUSTTSC"]);
        assert_eq!(connect_opts(&c).domain.as_deref(), Some("RUSTTSC"));
    }

    #[test]
    fn codec_names_cover_all_variants() {
        for v in [
            CodecPref::Auto,
            CodecPref::Egfx,
            CodecPref::Rfx,
            CodecPref::Nsc,
            CodecPref::Progressive,
            CodecPref::Bitmap,
        ] {
            assert!(!codec_name(v).is_empty());
        }
    }

    #[test]
    fn report_describe_mentions_every_field() {
        let r = DialReport {
            server: "127.0.0.1:3389".into(),
            tls: "TLSv1.3 / chain=1 / sha256=ab".into(),
            desktop: (1920, 1080),
            codec: "egfx".into(),
            nla: true,
            connect_ms: 42.5,
            frames: 300,
            bytes_in: 1024,
            bytes_out: 256,
            fps: 30.0,
            failure: None,
        };
        let s = r.describe();
        for k in [
            "server", "tls", "desktop", "codec", "nla", "frames", "fps", "bytes in",
        ] {
            assert!(s.contains(k), "missing {k}");
        }
    }

    #[test]
    fn error_description_keeps_the_stage() {
        let e = NetError::NlaCredential("bad password".into());
        let d = describe_net_error(&e);
        assert!(d.contains("credential"));
        assert!(d.starts_with('['));
    }

    #[test]
    fn conn_type_is_passed_through() {
        let c = cli(&["rusttsc", "h", "/type:3"]);
        assert_eq!(conn_type_of(&c), ConnType::Fixed(3));
        assert_eq!(connect_opts(&c).dial.host, "h");
    }
}
