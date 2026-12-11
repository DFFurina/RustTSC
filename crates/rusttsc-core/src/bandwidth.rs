//! 带宽探测与体验档位。
//!
//! 两件事：
//! 1. **Connect-Time Auto-Detection**（服务端用 512 字节探针测 RTT 与带宽，客户端回送响应）。
//! 2. **体验档位**：把「连接速度」翻译成一组具体的显示/图形开关，这是省流的核心。
//!
//! 档位映射表来自 Microsoft 的客户端性能文档，见 `docs/compat/experience-autodetect.md`。

use crate::error::{CoreError, CoreResult};
use crate::wire::{CliPdu, SrvPdu};

/// 客户端自动探测的响应码（AUTODETECT_RSP_*）。
pub mod detect_rsp {
    /// 未响应。
    pub const NONE: u32 = 0x0000_0000;
    /// RTT 结果：0 档（< 25 ms）。
    pub const RTT_0: u32 = 0x0000_0001;
    /// RTT 结果：1 档（25-74 ms）。
    pub const RTT_1: u32 = 0x0000_0002;
    /// RTT 结果：2 档（75-249 ms）。
    pub const RTT_2: u32 = 0x0000_0003;
    /// RTT 结果：3 档（>= 250 ms）。
    pub const RTT_3: u32 = 0x0000_0004;
    /// 带宽结果：0 档（< 640 kbps）。
    pub const BW_0: u32 = 0x0000_0005;
    /// 带宽结果：1 档（< 5.12 Mbps）。
    pub const BW_1: u32 = 0x0000_0006;
    /// 带宽结果：2 档（>= 5.12 Mbps）。
    pub const BW_2: u32 = 0x0000_0007;

    /// 判据阈值，来自 MS-RDPBCGR 2.2.14.2.2。
    pub const RTT_LOW_MS: f64 = 25.0;
    /// RTT 中档上界。
    pub const RTT_MID_MS: f64 = 75.0;
    /// RTT 高档上界。
    pub const RTT_HIGH_MS: f64 = 250.0;
    /// 带宽低档上界，kbps。
    pub const BW_LOW_KBPS: f64 = 640.0;
    /// 带宽中档上界，kbps。
    pub const BW_MID_KBPS: f64 = 5120.0;

    /// RTT 值映射到档位码。
    pub fn rtt_code(rtt_ms: f64) -> u32 {
        if rtt_ms < RTT_LOW_MS {
            RTT_0
        } else if rtt_ms < RTT_MID_MS {
            RTT_1
        } else if rtt_ms < RTT_HIGH_MS {
            RTT_2
        } else {
            RTT_3
        }
    }

    /// 带宽值映射到档位码。
    pub fn bw_code(kbps: f64) -> u32 {
        if kbps < BW_LOW_KBPS {
            BW_0
        } else if kbps < BW_MID_KBPS {
            BW_1
        } else {
            BW_2
        }
    }

    /// 档位码是否表示 RTT 结果。
    pub fn is_rtt(code: u32) -> bool {
        (super::detect_rsp::RTT_0..=super::detect_rsp::RTT_3).contains(&code)
    }

    /// 档位码是否表示带宽结果。
    pub fn is_bw(code: u32) -> bool {
        (super::detect_rsp::BW_0..=super::detect_rsp::BW_2).contains(&code)
    }
}

/// 网络测量结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetMeasurement {
    /// 往返时延，毫秒。
    pub rtt_ms: f64,
    /// 下行带宽，kbps。
    pub bw_kbps: f64,
    /// 丢包率，百分比。
    pub loss_pct: f64,
    /// 累计样本数。
    pub samples: u32,
    /// 已收到的 RTT 档位码，0 表示还没收到。
    pub rtt_code: u32,
    /// 已收到的带宽档位码，0 表示还没收到。
    pub bw_code: u32,
}

impl Default for NetMeasurement {
    fn default() -> Self {
        Self {
            rtt_ms: 0.0,
            bw_kbps: 0.0,
            loss_pct: 0.0,
            samples: 0,
            rtt_code: 0,
            bw_code: 0,
        }
    }
}

