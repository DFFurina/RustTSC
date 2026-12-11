//! 完整协议栈拨号：走 `rusttsc-net`（TLS + NLA + 连接序列 + 会话循环）。
//!
//! 与 `run.rs` 的区别：`run.rs` 只用 `rusttsc-core` 的状态机做轻量探测，
//! 这里用完整的异步协议栈，能真正走完安全升级与协商，并跑会话循环收帧。

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ironrdp_pdu::geometry::{InclusiveRectangle, Rectangle};
use ironrdp_session::image::DecodedImage;
use rusttsc_net::{
    connect, run_session, session::session_io, CertPolicy, ChanCfg, ConnectOpts, FrameTap,
    NetError, NetMetrics, SessionEvent,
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
    /// 抓帧落盘结果：路径、尺寸与字节数；未抓帧时为空。
    pub capture: Option<String>,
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
        if let Some(c) = &self.capture {
            s.push_str(&format!("  {:<16} {}\n", "capture", c));
        }
        if let Some(f) = &self.failure {
            s.push_str(&format!("  failure: {f}\n"));
        }
        s
    }
}

/// 累积整幅画面的画布，tap 每收到一个脏矩形就拷贝进去。
///
/// 只在抓帧时创建；BGRA8 每像素 4 字节。
pub struct FrameCanvas {
    /// 宽。
    pub width: u16,
    /// 高。
    pub height: u16,
    /// 行步长，等于 width * 4。
    pub stride: usize,
    /// 整幅 BGRA 像素。
    pub bgra: Vec<u8>,
    /// 记录哪些像素被服务端更新过；只有部分脏矩形时用来区分「没画」和「画成黑」。
    pub painted: Vec<bool>,
    /// 收到过的 GraphicsUpdate 次数。
    pub updates: u64,
}

impl FrameCanvas {
    /// 按画布尺寸建一张全零的 BGRA 图。
    pub fn new(width: u16, height: u16) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let stride = usize::from(w) * 4;
        let px = usize::from(h) * usize::from(w);
        Self {
            width: w,
            height: h,
            stride,
            bgra: vec![0; stride * usize::from(h)],
            painted: vec![false; px],
            updates: 0,
        }
    }

    /// 把源图里 `rect` 区域的像素拷到画布同一位置。越界部分跳过。
    pub fn blit_rect(&mut self, src: &DecodedImage, rect: &InclusiveRectangle) {
        let bpp = src.bytes_per_pixel();
        let src_stride = src.stride();
        let data = src.data();
        let src_w = usize::from(src.width());
        let src_h = usize::from(src.height());
        if bpp == 0 || src_w == 0 || src_h == 0 {
            return;
        }
        let row_len = usize::from(rect.width()) * bpp;
        let x0 = usize::from(rect.left) * bpp;
        let canvas_h = usize::from(self.height);
        let canvas_w = usize::from(self.width);
        for y in usize::from(rect.top)..=usize::from(rect.bottom) {
            if y >= src_h || y >= canvas_h {
                continue;
            }
            let s0 = y * src_stride + x0;
            let s1 = s0 + row_len;
            let d0 = y * self.stride + x0;
            if s1 > data.len() || d0 + row_len > self.bgra.len() {
                continue;
            }
            self.bgra[d0..d0 + row_len].copy_from_slice(&data[s0..s1]);
            let x_end = (x0 + row_len) / bpp;
            let row_px = y * canvas_w;
            for x in (x0 / bpp)..x_end.min(canvas_w) {
                self.painted[row_px + x] = true;
            }
        }
    }

    /// 编码成 PNG 字节。
    pub fn to_png(&self) -> Vec<u8> {
        crate::png::encode_bgra8(&self.bgra, self.stride, self.width, self.height)
    }

    /// 是否一个非零字节都没有（全黑）。
    pub fn is_all_zero(&self) -> bool {
        self.bgra.iter().all(|&b| b == 0)
    }

    /// 被服务端更新过的像素占比。
    pub fn painted_ratio(&self) -> f64 {
        if self.painted.is_empty() {
            return 0.0;
        }
        let n = self.painted.iter().filter(|&&p| p).count();
        n as f64 / self.painted.len() as f64
    }
}

/// 把脏矩形写进共享画布的帧钩子。
pub struct CanvasTap {
    /// 共享画布。
    pub canvas: Arc<Mutex<FrameCanvas>>,
}

impl FrameTap for CanvasTap {
    fn on_frame(&mut self, image: &DecodedImage, rect: &InclusiveRectangle) {
        if let Ok(mut c) = self.canvas.lock() {
            c.blit_rect(image, rect);
            c.updates += 1;
        }
    }
}

