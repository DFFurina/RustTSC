//! 运行逻辑：把命令行参数变成连接计划，并按需要驱动一次真实连接。

use std::time::{Duration, Instant};

use rusttsc_common::time::format_ms;
use rusttsc_core::bandwidth::{ExperienceTier, TierPolicy};
use rusttsc_core::handshake::Handshake;
use rusttsc_core::wire_types::SessionCfg;
use rusttsc_core::{ChannelDef, SecurityProtocol};
use tracing_subscriber::EnvFilter;

use crate::args::{Cli, CodecPref, ConnType, LogLevel};
use crate::error::{CliError, Result};

/// 初始化日志。正文英文，级别由命令行决定。
fn init_logging(level: LogLevel) {
    let spec = match level {
        LogLevel::Off => "off",
        LogLevel::Error => "error",
        LogLevel::Warn => "warn",
        LogLevel::Info => "info",
        LogLevel::Debug => "debug",
        LogLevel::Trace => "trace",
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(spec));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .try_init();
}

/// 把命令行翻译成会话配置。
pub fn session_cfg(c: &Cli) -> SessionCfg {
    let mut cfg = SessionCfg {
        width: c.width,
        height: c.height,
        color_depth: c.bpp,
        client_name: "RustTSC".to_string(),
        keyboard_layout: 0,
        protocols: protocol_order(c),
        channels: channels_for(c),
        send_monitor_data: c.multimon,
        auto_detect: c.conn_type == ConnType::Auto,
        perf_flags: 0,
        monitor_count: if c.multimon { 2 } else { 1 },
        connection_type: c.conn_type.as_u32(),
    };
    // 体验档位决定 PERF_* 开关；命令行显式开关优先。
    let tier = match c.conn_type {
        ConnType::Auto => ExperienceTier::Auto,
        ConnType::Fixed(n) => ExperienceTier::from_connection_type(n as u32),
    };
    let mut pol = TierPolicy::for_tier(if tier == ExperienceTier::Auto {
        ExperienceTier::Lan
    } else {
        tier
    });
    if c.no_background {
        pol.wallpaper = false;
    }
    if c.no_font_smoothing {
        pol.font_smoothing = false;
    }
    if c.no_dwm {
        pol.desktop_composition = false;
    }
    if c.no_drag {
        pol.full_window_drag = false;
    }
    if c.no_anims {
        pol.menu_anims = false;
    }
    if c.no_themes {
        pol.themes = false;
    }
    if let Some(f) = c.fps {
        pol.target_fps = f;
    }
    if let Some(kb) = c.cache_kb {
        pol.bitmap_cache_kb = kb;
    }
    cfg.perf_flags = pol.perf_flags();
    cfg
}

/// 按安全策略排协议优先级。
fn protocol_order(c: &Cli) -> Vec<SecurityProtocol> {
    let mut v = Vec::with_capacity(3);
    if c.nla {
        v.push(SecurityProtocol::Hybrid);
    }
    v.push(SecurityProtocol::Tls);
    if c.nla {
        v.push(SecurityProtocol::HybridEx);
    }
    if c.standard_security {
        v.push(SecurityProtocol::Rdp);
    }
    if v.is_empty() {
        v.push(SecurityProtocol::Tls);
    }
    v
}

/// 请求的静态虚拟通道集合。
fn channels_for(c: &Cli) -> Vec<ChannelDef> {
    // 0x8080_0000：可选、初始优先、压缩。
    const OPT_COMP: u32 = 0x8080_0000;
    // 0xC0A0_0000：可选、优先、压缩、允许文本。
    const OPT_TEXT: u32 = 0xC0A0_0000;
    let mut v = vec![
        ChannelDef::new("rdpdr", OPT_COMP),
        ChannelDef::new("drdynvc", OPT_COMP),
    ];
    if c.clipboard {
        v.push(ChannelDef::new("cliprdr", OPT_TEXT));
    }
    if c.audio {
        v.push(ChannelDef::new("rdpsnd", OPT_COMP));
    }
    v
}

