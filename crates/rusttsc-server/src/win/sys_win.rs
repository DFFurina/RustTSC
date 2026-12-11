#![allow(unsafe_code)]
//! 原因：进程 CPU 时间、工作集、当前光标位置都要经 Win32 查询（GetProcessTimes /
//! GetProcessMemoryInfo / GetCursorPos），返回结构体需要 unsafe 调用与零初始化缓冲。

use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

/// 进程累计 CPU 时间（用户态 + 内核态），毫秒。
pub fn cpu_time_ms() -> u64 {
    unsafe {
        let mut create = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let h: HANDLE = GetCurrentProcess();
        if GetProcessTimes(h, &mut create, &mut exit, &mut kernel, &mut user).is_err() {
            return 0;
        }
        let k = filetime_ms(&kernel);
        let u = filetime_ms(&user);
        k + u
    }
}

/// FILETIME（100ns 单位）转毫秒。
fn filetime_ms(ft: &FILETIME) -> u64 {
    let v = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    v / 10_000
}

/// 进程工作集（常驻内存），字节。
pub fn working_set() -> usize {
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        let h: HANDLE = GetCurrentProcess();
        if GetProcessMemoryInfo(h, &mut c, c.cb).is_err() {
            return 0;
        }
        c.WorkingSetSize
    }
}

/// 当前光标位置。
pub fn cursor_pos() -> Option<(i32, i32)> {
    unsafe {
        let mut p = windows::Win32::Foundation::POINT::default();
        if GetCursorPos(&mut p).is_err() {
            return None;
        }
        Some((p.x, p.y))
    }
}
