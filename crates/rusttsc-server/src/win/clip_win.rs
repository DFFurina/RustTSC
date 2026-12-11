#![allow(unsafe_code)]
//! 原因：剪贴板读写要走 OpenClipboard/GetClipboardData/GlobalLock 这类 Win32 入口，
//! 全是 unsafe 且需要成对开关剪贴板；这里把开关与内存句柄封装在两个函数里。

use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::CF_UNICODETEXT;

use crate::error::{Result, ServerError};

/// 读本机剪贴板文本；无文本格式时返回 None。
pub fn read_text() -> Result<Option<String>> {
    unsafe {
        OpenClipboard(None).map_err(|e| ServerError::Clip(format!("OpenClipboard: {e}")))?;
        let out = read_locked();
        let _ = CloseClipboard();
        out
    }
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
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    let bytes = units.len() * 2;
    unsafe {
        OpenClipboard(None).map_err(|e| ServerError::Clip(format!("OpenClipboard: {e}")))?;
        let r = (|| -> Result<()> {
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
        })();
        let _ = CloseClipboard();
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_text_when_clipboard_free() {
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
}
