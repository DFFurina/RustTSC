//! 连接状态与窗口标题/状态栏文本。全部是纯函数，便于单测。

use std::time::Duration;

use crate::present::Viewport;

/// 连接生命周期。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnStage {
    /// 还没有开始连（例如缺少口令）。
    #[default]
    Idle,
    /// 后台正在拨号。
    Connecting,
    /// 已建立会话。
    Live,
    /// 会话正常结束。
    Closed,
    /// 拨号或会话失败。
    Failed,
}

impl ConnStage {
    /// 一句话状态名。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Connecting => "connecting",
            Self::Live => "live",
            Self::Closed => "closed",
            Self::Failed => "failed",
        }
    }
}

/// 窗口里画的像素从哪来：本地自检图案，还是真实远端画面。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PixelSource {
    /// 还没连（或 `--host` 为空）：画内置图案。
    #[default]
    Local,
    /// 已连上，但远端还没送来第一块脏矩形。
    Waiting,
    /// 正在画远端画面。
    Remote,
}

impl PixelSource {
    /// 状态栏/日志里的一句话。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "local pattern",
            Self::Waiting => "waiting remote pixels",
            Self::Remote => "remote pixels",
        }
    }

    /// 由「会话阶段 + 远端脏矩形计数」定状态。
    pub const fn of(stage: ConnStage, remote_rects: u64) -> Self {
        if remote_rects > 0 {
            Self::Remote
        } else if matches!(stage, ConnStage::Connecting | ConnStage::Live) {
            Self::Waiting
        } else {
            Self::Local
        }
    }
}

/// 状态文本需要的全部读数。
#[derive(Debug, Clone, Default)]
pub struct StatusInput {
    /// 目标 `host:port`。
    pub server: String,
    /// 连接阶段。
    pub stage: ConnStage,
    /// 像素来源。
    pub source: PixelSource,
    /// TLS 版本，例如 `TLSv1_3`。
    pub tls_version: Option<String>,
    /// 证书链长度。
    pub tls_chain: usize,
    /// 叶子证书 SHA-256 前 16 个十六进制字符。
    pub tls_fp16: String,
    /// 桌面尺寸。
    pub desktop: (u16, u16),
    /// 窗口画布尺寸。
    pub canvas: (u32, u32),
    /// 实测帧率。
    pub fps: f64,
    /// 下行字节。
    pub rx_bytes: u64,
    /// 上行字节。
    pub tx_bytes: u64,
    /// 平均 RTT。
    pub rtt: Option<Duration>,
    /// 丢帧数。
    pub dropped: u64,
    /// 失败原因。
    pub failure: Option<String>,
}

/// 字节数压成人类可读的短串。
pub fn human_bytes(n: u64) -> String {
    const K: f64 = 1024.0;
    let v = n as f64;
    if v < K {
        format!("{n}B")
    } else if v < K * K {
        format!("{:.1}K", v / K)
    } else if v < K * K * K {
        format!("{:.1}M", v / (K * K))
    } else {
        format!("{:.2}G", v / (K * K * K))
    }
}

/// 平均 RTT 压成短串，无采样显示 `-`。
pub fn human_rtt(rtt: Option<Duration>) -> String {
    match rtt {
        None => "-".to_string(),
        Some(d) => {
            let us = d.as_micros();
            if us < 1000 {
                format!("{us}us")
            } else {
                format!("{:.1}ms", d.as_secs_f64() * 1000.0)
            }
        }
    }
}

/// 窗口标题：`server / tls / 分辨率 / fps / rx-tx / rtt`。
pub fn format_title(s: &StatusInput) -> String {
    let server = if s.server.is_empty() {
        "<none>".to_string()
    } else {
        s.server.clone()
    };
    let tls = match &s.tls_version {
        Some(v) if !s.tls_fp16.is_empty() => {
            format!("{v}/chain={}/sha256={}", s.tls_chain, s.tls_fp16)
        }
        Some(v) => v.clone(),
        None => "no-tls".to_string(),
    };
    let mut out = format!(
        "RustTSC [{}] {} | {} | {}x{} | {:.1} fps | rx {} tx {} | rtt {}",
        s.stage.label(),
        server,
        tls,
        s.desktop.0,
        s.desktop.1,
        s.fps,
        human_bytes(s.rx_bytes),
        human_bytes(s.tx_bytes),
        human_rtt(s.rtt),
    );
    if s.stage == ConnStage::Failed {
        if let Some(f) = &s.failure {
            out.push_str(" | ");
            out.push_str(f);
        }
    }
    out
}

/// 状态栏一行（窗口内，用内置点阵字模画）。
pub fn format_bar(s: &StatusInput) -> String {
    let mut line = format!(
        "{} {} {}x{} scale {:.2} {:.1}fps rx {} tx {} rtt {} drop {} | {}",
        s.stage.label(),
        short_server(&s.server),
        s.desktop.0,
        s.desktop.1,
        viewport_scale_text(s),
        s.fps,
        human_bytes(s.rx_bytes),
        human_bytes(s.tx_bytes),
        human_rtt(s.rtt),
        s.dropped,
        s.source.label(),
    );
    if let Some(f) = &s.failure {
        line.push_str(" | ");
        line.push_str(f);
    }
    line
}