/// 把画布写成 PNG，返回「路径 尺寸 字节数」一行描述。
pub fn write_capture(canvas: &FrameCanvas, path: &Path) -> std::result::Result<String, String> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("capture dir {}: {e}", dir.display()))?;
        }
    }
    let bytes = canvas.to_png();
    std::fs::write(path, &bytes).map_err(|e| format!("capture write {}: {e}", path.display()))?;
    let zeros = canvas.bgra.iter().filter(|&&b| b == 0).count();
    let pct = zeros as f64 * 100.0 / canvas.bgra.len().max(1) as f64;
    Ok(format!(
        "{} {}x{} {} bytes updates={} painted={:.1}% zero={:.1}%",
        path.display(),
        canvas.width,
        canvas.height,
        bytes.len(),
        canvas.updates,
        canvas.painted_ratio() * 100.0,
        pct
    ))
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
                    capture: None,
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
            capture: None,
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
        let (handle, mut io) = session_io(&cfg, metrics.clone(), cancel.clone());
        let mut events = handle.events;

        // 抓帧：画布按协商到的桌面尺寸建，非零字节数的判定留给报告。
        let canvas = c
            .capture
            .as_ref()
            .map(|_| Arc::new(Mutex::new(FrameCanvas::new(cfg.width, cfg.height))));
        if let Some(shared) = canvas.clone() {
            io.tap = Some(Box::new(CanvasTap { canvas: shared }));
        }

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

        // 会话结束后把最后一帧（累积画布）落盘，失败不覆盖已有的会话结论。
        if let (Some(path), Some(shared)) = (c.capture.as_ref(), canvas.as_ref()) {
            let out = match shared.lock() {
                Ok(canvas) => write_capture(&canvas, path),
                Err(_) => Err("capture canvas lock poisoned".to_string()),
            };
            match out {
                Ok(line) => {
                    tracing::info!(capture = %line, "frame captured");
                    report.capture = Some(line);
                }
                Err(e) => {
                    if report.failure.is_none() {
                        report.failure = Some(e);
                    }
                }
            }
        }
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
            capture: None,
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

    #[test]
    fn canvas_blits_a_partial_rect_without_touching_the_rest() {
        use ironrdp_graphics::image_processing::PixelFormat;
        use ironrdp_session::image::DecodedImage;

        // 源图 4x4 全零；只考拷贝边界，不依赖源图能否写像素。
        let src = DecodedImage::new(PixelFormat::BgrA32, 4, 4);
        let mut canvas = FrameCanvas::new(3, 2);
        // 先给画布铺满 0xff，再看被覆盖的范围。
        for b in canvas.bgra.iter_mut() {
            *b = 0xff;
        }
        canvas.blit_rect(
            &src,
            &InclusiveRectangle {
                left: 1,
                top: 0,
                right: 2,
                bottom: 1,
            },
        );
        let px = |x: usize, y: usize| canvas.bgra[y * canvas.stride + x * 4];
        assert_eq!(px(0, 0), 0xff, "column 0 is outside the rect");
        assert_eq!(px(1, 0), 0, "column 1 was overwritten by the source");
        assert_eq!(px(2, 0), 0);
        assert_eq!(px(2, 1), 0);
        assert_eq!(px(0, 1), 0xff);
        assert_eq!(src.stride(), 16);
        // 2x2 的脏矩形占 3x2 画布的 4/6。
        assert!((canvas.painted_ratio() - 4.0 / 6.0).abs() < 1e-9);
    }

    #[test]
    fn canvas_ignores_a_rect_beyond_both_buffers() {
        use ironrdp_graphics::image_processing::PixelFormat;
        use ironrdp_session::image::DecodedImage;

        let src = DecodedImage::new(PixelFormat::BgrA32, 2, 2);
        let mut canvas = FrameCanvas::new(2, 2);
        // 矩形整体越界，不能 panic，也不能写坏画布。
        canvas.blit_rect(
            &src,
            &InclusiveRectangle {
                left: 0,
                top: 9,
                right: 1,
                bottom: 9,
            },
        );
        assert!(canvas.is_all_zero());
    }

    #[test]
    fn canvas_encodes_to_a_valid_png_header() {
        let canvas = FrameCanvas::new(3, 2);
        let png = canvas.to_png();
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes([png[16], png[17], png[18], png[19]]), 3);
        assert_eq!(u32::from_be_bytes([png[20], png[21], png[22], png[23]]), 2);
        assert!(canvas.is_all_zero());
    }

    #[test]
    fn zero_size_canvas_is_clamped_to_one_pixel() {
        let canvas = FrameCanvas::new(0, 0);
        assert_eq!((canvas.width, canvas.height), (1, 1));
        assert_eq!(canvas.stride, 4);
    }
}
