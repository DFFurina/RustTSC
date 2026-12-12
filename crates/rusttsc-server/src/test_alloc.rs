//! 测试期的分配计数分配器。
//!
//! 原因：`GlobalAlloc` 本身是 unsafe trait，`crates/rusttsc-server` 里其它地方都禁 `unsafe`，
//! 只有这里需要（`src/lib.rs` 的 `#[cfg(test)] #[global_allocator]` 把它挂到测试二进制上）。
//! 只在测试期编译：`cargo check --all-targets` 会检查它，`cargo build` 不会带进去。
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    /// 本线程自己的分配次数。
    ///
    /// 单测并行跑，进程级的计数会被别的测试线程的分配污染；「跨帧零分配」要断言的是
    /// 调用线程上的那段代码，所以只记线程本地这份。`Cell` 且 `const` 初始化：不需要析构、
    /// 首次访问也不分配，因此可以在全局分配器里直接读写。
    static TL_ALLOCS: Cell<u64> = const { Cell::new(0) };
}

/// 记一次本线程的分配；只由计数分配器调用。
#[inline]
fn note() {
    let _ = TL_ALLOCS.try_with(|c| c.set(c.get() + 1));
}

/// 本线程累计的分配次数。
pub fn thread_allocs() -> u64 {
    TL_ALLOCS.try_with(Cell::get).unwrap_or(0)
}

/// 跑一段代码，返回它期间**本线程**新增的分配次数（alloc + realloc + alloc_zeroed）。
///
/// 别的线程在测区里分配的不会被算进来，所以稳态断言可以钉死在 0，不用放容差。
pub fn count_allocs<R>(f: impl FnOnce() -> R) -> (u64, R) {
    // 先读一次，把线程本地存储可能的一次性初始化放在测区之外。
    let before = thread_allocs();
    let out = f();
    (thread_allocs() - before, out)
}

/// 包装系统分配器并计数。
pub struct CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        unsafe { System.alloc_zeroed(layout) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_moves_on_a_real_allocation() {
        let (n, _) = count_allocs(|| {
            let v: Vec<u8> = Vec::with_capacity(65536);
            assert_eq!(v.capacity(), 65536);
        });
        assert!(n > 0, "a 64 KiB allocation must be counted, got {n}");
    }

    #[test]
    fn counter_stays_put_when_nothing_allocates() {
        let (n, out) = count_allocs(|| 1u64 + 1);
        assert_eq!(n, 0);
        assert_eq!(out, 2);
    }
}