/// 画布与远端的缩放倍率，仅用于展示。
fn viewport_scale_text(s: &StatusInput) -> f32 {
    if s.desktop.0 == 0 || s.canvas.0 == 0 {
        return 1.0;
    }
    (s.canvas.0 as f32 / s.desktop.0 as f32).min(s.canvas.1 as f32 / s.desktop.1 as f32)
}

/// 状态栏里只留主机名，端口太占地方。
fn short_server(server: &str) -> String {
    let s = server.rsplit(':').next().unwrap_or(server);
    s.chars().take(24).collect()
}

/// 把 viewport 折算成状态栏里用的缩放倍率文本，测试用。
pub fn scale_text_of(v: &Viewport) -> String {
    format!("{:.2}", v.scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> StatusInput {
        StatusInput {
            server: "10.0.0.5:3389".into(),
            stage: ConnStage::Live,
            source: PixelSource::Remote,
            tls_version: Some("TLSv1_3".into()),
            tls_chain: 2,
            tls_fp16: "0123456789abcdef".into(),
            desktop: (1920, 1080),
            canvas: (1280, 720),
            fps: 29.97,
            rx_bytes: 5 * 1024 * 1024,
            tx_bytes: 4096,
            rtt: Some(Duration::from_micros(12_400)),
            dropped: 3,
            failure: None,
        }
    }

    #[test]
    fn title_has_every_required_field() {
        let t = format_title(&sample());
        for k in [
            "10.0.0.5:3389",
            "TLSv1_3",
            "1920x1080",
            "fps",
            "rx",
            "tx",
            "rtt",
            "live",
        ] {
            assert!(t.contains(k), "title missing {k}: {t}");
        }
    }

    #[test]
    fn title_falls_back_when_nothing_is_known_yet() {
        let t = format_title(&StatusInput::default());
        assert!(t.contains("idle"));
        assert!(t.contains("<none>"));
        assert!(t.contains("no-tls"));
        assert!(t.contains("rtt -"));
    }

    #[test]
    fn failure_reason_is_shown() {
        let mut s = sample();
        s.stage = ConnStage::Failed;
        s.failure = Some("[credential/nla] bad password".into());
        assert!(format_title(&s).contains("bad password"));
        assert!(format_bar(&s).contains("bad password"));
    }

    #[test]
    fn bytes_and_rtt_are_compact() {
        assert_eq!(human_bytes(512), "512B");
        assert_eq!(human_bytes(2048), "2.0K");
        assert_eq!(human_bytes(3 * 1024 * 1024), "3.0M");
        assert_eq!(human_rtt(None), "-");
        assert_eq!(human_rtt(Some(Duration::from_micros(700))), "700us");
        assert!(human_rtt(Some(Duration::from_micros(12_400))).ends_with("ms"));
    }

    #[test]
    fn bar_is_one_line_and_carries_drops() {
        let b = format_bar(&sample());
        assert!(!b.contains('\n'));
        assert!(b.contains("drop 3"));
    }

    #[test]
    fn bar_says_where_the_pixels_come_from() {
        // 本地图案模式必须与远端画面在状态栏上分得清。
        assert!(format_bar(&StatusInput::default()).contains("local pattern"));
        let mut s = sample();
        s.source = PixelSource::Waiting;
        assert!(format_bar(&s).contains("waiting remote pixels"));
        assert!(format_bar(&s).contains("remote pixels"));
        assert!(format_bar(&sample()).contains("remote pixels"));
    }

    #[test]
    fn pixel_source_follows_stage_and_remote_count() {
        assert_eq!(PixelSource::of(ConnStage::Idle, 0), PixelSource::Local);
        assert_eq!(PixelSource::of(ConnStage::Connecting, 0), PixelSource::Waiting);
        assert_eq!(PixelSource::of(ConnStage::Live, 0), PixelSource::Waiting);
        assert_eq!(PixelSource::of(ConnStage::Live, 7), PixelSource::Remote);
        assert_eq!(PixelSource::of(ConnStage::Closed, 0), PixelSource::Local);
        for s in [
            PixelSource::Local,
            PixelSource::Waiting,
            PixelSource::Remote,
        ] {
            assert!(!s.label().is_empty());
        }
    }

    #[test]
    fn stage_labels_are_stable() {
        assert_eq!(ConnStage::default(), ConnStage::Idle);
        for s in [
            ConnStage::Idle,
            ConnStage::Connecting,
            ConnStage::Live,
            ConnStage::Closed,
            ConnStage::Failed,
        ] {
            assert!(!s.label().is_empty());
        }
    }
}