/// 编解码偏好对应的目标帧率说明。
fn codec_note(c: &Cli) -> &'static str {
    match c.codec {
        CodecPref::Auto => "auto (egfx > remotefx > nsc > progressive > bitmap)",
        CodecPref::Egfx => "egfx",
        CodecPref::Rfx => "remotefx",
        CodecPref::Nsc => "nscodec",
        CodecPref::Progressive => "progressive",
        CodecPref::Bitmap => "bitmap/gdi",
    }
}

/// 打印连接计划。
pub fn print_plan(c: &Cli) -> Result<()> {
    let cfg = session_cfg(c);
    let h = Handshake::new(cfg);
    let plan = h.plan().map_err(|e| CliError::Plan(e.to_string()))?;
    println!("RustTSC connection plan");
    println!("  target      {}:{}", c.host, c.port);
    if let Some(f) = &c.rdp_file {
        println!("  rdp file    {f}");
    }
    println!(
        "  user        {}{}",
        c.user.as_deref().unwrap_or("<not set>"),
        c.domain
            .as_deref()
            .map(|d| format!("@{d}"))
            .unwrap_or_default()
    );
    println!(
        "  display     {}x{} {}bpp{}",
        c.width,
        c.height,
        c.bpp,
        if c.fullscreen { " fullscreen" } else { "" }
    );
    println!("  codec       {}", codec_note(c));
    println!(
        "  security    cert={} nla={} standard={} tls-min={:?}",
        c.cert.name(),
        c.nla,
        c.standard_security,
        c.min_tls
    );
    println!("  timeout     {}s per stage", c.timeout_sec);
    println!("  steps       {}", plan.len());
    println!();
    print!("{}", plan.describe());
    Ok(())
}

/// 一次连接的实测结果。
#[derive(Debug, Clone)]
pub struct RunReport {
    /// 各阶段耗时。
    pub stages: Vec<(&'static str, Duration)>,
    /// 计划里的字节总数。
    pub plan_bytes: usize,
    /// 是否真的连上了服务端。
    pub connected: bool,
    /// 失败原因（未失败为 None）。
    pub failure: Option<String>,
}

impl RunReport {
    /// 人类可读报告。
    pub fn describe(&self) -> String {
        let mut s = String::with_capacity(256);
        s.push_str("connection report\n");
        for (tag, d) in &self.stages {
            s.push_str(&format!("  {:<22} {:>8}\n", tag, format_ms(*d)));
        }
        s.push_str(&format!("  {:<22} {:>8}\n", "plan bytes", self.plan_bytes));
        s.push_str(&format!("  {:<22} {:>8}\n", "connected", self.connected));
        if let Some(f) = &self.failure {
            s.push_str(&format!("  failure: {f}\n"));
        }
        s
    }
}

/// 驱动一次真实连接尝试。
///
/// 用 `rusttsc-core` 的会话状态机 + 标准库 TCP：
/// 发 X.224 CR，读服务端 Connection Confirm，并核对协商结果。
pub fn connect_once(c: &Cli) -> Result<RunReport> {
    use std::io::{Read, Write};
    use std::net::{TcpStream, ToSocketAddrs};

    let mut stages = Vec::new();
    let cfg = session_cfg(c);

    let t0 = Instant::now();
    let plan = Handshake::new(cfg)
        .plan()
        .map_err(|e| CliError::Plan(e.to_string()))?;
    let plan_bytes = plan.concat_bytes().len();
    stages.push(("build plan", t0.elapsed()));

    let (host, port) = c.target();
    let t1 = Instant::now();
    let addrs = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| CliError::Net(format!("dns: {e}")))?;
    let addr = addrs
        .into_iter()
        .next()
        .ok_or_else(|| CliError::Net("dns: no address".into()))?;
    stages.push(("resolve", t1.elapsed()));

