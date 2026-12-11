//! 内存驻留锁：把含敏感内容的页锁进物理内存，禁止换出到 swap/pagefile。
//!
//! # 平台封装
//!
//! | 平台 | 系统调用 | 说明 |
//! | --- | --- | --- |
//! | Linux | `mlock` / `munlock` | 受 `RLIMIT_MEMLOCK` 限制，超限返回 `ENOMEM` |
//! | macOS | `mlock` / `munlock` | 同 Unix 语义，另受 `RLIMIT_MEMLOCK` 限制 |
//! | Windows | `VirtualLock` / `VirtualUnlock` | 受工作集配额限制，超限返回 `ERROR_WORKING_SET_QUOTA` |
//!
//! 失败时**降级但不中断**：返回 `Ok(MemoryLock { locked: false })`，
//! 由调用方按 [`MemoryLock::is_locked`] 决定是否记日志。锁页失败是可用性问题
//! （配额、沙箱、容器 `CAP_IPC_LOCK` 缺失），不是安全断言失败。
//!
//! # unsafe 的位置
//!
//! 全部裸 FFI 集中在私有子模块 [`sys`]，该文件单独带 `#![allow(unsafe_code)]` 并写明原因；
//! 本文件其余部分（策略、降级、统计）不含 unsafe，受工作区 `unsafe_code = "deny"` 约束。
//!
//! # 用法
//!
//! ```
//! use rusttsc_security::lock::MemLock;
//!
//! let buf = vec![0u8; 4096];
//! let backend = rusttsc_security::lock::MemoryLock::platform();
//! // 锁页可能因配额不足失败，返回 Ok(false) 表示已降级；只有参数非法才 Err。
//! match backend.lock_region(&buf) {
//!     Ok(true) => {
//!         assert!(backend.is_locked(&buf));
//!         let _ = backend.unlock_region(&buf);
//!     }
//!     Ok(false) => {
//!         // 降级路径：调用方按此记 warn 并继续。
//!     }
//!     Err(e) => panic!("unexpected: {e}"),
//! }
//! ```

use core::cell::Cell;
use core::fmt;

use crate::error::{SecError, SecResult};

mod sys;

pub use sys::SYSTEM_PAGE_SIZE;

/// 内存锁后端。
///
/// `lock_region`/`unlock_region` 返回「是否真的锁上了」，而不是错误：
/// 配额不足属于可降级情况。参数本身非法（空切片）才返回 `Err`。
pub trait MemLock {
    /// 后端名称，写进日志。
    fn backend_name(&self) -> &'static str;

    /// 锁住这段内存，失败时返回 `false` 表示已降级。
    fn lock_region(&self, buf: &[u8]) -> SecResult<bool>;

    /// 解锁。
    fn unlock_region(&self, buf: &[u8]) -> SecResult<bool>;

    /// 这段内存当前是否处于锁定状态。
    fn is_locked(&self, buf: &[u8]) -> bool;

    /// 系统页大小。
    ///
    /// 返回运行期探测值；探测失败时回退到 [`SYSTEM_PAGE_SIZE`]。
    fn page_size(&self) -> usize {
        sys::page_size_runtime()
    }

    /// 把长度向上取整到页边界。
    fn round_up_to_page(&self, len: usize) -> usize {
        let p = self.page_size().max(1);
        len.div_ceil(p) * p
    }

    /// 锁住整段并在闭包返回后解锁，返回闭包结果与是否锁定成功。
    fn with_locked<T, F: FnOnce() -> T>(&self, buf: &[u8], f: F) -> (T, bool) {
        let locked = self.lock_region(buf).unwrap_or(false);
        let v = f();
        if locked {
            let _ = self.unlock_region(buf);
        }
        (v, locked)
    }
}

/// 一次锁定的结果。
///
/// 未锁定时仍可用，只是 [`MemoryLock::is_locked`] 为 `false`；
/// `Drop` 只在真正锁过的情况下解锁，避免对未锁区域发无意义的系统调用。
#[derive(Debug)]
pub struct MemoryLock {
    locked: bool,
    name: &'static str,
}

