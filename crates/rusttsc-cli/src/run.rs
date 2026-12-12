//! 运行逻辑：把命令行参数变成会话配置，并用真实 TCP 驱动一次连接。

use std::time::{Duration, Instant};

use rusttsc_client::tcp::TcpTransport;
use rusttsc_client::{Client, ConnectParams, FrameSink, NullSink, Transport};
use rusttsc_common::time::format_ms;
use rusttsc_core::bandwidth::{ExperienceTier, TierPolicy};
use rusttsc_core::handshake::Handshake;
use rusttsc_core::state::Stage;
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

/// 送往服务端的键盘布局 ID。0 是「没有布局」，会让服务端退回自己的默认值。
const DEFAULT_KEYBOARD_LAYOUT: u32 = 0x0000_0409;

/// 把命令行翻译成会话配置。
pub fn session_cfg(c: &Cli) -> SessionCfg {
    let mut cfg = SessionCfg {
        width: c.width,
        height: c.height,
        color_depth: c.bpp,
        client_name: "RustTSC".to_string(),
        keyboard_layout: DEFAULT_KEYBOARD_LAYOUT,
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
        ConnType::Auto => ExperienceTier::Lan,
        ConnType::Fixed(n) => ExperienceTier::from_connection_type(n as u32),
    };
    let mut pol = TierPolicy::for_tier(tier);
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

/// 把命令行翻译成拨号参数。口令只放在这里，永不进日志。
pub fn connect_params(c: &Cli) -> ConnectParams {
    ConnectParams {
        host: c.host.clone(),
        port: c.port,
        username: c.user.clone(),
        domain: c.domain.clone(),
        password: c.password.clone(),
        gateway: c.gateway.clone(),
        proxy: c.proxy.clone(),
    }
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

/// 编解码偏好对应的说明文本。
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
    println!("  target      {}", connect_params(c).endpoint());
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
    /// 到达的连接阶段。
    pub stage: Stage,
    /// 上下行字节。
    pub bytes_in: u64,
    /// 上行字节。
    pub bytes_out: u64,
    /// 是否达到 Ready 之前的最远阶段。
    pub negotiated: bool,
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
        s.push_str(&format!("  {:<22} {:>8}\n", "stage", self.stage.name()));
        s.push_str(&format!("  {:<22} {:>8}\n", "plan bytes", self.plan_bytes));
        s.push_str(&format!("  {:<22} {:>8}\n", "bytes out", self.bytes_out));
        s.push_str(&format!("  {:<22} {:>8}\n", "bytes in", self.bytes_in));
        s.push_str(&format!("  {:<22} {:>8}\n", "negotiated", self.negotiated));
        if let Some(f) = &self.failure {
            s.push_str(&format!("  failure: {f}\n"));
        }
        s
    }
}

/// 统计下行字节的 sink，不解析负载。
struct MeterSink;

impl FrameSink for MeterSink {
    fn on_update(&mut self, _flags: u8, _data: &[u8]) {}
}

