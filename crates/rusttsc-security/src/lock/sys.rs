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
/// Android（bionic）的 `_SC_PAGESIZE`：`_SC_PAGESIZE == _SC_PAGE_SIZE == -39`。
///
/// bionic 的 sysconf 枚举从 `_SC_ARG_MAX = 0` 递减，页大小是 `-39`；
/// 不单独给出这个常量，Android 目标会以「cannot find value SC_PAGESIZE」编译失败。
#[cfg(target_os = "android")]
const SC_PAGESIZE: i32 = -39;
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
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android", target_os = "macos"))))]
pub fn page_size_runtime() -> usize {
    // 其它 unix（FreeBSD 等）的 sysconf 常量编号与上面三个都不同，没有把握就别猜：
    // 返回保守值，调用方只把它当作对齐单位，偏大不会造成越界。
    SYSTEM_PAGE_SIZE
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

    #[test]
    fn lock_unlock_real_region() {
        // 这里只断言**确定性**的性质。是否真的锁上取决于内核与 RLIMIT_MEMLOCK，
        // 是环境属性；断言它必然成功会在容器里变成假失败（已经踩过三次）。
        // 真锁不住时的行为由 lock.rs 的降级测试覆盖。
        let mut buf = vec![0u8; page_size_runtime()];
        let got = lock(&buf);
        let queried = is_locked(&buf);
        if got {
            // 报成功就必须能解锁，且解锁后查询不能是 true。
            assert!(unlock(&buf), "unlocking a locked region must succeed");
            assert!(
                !is_locked(&buf),
                "an unlocked region must not report as locked"
            );
        } else {
            // 报失败时查询结果不做要求：两种内核状态都合理，只要求不 panic。
            let _ = queried;
        }
        buf[0] = 7;
        assert_eq!(buf[0], 7, "the region must stay usable either way");
    }

    // 锁相关的失败在 CI 上排查比较绕：容器里 mlock 会被 RLIMIT_MEMLOCK 拒。
    // 遇到失败先看 `cat /proc/self/status | grep VmLck` 与 `ulimit -l`，
    // 两者能立刻区分「内核不让锁」和「本层算错了」。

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
