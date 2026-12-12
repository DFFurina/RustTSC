#![allow(unsafe_code)]
//! 原因：`SendInput` 的入参是 C 布局的 INPUT 数组，必须用裸指针与 unsafe 调用；
//! 这里集中构造 INPUT，并对扩展键/滚轮/绝对坐标做规范化。

use ironrdp_server::{KeyboardEvent, MouseEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN, XBUTTON1, XBUTTON2,
};

use crate::error::{Result, ServerError};

/// 一次 SendInput 的批量上限（Windows 硬限制是 4096 个 INPUT 结构）。
const MAX_BATCH: usize = 64;

/// 注入键盘事件。
pub fn send_keyboard(event: &KeyboardEvent) -> Result<()> {
    let input = match *event {
        KeyboardEvent::Pressed { code, extended } => key_input(code, extended, false),
        KeyboardEvent::Released { code, extended } => key_input(code, extended, true),
        KeyboardEvent::UnicodePressed(cu) => unicode_input(cu, false),
        KeyboardEvent::UnicodeReleased(cu) => unicode_input(cu, true),
        // 同步事件只表示客户端要求对齐按键状态；不自动补键（会注入用户没按过的键）。
        KeyboardEvent::Synchronize(_) => return Ok(()),
    };
    send(&[input])
}

/// 注入鼠标事件。
pub fn send_mouse(event: &MouseEvent) -> Result<()> {
    const F_MOVE_ABS: u32 = MOUSEEVENTF_MOVE.0 | MOUSEEVENTF_ABSOLUTE.0;
    const F_MOVE: u32 = MOUSEEVENTF_MOVE.0;
    let input = match *event {
        MouseEvent::Move { x, y } => {
            let (nx, ny) = normalize_abs(x, y);
            mouse_input(nx, ny, F_MOVE_ABS, 0)
        }
        MouseEvent::RelMove { x, y } => {
            mouse_input(i32::from(clamp_i16(x)), i32::from(clamp_i16(y)), F_MOVE, 0)
        }
        MouseEvent::LeftPressed => mouse_input(0, 0, MOUSEEVENTF_LEFTDOWN.0, 0),
        MouseEvent::LeftReleased => mouse_input(0, 0, MOUSEEVENTF_LEFTUP.0, 0),
        MouseEvent::RightPressed => mouse_input(0, 0, MOUSEEVENTF_RIGHTDOWN.0, 0),
        MouseEvent::RightReleased => mouse_input(0, 0, MOUSEEVENTF_RIGHTUP.0, 0),
        MouseEvent::MiddlePressed => mouse_input(0, 0, MOUSEEVENTF_MIDDLEDOWN.0, 0),
        MouseEvent::MiddleReleased => mouse_input(0, 0, MOUSEEVENTF_MIDDLEUP.0, 0),
        MouseEvent::Button4Pressed => mouse_input(0, 0, MOUSEEVENTF_XDOWN.0, u32::from(XBUTTON1)),
        MouseEvent::Button4Released => mouse_input(0, 0, MOUSEEVENTF_XUP.0, u32::from(XBUTTON1)),
        MouseEvent::Button5Pressed => mouse_input(0, 0, MOUSEEVENTF_XDOWN.0, u32::from(XBUTTON2)),
        MouseEvent::Button5Released => mouse_input(0, 0, MOUSEEVENTF_XUP.0, u32::from(XBUTTON2)),
        // 垂直滚轮：协议值本身就是 120 的倍数，直接透传。
        MouseEvent::VerticalScroll { value } => {
            mouse_input(0, 0, MOUSEEVENTF_WHEEL.0, i32::from(value) as u32)
        }
        // 横向滚轮：只用横向分量。
        MouseEvent::Scroll { x, .. } => {
            mouse_input(0, 0, MOUSEEVENTF_HWHEEL.0, clamp_i16(x) as u32)
        }
    };
    send(&[input])
}

/// 屏幕坐标 → 0..65535 的绝对坐标。
fn normalize_abs(x: u16, y: u16) -> (i32, i32) {
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN).max(1);
        let h = GetSystemMetrics(SM_CYSCREEN).max(1);
        let nx = (i32::from(x) * 65535 / (w - 1).max(1)).clamp(0, 65535);
        let ny = (i32::from(y) * 65535 / (h - 1).max(1)).clamp(0, 65535);
        (nx, ny)
    }
}

/// 收进 i16，避免越界。
fn clamp_i16(v: i32) -> i16 {
    v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

/// 构造一条鼠标 INPUT。
fn mouse_input(dx: i32, dy: i32, flags: u32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: MOUSE_EVENT_FLAGS(flags),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// 构造一条扫描码键盘 INPUT。
fn key_input(scan: u8, extended: bool, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_SCANCODE.0;
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY.0;
    }
    if up {
        flags |= KEYEVENTF_KEYUP.0;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: u16::from(scan),
                dwFlags: KEYBD_EVENT_FLAGS(flags),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// 构造一条 Unicode 键盘 INPUT。
fn unicode_input(code_unit: u16, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE.0;
    if up {
        flags |= KEYEVENTF_KEYUP.0;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: code_unit,
                dwFlags: KEYBD_EVENT_FLAGS(flags),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// 批量注入。
fn send(inputs: &[INPUT]) -> Result<()> {
    if inputs.is_empty() {
        return Ok(());
    }
    for chunk in inputs.chunks(MAX_BATCH) {
        let sent = unsafe { SendInput(chunk, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != chunk.len() {
            return Err(ServerError::Input(format!(
                "SendInput injected {sent}/{} events",
                chunk.len()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_key_sets_flag() {
        let _g = crate::test_support::lock();
        let i = key_input(0x48, true, false);
        let ki = unsafe { i.Anonymous.ki };
        assert_eq!(ki.wScan, 0x48);
        assert_eq!(
            ki.dwFlags,
            KEYBD_EVENT_FLAGS(KEYEVENTF_SCANCODE.0 | KEYEVENTF_EXTENDEDKEY.0)
        );
        assert_eq!(ki.wVk, VIRTUAL_KEY(0));
    }

    #[test]
    fn release_key_sets_flag() {
        let _g = crate::test_support::lock();
        let i = key_input(0x1e, false, true);
        let ki = unsafe { i.Anonymous.ki };
        assert_eq!(
            ki.dwFlags,
            KEYBD_EVENT_FLAGS(KEYEVENTF_SCANCODE.0 | KEYEVENTF_KEYUP.0)
        );
    }

    #[test]
    fn wheel_delta_passes_through() {
        let _g = crate::test_support::lock();
        let i = mouse_input(0, 0, MOUSEEVENTF_WHEEL.0, 120);
        let mi = unsafe { i.Anonymous.mi };
        assert_eq!(mi.mouseData, 120);
        assert_eq!(mi.dwFlags, MOUSEEVENTF_WHEEL);
    }

    #[test]
    fn xbutton_carries_button_index() {
        let _g = crate::test_support::lock();
        let i = mouse_input(0, 0, MOUSEEVENTF_XDOWN.0, u32::from(XBUTTON2));
        let mi = unsafe { i.Anonymous.mi };
        assert_eq!(mi.mouseData, 2);
    }
}