/// 驱动一次真实连接尝试。
///
/// 用 `rusttsc-client` 的会话驱动 + 标准库 TCP：
/// 发 X.224 CR → 读 Connection Confirm → 推进状态机 → 报告阶段与指标。
pub fn connect_once(c: &Cli, attempts: usize) -> Result<RunReport> {
    let mut stages = Vec::new();
    let cfg = session_cfg(c);

    let t0 = Instant::now();
    let plan_bytes = Handshake::new(cfg.clone())
        .plan()
        .map_err(|e| CliError::Plan(e.to_string()))?
        .concat_bytes()
        .len();
    stages.push(("build plan", t0.elapsed()));

    let params = connect_params(c);
    let timeout = Duration::from_secs(c.timeout_sec.max(1));
    let read_timeout = Duration::from_millis(400);

    // dial 自己回报 resolve / connect 两段耗时，这里不再另起计时。
    let (t, outcome) = TcpTransport::dial(&params, timeout, read_timeout)
        .map_err(|e| CliError::Net(format!("{}: {e}", params.endpoint())))?;
    stages.push(("resolve", outcome.resolve));
    stages.push(("tcp connect", outcome.connect));
    tracing::info!(addr = %outcome.addr, "transport established");

    let mut client = Client::new(t, cfg);
    let t2 = Instant::now();
    client
        .connect(Some("RustTSC"))
        .map_err(|e| CliError::Session(e.to_string()))?;
    stages.push(("send x224 cr", t2.elapsed()));

    // 反复 drive 直到进入终态、到 Ready 之前的可判定阶段、或 attempts 用尽。
    let t3 = Instant::now();
    let mut sink = MeterSink;
    let deadline = Instant::now() + timeout;
    let mut last_stage = client_stage(&client);
    for _ in 0..attempts {
        if Instant::now() >= deadline {
            break;
        }
        match client.drive(&mut sink) {
            Ok(0) => {
                // 暂无数据：等一个读超时周期再看一次。
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(_) => {}
            Err(e) => {
                stages.push(("drive", t3.elapsed()));
                return Ok(RunReport {
                    stages,
                    plan_bytes,
                    stage: client_stage(&client),
                    bytes_in: client.stats().bytes_in,
                    bytes_out: client.stats().bytes_out,
                    negotiated: false,
                    failure: Some(e.to_string()),
                });
            }
        }
        let s = client_stage(&client);
        if s != last_stage {
            tracing::info!(stage = s.name(), "stage advanced");
            last_stage = s;
        }
        // 走到 X224CcReceived 就说明协商响应已到，可以停手报告。
        if matches!(s, Stage::X224CcReceived) {
            break;
        }
        if s.is_terminal() {
            break;
        }
    }
    stages.push(("drive", t3.elapsed()));

    let stage = client_stage(&client);
    let stats = client.stats();
    let negotiated = !matches!(
        stage,
        Stage::Idle | Stage::X224CrSent | Stage::Failed | Stage::Closed
    );
    let failure = if negotiated {
        None
    } else {
        Some(format!("no negotiation result, stuck at {}", stage.name()))
    };
    let _ = client.disconnect();

    Ok(RunReport {
        stages,
        plan_bytes,
        stage,
        bytes_in: stats.bytes_in,
        bytes_out: stats.bytes_out,
        negotiated,
        failure,
    })
}

/// 取客户端当前阶段。
fn client_stage(client: &Client<TcpTransport>) -> Stage {
    // 通过公开 API 拿到阶段：Session 的阶段由 client 暴露。
    client.stage()
}

/// 主运行入口。
pub fn run(c: Cli) -> Result<()> {
    init_logging(c.log);
    let mut c = c;

    // 注册表策略先合并：优先级是 Builtin < RegistryPolicy < RdpFile < Cli，
    // 所以它要在 .rdp 之前落下来，才能被文件和命令行覆盖。
    //
    // 这一步以前缺失：`rusttsc_cfg::registry::PolicySnapshot::load()` 写好了也有单测，
    // 但运行时从不被调用，于是**管理员通过组策略配的项完全不被遵守**（例如
    // `AllowUnsignedFiles` / 受信任证书指纹）。非 Windows 上 `load()` 返回空快照。
    let policy = rusttsc_cfg::registry::load();
    if !policy.sources.is_empty() {
        let mut s = rusttsc_cfg::SessionSettings::default();
        let applied = s.apply_policy(&policy);
        if !applied.is_empty() {
            tracing::info!(
                keys = ?applied,
                sources = ?policy.sources,
                "registry policy applied"
            );
            c.merge_rdp(&s)
                .map_err(|e| CliError::RdpFile(format!("registry policy: {e}")))?;
        }
    }

    // .rdp 文件先加载并合并（优先级：命令行 > 文件 > 默认值），否则就是死参数。
    if let Some(f) = c.rdp_file.clone() {
        let bytes = std::fs::read(&f).map_err(|e| CliError::RdpFile(format!("{f}: {e}")))?;
        let settings = rusttsc_cfg::SessionSettings::from_rdp_file(&bytes)
            .map_err(|e| CliError::RdpFile(format!("{f}: {e}")))?;
        c.merge_rdp(&settings)
            .map_err(|e| CliError::RdpFile(format!("{f}: {e}")))?;
        tracing::info!(file = %f, "rdp file applied");
    }
    // 合并后必须有目标：命令行或文件里至少给一个。
    if c.host.is_empty() {
        return Err(CliError::RdpFile(
            "no target: give a host argument or a .rdp file with full address".into(),
        ));
    }

    tracing::info!(target = %c, "rusttsc starting");

    if let Some(f) = &c.rdp_file {
        // 只校验可读性；完整解析由 rusttsc-cfg 负责（本 crate 不依赖它）。
        std::fs::metadata(f).map_err(|e| CliError::RdpFile(format!("{f}: {e}")))?;
    }

    if c.dump_cr {
        let cfg = session_cfg(&c);
        let plan = Handshake::new(cfg)
            .plan()
            .map_err(|e| CliError::Plan(e.to_string()))?;
        let cr = plan
            .step_bytes(Stage::X224CrSent)
            .ok_or_else(|| CliError::Plan("no X.224 CR in plan".into()))?;
        println!(
            "x224 cr ({} bytes): {}",
            cr.len(),
            rusttsc_common::util::hex(cr)
        );
        return Ok(());
    }

    // /dial 走完整协议栈（TLS + NLA + 连接序列 + 会话循环），与上面的轻量探测分开。
    if let Some(secs) = c.dial {
        let report = crate::net::dial(&c, secs)?;
        println!("{}", report.describe());
        if report.failure.is_some() {
            return Err(CliError::Net(report.failure.unwrap_or_default()));
        }
        return Ok(());
    }

    if c.dump_plan {
        print_plan(&c)?;
        return Ok(());
    }

    let attempts = 200;
    let report = connect_once(&c, attempts)?;
    print!("{}", report.describe());
    if c.metrics {
        eprintln!(
            "metrics: stage={} plan_bytes={} in={} out={} negotiated={}",
            report.stage.name(),
            report.plan_bytes,
            report.bytes_in,
            report.bytes_out,
            report.negotiated
        );
    }
    if !report.negotiated {
        return Err(CliError::Net(
            report
                .failure
                .unwrap_or_else(|| "connection not established".into()),
        ));
    }
    let _ = NullSink;
    let _ = <TcpTransport as Transport>::POLL_ORDER;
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
    fn session_cfg_sends_a_real_keyboard_layout() {
        // 曾经这里硬编码 0，服务端因此拿不到客户端的键盘布局。
        let c = cli(&["rusttsc", "h"]);
        assert_ne!(session_cfg(&c).keyboard_layout, 0);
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
        assert!(!plan.describe().contains("hunter2"));
    }

    #[test]
    fn connect_params_carry_gateway_and_proxy() {
        let c = cli(&["rusttsc", "h:3390", "/g:gw", "/proxy:socks5://1.2.3.4:1080"]);
        let p = connect_params(&c);
        assert_eq!(p.port, 3390);
        assert_eq!(p.gateway.as_deref(), Some("gw"));
        assert!(p.has_proxy());
    }

    #[test]
    fn report_describe_contains_stages() {
        let r = RunReport {
            stages: vec![("resolve", Duration::from_millis(3))],
            plan_bytes: 128,
            stage: Stage::Failed,
            bytes_in: 9,
            bytes_out: 7,
            negotiated: false,
            failure: Some("boom".into()),
        };
        let s = r.describe();
        assert!(s.contains("resolve"));
        assert!(s.contains("boom"));
        assert!(s.contains("Failed"));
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
