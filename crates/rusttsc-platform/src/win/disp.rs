//! Windows 显示器枚举：EnumDisplayMonitors + GetMonitorInfoW + GetDpiForMonitor。

use windows_sys::Win32::Foundation::{LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, MDT_EFFECTIVE_DPI,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use crate::disp::{MonitorInfo, DisplayEnum};
use crate::PlatformError;

/// EnumDisplayMonitors 后端。
pub struct WinDisp;

impl DisplayEnum for WinDisp {
    fn list(&mut self) -> Result<Vec<MonitorInfo>, PlatformError> {
        let mut out: Vec<MonitorInfo> = Vec::with_capacity(4);
        let ctx = &mut out as *mut Vec<MonitorInfo> as LPARAM;
        // SAFETY: 回调签名与 MONITORENUMPROC 一致，ctx 指向本次调用期间存活的 Vec。
        let ok = unsafe {
            EnumDisplayMonitors(
                std::ptr::null_mut::<std::ffi::c_void>() as HDC,
                std::ptr::null::<RECT>(),
                Some(cb),
                ctx,
            )
        };
        if ok == 0 {
            return Err(PlatformError::Refused("EnumDisplayMonitors"));
        }
        if out.is_empty() {
            out.push(crate::disp::fallback());
        }
        Ok(out)
    }
}

/// 单块显示器的回调。
unsafe extern "system" fn cb(hmon: HMONITOR, _hdc: HDC, _rc: *mut RECT, data: LPARAM) -> i32 {
    let out = &mut *(data as *mut Vec<MonitorInfo>);
    let mut mi: MONITORINFOEXW = std::mem::zeroed();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let p = &mut mi.monitorInfo as *mut MONITORINFO;
    if GetMonitorInfoW(hmon, p) == 0 {
        return 1;
    }
    let n = mi
        .szDevice
        .iter()
        .position(|c| *c == 0)
        .unwrap_or(mi.szDevice.len());
    let name = String::from_utf16_lossy(&mi.szDevice[..n]);
    let mut dx: u32 = 96;
    let mut dy: u32 = 96;
    if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) < 0 {
        dx = 96;
    }
    if dx == 0 {
        dx = 96;
    }
    let r = mi.monitorInfo.rcMonitor;
    out.push(MonitorInfo {
        id: hmon as u64,
        name,
        x: r.left,
        y: r.top,
        w: (r.right - r.left).max(1) as u32,
        h: (r.bottom - r.top).max(1) as u32,
        dpi: dx,
        // MONITORINFOF_PRIMARY = 1
        primary: mi.monitorInfo.dwFlags & 1 != 0,
    });
    1
}

/// 打开 per-monitor DPI v2；必须在创建任何窗口之前调用。
pub fn set_dpi_v2() {
    // SAFETY: 进程级一次性设置，失败（已被设置过）时返回值非 0 才算成功，这里忽略。
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}
