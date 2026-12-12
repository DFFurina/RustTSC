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
///
/// `allow(dead_code)` 是必要的：调用它的测试全都是 `#[cfg(windows)]`（GDI 取屏、DXGI 探测、
/// 剪贴板、SendInput），所以**非 Windows 上这个函数没有任何调用点**。第一次提交时没加，
/// 本地 Windows 的 `clippy --all-targets` 是干净的，只有 Linux CI 的 `lib test` target 才报
/// `dead-code`——这正是跨平台 CI 存在的价值。
#[allow(dead_code)]
pub fn lock() -> MutexGuard<'static, ()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}
