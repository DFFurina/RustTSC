//! Windows 剪贴板：CF_UNICODETEXT 读写。OpenClipboard 会被别的进程短暂占用，所以带重试。

use std::ptr;

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

use crate::clip::Clipboard;
use crate::PlatformError;

/// CF_UNICODETEXT 是 u16，Win32 接口收 u32。
const CF: u32 = CF_UNICODETEXT as u32;

/// 重试次数与间隔：剪贴板是全局锁，抢不到就退让。
const TRIES: u32 = 20;
const WAIT_MS: u64 = 5;

/// Windows 剪贴板句柄。
pub struct WinClip;

impl WinClip {
    /// 新建。
    pub fn new() -> Self {
        Self
    }

    /// 打开剪贴板，失败就睡一会再试。
    fn open(&self) -> Result<(), PlatformError> {
        for _ in 0..TRIES {
            // SAFETY: hwnd 传 null 表示当前任务拥有剪贴板。
            if unsafe { OpenClipboard(ptr::null_mut::<std::ffi::c_void>() as HWND) } != 0 {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(WAIT_MS));
        }
        Err(PlatformError::Refused("OpenClipboard"))
    }
}

impl Default for WinClip {
    fn default() -> Self {
        Self::new()
    }
}

impl Clipboard for WinClip {
    fn get_text(&mut self) -> Result<Option<String>, PlatformError> {
        self.open()?;
        let text = read_text();
        // SAFETY: 与成功的 OpenClipboard 配对。
        unsafe { CloseClipboard() };
        text
    }

    fn set_text(&mut self, s: &str) -> Result<(), PlatformError> {
        let mut wide: Vec<u16> = s.encode_utf16().collect();
        wide.push(0);
        let bytes = wide.len() * 2;
        self.open()?;
        let res = write_text(&wide, bytes);
        // SAFETY: 与成功的 OpenClipboard 配对。
        unsafe { CloseClipboard() };
        res
    }

    fn seq(&mut self) -> Result<u32, PlatformError> {
        // SAFETY: 无参数查询，任何线程可调用。
        Ok(unsafe { GetClipboardSequenceNumber() })
    }
}

/// 读 CF_UNICODETEXT，调用前剪贴板必须已打开。
fn read_text() -> Result<Option<String>, PlatformError> {
    // SAFETY: 剪贴板已打开，参数为格式常量。
    if unsafe { IsClipboardFormatAvailable(CF) } == 0 {
        return Ok(None);
    }
    // SAFETY: 同上，返回值为 CF_UNICODETEXT 的 HGLOBAL。
    let h: HANDLE = unsafe { GetClipboardData(CF) };
    if h.is_null() {
        return Ok(None);
    }
    // SAFETY: h 是本进程刚取到的全局内存句柄。
    let p = unsafe { GlobalLock(h) } as *const u16;
    if p.is_null() {
        return Err(PlatformError::Refused("GlobalLock"));
    }
    // 必须按 GlobalSize 定上界再找 NUL：CF_UNICODETEXT 名义上以 NUL 结尾，但
    // 剪贴板里的块可能来自不合规的写入方（或被截断），没有 NUL 的话这里会一路读
    // 到相邻堆块上——在 Windows 上表现为 STATUS_HEAP_CORRUPTION 崩溃。
    // SAFETY: h 是有效的 HGLOBAL；GlobalSize 只查询大小。
    let cap_u16 = unsafe { GlobalSize(h) } as usize / std::mem::size_of::<u16>();
    if cap_u16 == 0 {
        // SAFETY: 与 GlobalLock 配对。
        unsafe { GlobalUnlock(h) };
        return Ok(Some(String::new()));
    }
    let mut n = 0usize;
    // SAFETY: 最多读 cap_u16 个 u16，全部落在该全局块内。
    unsafe {
        while n < cap_u16 && *p.add(n) != 0 {
            n += 1;
        }
    }
    // SAFETY: 上面的扫描确定了 n 个 u16 有效。
    let slice = unsafe { std::slice::from_raw_parts(p, n) };
    let out = String::from_utf16_lossy(slice);
    // SAFETY: 与 GlobalLock 配对。
    unsafe { GlobalUnlock(h) };
    Ok(Some(out))
}

/// 写 CF_UNICODETEXT，调用前剪贴板必须已打开。
fn write_text(wide: &[u16], bytes: usize) -> Result<(), PlatformError> {
    // SAFETY: 分配全局可移动内存，失败返回 null。
    let h: HANDLE = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) };
    if h.is_null() {
        return Err(PlatformError::Refused("GlobalAlloc"));
    }
    // SAFETY: h 有效且大小足够。
    let dst = unsafe { GlobalLock(h) } as *mut u16;
    if dst.is_null() {
        // SAFETY: h 是我们分配且尚未交给系统的句柄。
        unsafe { GlobalFree(h) };
        return Err(PlatformError::Refused("GlobalLock"));
    }
    // SAFETY: 目标缓冲 bytes 字节，源 slice 也是 bytes 字节。
    unsafe { std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len()) };
    // SAFETY: 与 GlobalLock 配对。
    unsafe { GlobalUnlock(h) };
    // SAFETY: 剪贴板已打开，清空属主。
    if unsafe { EmptyClipboard() } == 0 {
        // SAFETY: 尚未移交，自己释放。
        unsafe { GlobalFree(h) };
        return Err(PlatformError::Refused("EmptyClipboard"));
    }
    // SAFETY: 移交后系统负责释放 h。
    if unsafe { SetClipboardData(CF, h) }.is_null() {
        // SAFETY: SetClipboardData 失败时所有权仍属于我们。
        unsafe { GlobalFree(h) };
        return Err(PlatformError::Refused("SetClipboardData"));
    }
    Ok(())
}