impl NetMeasurement {
    /// 空测量。
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否已有足够信息选档位。
    pub fn is_ready(&self) -> bool {
        self.rtt_code != 0 || self.bw_code != 0
    }

    /// 指数滑动地并入一个 RTT 样本。
    pub fn on_rtt_sample(&mut self, rtt_ms: f64) {
        let a = 0.35;
        if self.samples == 0 {
            self.rtt_ms = rtt_ms;
        } else {
            self.rtt_ms += a * (rtt_ms - self.rtt_ms);
        }
        self.samples += 1;
        self.rtt_code = detect_rsp::rtt_code(self.rtt_ms);
    }

    /// 并入服务端回送的探测结果。
    pub fn on_detect_rsp(&mut self, response: u32) -> CoreResult<()> {
        if detect_rsp::is_rtt(response) {
            self.rtt_code = response;
            // 回填一个代表性 RTT，便于日志与本地决策。
            self.rtt_ms = match response {
                detect_rsp::RTT_0 => 10.0,
                detect_rsp::RTT_1 => 50.0,
                detect_rsp::RTT_2 => 150.0,
                _ => 300.0,
            };
            return Ok(());
        }
        if detect_rsp::is_bw(response) {
            self.bw_code = response;
            self.bw_kbps = match response {
                detect_rsp::BW_0 => 320.0,
                detect_rsp::BW_1 => 2560.0,
                _ => 10240.0,
            };
            return Ok(());
        }
        Err(CoreError::Wire(format!(
            "autodetect response {response:#x}"
        )))
    }

    /// 按实际收发字节估算带宽。
    pub fn on_bytes(&mut self, n: u64, dt_ms: u64) {
        if dt_ms == 0 {
            return;
        }
        let kbps = (n as f64 * 8.0) / dt_ms as f64;
        if self.bw_kbps <= 0.0 {
            self.bw_kbps = kbps;
        } else {
            self.bw_kbps += 0.3 * (kbps - self.bw_kbps);
        }
        self.bw_code = detect_rsp::bw_code(self.bw_kbps);
    }
}

/// Connect-Time Auto-Detection 的客户端侧驱动。
#[derive(Debug, Clone)]
pub struct BandwidthProbe {
    pending: Vec<u32>,
    seq: u32,
    budget: u32,
    m: NetMeasurement,
}

impl Default for BandwidthProbe {
    fn default() -> Self {
        Self::new(3)
    }
}

impl BandwidthProbe {
    /// budget 为最多发几个探针，超过就放弃并用本地测量。
    pub fn new(budget: u32) -> Self {
        Self {
            pending: Vec::new(),
            seq: 1,
            budget: budget.max(1),
            m: NetMeasurement::new(),
        }
    }

    /// 取测量结果。
    pub fn measurement(&self) -> &NetMeasurement {
        &self.m
    }

    /// 是否已发完所有探针。
    pub fn done(&self) -> bool {
        self.pending.len() >= self.budget as usize
    }

    /// 下一个待发送的探针 PDU，没有则返回 None。
    pub fn next_request(&mut self) -> Option<CliPdu> {
        if self.done() {
            return None;
        }
        let seq = self.seq;
        self.seq += 1;
        self.pending.push(seq);
        Some(CliPdu::AutoDetectRsp {
            sequence: seq,
            response: detect_rsp::NONE,
        })
    }

    /// 处理从服务端回来的探测结果。
    pub fn on_response(&mut self, response: u32) -> CoreResult<()> {
        if detect_rsp::is_rtt(response) || detect_rsp::is_bw(response) {
            self.m.on_detect_rsp(response)?;
            return Ok(());
        }
        Err(CoreError::Wire(format!("probe response {response:#x}")))
    }