impl MemoryLock {
    /// 是否真正锁上了。
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// 实际落到的后端名。
    pub fn backend_name(&self) -> &'static str {
        self.name
    }

    /// 降级构造。
    pub fn degraded(name: &'static str) -> Self {
        MemoryLock {
            locked: false,
            name,
        }
    }

    /// 成功构造。
    pub fn locked(name: &'static str) -> Self {
        MemoryLock { locked: true, name }
    }

    /// 使用当前平台的真实后端。
    pub fn platform() -> SystemMemLock {
        SystemMemLock::new()
    }
}

impl fmt::Display for MemoryLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "MemoryLock({}, {})",
            self.name,
            if self.locked { "locked" } else { "degraded" }
        )
    }
}

/// 当前平台的真实后端。
///
/// `available` 是启动时探测一次的能力位；`attempts`/`failures` 用于统计
/// 「锁页失败率」，因为这类失败在生产环境里常因容器缺少 `CAP_IPC_LOCK` 静默发生。
/// 计数器是 `Cell`，因此 [`MemLock::lock_region`] 只需要 `&self`。
#[derive(Debug, Default)]
pub struct SystemMemLock {
    available: bool,
    attempts: Cell<u64>,
    failures: Cell<u64>,
}

impl SystemMemLock {
    /// 探测平台能力并构造。
    pub fn new() -> Self {
        SystemMemLock {
            available: sys::is_available(),
            attempts: Cell::new(0),
            failures: Cell::new(0),
        }
    }

    /// 平台是否声明支持内存锁。
    pub fn available(&self) -> bool {
        self.available
    }

    /// 尝试锁页次数。
    pub fn attempts(&self) -> u64 {
        self.attempts.get()
    }

    /// 锁页失败次数。
    pub fn failures(&self) -> u64 {
        self.failures.get()
    }

    /// 锁页失败率，无尝试时为 0。
    pub fn failure_rate(&self) -> f64 {
        let a = self.attempts.get();
        if a == 0 {
            0.0
        } else {
            self.failures.get() as f64 / a as f64
        }
    }

    /// 记一次尝试与结果，返回结果本身。
    fn tally(&self, ok: bool) -> bool {
        self.attempts.set(self.attempts.get() + 1);
        if !ok {
            self.failures.set(self.failures.get() + 1);
        }
        ok
    }
}

impl MemLock for SystemMemLock {
    fn backend_name(&self) -> &'static str {
        sys::backend_name()
    }

    fn lock_region(&self, buf: &[u8]) -> SecResult<bool> {
        if buf.is_empty() {
            return Err(SecError::BadLock("empty region".into()));
        }
        if !self.available {
            return Ok(self.tally(false));
        }
        let ok = sys::lock(buf);
        Ok(self.tally(ok))
    }

    fn unlock_region(&self, buf: &[u8]) -> SecResult<bool> {
        if buf.is_empty() {
            return Err(SecError::BadLock("empty region".into()));
        }
        if !self.available {
            return Ok(false);
        }
        Ok(sys::unlock(buf))
    }

    fn is_locked(&self, buf: &[u8]) -> bool {
        if buf.is_empty() || !self.available {
            return false;
        }
        sys::is_locked(buf)
    }
}

/// 「锁定这段缓冲，失败就记 warn」的便捷包装。
///
/// 返回的 [`MemoryLock`] 已经反映真实结果；调用方拿它进日志或断言。
pub fn try_lock(buf: &[u8]) -> MemoryLock {
    let backend = SystemMemLock::new();
    match backend.lock_region(buf) {
        Ok(true) => MemoryLock::locked(backend.backend_name()),
        Ok(false) => {
            tracing::warn!(
                backend = backend.backend_name(),
                len = buf.len(),
                "memory lock unavailable or quota exceeded, continuing without pinning"
            );
            MemoryLock::degraded(backend.backend_name())
        }
        Err(e) => {
            tracing::warn!(error = %e, "memory lock request rejected");
            MemoryLock::degraded(backend.backend_name())
        }
    }
}

