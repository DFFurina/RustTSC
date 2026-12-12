//! 帧率统计与测试用的分配计数。

use std::cell::Cell;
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

/// 读全局计数器，用于观察整个进程的分配总量。
pub fn alloc_counters() -> (u64, u64, u64) {
    (
        ALLOCS.load(Ordering::Relaxed),
        REALLOCS.load(Ordering::Relaxed),
        DEALLOCS.load(Ordering::Relaxed),
    )
}

thread_local! {
    /// 本线程自己的分配计数（alloc + realloc）。
    ///
    /// 单测并行跑，全局计数会把别的测试线程的分配也算进来；「稳态每帧零分配」要断言的是
    /// 这条线程上的帧管线，所以另记一份线程本地的。`Cell` 且 `const` 初始化：不需要析构，
    /// 首次访问也不分配，可以在全局分配器里直接读写。
    static TL_ALLOCS: Cell<u64> = const { Cell::new(0) };
    static TL_REALLOCS: Cell<u64> = const { Cell::new(0) };
}

/// 记一次本线程的分配；只由计数分配器（`alloc_probe.rs`，仅测试期编译）调用。
#[cfg(test)]
#[inline]
pub(crate) fn note_alloc() {
    let _ = TL_ALLOCS.try_with(|c| c.set(c.get() + 1));
}

/// 记一次本线程的重新分配；只由计数分配器调用。
#[cfg(test)]
#[inline]
pub(crate) fn note_realloc() {
    let _ = TL_REALLOCS.try_with(|c| c.set(c.get() + 1));
}

/// 读本线程的分配计数 `(alloc, realloc)`。
pub fn thread_alloc_counters() -> (u64, u64) {
    (
        TL_ALLOCS.try_with(|c| c.get()).unwrap_or(0),
        TL_REALLOCS.try_with(|c| c.get()).unwrap_or(0),
    )
}

/// 跑一段代码，返回它期间**本线程**新增的分配次数（alloc + realloc + alloc_zeroed）。
///
/// 别的线程在测区里分配的不会被算进来，所以稳态断言可以钉死在 0，不用放容差。
pub fn count_allocs<R>(f: impl FnOnce() -> R) -> (u64, R) {
    // 先读一次，把线程本地存储可能的一次性初始化放在测区之外。
    let (a0, r0) = thread_alloc_counters();
    let out = f();
    let (a1, r1) = thread_alloc_counters();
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
        // 只数本线程：这一个 Vec 就该数到一次，不再是「不到 1000 就算过」。
        assert_eq!(n, 1, "one Vec must count as exactly one allocation: {n}");
    }

    #[test]
    fn count_allocs_ignores_other_threads() {
        // 另一个线程在这段测区里不停地分配，本线程的计数必须纹丝不动。
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let noisy = std::thread::spawn(move || {
            while rx.try_recv().is_err() {
                let v: Vec<u8> = vec![0u8; 4096];
                std::hint::black_box(v.len());
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        let (n, _) = count_allocs(|| {
            let mut x = 0u64;
            for i in 0..2_000_000u64 {
                x = x.wrapping_add(i).rotate_left(3);
            }
            std::hint::black_box(x)
        });
        let _ = tx.send(());
        noisy.join().expect("join noisy thread");
        assert_eq!(n, 0, "another thread's allocations must not be counted: {n}");
    }

    #[test]
    fn alloc_counter_is_monotonic() {
        let (_, _, _) = alloc_counters();
        let before = alloc_counters().0;
        std::hint::black_box(Vec::<u32>::with_capacity(8));
        assert!(alloc_counters().0 >= before);
    }
}