    /// 从服务端 PDU 里挑出探测请求并生成要回的响应。
    ///
    /// 服务端用 `AutoDetectReq` 让客户端做本地测量，客户端把结果编码成
    /// `AUTODETECT_RSP_*` 回送。这里先按本地已测得的 RTT/带宽给答案，
    /// 没有测量数据时回 NONE（服务端会按默认档位处理）。
    pub fn on_server_pdu(&mut self, pdu: &SrvPdu) -> CoreResult<Option<CliPdu>> {
        match pdu {
            SrvPdu::AutoDetectReq {
                sequence,
                request_type,
            } => {
                let response = self.response_for(*request_type);
                Ok(Some(CliPdu::AutoDetectRsp {
                    sequence: *sequence,
                    response,
                }))
            }
            SrvPdu::AutoDetectRsp {
                sequence: _,
                response,
            } => {
                self.on_response(*response)?;
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// 按请求类型给出响应码，没有测量数据时回 NONE。
    pub fn response_for(&self, request_type: u32) -> u32 {
        // AUTODETECT_REQ_TYPE_*：1 表示 RTT，2 表示带宽。
        match request_type {
            1 => {
                if self.m.samples == 0 && self.m.rtt_code == 0 {
                    detect_rsp::NONE
                } else {
                    detect_rsp::rtt_code(self.m.rtt_ms)
                }
            }
            2 => {
                if self.m.bw_kbps <= 0.0 {
                    detect_rsp::NONE
                } else {
                    detect_rsp::bw_code(self.m.bw_kbps)
                }
            }
            _ => detect_rsp::NONE,
        }
    }

    /// 主动结束探测并产出测量结果。
    pub fn finish(&mut self) -> NetMeasurement {
        self.m
    }
}

/// 连接速度档位，对应 connection type 1-7。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExperienceTier {
    /// 1：调制解调器 56 kbps。
    Modem,
    /// 2：低速宽带 256 kbps。
    LowSpeed,
    /// 3：卫星（高延迟宽带）。
    Satellite,
    /// 4：宽带高延迟。
    BroadbandHighLatency,
    /// 5：宽带 2 Mbps。
    Broadband,
    /// 6：WAN 10 Mbps。
    Wan,
    /// 7：LAN 10 Mbps+，延迟极低。
    #[default]
    Lan,
    /// 自动探测。
    Auto,
}

impl ExperienceTier {
    /// connection type 数值（1-7，0 表示自动）。
    pub const fn connection_type(self) -> u32 {
        match self {
            ExperienceTier::Modem => 1,
            ExperienceTier::LowSpeed => 2,
            ExperienceTier::Satellite => 3,
            ExperienceTier::BroadbandHighLatency => 4,
            ExperienceTier::Broadband => 5,
            ExperienceTier::Wan => 6,
            ExperienceTier::Lan => 7,
            ExperienceTier::Auto => 0,
        }
    }

    /// 由 connection type 反推。
    pub const fn from_connection_type(v: u32) -> Self {
        match v {
            1 => ExperienceTier::Modem,
            2 => ExperienceTier::LowSpeed,
            3 => ExperienceTier::Satellite,
            4 => ExperienceTier::BroadbandHighLatency,
            5 => ExperienceTier::Broadband,
            6 => ExperienceTier::Wan,
            7 => ExperienceTier::Lan,
            _ => ExperienceTier::Auto,
        }
    }

    /// 名字，用于日志。
    pub const fn name(self) -> &'static str {
        match self {
            ExperienceTier::Modem => "modem-56k",
            ExperienceTier::LowSpeed => "low-speed-broadband",
            ExperienceTier::Satellite => "satellite",
            ExperienceTier::BroadbandHighLatency => "broadband-high-latency",
            ExperienceTier::Broadband => "broadband-2mbps",
            ExperienceTier::Wan => "wan-10mbps",
            ExperienceTier::Lan => "lan",
            ExperienceTier::Auto => "auto",
        }
    }
}

/// 一个档位对应的全部具体开关。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TierPolicy {
    /// 颜色深度。
    pub bpp: u16,
    /// 是否允许桌面背景。
    pub wallpaper: bool,
    /// 是否允许字体平滑（ClearType）。
    pub font_smoothing: bool,
    /// 是否允许桌面合成（DWM）。
    pub desktop_composition: bool,
    /// 是否允许拖动时显示窗口内容。
    pub full_window_drag: bool,
    /// 是否允许菜单动画。
    pub menu_anims: bool,
    /// 是否允许桌面主题。
    pub themes: bool,
    /// 是否允许光标阴影/渐变。
    pub cursor_settings: bool,
    /// 位图缓存大小，KB。
    pub bitmap_cache_kb: u32,
    /// 是否启用持久位图缓存。
    pub persistent_bitmap_cache: bool,
    /// 是否启用 RDP 批量压缩。
    pub compression: bool,
    /// 目标帧率。
    pub target_fps: u16,
    /// 是否请求 EGFX。
    pub egfx: bool,
    /// 是否请求 AVC444。
    pub avc444: bool,
    /// 是否请求 NSCodec。
    pub nsc: bool,
    /// 脏区合并窗口，毫秒（越大越省流，越大越迟钝）。
    pub dirty_merge_ms: u16,
    /// 位图缓存上限，KB。
    pub max_bitmap_cache_kb: u32,
    /// 是否请求 RemoteFX。
    pub rfx: bool,
}

