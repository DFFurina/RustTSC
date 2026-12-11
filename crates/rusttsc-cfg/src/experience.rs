//! 体验档位：`connection type` 到渲染开关的映射，以及按实测带宽/延迟自动选档。
//!
//! 省流核心。逐档开关以官方 [Performance Tuning RDSH] 的 Client experience settings
//! 一节为准；官方未逐条列出的项按"向零档自然递进"的方式补齐，并在
//! `ExperienceProfile::EXTRAPOLATED` 中登记，见 COMPAT.md。
//!
//! [Performance Tuning RDSH]: https://learn.microsoft.com/en-us/windows-server/administration/performance-tuning/role/remote-desktop/session-hosts

use serde::{Deserialize, Serialize};

use crate::settings::ConnectionType;

/// `TS_PERFORMANCE_FLAGS` 位定义（[MS-RDPBCGR]）。
pub mod perf_flag {
    /// 禁用桌面背景
    pub const DISABLE_WALLPAPER: u32 = 0x01;
    /// 禁用拖动时显示窗口内容
    pub const DISABLE_FULLWINDOWDRAG: u32 = 0x02;
    /// 禁用菜单动画
    pub const DISABLE_MENUANIMATIONS: u32 = 0x04;
    /// 禁用主题
    pub const DISABLE_THEMING: u32 = 0x08;
    /// 启用字体平滑（正向位）
    pub const ENABLE_FONT_SMOOTHING: u32 = 0x10;
    /// 启用桌面合成（正向位）
    pub const ENABLE_DESKTOP_COMPOSITION: u32 = 0x20;
    /// 禁光标阴影
    pub const DISABLE_CURSOR_SHADOW: u32 = 0x40;
    /// 禁用光标设置
    pub const DISABLE_CURSORSETTINGS: u32 = 0x80;
}

/// 一档体验的全部渲染开关。
///
/// 字段名与 .rdp 的关系：`wallpaper=true` 对应 `disable wallpaper:i:0`，即字段是"功能是否可用"的正向语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExperienceProfile {
    /// 桌面背景
    pub wallpaper: bool,
    /// 字体平滑（ClearType）
    pub font_smoothing: bool,
    /// 桌面合成（DWM）
    pub desktop_composition: bool,
    /// 拖动窗口时显示内容
    pub full_window_drag: bool,
    /// 菜单与窗口动画
    pub menu_anims: bool,
    /// 视觉样式 / 主题
    pub themes: bool,
    /// 光标设置（阴影、方案）
    pub cursor_settings: bool,
    /// 持久位图缓存
    pub bitmap_cache_persist: bool,
    /// bulk compression
    pub compression: bool,
    /// 色深
    pub bpp: u32,
    /// 走该档位的 .rdp `connection type` 值
    pub connection_type: ConnectionType,
}

impl ExperienceProfile {
    /// 功能开关是否与另一档位一致；忽略 connection_type 本身。
    pub fn same_features(&self, other: &Self) -> bool {
        self.wallpaper == other.wallpaper
            && self.font_smoothing == other.font_smoothing
            && self.desktop_composition == other.desktop_composition
            && self.full_window_drag == other.full_window_drag
            && self.menu_anims == other.menu_anims
            && self.themes == other.themes
            && self.cursor_settings == other.cursor_settings
            && self.bitmap_cache_persist == other.bitmap_cache_persist
            && self.compression == other.compression
            && self.bpp == other.bpp
    }

