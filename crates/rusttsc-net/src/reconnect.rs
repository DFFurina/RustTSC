//! 断线重连：指数退避、Auto-Reconnect Cookie、体验档位保持。
//!
//! Cookie 只活在本进程内存里（`ArcCookie` 不实现 `Serialize`，也不落盘），
//! 会话结束后 [`ReconnectState::clear`] 立刻丢掉。

use core::fmt;
use std::time::Duration;

/// 体验档位。重连后必须沿用同一个档位，否则服务端会重新下发一遍桌面配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExpLevel {
    /// 自动探测（按带宽）。
    #[default]
    Auto,
    /// 56 kbps 档：关动画/壁纸/字体平滑。
    Modem,
    /// 宽带低档。
    LowSpeed,
    /// 宽带高档。
    Broadband,
    /// 局域网档：全开。
    Lan,
}

impl ExpLevel {
    /// 档位名，日志用。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Modem => "modem",
            Self::LowSpeed => "low",
            Self::Broadband => "broadband",
            Self::Lan => "lan",
        }
    }
}

impl fmt::Display for ExpLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 指数退避。`next()` 返回本次等待时长，序列 1s/2s/4s… 封顶 `max`，带 ±12.5% 抖动。
#[derive(Debug, Clone)]
pub struct Backoff {
    base: Duration,
    max: Duration,
    attempt: u32,
    jitter_ratio: f64,
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new(Duration::from_secs(1), Duration::from_secs(30))
    }
}

impl Backoff {
    /// 指定基准与上限。
    pub fn new(base: Duration, max: Duration) -> Self {
        Self {
            base,
            max,
            attempt: 0,
            jitter_ratio: 0.125,
        }
    }

    /// 覆盖抖动比例（0 表示不抖动）。
    pub fn with_jitter(mut self, ratio: f64) -> Self {
        self.jitter_ratio = ratio.clamp(0.0, 0.5);
        self
    }

    /// 已经失败了几次。
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// 下一次重连前的等待时长。
    pub fn next_delay(&mut self) -> Duration {
        let shift = self.attempt.min(20);
        let grown = self
            .base
            .checked_mul(1u32 << shift.min(16))
            .unwrap_or(self.max);
        let capped = grown.min(self.max);
        self.attempt = self.attempt.saturating_add(1);
        if self.jitter_ratio <= 0.0 {
            return capped;
        }
        let rnd = pseudo_random_unit();
        let jitter = 1.0 - self.jitter_ratio + 2.0 * self.jitter_ratio * rnd;
        capped.mul_f64(jitter)
    }

    /// 连接成功后复位。
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

/// 0.0..1.0 的伪随机数。退避抖动不需要密码学强度，用系统熵取一次即可。
fn pseudo_random_unit() -> f64 {
    let mut buf = [0u8; 8];
    if getrandom::fill(&mut buf).is_err() {
        return 0.5;
    }
    let n = u64::from_le_bytes(buf) >> 11;
    n as f64 / (1u64 << 53) as f64
}

/// Auto-Reconnect Cookie（[MS-RDPBCGR] 2.2.4.2）。
///
/// 只存内存：`logon_id` + 16 字节 `ArcRandomBits`。
#[derive(Clone, PartialEq, Eq)]
pub struct ArcCookie {
    /// 服务端分配的登录会话号。
    pub logon_id: u32,
    /// 随机位，重连时原样送回。
    pub random: [u8; 16],
}

impl fmt::Debug for ArcCookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Cookie 是凭据材料，不打印内容。
        f.debug_struct("ArcCookie")
            .field("logon_id", &self.logon_id)
            .field("random", &"<redacted>")
            .finish()
    }
}

/// 重连时要保持的会话参数。
#[derive(Debug, Clone)]
pub struct ReconnectState {
    /// 桌面宽。
    pub width: u16,
    /// 桌面高。
    pub height: u16,
    /// 体验档位。
    pub exp: ExpLevel,
    /// 目标主机（重定向后可能变）。
    pub host: String,
    /// 目标端口。
    pub port: u16,
    /// 退避计时器。
    pub backoff: Backoff,
    cookie: Option<ArcCookie>,
}

