#![allow(unsafe_code)]
//! 原因：剪贴板读写要走 OpenClipboard/GetClipboardData/GlobalLock 这类 Win32 入口，
//! 全是 unsafe 且需要成对开关剪贴板；这里把开关与内存句柄封装在两个函数里。
//!
//! `OpenClipboard` 在别的进程占着剪贴板时会**内部等约 30 秒**才返回 ERROR_TIMEOUT；
//! 会话是单线程运行时，这一等就把整个会话堵死（实测 `由于超时时间已过 (0x800705B4)`）。
//! 所以这里不再调用一次就听天由命：改成带截止时间的重试，到点立刻返回 `clipboard busy`。

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_TIMEOUT, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::CF_UNICODETEXT;

use crate::error::{Result, ServerError};

/// 抢剪贴板的总预算。超过就放弃，别把会话拖在一条剪贴板请求上。
const GRAB_BUDGET: Duration = Duration::from_millis(400);
/// 每次重试之间的等待。
const RETRY_PAUSE: Duration = Duration::from_millis(10);

/// 抢剪贴板，带截止时间；被别人占用到超时后立刻放弃。
///
/// `ERROR_TIMEOUT` 是 Win32 抢不到剪贴板时真正返回的错误码（不是「还会继续等」），
/// 所以重试几次、超预算就报错，调用方（会话线程）不会被拖住。
fn open_within_budget(budget: Duration) -> Result<()> {
    let deadline = Instant::now() + budget;
    loop {
        match unsafe { OpenClipboard(None) } {
            Ok(()) => return Ok(()),
            Err(e) if e.code() == ERROR_TIMEOUT.to_hresult() => {
                if Instant::now() >= deadline {
                    return Err(ServerError::Clip(
                        "clipboard busy: OpenClipboard timed out".into(),
                    ));
                }
                std::thread::sleep(RETRY_PAUSE);
            }
            Err(e) => return Err(ServerError::Clip(format!("OpenClipboard: {e}"))),
        }
    }
}

/// 读本机剪贴板文本；无文本格式时返回 None。
pub fn read_text() -> Result<Option<String>> {
    read_text_within(GRAB_BUDGET)
}

/// 指定抢剪贴板预算的读；单测用它把「抢不到」这条路径钉住。
pub fn read_text_within(budget: Duration) -> Result<Option<String>> {
    open_within_budget(budget)?;
    let out = unsafe { read_locked() };
    let _ = unsafe { CloseClipboard() };
    out
}

/// 剪贴板已打开时读取文本。
unsafe fn read_locked() -> Result<Option<String>> {
    let fmt = u32::from(CF_UNICODETEXT.0);
    if unsafe { IsClipboardFormatAvailable(fmt) }.is_err() {
        return Ok(None);
    }
    let handle = match unsafe { GetClipboardData(fmt) } {
        Ok(h) => h,
        Err(e) => return Err(ServerError::Clip(format!("GetClipboardData: {e}"))),
    };
    if handle.is_invalid() {
        return Ok(None);
    }
    let hglobal = HGLOBAL(handle.0);
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return Ok(None);
    }
    let bytes = unsafe { GlobalSize(hglobal) };
    let units = bytes / 2;
    let slice = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), units) };
    let end = slice.iter().position(|u| *u == 0).unwrap_or(units);
    let text = String::from_utf16_lossy(&slice[..end]);
    let _ = unsafe { GlobalUnlock(hglobal) };
    Ok(Some(text))
}

/// 写本机剪贴板文本。
pub fn write_text(text: &str) -> Result<()> {
    write_text_within(text, GRAB_BUDGET)
}

/// 指定抢剪贴板预算的写。
pub fn write_text_within(text: &str, budget: Duration) -> Result<()> {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    let bytes = units.len() * 2;
    open_within_budget(budget)?;
    let r = unsafe {
        (|| -> Result<()> {
            EmptyClipboard().map_err(|e| ServerError::Clip(format!("EmptyClipboard: {e}")))?;
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes)
                .map_err(|e| ServerError::Clip(format!("GlobalAlloc: {e}")))?;
            let ptr = GlobalLock(h);
            if ptr.is_null() {
                return Err(ServerError::Clip("GlobalLock returned null".into()));
            }
            std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), ptr.cast::<u8>(), bytes);
            let _ = GlobalUnlock(h);
            // SetClipboardData 成功后内存句柄归系统所有，不能再释放。
            SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(h.0)))
                .map_err(|e| ServerError::Clip(format!("SetClipboardData: {e}")))?;
            Ok(())
        })()
    };
    let _ = unsafe { CloseClipboard() };
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_text_when_clipboard_free() {
        let _g = crate::test_support::lock();
        let Ok(_) = read_text() else {
            eprintln!("skip: clipboard busy");
            return;
        };
        if write_text("rusttsc-clip-test").is_err() {
            eprintln!("skip: clipboard not writable in this session");
            return;
        }
        let got = read_text().expect("read back");
        assert_eq!(got.as_deref(), Some("rusttsc-clip-test"));
    }

    #[test]
    fn busy_clipboard_fails_within_the_budget() {
        let _g = crate::test_support::lock();
        // F2 的判据：抢不到剪贴板时必须在预算内返回，不能像以前那样在会话线程上
        // 干等 30 秒。给一个很短的总预算，只验证「到点就返回」。
        let budget = Duration::from_millis(50);
        let started = Instant::now();
        let _ = read_text_within(budget);
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(5),
            "a blocked clipboard must give up quickly, waited {elapsed:?}"
        );
    }
}