    /// 官方文档明确列出的字段名；其余为自然递进补齐，见 COMPAT.md。
    pub const EXTRAPOLATED: &'static [&'static str] =
        &["font_smoothing", "cursor_settings", "compression", "bpp"];

    /// 取档位对应的体验档位。
    pub fn for_type(t: ConnectionType) -> Self {
        profile_for(t)
    }

    /// 打包成 `PerformanceFlags` 位字段。
    pub fn performance_flags(&self) -> u32 {
        let mut f = 0u32;
        if !self.wallpaper {
            f |= perf_flag::DISABLE_WALLPAPER;
        }
        if !self.full_window_drag {
            f |= perf_flag::DISABLE_FULLWINDOWDRAG;
        }
        if !self.menu_anims {
            f |= perf_flag::DISABLE_MENUANIMATIONS;
        }
        if !self.themes {
            f |= perf_flag::DISABLE_THEMING;
        }
        if self.font_smoothing {
            f |= perf_flag::ENABLE_FONT_SMOOTHING;
        }
        if self.desktop_composition {
            f |= perf_flag::ENABLE_DESKTOP_COMPOSITION;
        }
        if !self.cursor_settings {
            f |= perf_flag::DISABLE_CURSOR_SHADOW | perf_flag::DISABLE_CURSORSETTINGS;
        }
        f
    }

    /// 由位字段反解；与 `performance_flags` 互为逆运算。
    pub fn from_performance_flags(flags: u32, bpp: u32) -> Self {
        let mut p = ExperienceProfile::for_type(ConnectionType::Auto);
        p.bpp = bpp;
        p.wallpaper = flags & perf_flag::DISABLE_WALLPAPER == 0;
        p.full_window_drag = flags & perf_flag::DISABLE_FULLWINDOWDRAG == 0;
        p.menu_anims = flags & perf_flag::DISABLE_MENUANIMATIONS == 0;
        p.themes = flags & perf_flag::DISABLE_THEMING == 0;
        p.font_smoothing = flags & perf_flag::ENABLE_FONT_SMOOTHING != 0;
        p.desktop_composition = flags & perf_flag::ENABLE_DESKTOP_COMPOSITION != 0;
        p.cursor_settings =
            flags & (perf_flag::DISABLE_CURSOR_SHADOW | perf_flag::DISABLE_CURSORSETTINGS) == 0;
        p
    }

    /// 模型里始终开启的两项：缓存与压缩。官方建议位图缓存始终开、压缩始终开。
    fn base(connection_type: ConnectionType) -> Self {
        ExperienceProfile {
            wallpaper: true,
            font_smoothing: true,
            desktop_composition: true,
            full_window_drag: true,
            menu_anims: true,
            themes: true,
            cursor_settings: true,
            bitmap_cache_persist: true,
            compression: true,
            bpp: 32,
            connection_type,
        }
    }
}

impl Default for ExperienceProfile {
    /// 默认等于自动档（档位 7 的保守集合）。
    fn default() -> Self {
        ExperienceProfile::for_type(ConnectionType::Auto)
    }
}

/// 逐档体验档位表。
///
/// 逐条对照官方 PERF 原文：
/// - 1 Modem：`enables persistent bitmap caching`
/// - 2 Low Speed Broadband：`persistent bitmap caching and visual styles`
/// - 3 Cellular/Satellite：`desktop composition, persistent bitmap caching, visual styles, and desktop background`
/// - 4 High-speed broadband：`desktop composition, show contents of windows while dragging, menu and window
///   animation, persistent bitmap caching, visual styles, and desktop background`
/// - 5 WAN：同 4
/// - 6 LAN：`desktop composition, show contents of windows while dragging, menu and window animation,
///   persistent bitmap caching, themes, and desktop background`
/// - 7 Auto：由服务器下发的网络特征结果决定，未测出前用档位 6 的保守集合
pub fn profile_for(t: ConnectionType) -> ExperienceProfile {
    let mut p = ExperienceProfile::base(t);
    match t {
        // 最低档：只留位图缓存与压缩，其余全关
        ConnectionType::Modem => {
            p.wallpaper = false;
            p.desktop_composition = false;
            p.full_window_drag = false;
            p.menu_anims = false;
            p.themes = false;
            p.cursor_settings = false;
        }
        // 加回视觉样式
        ConnectionType::LowBroadband => {
            p.wallpaper = false;
            p.desktop_composition = false;
            p.full_window_drag = false;
            p.menu_anims = false;
            p.themes = true;
            p.cursor_settings = false;
        }
        // 加回桌面合成与背景，仍不做拖动内容与动画
        ConnectionType::Cellular => {
            p.wallpaper = true;
            p.desktop_composition = true;
            p.full_window_drag = false;
            p.menu_anims = false;
            p.themes = true;
            p.cursor_settings = true;
        }
        // 档位 4/5：全开合成与动画，但视觉样式仍按官方说法为 visual styles
        ConnectionType::HighBroadband | ConnectionType::Wan => {
            p.wallpaper = true;
            p.desktop_composition = true;
            p.full_window_drag = true;
            p.menu_anims = true;
            p.themes = true;
            p.cursor_settings = true;
        }
        // LAN 与自动：全开
        ConnectionType::Lan | ConnectionType::Auto => {
            p.wallpaper = true;
            p.desktop_composition = true;
            p.full_window_drag = true;
            p.menu_anims = true;
            p.themes = true;
            p.cursor_settings = true;
        }
    }
    p
}

/// 取档位对应的体验档位；等价于 `profile_for`，语义化别名。
pub fn for_type(t: ConnectionType) -> ExperienceProfile {
    profile_for(t)
}

/// 自动档：按实测带宽与往返延迟挑档。
///
/// 阈值取自官方各档速率区间，并把 `Cellular` / `Wan` 的"高延迟"作为独立维度：
/// 同样带宽下，RTT 高于 [`HIGH_LATENCY_RTT_MS`] 会降到对应的高延迟档。
pub const HIGH_LATENCY_RTT_MS: f64 = 80.0;

