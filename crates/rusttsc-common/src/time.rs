//! 时间与速率工具。
//!
//! 只依赖 `std::time`，不引入额外依赖。所有测量用单调时钟。

use std::time::{Duration, Instant};

/// 单调计时器，用于各阶段耗时统计。
#[derive(Debug, Clone)]
pub struct Stopwatch {
    start: Instant,
    laps: Vec<(&'static str, Duration)>,
}

impl Default for Stopwatch {
    fn default() -> Self {
        Self::new()
    }
}

impl Stopwatch {
    /// 开始计时。
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            laps: Vec::new(),
        }
    }

    /// 记一段耗时。
    pub fn lap(&mut self, tag: &'static str) {
        self.laps.push((tag, self.start.elapsed()));
        self.start = Instant::now();
    }

    /// 自上次 lap 起的耗时。
    pub fn since_last(&self) -> Duration {
        self.start.elapsed()
    }

    /// 总耗时（各段之和）。
    pub fn total(&self) -> Duration {
        self.laps.iter().map(|(_, d)| *d).sum()
    }

    /// 取走记录并格式化。
    pub fn report(&self) -> String {
        let mut s = String::with_capacity(self.laps.len() * 24);
        for (tag, d) in &self.laps {
            s.push_str(tag);
            s.push('=');
            s.push_str(&format_ms(*d));
            s.push(' ');
        }
        s.push_str("total=");
        s.push_str(&format_ms(self.total()));
        s
    }
}

/// 毫秒格式化，保留两位小数。
pub fn format_ms(d: Duration) -> String {
    format!("{:.2}ms", d.as_secs_f64() * 1000.0)
}

/// 指数滑动平均，用于 FPS / RTT / 带宽的平滑。
#[derive(Debug, Clone)]
pub struct Ema {
    value: f64,
    alpha: f64,
    init: bool,
}

impl Ema {
    /// alpha 越小越平滑，0.05-0.3 常用。
    pub fn new(alpha: f64) -> Self {
        Self {
            value: 0.0,
            alpha: alpha.clamp(0.001, 1.0),
            init: false,
        }
    }

    /// 喂一个样本。
    pub fn push(&mut self, v: f64) {
        if self.init {
            self.value += self.alpha * (v - self.value);
        } else {
            self.value = v;
            self.init = true;
        }
    }

    /// 当前值。
    pub fn value(&self) -> f64 {
        self.value
    }

    /// 是否已有样本。
    pub fn ready(&self) -> bool {
        self.init
    }

    /// 清零。
    pub fn reset(&mut self) {
        self.value = 0.0;
        self.init = false;
    }
}

/// 速率计：按时间窗口累计事件数，给出每秒速率。
#[derive(Debug, Clone)]
pub struct RateMeter {
    window: Duration,
    count: u64,
    last: Instant,
    ema: Ema,
}

impl RateMeter {
    /// window 为统计窗口，通常 1 秒。
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            count: 0,
            last: Instant::now(),
            ema: Ema::new(0.4),
        }
    }

    /// 记一次事件。
    pub fn tick(&mut self) {
        self.tick_n(1);
    }

    /// 记 n 次事件。
    pub fn tick_n(&mut self, n: u64) {
        self.count += n;
        let el = self.last.elapsed();
        if el >= self.window {
            let rate = self.count as f64 / el.as_secs_f64();
            self.ema.push(rate);
            self.count = 0;
            self.last = Instant::now();
        }
    }

    /// 平滑后的每秒速率。
    pub fn rate(&self) -> f64 {
        self.ema.value()
    }

    /// 是否已有有效读数。
    pub fn ready(&self) -> bool {
        self.ema.ready()
    }
}

/// 字节速率的可读格式。
pub fn human_bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{} {}", n, U[0])
    } else {
        format!("{:.2} {}", v, U[i])
    }
}

/// 字节速率格式（每秒）。
pub fn human_rate(bytes_per_sec: f64) -> String {
    let mut s = human_bytes(bytes_per_sec.max(0.0) as u64);
    s.push_str("/s");
    s
}

/// 超时判断的小工具：给一个起点与上限，返回是否超时。
pub fn expired(start: Instant, limit: Duration) -> bool {
    start.elapsed() >= limit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopwatch_records_laps() {
        let mut sw = Stopwatch::new();
        sw.lap("a");
        sw.lap("b");
        assert_eq!(sw.laps.len(), 2);
        assert!(sw.report().contains("a="));
    }

    #[test]
    fn ema_converges() {
        let mut e = Ema::new(0.5);
        e.push(10.0);
        assert_eq!(e.value(), 10.0);
        e.push(20.0);
        assert!((e.value() - 15.0).abs() < 1e-9);
    }

    #[test]
    fn ema_alpha_clamped() {
        let mut e = Ema::new(9.0);
        e.push(1.0);
        e.push(2.0);
        // alpha 被夹到 1.0，第二样本直接替换。
        assert_eq!(e.value(), 2.0);
    }

    #[test]
    fn rate_meter_needs_window() {
        let mut m = RateMeter::new(Duration::from_millis(1));
        assert!(!m.ready());
        m.tick_n(10);
        std::thread::sleep(Duration::from_millis(3));
        m.tick_n(0);
        assert!(m.ready());
    }

    #[test]
    fn human_bytes_scales() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2048), "2.00 KiB");
    }

    #[test]
    fn human_rate_appends_suffix() {
        assert!(human_rate(1024.0).ends_with("/s"));
    }

    #[test]
    fn expired_after_limit() {
        let s = Instant::now();
        std::thread::sleep(Duration::from_millis(2));
        assert!(expired(s, Duration::from_millis(1)));
        assert!(!expired(s, Duration::from_secs(60)));
    }
}
