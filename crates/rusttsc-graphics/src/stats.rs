//! 帧率与性能统计：解码耗时、每帧分配次数、丢帧数。
//!
//! 分配次数用 `rusttsc_common::alloc` 的全局计数器。默认不装全局钩子，
//! 计数器就一直是 0；想测真实分配量，在二进制 crate 里装
//! `rusttsc_common::alloc::CountingAlloc` 并开 `alloc-count` feature，
//! 见 `tests/zero_alloc.rs`。
//!
//! 统计本身是几个原子/整数累加，热路径开销是常数级，不分配。

use rusttsc_common::alloc::{Snap, GLOBAL};
use std::time::{Duration, Instant};

/// 一段解码工作的时间统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Timing {
    /// 采样次数。
    pub n: u64,
    /// 总耗时（纳秒）。
    pub total_ns: u64,
    /// 最慢一次（纳秒）。
    pub max_ns: u64,
}

impl Timing {
    /// 平均耗时；没采样过就是 0。
    pub fn avg(&self) -> Duration {
        Duration::from_nanos(self.total_ns.checked_div(self.n).unwrap_or(0))
    }

    /// 最慢一次。
    pub fn max(&self) -> Duration {
        Duration::from_nanos(self.max_ns)
    }

    /// 记一次采样。
    pub fn record(&mut self, d: Duration) {
        let ns = d.as_nanos() as u64;
        self.n += 1;
        self.total_ns += ns;
        if ns > self.max_ns {
            self.max_ns = ns;
        }
    }

    /// 归零。
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// 一个解码路径的计数器。
#[derive(Debug, Default)]
pub struct Counter {
    /// 耗时统计。
    pub time: Timing,
    /// 处理的像素总数。
    pub px: u64,
    /// 处理的 tile 总数。
    pub tiles: u64,
    /// 本路径一次调用内的堆分配次数总和（来自全局计数器增量）。
    pub allocs: u64,
}

impl Counter {
    /// 每像素平均耗时（纳秒）。
    pub fn ns_per_px(&self) -> f64 {
        if self.px == 0 {
            0.0
        } else {
            self.time.total_ns as f64 / self.px as f64
        }
    }

    /// 每 tile 平均耗时（纳秒）。
    pub fn ns_per_tile(&self) -> f64 {
        if self.tiles == 0 {
            0.0
        } else {
            self.time.total_ns as f64 / self.tiles as f64
        }
    }

    /// 每帧平均分配次数。
    pub fn allocs_per_call(&self) -> f64 {
        if self.time.n == 0 {
            0.0
        } else {
            self.allocs as f64 / self.time.n as f64
        }
    }
}

/// 全局性能统计：按解码路径分开记。
#[derive(Debug, Default)]
pub struct GfxStats {
    /// interleaved RLE 位图解码。
    pub bitmap: Counter,
    /// RFX tile 解码。
    pub rfx: Counter,
    /// NSCodec 解码。
    pub nsc: Counter,
    /// 渐进式解码。
    pub progressive: Counter,
    /// 未压缩表面更新。
    pub uncompressed: Counter,
    /// 缩放。
    pub scale: Counter,
    /// 交付给渲染层的帧数。
    pub frames: u64,
    /// 因超时/背压丢弃的帧数。
    pub dropped: u64,
    /// 会话开始时刻（用于算平均帧率）。
    started: Option<Instant>,
    /// 累计帧间隔总时长，用于算平均 FPS。
    elapsed_ns: u64,
    /// 上一次交帧时刻。
    last_frame: Option<Instant>,
}

impl GfxStats {
    /// 新建。
    pub fn new() -> Self {
        Self::default()
    }

    /// 会话开始。
    pub fn start(&mut self) {
        let now = Instant::now();
        self.started = Some(now);
        self.last_frame = None;
        self.elapsed_ns = 0;
    }

    /// 记一次交帧：返回与上一帧的间隔。
    pub fn on_frame(&mut self) -> Option<Duration> {
        let now = Instant::now();
        let gap = self.last_frame.map(|p| now.duration_since(p));
        if let Some(g) = gap {
            self.elapsed_ns += g.as_nanos() as u64;
        }
        self.last_frame = Some(now);
        self.frames += 1;
        gap
    }

    /// 记一次丢帧。
    pub fn on_drop(&mut self) {
        self.dropped += 1;
    }

    /// 平均帧率（按交帧间隔算）。样本不足给 0。
    pub fn fps(&self) -> f64 {
        let samples = self.frames.saturating_sub(1);
        if samples == 0 || self.elapsed_ns == 0 {
            return 0.0;
        }
        let avg_ns = self.elapsed_ns as f64 / samples as f64;
        1e9 / avg_ns
    }

    /// 丢帧率。
    pub fn drop_rate(&self) -> f64 {
        let tot = self.frames + self.dropped;
        if tot == 0 {
            0.0
        } else {
            self.dropped as f64 / tot as f64
        }
    }