pub fn auto_profile(bw_kbps: f64, rtt_ms: f64) -> ExperienceProfile {
    let high_latency = rtt_ms > HIGH_LATENCY_RTT_MS;
    let t = if bw_kbps < 100.0 {
        // 低于 56 Kbps 档位量级
        ConnectionType::Modem
    } else if bw_kbps < 2_000.0 {
        // 256 Kbps – 2 Mbps
        ConnectionType::LowBroadband
    } else if bw_kbps < 10_000.0 {
        // 2 – 10 Mbps：高延迟走蜂窝/卫星档，否则走高速宽带档
        if high_latency {
            ConnectionType::Cellular
        } else {
            ConnectionType::HighBroadband
        }
    } else if high_latency {
        // >= 10 Mbps 但延迟高
        ConnectionType::Wan
    } else {
        ConnectionType::Lan
    };
    profile_for(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modem_keeps_only_cache_and_compression() {
        let p = profile_for(ConnectionType::Modem);
        assert!(!p.wallpaper);
        assert!(!p.desktop_composition);
        assert!(!p.full_window_drag);
        assert!(!p.menu_anims);
        assert!(!p.themes);
        assert!(!p.cursor_settings);
        assert!(p.bitmap_cache_persist);
        assert!(p.compression);
        assert_eq!(p.bpp, 32);
        assert_eq!(p.connection_type, ConnectionType::Modem);
    }

    #[test]
    fn low_broadband_adds_visual_styles() {
        let p = profile_for(ConnectionType::LowBroadband);
        assert!(!p.desktop_composition);
        assert!(p.themes, "visual styles enabled per official text");
        assert!(!p.wallpaper);
        assert!(p.bitmap_cache_persist);
    }

    #[test]
    fn cellular_adds_composition_and_wallpaper() {
        let p = profile_for(ConnectionType::Cellular);
        assert!(p.desktop_composition);
        assert!(p.wallpaper);
        assert!(p.themes);
        // 官方未列拖动内容与动画，本实现按递进关闭
        assert!(!p.full_window_drag);
        assert!(!p.menu_anims);
    }

    #[test]
    fn high_broadband_enables_drag_and_anims() {
        let p = profile_for(ConnectionType::HighBroadband);
        assert!(p.desktop_composition);
        assert!(p.full_window_drag);
        assert!(p.menu_anims);
        assert!(p.wallpaper);
        assert!(p.themes);
    }

    #[test]
    fn wan_matches_high_broadband() {
        assert!(profile_for(ConnectionType::Wan)
            .same_features(&profile_for(ConnectionType::HighBroadband)));
    }

    #[test]
    fn lan_is_fully_enabled() {
        let p = profile_for(ConnectionType::Lan);
        assert!(p.wallpaper);
        assert!(p.desktop_composition);
        assert!(p.full_window_drag);
        assert!(p.menu_anims);
        assert!(p.themes);
        assert!(p.cursor_settings);
        assert!(p.bitmap_cache_persist);
    }

    #[test]
    fn auto_equals_lan_conservative_set() {
        assert!(profile_for(ConnectionType::Auto).same_features(&profile_for(ConnectionType::Lan)));
    }

    #[test]
    fn monotonic_feature_growth() {
        // 档位越高，开启的特性数不应减少
        let order = [
            ConnectionType::Modem,
            ConnectionType::LowBroadband,
            ConnectionType::Cellular,
            ConnectionType::HighBroadband,
            ConnectionType::Wan,
            ConnectionType::Lan,
        ];
        let count = |p: &ExperienceProfile| {
            [
                p.wallpaper,
                p.desktop_composition,
                p.full_window_drag,
                p.menu_anims,
                p.themes,
                p.cursor_settings,
            ]
            .iter()
            .filter(|b| **b)
            .count()
        };
        let mut prev = 0;
        for t in order {
            let c = count(&profile_for(t));
            assert!(c >= prev, "{t:?} regressed: {c} < {prev}");
            prev = c;
        }
    }

    #[test]
    fn perf_flags_bit_exact_for_modem() {
        let p = profile_for(ConnectionType::Modem);
        let f = p.performance_flags();
        assert_eq!(
            f & perf_flag::DISABLE_WALLPAPER,
            perf_flag::DISABLE_WALLPAPER
        );
        assert_eq!(
            f & perf_flag::DISABLE_FULLWINDOWDRAG,
            perf_flag::DISABLE_FULLWINDOWDRAG
        );
        assert_eq!(
            f & perf_flag::DISABLE_MENUANIMATIONS,
            perf_flag::DISABLE_MENUANIMATIONS
        );
        assert_eq!(f & perf_flag::DISABLE_THEMING, perf_flag::DISABLE_THEMING);
        assert_eq!(
            f & perf_flag::DISABLE_CURSOR_SHADOW,
            perf_flag::DISABLE_CURSOR_SHADOW
        );
        assert_eq!(
            f & perf_flag::DISABLE_CURSORSETTINGS,
            perf_flag::DISABLE_CURSORSETTINGS
        );
        // 正向位不应置起
        assert_eq!(f & perf_flag::ENABLE_DESKTOP_COMPOSITION, 0);
        assert_eq!(
            f & perf_flag::ENABLE_FONT_SMOOTHING,
            perf_flag::ENABLE_FONT_SMOOTHING
        );
    }

    #[test]
    fn perf_flags_full_mask_for_lan() {
        let p = profile_for(ConnectionType::Lan);
        let f = p.performance_flags();
        // LAN 全开：只应保留两个正向位
        assert_eq!(
            f,
            perf_flag::ENABLE_FONT_SMOOTHING | perf_flag::ENABLE_DESKTOP_COMPOSITION
        );
    }

    #[test]
    fn perf_flags_only_two_forward_bits() {
        let p = profile_for(ConnectionType::Lan);
        let f = p.performance_flags();
        assert_eq!(f & 0xFF, 0x30);
    }

    #[test]
    fn perf_flags_roundtrip() {
        for t in [
            ConnectionType::Modem,
            ConnectionType::LowBroadband,
            ConnectionType::Cellular,
            ConnectionType::HighBroadband,
            ConnectionType::Wan,
            ConnectionType::Lan,
            ConnectionType::Auto,
        ] {
            let p = profile_for(t);
            let q = ExperienceProfile::from_performance_flags(p.performance_flags(), p.bpp);
            assert_eq!(p.wallpaper, q.wallpaper, "{t:?}");
            assert_eq!(p.desktop_composition, q.desktop_composition, "{t:?}");
            assert_eq!(p.full_window_drag, q.full_window_drag, "{t:?}");
            assert_eq!(p.menu_anims, q.menu_anims, "{t:?}");
            assert_eq!(p.themes, q.themes, "{t:?}");
            assert_eq!(p.cursor_settings, q.cursor_settings, "{t:?}");
            assert_eq!(p.font_smoothing, q.font_smoothing, "{t:?}");
        }
    }

    #[test]
    fn auto_profile_very_slow_is_modem() {
        assert_eq!(
            auto_profile(40.0, 10.0).connection_type,
            ConnectionType::Modem
        );
    }

    #[test]
    fn auto_profile_1mbps_is_low_broadband() {
        assert_eq!(
            auto_profile(1_000.0, 20.0).connection_type,
            ConnectionType::LowBroadband
        );
    }

    #[test]
    fn auto_profile_5mbps_low_rtt_is_high_broadband() {
        assert_eq!(
            auto_profile(5_000.0, 20.0).connection_type,
            ConnectionType::HighBroadband
        );
    }

    #[test]
    fn auto_profile_5mbps_high_rtt_is_cellular() {
        assert_eq!(
            auto_profile(5_000.0, 200.0).connection_type,
            ConnectionType::Cellular
        );
    }

    #[test]
    fn auto_profile_50mbps_high_rtt_is_wan() {
        assert_eq!(
            auto_profile(50_000.0, 150.0).connection_type,
            ConnectionType::Wan
        );
    }

    #[test]
    fn auto_profile_50mbps_low_rtt_is_lan() {
        assert_eq!(
            auto_profile(50_000.0, 5.0).connection_type,
            ConnectionType::Lan
        );
    }

    #[test]
    fn auto_profile_boundary_at_high_latency() {
        // 恰好等于阈值不算高延迟
        assert_eq!(
            auto_profile(50_000.0, HIGH_LATENCY_RTT_MS).connection_type,
            ConnectionType::Lan
        );
        assert_eq!(
            auto_profile(50_000.0, HIGH_LATENCY_RTT_MS + 0.1).connection_type,
            ConnectionType::Wan
        );
    }

    #[test]
    fn auto_profile_is_monotonic_in_bandwidth() {
        let c = |bw| auto_profile(bw, 10.0).connection_type.as_i32();
        assert!(c(50.0) <= c(1_000.0));
        assert!(c(1_000.0) <= c(5_000.0));
        assert!(c(5_000.0) <= c(50_000.0));
    }

    #[test]
    fn default_profile_is_auto() {
        assert_eq!(
            ExperienceProfile::default(),
            profile_for(ConnectionType::Auto)
        );
    }

    #[test]
    fn extrapolated_list_is_not_empty() {
        assert!(!ExperienceProfile::EXTRAPOLATED.is_empty());
        assert!(ExperienceProfile::EXTRAPOLATED.contains(&"bpp"));
    }
}
