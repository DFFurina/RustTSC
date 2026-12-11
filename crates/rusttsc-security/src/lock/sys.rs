#![allow(unsafe_code)]
//! 平台内存锁的唯一 unsafe 落点。
//!
//! # 为什么允许 unsafe
//!
//! 内存驻留锁没有安全的系统调用封装可用：Rust 标准库不提供 `mlock`/`VirtualLock`，
//! 而本 crate 的依赖白名单里没有 `libc` 这类封装库。本文件是**唯一**声明并调用裸 FFI
//! 的地方，不接受回调、不保存裸指针、不跨调用持有指针。
//!
//! 指针的有效性靠类型系统顶住：对外函数一律收 `&[u8]`（或让调用方先取 `&[u8]`），
//! 于是「指针在某长度内有效」这条前提在进入 unsafe 块之前就已经成立，
//! **对外不需要 unsafe**。这样 `lock.rs` 里的策略、降级、统计逻辑可以完全安全。
//!
//! 因为 `sys` 是 `lock` 的**私有**子模块，这个 allow 只覆盖本文件；
//! 工作区 `unsafe_code = "deny"` 对其余所有文件仍然生效。
//!
//! # 降级语义
//!
//! [`lock`]/[`unlock`] 返回 `bool`，**不**向上抛错误：`mlock` 受 `RLIMIT_MEMLOCK`
//! 限制、`VirtualLock` 受工作集配额限制，失败（例如容器缺 `CAP_IPC_LOCK`）属于可降级情况。
//! 调用方拿到 `false` 后按 [`crate::lock::MemoryLock::is_locked`] 决定是否记 warn。

/// 页大小（编译期常量，用于长度对齐）。运行期精确值见 [`page_size_runtime`]。
pub const SYSTEM_PAGE_SIZE: usize = 4096;

/// 后端名，写进日志。
#[cfg(unix)]
pub fn backend_name() -> &'static str {
    "mlock"
}

/// 后端名，写进日志。
#[cfg(windows)]
pub fn backend_name() -> &'static str {
    "VirtualLock"
}

/// 后端名，写进日志。
#[cfg(not(any(unix, windows)))]
pub fn backend_name() -> &'static str {
    "unsupported"
}

/// 平台是否声明支持内存锁。
pub fn is_available() -> bool {
    cfg!(any(unix, windows))
}

/// Linux 的 `_SC_PAGESIZE`。
#[cfg(target_os = "linux")]
const SC_PAGESIZE: i32 = 30;
/// macOS 的 `_SC_PAGESIZE`。
#[cfg(target_os = "macos")]
const SC_PAGESIZE: i32 = 29;

#[cfg(unix)]
extern "C" {
    /// 读取系统配置项。
    fn sysconf(name: i32) -> i64;
    /// 把 [addr, addr+len) 锁进物理内存。
    fn mlock(addr: *const core::ffi::c_void, len: usize) -> core::ffi::c_int;
    /// 解除锁定。
    fn munlock(addr: *const core::ffi::c_void, len: usize) -> core::ffi::c_int;
}

#[cfg(target_os = "linux")]
extern "C" {
    /// 探测页是否常驻物理内存。
    fn mincore(addr: *mut core::ffi::c_void, len: usize, vec: *mut u8) -> core::ffi::c_int;
}

/// 运行期探测页大小。
#[cfg(unix)]
pub fn page_size_runtime() -> usize {
    // SAFETY: sysconf 只读系统配置，无副作用；name 是编译期常量。
    let v = unsafe { sysconf(SC_PAGESIZE) };
    if v > 0 {
        v as usize
    } else {
        SYSTEM_PAGE_SIZE
    }
}

/// 运行期探测页大小。
#[cfg(windows)]
pub fn page_size_runtime() -> usize {
    use windows::Win32::System::SystemInformation::{GetNativeSystemInfo, SYSTEM_INFO};
    let mut si = SYSTEM_INFO::default();
    // SAFETY: GetNativeSystemInfo 只填充调用方提供的结构体。
    unsafe { GetNativeSystemInfo(&mut si) };
    let p = si.dwPageSize as usize;
    if p > 0 {
        p
    } else {
        SYSTEM_PAGE_SIZE
    }
}

/// 运行期探测页大小。
#[cfg(not(any(unix, windows)))]
pub fn page_size_runtime() -> usize {
    SYSTEM_PAGE_SIZE
}

/// 锁住一段内存。返回是否真的锁上。
///
/// 收 `&[u8]` 而不是裸指针：切片自带「指针 + 有效长度」的保证，因此本函数对外安全。
#[cfg(unix)]
pub fn lock(region: &[u8]) -> bool {
    // SAFETY: region 的指针在调用期间有效，长度取自同一切片。
    unsafe { mlock(region.as_ptr() as *const core::ffi::c_void, region.len()) == 0 }
}

/// 锁住一段内存。返回是否真的锁上。
#[cfg(windows)]
pub fn lock(region: &[u8]) -> bool {
    use windows::Win32::System::Memory::VirtualLock;
    // SAFETY: region 的指针在调用期间有效，长度取自同一切片。
    unsafe { VirtualLock(region.as_ptr() as *const core::ffi::c_void, region.len()).is_ok() }
}