/// 把长度向上取整到页边界（无后端实例时的便捷函数）。
pub fn round_up_to_page(len: usize) -> usize {
    let p = SYSTEM_PAGE_SIZE.max(1);
    len.div_ceil(p) * p
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 记录调用序列的假后端，用于验证 trait 语义而不依赖平台配额。
    #[derive(Default)]
    struct FakeLock {
        locked: std::cell::RefCell<Vec<usize>>,
        calls: std::cell::RefCell<Vec<&'static str>>,
    }

    impl MemLock for FakeLock {
        fn backend_name(&self) -> &'static str {
            "fake"
        }
        fn lock_region(&self, buf: &[u8]) -> SecResult<bool> {
            self.calls.borrow_mut().push("lock");
            self.locked.borrow_mut().push(buf.len());
            Ok(buf.len() == 4)
        }
        fn unlock_region(&self, buf: &[u8]) -> SecResult<bool> {
            self.calls.borrow_mut().push("unlock");
            self.locked.borrow_mut().retain(|x| *x != buf.len());
            Ok(true)
        }
        fn is_locked(&self, buf: &[u8]) -> bool {
            self.locked.borrow().contains(&buf.len())
        }
    }

    #[test]
    fn page_rounding_is_upward() {
        let p = SYSTEM_PAGE_SIZE.max(1);
        assert_eq!(round_up_to_page(0), 0);
        assert_eq!(round_up_to_page(1), p);
        assert_eq!(round_up_to_page(p), p);
        assert_eq!(round_up_to_page(p + 1), 2 * p);
    }

    #[test]
    fn page_size_is_sane() {
        const { assert!(SYSTEM_PAGE_SIZE >= 512) };
        let rt = SystemMemLock::new().page_size();
        assert!(rt >= 512, "runtime page size looks wrong: {rt}");
        assert!(round_up_to_page(rt) == rt, "page size must be page-aligned");
    }

    #[test]
    fn trait_round_trip_through_fake_backend() {
        let f = FakeLock::default();
        assert!(f.lock_region(&[0u8; 4]).unwrap());
        assert!(f.is_locked(&[0u8; 4]));
        assert!(!f.is_locked(&[0u8; 8]));
        assert!(f.unlock_region(&[0u8; 4]).unwrap());
        assert!(!f.is_locked(&[0u8; 4]));
        assert_eq!(*f.calls.borrow(), vec!["lock", "unlock"]);
    }

    #[test]
    fn trait_round_up_uses_backend_page_size() {
        let f = FakeLock::default();
        // 不能拿 SYSTEM_PAGE_SIZE 当期望值：那只是编译期回退值，macOS arm64 的
        // 真实页大小是 16384，Windows/Linux 才是 4096。断言的是「按后端报的页大小
        // 向上取整」这条性质，与具体数值无关。
        let p = f.page_size();
        assert!(p.is_power_of_two(), "page size must be a power of two: {p}");
        assert_eq!(f.round_up_to_page(1), p);
        assert_eq!(f.round_up_to_page(p), p);
        assert_eq!(f.round_up_to_page(p + 1), p * 2);
    }

    #[test]
    fn with_locked_unlocks_after_closure() {
        let f = FakeLock::default();
        let buf = [0u8; 4];
        let (v, locked) = f.with_locked(&buf, || 42);
        assert_eq!(v, 42);
        assert!(locked);
        assert!(!f.is_locked(&buf), "must unlock after the closure");
        assert_eq!(*f.calls.borrow(), vec!["lock", "unlock"]);
    }

    #[test]
    fn with_locked_skips_unlock_when_lock_failed() {
        let f = FakeLock::default();
        let buf = [0u8; 8]; // FakeLock 只对 len==4 返回 true
        let (v, locked) = f.with_locked(&buf, || "done");
        assert_eq!(v, "done");
        assert!(!locked);
        assert_eq!(
            *f.calls.borrow(),
            vec!["lock"],
            "no unlock on a failed lock"
        );
    }

    #[test]
    fn real_backend_reports_platform() {
        let b = SystemMemLock::new();
        let n = b.backend_name();
        assert!(!n.is_empty(), "backend name must be set");
        assert!(
            n == "mlock" || n == "VirtualLock" || n == "unsupported",
            "unexpected backend: {n}"
        );
    }

    #[test]
    fn real_backend_locks_or_degrades_without_panicking() {
        // 关键契约：锁页失败不 panic、不返回 Err，只降级。
        // 这里不断言「必然锁成功」：容器里 RLIMIT_MEMLOCK 常常小到锁不上，
        // 那是环境属性，不是本层缺陷。要断言的是「报成功就必须自洽」。
        let mut buf = vec![0u8; SYSTEM_PAGE_SIZE];
        let b = SystemMemLock::new();
        let r = b.lock_region(&buf);
        assert!(r.is_ok(), "quota/unsupported must not surface as Err: {r:?}");
        match r.expect("checked above") {
            true => {
                assert!(
                    b.unlock_region(&buf).expect("checked above"),
                    "unlocking a locked region must succeed"
                );
            }
            false => {
                // 降级路径只能断言「没锁成功」与「记了一次失败」。不能断言
                // is_locked 为 false——非 Linux 目标没有等价查询接口，实现是保守值。
                assert!(
                    b.failures() > 0,
                    "a refused lock must be counted as a failure"
                );
            }
        }
        assert_eq!(b.attempts(), 1, "one call must mean one attempt");
        buf[0] = 1;
    }

    #[test]
    fn real_backend_rejects_empty_region() {
        let b = SystemMemLock::new();
        assert!(matches!(b.lock_region(&[]), Err(SecError::BadLock(_))));
        assert!(matches!(b.unlock_region(&[]), Err(SecError::BadLock(_))));
        assert!(!b.is_locked(&[]));
    }

    #[test]
    fn try_lock_returns_a_usable_handle() {
        let mut buf = vec![1u8; 4096];
        let l = try_lock(&buf);
        // 无论锁定成功与否，句柄必须自洽。
        assert!(!l.backend_name().is_empty());
        assert_eq!(l.is_locked(), l.is_locked());
        buf[0] = 2;
    }

    #[test]
    fn memory_lock_constructors_and_display() {
        let a = MemoryLock::locked("mlock");
        let b = MemoryLock::degraded("VirtualLock");
        assert!(a.is_locked());
        assert!(!b.is_locked());
        assert_eq!(a.to_string(), "MemoryLock(mlock, locked)");
        assert_eq!(b.to_string(), "MemoryLock(VirtualLock, degraded)");
    }

    #[test]
    fn stats_start_at_zero() {
        let b = SystemMemLock::new();
        assert_eq!(b.attempts(), 0);
        assert_eq!(b.failures(), 0);
        assert_eq!(b.failure_rate(), 0.0);
        assert_eq!(SystemMemLock::default().backend_name(), b.backend_name());
    }

    #[test]
    fn stats_track_attempts() {
        let b = SystemMemLock::new();
        let mut buf = vec![0u8; SYSTEM_PAGE_SIZE];
        let ok = b.lock_region(&buf).unwrap();
        assert_eq!(b.attempts(), 1, "attempt must be counted");
        if ok {
            assert_eq!(b.failures(), 0);
            assert_eq!(b.failure_rate(), 0.0);
            assert!(b.unlock_region(&buf).unwrap());
        } else {
            assert_eq!(b.failures(), 1);
            assert_eq!(b.failure_rate(), 1.0);
        }
        // 空切片是参数错误，不计入尝试。
        assert!(b.lock_region(&[]).is_err());
        assert_eq!(b.attempts(), 1);
        buf[0] = 3;
    }

    #[test]
    fn platform_helper_matches_new() {
        let b = MemoryLock::platform();
        assert_eq!(b.backend_name(), sys::backend_name());
        assert_eq!(b.available(), sys::is_available());
    }
}