impl ReconnectState {
    /// 建一个初始状态。
    pub fn new(host: impl Into<String>, port: u16, width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            exp: ExpLevel::Auto,
            host: host.into(),
            port,
            backoff: Backoff::default(),
            cookie: None,
        }
    }

    /// 记下服务端给的 cookie。
    pub fn set_cookie(&mut self, cookie: ArcCookie) {
        self.cookie = Some(cookie);
    }

    /// 取 cookie（重连建连接器时用）。
    pub fn cookie(&self) -> Option<&ArcCookie> {
        self.cookie.as_ref()
    }

    /// 连接成功后调：清 cookie、复位退避。
    pub fn on_connected(&mut self) {
        self.cookie = None;
        self.backoff.reset();
    }

    /// 会话结束调：立刻丢掉 cookie。
    pub fn clear(&mut self) {
        self.cookie = None;
        self.backoff.reset();
    }

    /// 服务端把我重定向到别的主机。
    pub fn redirect(&mut self, host: impl Into<String>, port: u16) {
        self.host = host.into();
        self.port = port;
        self.cookie = None;
    }

    /// 下一次重连等待。
    pub fn next_delay(&mut self) -> Duration {
        self.backoff.next_delay()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_then_caps() {
        let mut b =
            Backoff::new(Duration::from_millis(100), Duration::from_millis(800)).with_jitter(0.0);
        assert_eq!(b.next_delay(), Duration::from_millis(100));
        assert_eq!(b.next_delay(), Duration::from_millis(200));
        assert_eq!(b.next_delay(), Duration::from_millis(400));
        assert_eq!(b.next_delay(), Duration::from_millis(800));
        assert_eq!(b.next_delay(), Duration::from_millis(800));
        assert_eq!(b.attempt(), 5);
        b.reset();
        assert_eq!(b.next_delay(), Duration::from_millis(100));
    }

    #[test]
    fn backoff_jitter_stays_within_band() {
        let mut b = Backoff::new(Duration::from_secs(4), Duration::from_secs(4));
        for _ in 0..64 {
            let d = b.next_delay();
            let ms = d.as_millis();
            assert!((3500..=4500).contains(&ms), "jitter out of band: {ms}");
        }
    }

    #[test]
    fn reconnect_keeps_screen_and_experience_level() {
        let mut st = ReconnectState::new("rdp.example", 3389, 1920, 1080);
        st.exp = ExpLevel::Broadband;
        st.set_cookie(ArcCookie {
            logon_id: 7,
            random: [9u8; 16],
        });
        assert_eq!(st.cookie().map(|c| c.logon_id), Some(7));
        st.on_connected();
        assert!(st.cookie().is_none());
        assert_eq!(st.width, 1920);
        assert_eq!(st.height, 1080);
        assert_eq!(st.exp, ExpLevel::Broadband);
        assert_eq!(st.host, "rdp.example");
    }

    #[test]
    fn cookie_cleared_on_session_end_and_redirect() {
        let mut st = ReconnectState::new("a", 3389, 800, 600);
        st.set_cookie(ArcCookie {
            logon_id: 1,
            random: [0u8; 16],
        });
        st.clear();
        assert!(st.cookie().is_none());

        st.set_cookie(ArcCookie {
            logon_id: 2,
            random: [1u8; 16],
        });
        st.redirect("b", 3390);
        assert!(st.cookie().is_none());
        assert_eq!((st.host.as_str(), st.port), ("b", 3390));
    }

    #[test]
    fn cookie_debug_redacts_random_bits() {
        let c = ArcCookie {
            logon_id: 3,
            random: [0xABu8; 16],
        };
        let text = format!("{c:?}");
        assert!(text.contains("<redacted>"));
        assert!(!text.contains("171"));
    }

    #[test]
    fn experience_level_names() {
        assert_eq!(ExpLevel::Auto.to_string(), "auto");
        assert_eq!(ExpLevel::Lan.as_str(), "lan");
    }
}
