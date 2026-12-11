//! 手动拨号验证程序：命令行传 host/user，口令从环境变量 `RDP_PASS` 读。
//!
//! ```text
//! set RDP_PASS=...
//! cargo run -p rusttsc-net --example dial -- --host 192.0.2.10 --user alice --seconds 5
//! cargo run -p rusttsc-net --example dial -- --host rdp.example --user alice --tofu tofu.txt
//! cargo run -p rusttsc-net --example dial -- --host 192.0.2.10 --user alice --insecure --no-nla
//! ```
//!
//! 支持 `--proxy socks5://user:pass@host:port`、`--gw host:port`、`--gw-user/--gw-pass`。
//! 口令只从环境变量或命令行参数读，任何日志里都不会出现。

use std::time::{Duration, Instant};

use rusttsc_net::chan::ChanCfg;
use rusttsc_net::{
    CertPolicy, ConnectOpts, GatewayCfg, GwAuth, GwTransport, NetMetrics, ProxyCfg, SessionCfg,
    SessionEvent, TlsOpts,
};

#[derive(Debug)]
struct Args {
    host: String,
    port: u16,
    user: String,
    password: Option<String>,
    domain: Option<String>,
    width: u16,
    height: u16,
    tofu: Option<String>,
    insecure: bool,
    no_nla: bool,
    probe: bool,
    seconds: u64,
    proxy: Option<String>,
    gateway: Option<String>,
    gw_user: Option<String>,
    gw_pass: Option<String>,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 3389,
            user: String::new(),
            password: None,
            domain: None,
            width: 1280,
            height: 800,
            tofu: None,
            insecure: false,
            no_nla: false,
            probe: false,
            seconds: 5,
            proxy: None,
            gateway: None,
            gw_user: None,
            gw_pass: None,
        }
    }
}

fn usage() -> String {
    [
        "rusttsc-net dial --host <HOST> --user <USER> [options]",
        "",
        "  --host <HOST>        目标主机（必填）",
        "  --user <USER>        用户名（必填）",
        "  --port <PORT>        端口，默认 3389",
        "  --pass <PASS>        口令；不传就从环境变量 RDP_PASS 读",
        "  --domain <DOMAIN>    域",
        "  --size <WxH>         桌面尺寸，默认 1280x800",
        "  --tofu <FILE>        用 TOFU 策略并把指纹存到 FILE",
        "  --insecure           不校验证书（仅本地自签环境）",
        "  --no-nla             只用 TLS 图形登录（不推荐）",
        "  --probe              只跑到 TLS 握手，打印证书指纹与协商参数后退出",
        "  --seconds <N>        连上后跑几秒，默认 5",
        "  --proxy <URL>        socks5://[user:pass@]host:port 或 http://host:port",
        "  --gw <HOST:PORT>     RD Gateway",
        "  --gw-user <USER>     网关用户名",
        "  --gw-pass <PASS>     网关口令",
    ]
    .join("\n")
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || -> Result<String, String> {
            it.next().ok_or_else(|| format!("missing value for {flag}"))
        };
        match flag.as_str() {
            "-h" | "--help" => return Err(usage()),
            "--host" => args.host = value()?,
            "--port" => args.port = value()?.parse().map_err(|e| format!("bad port: {e}"))?,
            "--user" => args.user = value()?,
            "--pass" => args.password = Some(value()?),
            "--domain" => args.domain = Some(value()?),
            "--size" => {
                let raw = value()?;
                let (w, h) = raw
                    .split_once('x')
                    .ok_or_else(|| format!("bad size: {raw}"))?;
                args.width = w.parse().map_err(|e| format!("bad width: {e}"))?;
                args.height = h.parse().map_err(|e| format!("bad height: {e}"))?;
            }
            "--tofu" => args.tofu = Some(value()?),
            "--insecure" => args.insecure = true,
            "--no-nla" => args.no_nla = true,
            "--probe" => args.probe = true,
            "--seconds" => {
                args.seconds = value()?.parse().map_err(|e| format!("bad seconds: {e}"))?
            }
            "--proxy" => args.proxy = Some(value()?),
            "--gw" => args.gateway = Some(value()?),
            "--gw-user" => args.gw_user = Some(value()?),
            "--gw-pass" => args.gw_pass = Some(value()?),
            other => return Err(format!("unknown option {other}\n\n{}", usage())),
        }
    }
    if args.host.is_empty() || args.user.is_empty() {
        return Err(usage());
    }
    if args.password.is_none() {
        args.password = std::env::var("RDP_PASS").ok();
    }
    Ok(args)
}

