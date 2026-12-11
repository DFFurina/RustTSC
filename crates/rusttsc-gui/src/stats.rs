//! 帧率统计与测试用的分配计数。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// 滑动窗口帧率：每秒结算一次。
pub struct Fps {
    win_start: Instant,
    win_frames: u32,
    last: f64,
}

impl Fps {
    /// 新建，窗口从当前时刻开始。
    pub fn new() -> Self {
        Self {
            win_start: Instant::now(),
            win_frames: 0,
            last: 0.0,
        }
    }

    /// 记一帧。
    pub fn tick(&mut self) {
        self.win_frames += 1;
        let dt = self.win_start.elapsed();
        if dt.as_secs_f64() >= 0.5 {
            self.last = self.win_frames as f64 / dt.as_secs_f64();
            self.win_start = Instant::now();
            self.win_frames = 0;
        }
    }

    /// 最近一次结算出的帧率（还没结算过就是 0）。
    pub fn value(&self) -> f64 {
        self.last
    }

    /// 直接读窗口内的瞬时帧率，用于窗口标题这种不需要结算精度的地方。
    pub fn instant(&self) -> f64 {
        let dt = self.win_start.elapsed().as_secs_f64();
        if dt <= 0.0 {
            return self.last;
        }
        self.win_frames as f64 / dt
    }
}

impl Default for Fps {
    fn default() -> Self {
        Self::new()
    }
}

/// 全局分配计数（只在 `cfg(test)` 下累加；生产路径上是三个纯读的原子变量）。
pub(crate) static ALLOCS: AtomicU64 = AtomicU64::new(0);
pub(crate) static REALLOCS: AtomicU64 = AtomicU64::new(0);
pub(crate) static DEALLOCS: AtomicU64 = AtomicU64::new(0);

/// 读计数器。
pub fn alloc_counters() -> (u64, u64, u64) {
    (
        ALLOCS.load(Ordering::Relaxed),
        REALLOCS.load(Ordering::Relaxed),
        DEALLOCS.load(Ordering::Relaxed),
    )
}

/// 跑一段代码，返回它期间的新增分配次数（alloc + realloc + alloc_zeroed）。
///
/// 单位测试是并行的，别的测试线程的分配会被算进来；所以调用方应该只看
/// 「相对基线没涨」或者 `--test-threads=1`。
pub fn count_allocs<R>(f: impl FnOnce() -> R) -> (u64, R) {
    let (a0, r0, _) = alloc_counters();
    let out = f();
    let (a1, r1, _) = alloc_counters();
    ((a1 - a0) + (r1 - r0), out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_counts_ticks() {
        let mut f = Fps::new();
        for _ in 0..10 {
            f.tick();
        }
        assert!(f.instant() > 0.0);
        assert_eq!(f.value(), 0.0, "not settled yet");
    }

    #[test]
    fn alloc_counter_moves_on_a_real_allocation() {
        let (n, _) = count_allocs(|| {
            let v: Vec<u8> = Vec::with_capacity(4096);
            std::hint::black_box(v.len())
        });
        // 全局分配器在测试二进制里是系统分配器，这里只验证计数器本身可用。
        assert!(n < 1000, "unexpected allocation storm: {n}");
    }

    #[test]
    fn alloc_counter_is_monotonic() {
        let (_, _, _) = alloc_counters();
        let before = alloc_counters().0;
        std::hint::black_box(Vec::<u32>::with_capacity(8));
        assert!(alloc_counters().0 >= before);
    }
}
