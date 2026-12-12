//! 命令行入口：前台运行、服务控制、自检。
//!
//! 日志用一个极小的 tracing 订阅器直接写 stderr（或 `--log-file`），
//! 不引入额外依赖，也不落任何文件除非显式指定。

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use clap::{Parser, Subcommand};
use tracing::field::{Field, Visit};
use tracing::span;
use tracing::{Event, Level, Metadata, Subscriber};

use rusttsc_server::config::Config;
use rusttsc_server::error::{Result, ServerError};
use rusttsc_server::{selftest, service, tls};

#[derive(Parser, Debug)]
#[command(name = "rusttsc-server", version, about = "RustTSC Windows RDP server")]
struct Cli {
    /// 配置文件路径，缺省用 %ProgramData%\RustTSC\server.json
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// 监听地址覆盖
    #[arg(long)]
    bind: Option<String>,
    /// 端口覆盖
    #[arg(long)]
    port: Option<u16>,
    /// 关闭 TLS（仅调试）
    #[arg(long)]
    no_tls: bool,
    /// 前台运行（服务模式之外的默认行为）
    #[arg(long)]
    foreground: bool,
    /// 日志级别：error/warn/info/debug/trace
    #[arg(long, default_value = "info")]
    log_level: String,
    /// 日志文件；缺省写 stderr
    #[arg(long)]
    log_file: Option<PathBuf>,
    /// 写入默认配置后退出
    #[arg(long)]
    init_config: bool,
    /// 生成（或复用）自签证书并打印指纹后退出
    #[arg(long)]
    gen_cert: bool,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// 安装 Windows 服务
    Install,
    /// 卸载 Windows 服务
    Uninstall,
    /// 启动 Windows 服务
    Start,
    /// 停止 Windows 服务
    Stop,
    /// 查询 Windows 服务状态
    Status,
    /// 自检与实测
    Selftest {
        /// gpu / dxgi / capture / pipeline / encode / input / idle / all
        what: String,
        /// 计时迭代次数
        #[arg(long, default_value_t = 30)]
        frames: usize,
        /// 空闲采样秒数
        #[arg(long, default_value_t = 10)]
        secs: u64,
        /// 只采这个标题的窗口（走 PrintWindow）；不填采整个桌面
        #[arg(long)]
        window: Option<String>,
    },
}