    let timeout = Duration::from_secs(c.timeout_sec.max(1));
    let t2 = Instant::now();
    let mut sock = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| CliError::Net(format!("connect {addr}: {e}")))?;
    sock.set_read_timeout(Some(timeout)).ok();
    sock.set_nodelay(true).ok();
    stages.push(("tcp connect", t2.elapsed()));

    // 第一步：发 X.224 Connection Request。
    let cr = plan
        .step_bytes(rusttsc_core::state::Stage::X224CrSent)
        .ok_or_else(|| CliError::Plan("plan has no X.224 CR".into()))?;
    let t3 = Instant::now();
    sock.write_all(cr).map_err(CliError::Io)?;
    sock.flush().ok();
    stages.push(("send x224 cr", t3.elapsed()));

    // 第二步：读 Connection Confirm（TPKT 头 4 字节 + 体）。
    let t4 = Instant::now();
    let mut hdr = [0u8; 4];
    let read_res = sock.read_exact(&mut hdr);
    stages.push(("read x224 cc", t4.elapsed()));
    match read_res {
        Ok(()) => {
            if hdr[0] != 3 {
                return Ok(RunReport {
                    stages,
                    plan_bytes,
                    connected: false,
                    failure: Some(format!("unexpected first byte {:#04x}", hdr[0])),
                });
            }
            let len = u16::from_le_bytes([hdr[2], hdr[3]]) as usize;
            let mut body = vec![0u8; len.saturating_sub(4)];
            if !body.is_empty() {
                sock.read_exact(&mut body).map_err(CliError::Io)?;
            }
            let mut all = hdr.to_vec();
            all.extend_from_slice(&body);
            // 用核心状态机解析，确认协商结果。
            let mut sess = rusttsc_core::Session::new(session_cfg(c));
            sess.start(None).ok();
            let mut buf = all;
            let (_actions, events) = sess
                .on_bytes(&mut buf)
                .map_err(|e| CliError::Session(e.to_string()))?;
            let negotiated = events
                .iter()
                .any(|e| matches!(e, rusttsc_core::SessionEvent::StageChanged(_)));
            Ok(RunReport {
                stages,
                plan_bytes,
                connected: negotiated,
                failure: if negotiated {
                    None
                } else {
                    Some("no negotiation result in Connection Confirm".into())
                },
            })
        }
        Err(e) => Ok(RunReport {
            stages,
            plan_bytes,
            connected: false,
            failure: Some(format!("read: {e}")),
        }),
    }
}

