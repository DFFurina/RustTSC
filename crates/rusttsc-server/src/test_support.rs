//! 测试期共用的串行锁。
//!
//! 有几个测试会调用真实的 Win32 全局状态：GDI 取屏、DXGI 探测、剪贴板、SendInput 的
//! 键鼠映射。它们单独跑都过，**并行跑会把整个测试进程打崩**（实测
//! `0xc0000005 STATUS_ACCESS_VIOLATION`，也出现过 `0xc0000374 STATUS_HEAP_CORRUPTION`）。
//! 原因是同一时刻多个线程去建 D3D11 设备、抓屏、开关剪贴板，互相踩。
//!
//! 所以这些测试统一先取这把锁，让它们串行执行。锁是进程级的，测试之间也用同一个实例。
//!
//! 判据：`cargo test -p rusttsc-server --lib` 并行跑会崩，加 `--test-threads=1` 全过——
//! 这个差别就是这把锁要消除的东西。

use std::sync::{Mutex, MutexGuard, OnceLock};

/// 取串行锁；中毒也继续（测试里 panic 不该把后续测试一起带走）。
pub fn lock() -> MutexGuard<'static, ()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}