fn parse_proxy(raw: &str) -> Result<ProxyCfg, String> {
    let (scheme, rest) = raw.split_once("://").ok_or("proxy needs a scheme")?;
    let (auth, hostport) = match rest.rsplit_once('@') {
        Some((a, h)) => (Some(a), h),
        None => (None, rest),
    };
    let (host, port) = hostport.rsplit_once(':').ok_or("proxy needs host:port")?;
    let port: u16 = port.parse().map_err(|e| format!("bad proxy port: {e}"))?;
    let user = auth.and_then(|a| a.split_once(':').map(|(u, p)| (u.to_owned(), p.to_owned())));
    match scheme {
        "socks5" => Ok(ProxyCfg::Socks5 {
            host: host.to_owned(),
            port,
            user,
        }),
        "http" | "https" => Ok(ProxyCfg::HttpConnect {
            host: host.to_owned(),
            port,
            user,
        }),
        other => Err(format!("unsupported proxy scheme {other}")),
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = match parse_args() {
        Ok(args) => args,
        Err(text) => {
            eprintln!("{text}");
            std::process::exit(2);
        }
    };

    let password = args
        .password
        .clone()
        .ok_or("password missing: pass --pass or set RDP_PASS")?;
    let mut opts = ConnectOpts::new(&args.host, &args.user, password)
        .with_port(args.port)
        .with_desktop(args.width, args.height)
        .with_domain(args.domain.clone());
    if args.no_nla {
        opts = opts.without_nla();
    }
    opts.tls.policy = if let Some(path) = &args.tofu {
        CertPolicy::Tofu { store: path.into() }
    } else if args.insecure {
        CertPolicy::Insecure
    } else {
        CertPolicy::Strict
    };
    opts.tls.backend = TlsOpts::default().backend;

    if let Some(raw) = &args.proxy {
        opts.dial.proxy = Some(parse_proxy(raw)?);
    }
    if let Some(raw) = &args.gateway {
        let (host, port) = raw.rsplit_once(':').ok_or("gateway needs host:port")?;
        opts.dial.gateway = Some(GatewayCfg {
            host: host.to_owned(),
            port: port.parse().map_err(|e| format!("bad gateway port: {e}"))?,
            transport: GwTransport::RdgHttp,
            auth: match (&args.gw_user, &args.gw_pass) {
                (Some(user), Some(pass)) => GwAuth::Basic {
                    user: user.clone(),
                    pass: pass.clone(),
                },
                _ => GwAuth::None,
            },
            tls: true,
            target_host: args.host.clone(),
            target_port: args.port,
        });
    }

    println!(
        "dial {}:{} user={} domain={} size={}x{} policy={:?} nla={}",
        args.host,
        args.port,
        args.user,
        args.domain.as_deref().unwrap_or("-"),
        args.width,
        args.height,
        opts.tls.policy,
        !args.no_nla
    );

    if args.probe {
        let started = Instant::now();
        let info = rusttsc_net::probe_tls(&opts).await?;
        println!(
            "tls probe ok in {:?}: version={} cipher={} chain={} sha256={} pubkey={}B",
            started.elapsed(),
            info.version.as_deref().unwrap_or("-"),
            info.cipher.as_deref().unwrap_or("-"),
            info.chain_len,
            info.fingerprint,
            info.pubkey.len()
        );
        return Ok(());
    }

    let started = Instant::now();
    let connected = rusttsc_net::connect(opts).await?;
    println!(
        "connected in {:?}: desktop={}x{}, io_channel={}, user_channel={}, share_id={:#x}",
        started.elapsed(),
        connected.result.desktop_size.width,
        connected.result.desktop_size.height,
        connected.result.io_channel_id,
        connected.result.user_channel_id,
        connected.result.share_id,
    );
    println!(
        "tls: version={} cipher={} chain={} sha256={}",
        connected.tls.version.as_deref().unwrap_or("-"),
        connected.tls.cipher.as_deref().unwrap_or("-"),
        connected.tls.chain_len,
        connected.tls.fingerprint,
    );
    println!("subject_public_key: {} bytes", connected.tls.pubkey.len());
    #[cfg(feature = "nla")]
    {
        match &connected.nla {
            Some(outcome) => println!(
                "nla: version={} server_bound={} hybrid_ex={}",
                outcome.version, outcome.server_bound, outcome.early_user_auth
            ),
            None => println!("nla: not performed"),
        }
    }
    #[cfg(not(feature = "nla"))]
    println!("nla: feature disabled in this build");

    let cfg: SessionCfg = connected.session_cfg();
    let metrics = NetMetrics::new();
    let (hub, mut ends, out_rx) = connected.channels(ChanCfg::default());
    let (mut handle, io) =
        rusttsc_net::session::session_io(&cfg, metrics.clone(), Default::default());
    let cancel = handle.cancel.clone();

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

    let deadline = Instant::now() + Duration::from_secs(args.seconds);
    let mut events = 0u64;
    let mut graphics = 0u64;
    while Instant::now() < deadline {
        let timeout = tokio::time::timeout(Duration::from_millis(500), handle.next_event()).await;
        match timeout {
            Ok(Some(SessionEvent::Graphics(_))) => {
                events += 1;
                graphics += 1;
            }
            Ok(Some(SessionEvent::Terminate(reason))) => {
                println!("server terminated the session: {reason}");
                break;
            }
            Ok(Some(other)) => {
                events += 1;
                println!("event: {other:?}");
            }
            Ok(None) => break,
            Err(_) => {}
        }
        // 顺便把入站通道队列排空，避免端点堆满。
        for (kind, rx) in ends.inbound.iter_mut() {
            while let Ok(msg) = rx.try_recv() {
                println!(
                    "channel {}: {} bytes from {}",
                    kind.name(),
                    msg.payload.len(),
                    msg.chan_id
                );
            }
        }
    }

    println!(
        "session stopped: events={} graphics={} metrics={}",
        events,
        graphics,
        metrics.snap().one_line()
    );
    cancel.cancel();
    match tokio::time::timeout(Duration::from_secs(3), runner).await {
        Ok(Ok(Ok(()))) => println!("session loop returned cleanly"),
        Ok(Ok(Err(e))) => println!("session loop ended: {e}"),
        Ok(Err(e)) => println!("session task panicked: {e}"),
        Err(_) => println!("session task did not stop within 3s"),
    }
    let snap = metrics.snap();
    println!(
        "final: tx={}B rx={}B pdus={}/{} dropped={} avg_rtt={}us avg_decode={}us",
        snap.tx_bytes,
        snap.rx_bytes,
        snap.tx_pdus,
        snap.rx_pdus,
        snap.dropped_frames,
        snap.avg_rtt_us,
        snap.avg_decode_us
    );
    Ok(())
}
