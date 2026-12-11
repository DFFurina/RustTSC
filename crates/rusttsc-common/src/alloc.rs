//! 全局分配计数器。
//!
//! 零分配的性能承诺需要一个能测量的手段：这里用一个可选的全局分配器包装，
//! 统计次数与字节数。默认不启用（`alloc-count` feature 才装全局钩子），
//! 平时只是普通计数器，避免影响生产性能。
//!
//! `GlobalAlloc` 的 trait 方法本身是 unsafe，所以本文件放开 unsafe 限制，
//! 其余文件保持 deny。

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicU64, Ordering};

/// 分配统计。
#[derive(Debug, Default)]
pub struct AllocStats {
    /// 分配次数。
    pub allocs: AtomicU64,
    /// 释放次数。
    pub frees: AtomicU64,
    /// 重新分配次数。
    pub reallocs: AtomicU64,
    /// 累计分配字节。
    pub bytes: AtomicU64,
}

impl AllocStats {
    /// 记一次分配。
    pub fn on_alloc(&self, n: usize) {
        self.allocs.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(n as u64, Ordering::Relaxed);
    }

    /// 记一次释放。
    pub fn on_free(&self) {
        self.frees.fetch_add(1, Ordering::Relaxed);
    }

    /// 记一次重新分配。
    pub fn on_realloc(&self, n: usize) {
        self.reallocs.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(n as u64, Ordering::Relaxed);
    }

    /// 快照。
    pub fn snap(&self) -> Snap {
        Snap {
            allocs: self.allocs.load(Ordering::Relaxed),
            frees: self.frees.load(Ordering::Relaxed),
            reallocs: self.reallocs.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
        }
    }

    /// 清零。
    pub fn reset(&self) {
        self.allocs.store(0, Ordering::Relaxed);
        self.frees.store(0, Ordering::Relaxed);
        self.reallocs.store(0, Ordering::Relaxed);
        self.bytes.store(0, Ordering::Relaxed);
    }
}

/// 统计快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Snap {
    pub allocs: u64,
    pub frees: u64,
    pub reallocs: u64,
    pub bytes: u64,
}

/// 全局统计单例。
pub static GLOBAL: AllocStats = AllocStats {
    allocs: AtomicU64::new(0),
    frees: AtomicU64::new(0),
    reallocs: AtomicU64::new(0),
    bytes: AtomicU64::new(0),
};

/// 测一段代码的分配增量，用于基准测试断言。
pub fn count_allocs<T, F: FnOnce() -> T>(f: F) -> (T, Snap) {
    let before = GLOBAL.snap();
    let out = f();
    let after = GLOBAL.snap();
    (
        out,
        Snap {
            allocs: after.allocs - before.allocs,
            frees: after.frees - before.frees,
            reallocs: after.reallocs - before.reallocs,
            bytes: after.bytes - before.bytes,
        },
    )
}

/// 只在 `alloc-count` feature 下启用的全局分配器包装。
///
/// 用法：在二进制 crate 里加
/// ```ignore
/// #[global_allocator]
/// static A: rusttsc_common::alloc::CountingAlloc<std::alloc::System> =
///     rusttsc_common::alloc::CountingAlloc::new(std::alloc::System);
/// ```
#[cfg(feature = "alloc-count")]
pub struct CountingAlloc<A> {
    inner: A,
}

#[cfg(feature = "alloc-count")]
impl<A> CountingAlloc<A> {
    /// 包装一个底层分配器。
    pub const fn new(inner: A) -> Self {
        Self { inner }
    }
}

#[cfg(feature = "alloc-count")]
unsafe impl<A: std::alloc::GlobalAlloc> std::alloc::GlobalAlloc for CountingAlloc<A> {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        GLOBAL.on_alloc(l.size());
        unsafe { self.inner.alloc(l) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        GLOBAL.on_free();
        unsafe { self.inner.dealloc(p, l) }
    }

    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, new: usize) -> *mut u8 {
        GLOBAL.on_realloc(new);
        unsafe { self.inner.realloc(p, l, new) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_delta_is_non_negative() {
        let s = AllocStats::default();
        s.on_alloc(16);
        s.on_free();
        s.on_realloc(32);
        let snap = s.snap();
        assert_eq!(snap.allocs, 1);
        assert_eq!(snap.frees, 1);
        assert_eq!(snap.reallocs, 1);
        assert_eq!(snap.bytes, 48);
    }

    #[test]
    fn reset_clears() {
        let s = AllocStats::default();
        s.on_alloc(8);
        s.reset();
        assert_eq!(s.snap(), Snap::default());
    }

    #[test]
    fn count_allocs_wraps_closure() {
        let (v, _snap) = count_allocs(|| 1 + 1);
        assert_eq!(v, 2);
    }
}