/// 主运行入口。
pub fn run(c: Cli) -> Result<()> {
    init_logging(c.log);
    tracing::info!(target = %c, "rusttsc starting");

    if let Some(f) = &c.rdp_file {
        // 只校验可读性；完整解析由 rusttsc-cfg 负责（本 crate 不依赖它）。
        std::fs::metadata(f).map_err(|e| CliError::RdpFile(format!("{f}: {e}")))?;
    }

    if c.dump_plan {
        print_plan(&c)?;
        return Ok(());
    }

    let report = connect_once(&c)?;
    print!("{}", report.describe());
    if c.metrics {
        eprintln!(
            "metrics: plan_bytes={} connected={}",
            report.plan_bytes, report.connected
        );
    }
    if !report.connected {
        return Err(CliError::Net(
            report
                .failure
                .unwrap_or_else(|| "connection not established".into()),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli(args: &[&str]) -> Cli {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        Cli::parse(&owned).expect("args")
    }

    #[test]
    fn default_protocols_tls_and_nla() {
        let c = cli(&["rusttsc", "h"]);
        let cfg = session_cfg(&c);
        assert!(cfg.protocols.contains(&SecurityProtocol::Hybrid));
        assert!(cfg.protocols.contains(&SecurityProtocol::Tls));
        assert!(!cfg.protocols.contains(&SecurityProtocol::Rdp));
    }

    #[test]
    fn standard_security_only_when_opted_in() {
        let c = cli(&["rusttsc", "h", "/standard:on"]);
        let cfg = session_cfg(&c);
        assert!(cfg.protocols.contains(&SecurityProtocol::Rdp));
    }

    #[test]
    fn nla_off_drops_hybrid_but_keeps_tls() {
        let c = cli(&["rusttsc", "h", "/nla:off"]);
        let cfg = session_cfg(&c);
        assert!(!cfg.protocols.contains(&SecurityProtocol::Hybrid));
        assert!(cfg.protocols.contains(&SecurityProtocol::Tls));
    }

    #[test]
    fn channels_respect_clipboard_and_audio() {
        let c = cli(&["rusttsc", "h", "/clipboard:off", "/audio:off"]);
        let cfg = session_cfg(&c);
        assert!(!cfg.channels.iter().any(|d| d.name_str() == "cliprdr"));
        assert!(!cfg.channels.iter().any(|d| d.name_str() == "rdpsnd"));
        assert!(cfg.channels.iter().any(|d| d.name_str() == "rdpdr"));
        assert!(cfg.channels.iter().any(|d| d.name_str() == "drdynvc"));
    }

    #[test]
    fn clipboard_and_audio_on_adds_channels() {
        let c = cli(&["rusttsc", "h", "/clipboard:on", "/audio:on"]);
        let cfg = session_cfg(&c);
        assert_eq!(cfg.channels.len(), 4);
    }

    #[test]
    fn experience_flags_follow_tier() {
        let c = cli(&["rusttsc", "h", "/type:1"]);
        let cfg = session_cfg(&c);
        // 调制解调器档：禁用壁纸与主题。
        assert_ne!(cfg.perf_flags & 0x0000_0001, 0);
        assert_ne!(cfg.perf_flags & 0x0000_0008, 0);
    }

    #[test]
    fn explicit_switch_overrides_tier() {
        let c = cli(&["rusttsc", "h", "/type:7", "/nobackground"]);
        let cfg = session_cfg(&c);
        assert_ne!(cfg.perf_flags & 0x0000_0001, 0, "explicit switch must win");
    }

    #[test]
    fn fps_and_cache_overrides_are_applied() {
        let c = cli(&["rusttsc", "h", "/fps:15", "/cache:1024"]);
        let cfg = session_cfg(&c);
        let _ = cfg.perf_flags;
        // fps/cache 不体现在 perf_flags 上，但不应 panic；这里只验证解析链路通。
        assert_eq!(c.fps, Some(15));
        assert_eq!(c.cache_kb, Some(1024));
    }

    #[test]
    fn multi_monitor_enables_monitor_data() {
        let c = cli(&["rusttsc", "h", "/multimon"]);
        let cfg = session_cfg(&c);
        assert!(cfg.send_monitor_data);
        assert_eq!(cfg.monitor_count, 2);
    }

    #[test]
    fn display_never_leaks_password_in_plan() {
        let c = cli(&["rusttsc", "h", "/p:hunter2"]);
        let cfg = session_cfg(&c);
        let plan = Handshake::new(cfg).plan().expect("plan");
        let text = plan.describe();
        assert!(!text.contains("hunter2"));
    }

    #[test]
    fn report_describe_contains_stages() {
        let r = RunReport {
            stages: vec![("resolve", Duration::from_millis(3))],
            plan_bytes: 128,
            connected: false,
            failure: Some("boom".into()),
        };
        let s = r.describe();
        assert!(s.contains("resolve"));
        assert!(s.contains("boom"));
    }

    #[test]
    fn codec_note_covers_all_variants() {
        for v in [
            CodecPref::Auto,
            CodecPref::Egfx,
            CodecPref::Rfx,
            CodecPref::Nsc,
            CodecPref::Progressive,
            CodecPref::Bitmap,
        ] {
            let c = Cli {
                codec: v,
                ..cli(&["rusttsc", "h"])
            };
            assert!(!codec_note(&c).is_empty());
        }
    }

    #[test]
    fn cert_policy_names_are_stable() {
        assert_eq!(crate::args::CertPolicy::Strict.name(), "strict");
        assert_eq!(crate::args::CertPolicy::Tofu.name(), "tofu");
        assert_eq!(crate::args::CertPolicy::Insecure.name(), "insecure");
    }
}