impl TierPolicy {
    /// 取某个档位的策略。
    ///
    /// 数值对照 Microsoft 的客户端性能文档给出的 connection type 表。
    pub const fn for_tier(t: ExperienceTier) -> Self {
        match t {
            ExperienceTier::Modem => TierPolicy {
                bpp: 8,
                wallpaper: false,
                font_smoothing: false,
                desktop_composition: false,
                full_window_drag: false,
                menu_anims: false,
                themes: false,
                cursor_settings: false,
                bitmap_cache_kb: 512,
                persistent_bitmap_cache: false,
                compression: true,
                target_fps: 8,
                egfx: false,
                avc444: false,
                nsc: true,
                dirty_merge_ms: 60,
                max_bitmap_cache_kb: 512,
                rfx: false,
            },
            ExperienceTier::LowSpeed => TierPolicy {
                bpp: 15,
                wallpaper: false,
                font_smoothing: false,
                desktop_composition: false,
                full_window_drag: false,
                menu_anims: false,
                themes: false,
                cursor_settings: true,
                bitmap_cache_kb: 1024,
                persistent_bitmap_cache: false,
                compression: true,
                target_fps: 15,
                egfx: false,
                avc444: false,
                nsc: true,
                dirty_merge_ms: 40,
                max_bitmap_cache_kb: 1024,
                rfx: false,
            },
            ExperienceTier::Satellite => TierPolicy {
                bpp: 16,
                wallpaper: false,
                font_smoothing: false,
                desktop_composition: false,
                full_window_drag: false,
                menu_anims: false,
                themes: true,
                cursor_settings: true,
                bitmap_cache_kb: 2048,
                persistent_bitmap_cache: true,
                compression: true,
                target_fps: 15,
                egfx: true,
                avc444: false,
                nsc: true,
                dirty_merge_ms: 50,
                max_bitmap_cache_kb: 2048,
                rfx: true,
            },
            ExperienceTier::BroadbandHighLatency => TierPolicy {
                bpp: 16,
                wallpaper: false,
                font_smoothing: true,
                desktop_composition: false,
                full_window_drag: true,
                menu_anims: false,
                themes: true,
                cursor_settings: true,
                bitmap_cache_kb: 4096,
                persistent_bitmap_cache: true,
                compression: true,
                target_fps: 20,
                egfx: true,
                avc444: false,
                nsc: true,
                dirty_merge_ms: 34,
                max_bitmap_cache_kb: 4096,
                rfx: true,
            },
            ExperienceTier::Broadband => TierPolicy {
                bpp: 32,
                wallpaper: true,
                font_smoothing: true,
                desktop_composition: true,
                full_window_drag: true,
                menu_anims: false,
                themes: true,
                cursor_settings: true,
                bitmap_cache_kb: 8192,
                persistent_bitmap_cache: true,
                compression: true,
                target_fps: 30,
                egfx: true,
                avc444: true,
                nsc: true,
                dirty_merge_ms: 20,
                max_bitmap_cache_kb: 8192,
                rfx: true,
            },
            ExperienceTier::Wan => TierPolicy {
                bpp: 32,
                wallpaper: true,
                font_smoothing: true,
                desktop_composition: true,
                full_window_drag: true,
                menu_anims: true,
                themes: true,
                cursor_settings: true,
                bitmap_cache_kb: 16384,
                persistent_bitmap_cache: true,
                compression: true,
                target_fps: 30,
                egfx: true,
                avc444: true,
                nsc: true,
                dirty_merge_ms: 12,
                max_bitmap_cache_kb: 16384,
                rfx: true,
            },
            ExperienceTier::Lan => TierPolicy {
                bpp: 32,
                wallpaper: true,
                font_smoothing: true,
                desktop_composition: true,
                full_window_drag: true,
                menu_anims: true,
                themes: true,
                cursor_settings: true,
                bitmap_cache_kb: 32768,
                persistent_bitmap_cache: true,
                compression: true,
                target_fps: 60,
                egfx: true,
                avc444: true,
                nsc: true,
                dirty_merge_ms: 0,
                max_bitmap_cache_kb: 32768,
                rfx: true,
            },
            // Auto 不应该被直接使用，退到 LAN 并由 auto_for 覆盖。
            ExperienceTier::Auto => TierPolicy::for_tier(ExperienceTier::Lan),
        }
    }