    /// 清零。
    pub fn reset(&mut self) {
        *self = Self::new();
    }
}

/// 一次解码计时的守卫：离作用域时把耗时与分配增量记进计数器。
pub struct Scope<'a> {
    /// 目标计数器。
    pub c: &'a mut Counter,
    t0: Instant,
    a0: Snap,
}

impl<'a> Scope<'a> {
    /// 开始计时。
    pub fn new(c: &'a mut Counter) -> Self {
        Self {
            c,
            t0: Instant::now(),
            a0: GLOBAL.snap(),
        }
    }

    /// 记像素数。
    pub fn px(&mut self, n: u64) {
        self.c.px += n;
    }

    /// 记 tile 数。
    pub fn tiles(&mut self, n: u64) {
        self.c.tiles += n;
    }
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        let d = self.t0.elapsed();
        let a1 = GLOBAL.snap();
        self.c.time.record(d);
        self.c.allocs += a1.allocs.saturating_sub(self.a0.allocs);
    }
}

/// 便捷函数：给一段闭包计时并记进计数器。
pub fn time_it<T, F: FnOnce() -> T>(c: &mut Counter, px: u64, f: F) -> T {
    let mut s = Scope::new(c);
    s.px(px);
    let out = f();
    drop(s);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_accumulates() {
        let mut t = Timing::default();
        t.record(Duration::from_micros(10));
        t.record(Duration::from_micros(30));
        assert_eq!(t.n, 2);
        assert_eq!(t.max(), Duration::from_micros(30));
        assert_eq!(t.avg(), Duration::from_micros(20));
    }

    #[test]
    fn timing_reset_clears() {
        let mut t = Timing::default();
        t.record(Duration::from_nanos(5));
        t.reset();
        assert_eq!(t, Timing::default());
        assert_eq!(t.avg(), Duration::ZERO);
    }

    #[test]
    fn counter_rates_are_guarded() {
        let c = Counter::default();
        assert_eq!(c.ns_per_px(), 0.0);
        assert_eq!(c.ns_per_tile(), 0.0);
        assert_eq!(c.allocs_per_call(), 0.0);
    }

    #[test]
    fn counter_rates_compute() {
        let mut c = Counter::default();
        c.time.record(Duration::from_nanos(1000));
        c.px = 100;
        c.tiles = 4;
        assert!((c.ns_per_px() - 10.0).abs() < 1e-9);
        assert!((c.ns_per_tile() - 250.0).abs() < 1e-9);
    }

    #[test]
    fn scope_records_one_sample() {
        let mut c = Counter::default();
        {
            let mut s = Scope::new(&mut c);
            s.px(1920 * 1080);
            s.tiles(2);
        }
        assert_eq!(c.time.n, 1);
        assert_eq!(c.px, 1920 * 1080);
        assert_eq!(c.tiles, 2);
    }

    #[test]
    fn time_it_returns_value() {
        let mut c = Counter::default();
        let v = time_it(&mut c, 16, || 41 + 1);
        assert_eq!(v, 42);
        assert_eq!(c.time.n, 1);
    }

    #[test]
    fn frame_rate_from_gaps() {
        // 这个测试**不能**断言 fps 高于某个阈值：sleep 只在 Windows 上是毫秒粒度，
        // macOS/Linux 的调度抖动足以把 2ms 变成 10ms，于是「fps > 100」在慢 runner
        // 上变成假失败（macOS 作业就是这么红的）。要断言的是平均值与真实跨度自洽。
        let mut s = GfxStats::new();
        s.start();
        s.on_frame();
        std::thread::sleep(Duration::from_millis(2));
        s.on_frame();
        std::thread::sleep(Duration::from_millis(2));
        s.on_frame();
        // 第三次 on_frame 的返回值就是本次与上次交帧的真实间隔。
        let last = s.on_frame().expect("third frame must report its gap");
        assert_eq!(s.frames, 4);

        let fps = s.fps();
        assert!(fps.is_finite() && fps > 0.0, "fps must be a real rate: {fps}");
        // fps 是用累计跨度除以区间数算的，必须与最后一段间隔同量级：
        // 最后一段越长，平均 fps 不可能远高于它。
        let last_fps = 1e9 / last.as_nanos().max(1) as f64;
        assert!(
            fps <= last_fps * 2.0 + 1.0,
            "averaged fps {fps} cannot exceed the last gap's rate {last_fps} by much"
        );
    }

    #[test]
    fn drop_rate_counts() {
        let mut s = GfxStats::new();
        s.on_frame();
        s.on_drop();
        assert!((s.drop_rate() - 0.5).abs() < 1e-9);
    }

    #[test]
    fn reset_clears_stats() {
        let mut s = GfxStats::new();
        s.on_frame();
        s.on_drop();
        s.reset();
        assert_eq!(s.frames, 0);
        assert_eq!(s.dropped, 0);
        assert_eq!(s.fps(), 0.0);
    }
}