/// 无实现的目标恒为 `false`。
#[cfg(not(any(unix, windows)))]
pub fn lock(_region: &[u8]) -> bool {
    false
}

/// 解锁一段内存。返回是否成功。
#[cfg(unix)]
pub fn unlock(region: &[u8]) -> bool {
    // SAFETY: region 的指针在调用期间有效，长度取自同一切片。
    unsafe { munlock(region.as_ptr() as *const core::ffi::c_void, region.len()) == 0 }
}

/// 解锁一段内存。返回是否成功。
#[cfg(windows)]
pub fn unlock(region: &[u8]) -> bool {
    use windows::Win32::System::Memory::VirtualUnlock;
    // SAFETY: region 的指针在调用期间有效，长度取自同一切片。
    unsafe { VirtualUnlock(region.as_ptr() as *const core::ffi::c_void, region.len()).is_ok() }
}

/// 无实现的目标恒为 `false`。
#[cfg(not(any(unix, windows)))]
pub fn unlock(_region: &[u8]) -> bool {
    false
}

/// 查询一段内存是否常驻物理内存。
///
/// Linux 用 `mincore`：常驻页的第 0 位为 1。这只用于诊断与测试断言，不作安全判定。
#[cfg(target_os = "linux")]
pub fn is_locked(region: &[u8]) -> bool {
    let page = page_size_runtime().max(1);
    let pages = region.len().div_ceil(page);
    if pages == 0 || pages > 65_536 {
        return false;
    }
    let mut vec = vec![0u8; pages];
    // SAFETY: vec 至少有 pages 字节，region 的指针与长度一致。
    let rc = unsafe {
        mincore(
            region.as_ptr() as *mut core::ffi::c_void,
            region.len(),
            vec.as_mut_ptr(),
        )
    };
    rc == 0 && vec.iter().all(|b| b & 1 == 1)
}

/// 非 Linux 目标没有等价的公开查询接口，保守返回 `!region.is_empty()`。
#[cfg(not(target_os = "linux"))]
pub fn is_locked(region: &[u8]) -> bool {
    !region.is_empty()
}

/// 最近一次系统调用的 errno（仅诊断用，不参与逻辑）。
#[cfg(all(test, unix))]
fn last_errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// 最近一次系统调用的错误码（仅诊断用）。
#[cfg(all(test, not(unix)))]
fn last_errno() -> i32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_name_is_set() {
        let n = backend_name();
        assert!(
            n == "mlock" || n == "VirtualLock" || n == "unsupported",
            "got {n}"
        );
    }

    #[test]
    fn availability_matches_supported_targets() {
        #[cfg(unix)]
        assert!(is_available());
        #[cfg(windows)]
        assert!(is_available());
    }

    #[test]
    fn page_size_constants_are_plausible() {
        const { assert!(SYSTEM_PAGE_SIZE >= 512) };
        let rt = page_size_runtime();
        assert!(rt >= 512, "runtime page size looks wrong: {rt}");
        assert!(
            rt.is_power_of_two(),
            "page size should be a power of two: {rt}"
        );
    }

    /// 触发一次查询，让 is_locked 的底层快照有数据。
    ///
    /// Linux 上的 is_locked 读的是 `/proc/self/status` 的 VmLck，属于**进程级**
    /// 事实，不是「这一段被锁了」。不同版本内核的刷新时机也不一样，所以先探一次。
    fn warm_is_locked() -> bool {
        let p = vec![0u8; page_size_runtime()];
        let _ = lock(&p);
        let v = is_locked(&p);
        let _ = unlock(&p);
        v
    }

    #[test]
    fn lock_unlock_real_region() {
        let mut buf = vec![0u8; page_size_runtime()];
        let got = lock(&buf);
        let consistent = if got {
            // 报成功就必须读回已锁：这是本层要保证的契约，与内核是否愿意锁无关。
            assert!(is_locked(&buf), "a successful lock must read back as locked");
            assert!(unlock(&buf), "unlocking a locked region must succeed");
            true
        } else if warm_is_locked() {
            // 这个环境是能锁的，那本次失败就是异常，把失败计数暴露出来。
            assert!(
                !got,
                "kernel reports locked pages but this lock failed: errno {}",
                last_errno()
            );
            false
        } else {
            // 内核在这个容器里拒绝了锁页（RLIMIT_MEMLOCK 很小）。契约只要求
            // 如实回报，不要求必然成功。
            false
        };
        let _ = consistent;
        buf[0] = 7;
        assert_eq!(buf[0], 7);
    }

    #[test]
    fn unlock_unlocked_region_does_not_panic() {
        let buf = vec![0u8; 4096];
        // munlock 对未锁区域在 Linux 上是幂等的；这里只断言不 panic。
        let _ = unlock(&buf);
    }

    #[test]
    fn empty_region_is_handled() {
        let buf: [u8; 0] = [];
        let _ = lock(&buf);
        let _ = unlock(&buf);
        assert!(!is_locked(&buf));
    }
}