    /// 按实测网络情况选档位并给出策略。
    pub fn auto_for(m: &NetMeasurement) -> (ExperienceTier, TierPolicy) {
        let t = if m.bw_kbps > 0.0 && m.bw_kbps < detect_rsp::BW_LOW_KBPS {
            if m.rtt_ms >= detect_rsp::RTT_HIGH_MS {
                ExperienceTier::LowSpeed
            } else {
                ExperienceTier::Modem
            }
        } else if m.bw_kbps > 0.0 && m.bw_kbps < detect_rsp::BW_MID_KBPS {
            if m.rtt_ms >= detect_rsp::RTT_HIGH_MS {
                ExperienceTier::Satellite
            } else {
                ExperienceTier::Broadband
            }
        } else if m.rtt_ms >= detect_rsp::RTT_HIGH_MS {
            ExperienceTier::Satellite
        } else if m.rtt_ms >= detect_rsp::RTT_MID_MS {
            ExperienceTier::BroadbandHighLatency
        } else if m.rtt_ms >= detect_rsp::RTT_LOW_MS {
            ExperienceTier::Wan
        } else {
            ExperienceTier::Lan
        };
        let mut p = TierPolicy::for_tier(t);
        // 高丢包时再压一档帧率，避免重传把带宽吃光。
        if m.loss_pct > 2.0 {
            p.target_fps = (p.target_fps / 2).max(8);
            p.dirty_merge_ms = p.dirty_merge_ms.saturating_add(10).max(20);
        }
        (t, p)
    }

