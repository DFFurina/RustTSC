//! 分配计数分配器。本文件是本 crate 里唯一允许 `unsafe` 的地方（除 `simd.rs` 外）：
//! `GlobalAlloc` 本身就是 unsafe trait，而「稳态每帧零分配」这条断言需要真的数分配次数。
//! 只在 `cfg(test)` 下编译进库（见 `lib.rs` 的 `#[cfg(test)] #[global_allocator]`）。
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::Ordering;

use crate::stats::{ALLOCS, DEALLOCS, REALLOCS};

/// 包装系统分配器并计数。
pub struct CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        REALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }
}