fn main() {
    let _ = START.set(std::time::Instant::now());
    let cli = Cli::parse();
    let level = parse_level(&cli.log_level);
    init_logging(level, cli.log_file.clone());

    if let Err(e) = run(cli) {
        eprintln!("ERROR {e}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    let path = cli.config.clone().unwrap_or_else(Config::default_path);

    if cli.init_config {
        Config::write_default(&path)?;
        println!("wrote {}", path.display());
        return Ok(());
    }

    let mut cfg = Config::load(&path)?;
    if let Some(b) = &cli.bind {
        cfg.bind = b.clone();
    }
    if let Some(p) = cli.port {
        cfg.port = p;
    }
    if cli.no_tls {
        cfg.tls.enabled = false;
        cfg.nla.enabled = false;
        cfg.nla.required = false;
    }
    rusttsc_server::session::check_capture_cfg(&cfg)?;

    if cli.gen_cert {
        let id = tls::ensure(&cfg.tls)?;
        println!("cert={}", id.cert.display());
        println!("key={}", id.key.display());
        println!("sha256={}", id.fingerprint);
        return Ok(());
    }

    match &cli.cmd {
        Some(Cmd::Install) | Some(Cmd::Uninstall) | Some(Cmd::Start) | Some(Cmd::Stop)
        | Some(Cmd::Status) => {
            let cmd = match cli.cmd {
                Some(Cmd::Install) => service::ServiceCmd::Install,
                Some(Cmd::Uninstall) => service::ServiceCmd::Uninstall,
                Some(Cmd::Start) => service::ServiceCmd::Start,
                Some(Cmd::Stop) => service::ServiceCmd::Stop,
                _ => service::ServiceCmd::Status,
            };
            return service::control(&cfg.service, cmd);
        }
        Some(Cmd::Selftest {
            what,
            frames,
            secs,
            window,
        }) => {
            let cmd = selftest::Cmd::parse(what)
                .ok_or_else(|| ServerError::cfg(format!("unknown selftest `{what}`")))?;
            return selftest::run(cmd, *frames, *secs, window.as_deref());
        }
        None => {}
    }

    if !cli.foreground && cfg.service.name.is_empty() {
        return Err(ServerError::cfg("service.name must not be empty"));
    }

    // 由 SCM 拉起时（没有 --foreground）必须走服务 dispatcher：不向 SCM 回报
    // START_PENDING/RUNNING 的话，`sc start` 会在 30 秒后以 1053 失败。
    // 服务名非空且非前台 = 服务模式。
    #[cfg(windows)]
    if !cli.foreground {
        return service::run_as_service(cfg);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| ServerError::Io(std::io::Error::other(e)))?;
    rt.block_on(serve(cfg))
}

/// 前台主循环。
async fn serve(cfg: Config) -> Result<()> {
    let listener = rusttsc_server::listener::Listener::bind(cfg).await?;
    let local = listener.local_addr();
    tracing::info!(
        %local,
        startup_ms = START.get().map(|t| t.elapsed().as_millis()).unwrap_or(0),
        "foreground server started"
    );
    let stop = listener.stop_receiver();
    let run = listener.run();
    tokio::pin!(run);
    let mut stop = stop;
    tokio::select! {
        r = &mut run => r,
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("ctrl-c received, shutting down");
            Ok(())
        }
        _ = stop.changed() => Ok(()),
    }
}

/// 进程启动时刻，用于报启动耗时。
static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn parse_level(s: &str) -> Level {
    match s.to_ascii_lowercase().as_str() {
        "error" => Level::ERROR,
        "warn" | "warning" => Level::WARN,
        "debug" => Level::DEBUG,
        "trace" => Level::TRACE,
        _ => Level::INFO,
    }
}

/// 极简 stderr / 文件日志订阅器。
struct Logger {
    level: Level,
    out: Mutex<Box<dyn Write + Send>>,
}

impl Subscriber for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= &self.level
    }

    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }

    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}

    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut f = Fields::default();
        event.record(&mut f);
        let line = if f.extra.is_empty() {
            format!("{} {}\n", event.metadata().level(), f.msg)
        } else {
            format!(
                "{} {} {}\n",
                event.metadata().level(),
                f.msg,
                f.extra.join(" ")
            )
        };
        if let Ok(mut out) = self.out.lock() {
            let _ = out.write_all(line.as_bytes());
            let _ = out.flush();
        }
    }

    fn enter(&self, _: &span::Id) {}

    fn exit(&self, _: &span::Id) {}
}

/// 事件字段收集器：`message` 单独取，其余按 `k=v` 拼接。
#[derive(Default)]
struct Fields {
    msg: String,
    extra: Vec<String>,
}

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.msg = format!("{value:?}").trim_matches('"').to_owned();
        } else {
            self.extra.push(format!("{}={:?}", field.name(), value));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.msg = value.to_owned();
        } else {
            self.extra.push(format!("{}={}", field.name(), value));
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "message" {
            self.msg = value.to_string();
        } else {
            self.extra.push(format!("{}={}", field.name(), value));
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        if field.name() == "message" {
            self.msg = value.to_string();
        } else {
            self.extra.push(format!("{}={}", field.name(), value));
        }
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        if field.name() == "message" {
            self.msg = value.to_string();
        } else {
            self.extra.push(format!("{}={}", field.name(), value));
        }
    }
}

/// 安装订阅器；写文件失败就退回 stderr。
fn init_logging(level: Level, path: Option<PathBuf>) {
    let out: Box<dyn Write + Send> = match path.as_ref() {
        Some(p) => match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
        {
            Ok(f) => Box::new(f),
            Err(_) => Box::new(std::io::stderr()),
        },
        None => Box::new(std::io::stderr()),
    };
    let logger = Logger {
        level,
        out: Mutex::new(out),
    };
    let _ = tracing::subscriber::set_global_default(logger);
    tracing::debug!(path = ?path, "logging ready");
}