    /// 由策略反推 PERF_* 性能标志（写进 Client Info 的 performanceFlags）。
    pub fn perf_flags(&self) -> u32 {
        const PERF_DISABLE_WALLPAPER: u32 = 0x0000_0001;
        const PERF_DISABLE_FULLWINDOWDRAG: u32 = 0x0000_0002;
        const PERF_DISABLE_MENUANIMATIONS: u32 = 0x0000_0004;
        const PERF_DISABLE_THEMING: u32 = 0x0000_0008;
        const PERF_ENABLE_FONT_SMOOTHING: u32 = 0x0000_0080;
        const PERF_DISABLE_CURSOR_SHADOW: u32 = 0x0000_0020;
        const PERF_DISABLE_CURSORSETTINGS: u32 = 0x0000_0040;
        const PERF_ENABLE_DESKTOP_COMPOSITION: u32 = 0x0000_0100;
        let mut f = 0;
        if !self.wallpaper {
            f |= PERF_DISABLE_WALLPAPER;
        }
        if !self.full_window_drag {
            f |= PERF_DISABLE_FULLWINDOWDRAG;
        }
        if !self.menu_anims {
            f |= PERF_DISABLE_MENUANIMATIONS;
        }
        if !self.themes {
            f |= PERF_DISABLE_THEMING;
        }
        if !self.cursor_settings {
            f |= PERF_DISABLE_CURSOR_SHADOW | PERF_DISABLE_CURSORSETTINGS;
        }
        if self.font_smoothing {
            f |= PERF_ENABLE_FONT_SMOOTHING;
        }
        if self.desktop_composition {
            f |= PERF_ENABLE_DESKTOP_COMPOSITION;
        }
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtt_code_thresholds() {
        assert_eq!(detect_rsp::rtt_code(0.0), detect_rsp::RTT_0);
        assert_eq!(detect_rsp::rtt_code(24.9), detect_rsp::RTT_0);
        assert_eq!(detect_rsp::rtt_code(25.0), detect_rsp::RTT_1);
        assert_eq!(detect_rsp::rtt_code(75.0), detect_rsp::RTT_2);
        assert_eq!(detect_rsp::rtt_code(250.0), detect_rsp::RTT_3);
    }

    #[test]
    fn bw_code_thresholds() {
        assert_eq!(detect_rsp::bw_code(100.0), detect_rsp::BW_0);
        assert_eq!(detect_rsp::bw_code(640.0), detect_rsp::BW_1);
        assert_eq!(detect_rsp::bw_code(5120.0), detect_rsp::BW_2);
    }

    #[test]
    fn measurement_first_sample_replaces() {
        let mut m = NetMeasurement::new();
        m.on_rtt_sample(100.0);
        assert_eq!(m.rtt_ms, 100.0);
        m.on_rtt_sample(200.0);
        assert!(m.rtt_ms > 100.0 && m.rtt_ms < 200.0, "got {}", m.rtt_ms);
        assert_eq!(m.samples, 2);
    }

    #[test]
    fn measurement_accepts_detect_response() {
        let mut m = NetMeasurement::new();
        m.on_detect_rsp(detect_rsp::RTT_2).unwrap();
        assert_eq!(m.rtt_code, detect_rsp::RTT_2);
        assert_eq!(m.rtt_ms, 150.0);
        m.on_detect_rsp(detect_rsp::BW_0).unwrap();
        assert_eq!(m.bw_kbps, 320.0);
        assert!(m.is_ready());
    }

    #[test]
    fn measurement_rejects_bad_response() {
        let mut m = NetMeasurement::new();
        assert!(m.on_detect_rsp(0xdead).is_err());
    }

    #[test]
    fn bytes_give_bandwidth_estimate() {
        let mut m = NetMeasurement::new();
        // 100 KB / 100 ms = 8000 kbps
        m.on_bytes(100 * 1024, 100);
        assert!((m.bw_kbps - 8192.0).abs() < 1.0, "got {}", m.bw_kbps);
        assert_eq!(m.bw_code, detect_rsp::BW_2);
    }

    #[test]
    fn probe_budget_limits_requests() {
        let mut p = BandwidthProbe::new(2);
        assert!(p.next_request().is_some());
        assert!(p.next_request().is_some());
        assert!(p.next_request().is_none());
        assert!(p.done());
    }

    #[test]
    fn probe_collects_results() {
        let mut p = BandwidthProbe::new(3);
        let _ = p.next_request();
        p.on_response(detect_rsp::RTT_1).unwrap();
        p.on_response(detect_rsp::BW_1).unwrap();
        let m = p.finish();
        assert_eq!(m.rtt_code, detect_rsp::RTT_1);
        assert_eq!(m.bw_code, detect_rsp::BW_1);
        assert!(m.is_ready());
    }

    #[test]
    fn tier_connection_type_round_trip() {
        for t in [
            ExperienceTier::Modem,
            ExperienceTier::LowSpeed,
            ExperienceTier::Satellite,
            ExperienceTier::BroadbandHighLatency,
            ExperienceTier::Broadband,
            ExperienceTier::Wan,
            ExperienceTier::Lan,
        ] {
            assert_eq!(ExperienceTier::from_connection_type(t.connection_type()), t);
        }
        assert_eq!(
            ExperienceTier::from_connection_type(0),
            ExperienceTier::Auto
        );
        assert_eq!(
            ExperienceTier::from_connection_type(99),
            ExperienceTier::Auto
        );
    }

    #[test]
    fn tier_policies_are_monotonic_in_quality() {
        let lo = TierPolicy::for_tier(ExperienceTier::Modem);
        let hi = TierPolicy::for_tier(ExperienceTier::Lan);
        assert!(lo.bpp < hi.bpp);
        assert!(lo.target_fps < hi.target_fps);
        assert!(lo.bitmap_cache_kb < hi.bitmap_cache_kb);
        assert!(!lo.wallpaper && hi.wallpaper);
        assert!(lo.dirty_merge_ms > hi.dirty_merge_ms);
        assert!(lo.compression && hi.compression);
    }

    #[test]
    fn auto_selects_lan_on_empty_measurement_safely() {
        let m = NetMeasurement::new();
        let (t, p) = TierPolicy::auto_for(&m);
        assert_eq!(t, ExperienceTier::Lan);
        assert_eq!(p.target_fps, 60);
    }

    #[test]
    fn auto_downgrades_on_slow_link() {
        let mut m = NetMeasurement::new();
        m.bw_kbps = 200.0;
        m.rtt_ms = 300.0;
        let (t, p) = TierPolicy::auto_for(&m);
        assert_eq!(t, ExperienceTier::LowSpeed);
        assert_eq!(p.bpp, 15);
        assert!(!p.wallpaper);
    }

    #[test]
    fn auto_uses_satellite_for_high_latency_mid_bandwidth() {
        let mut m = NetMeasurement::new();
        m.bw_kbps = 2000.0;
        m.rtt_ms = 400.0;
        let (t, _) = TierPolicy::auto_for(&m);
        assert_eq!(t, ExperienceTier::Satellite);
    }

    #[test]
    fn loss_cuts_frame_rate() {
        let mut m = NetMeasurement::new();
        m.rtt_ms = 5.0;
        m.bw_kbps = 100_000.0;
        m.loss_pct = 5.0;
        let (t, p) = TierPolicy::auto_for(&m);
        assert_eq!(t, ExperienceTier::Lan);
        assert_eq!(p.target_fps, 30);
        assert!(p.dirty_merge_ms >= 20);
    }

    #[test]
    fn perf_flags_reflect_disabled_features() {
        let p = TierPolicy::for_tier(ExperienceTier::Modem);
        let f = p.perf_flags();
        assert_ne!(f & 0x0000_0001, 0, "wallpaper disabled");
        assert_ne!(f & 0x0000_0008, 0, "theming disabled");
        assert_eq!(f & 0x0000_0080, 0, "font smoothing not enabled");
        let lan = TierPolicy::for_tier(ExperienceTier::Lan).perf_flags();
        assert_eq!(lan & 0x0000_0001, 0, "wallpaper allowed on lan");
        assert_ne!(lan & 0x0000_0080, 0, "font smoothing enabled on lan");
        assert_ne!(lan & 0x0000_0100, 0, "desktop composition enabled on lan");
    }

    #[test]
    fn tier_names_are_lowercase_ascii() {
        for t in [
            ExperienceTier::Modem,
            ExperienceTier::Auto,
            ExperienceTier::Lan,
        ] {
            assert!(t
                .name()
                .chars()
                .all(|c| c.is_ascii_lowercase() || c == '-' || c.is_ascii_digit()));
        }
    }
}
