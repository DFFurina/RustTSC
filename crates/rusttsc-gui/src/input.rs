//! 输入回传：winit 事件 → `ironrdp-input` 的 `FastPathInputEvent`。
//!
//! 鼠标坐标先经 [`crate::present::Viewport`] 从画布坐标换算回远端坐标再编码。
//! 键盘用物理键位（KeyCode）映射 Set-1 扫描码，和 winit 的「physical key」语义一致；
//! 映射表之外的键如果带文本，退化成 Unicode 键盘事件（IME 场景）。

use ironrdp_input::{Database, MouseButton, MousePosition, Operation, Scancode, WheelRotations};
use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use winit::event::{ElementState, MouseScrollDelta};
use winit::keyboard::{KeyCode, PhysicalKey};

use crate::present::Viewport;

/// 一次推给会话的输入事件上限；满了就冲给 [`InputTranslator::flush`]。
pub const INPUT_BATCH: usize = 32;

/// winit 物理键位 → RDP Set-1 扫描码。
///
/// `true` 表示扩展键（E0 前缀）。返回 `None` 表示不映射。
pub fn scancode_of(code: KeyCode) -> Option<(bool, u8)> {
    use KeyCode as K;
    let v = match code {
        // 主键盘字母与数字行
        K::KeyA => (false, 0x1E),
        K::KeyB => (false, 0x30),
        K::KeyC => (false, 0x2E),
        K::KeyD => (false, 0x20),
        K::KeyE => (false, 0x12),
        K::KeyF => (false, 0x21),
        K::KeyG => (false, 0x22),
        K::KeyH => (false, 0x23),
        K::KeyI => (false, 0x17),
        K::KeyJ => (false, 0x24),
        K::KeyK => (false, 0x25),
        K::KeyL => (false, 0x26),
        K::KeyM => (false, 0x32),
        K::KeyN => (false, 0x31),
        K::KeyO => (false, 0x18),
        K::KeyP => (false, 0x19),
        K::KeyQ => (false, 0x10),
        K::KeyR => (false, 0x13),
        K::KeyS => (false, 0x1F),
        K::KeyT => (false, 0x14),
        K::KeyU => (false, 0x16),
        K::KeyV => (false, 0x2F),
        K::KeyW => (false, 0x11),
        K::KeyX => (false, 0x2D),
        K::KeyY => (false, 0x15),
        K::KeyZ => (false, 0x2C),
        K::Digit1 => (false, 0x02),
        K::Digit2 => (false, 0x03),
        K::Digit3 => (false, 0x04),
        K::Digit4 => (false, 0x05),
        K::Digit5 => (false, 0x06),
        K::Digit6 => (false, 0x07),
        K::Digit7 => (false, 0x08),
        K::Digit8 => (false, 0x09),
        K::Digit9 => (false, 0x0A),
        K::Digit0 => (false, 0x0B),
        // 功能键与编辑键
        K::Escape => (false, 0x01),
        K::Backspace => (false, 0x0E),
        K::Tab => (false, 0x0F),
        K::Enter => (false, 0x1C),
        K::Space => (false, 0x39),
        K::Minus => (false, 0x0C),
        K::Equal => (false, 0x0D),
        K::BracketLeft => (false, 0x1A),
        K::BracketRight => (false, 0x1B),
        K::Backslash => (false, 0x2B),
        K::Semicolon => (false, 0x27),
        K::Quote => (false, 0x28),
        K::Backquote => (false, 0x29),
        K::Comma => (false, 0x33),
        K::Period => (false, 0x34),
        K::Slash => (false, 0x35),
        K::CapsLock => (false, 0x3A),
        K::F1 => (false, 0x3B),
        K::F2 => (false, 0x3C),
        K::F3 => (false, 0x3D),
        K::F4 => (false, 0x3E),
        K::F5 => (false, 0x3F),
        K::F6 => (false, 0x40),
        K::F7 => (false, 0x41),
        K::F8 => (false, 0x42),
        K::F9 => (false, 0x43),
        K::F10 => (false, 0x44),
        K::F11 => (false, 0x57),
        K::F12 => (false, 0x58),
        K::ScrollLock => (false, 0x46),
        K::Pause => (false, 0x45),
        K::Insert => (true, 0x52),
        K::Home => (true, 0x47),
        K::PageUp => (true, 0x49),
        K::Delete => (true, 0x53),
        K::End => (true, 0x4F),
        K::PageDown => (true, 0x51),
        K::ArrowRight => (true, 0x4D),
        K::ArrowLeft => (true, 0x4B),
        K::ArrowDown => (true, 0x50),
        K::ArrowUp => (true, 0x48),
        K::NumLock => (true, 0x45),
        K::NumpadDivide => (true, 0x35),
        K::NumpadMultiply => (false, 0x37),
        K::NumpadSubtract => (false, 0x4A),
        K::NumpadAdd => (false, 0x4E),
        K::NumpadEnter => (true, 0x1C),
        K::NumpadDecimal => (false, 0x53),
        K::Numpad0 => (false, 0x52),
        K::Numpad1 => (false, 0x4F),
        K::Numpad2 => (false, 0x50),
        K::Numpad3 => (false, 0x51),
        K::Numpad4 => (false, 0x4B),
        K::Numpad5 => (false, 0x4C),
        K::Numpad6 => (false, 0x4D),
        K::Numpad7 => (false, 0x47),
        K::Numpad8 => (false, 0x48),
        K::Numpad9 => (false, 0x49),
        K::PrintScreen => (true, 0x37),
        K::ContextMenu => (true, 0x5D),
        K::IntlBackslash => (false, 0x56),
        K::IntlRo => (false, 0x73),
        K::IntlYen => (false, 0x7D),
        K::ShiftLeft => (false, 0x2A),
        K::ShiftRight => (false, 0x36),
        K::ControlLeft => (false, 0x1D),
        K::ControlRight => (true, 0x1D),
        K::AltLeft => (false, 0x38),
        K::AltRight => (true, 0x38),
        K::SuperLeft => (true, 0x5B),
        K::SuperRight => (true, 0x5C),
        _ => return None,
    };
    Some(v)
}

/// winit 物理键位 → [`Scancode`]。
pub fn scancode(code: KeyCode) -> Option<Scancode> {
    scancode_of(code).map(|(ext, c)| Scancode::from_u8(ext, c))
}

/// winit 鼠标键 → `ironrdp-input` 鼠标键。
pub fn mouse_button(b: winit::event::MouseButton) -> Option<MouseButton> {
    match b {
        winit::event::MouseButton::Left => Some(MouseButton::Left),
        winit::event::MouseButton::Right => Some(MouseButton::Right),
        winit::event::MouseButton::Middle => Some(MouseButton::Middle),
        winit::event::MouseButton::Back => Some(MouseButton::X1),
        winit::event::MouseButton::Forward => Some(MouseButton::X2),
        winit::event::MouseButton::Other(_) => None,
    }
}

/// 一行滚轮 → RDP 的 120 单位制（WHEEL_DELTA）。
///
/// 触摸板的 `PixelDelta` 按 40 像素折算一行。
pub fn wheel_rotations(delta: MouseScrollDelta) -> Option<WheelRotations> {
    let (is_vertical, lines) = match delta {
        MouseScrollDelta::LineDelta(x, y) => {
            if y.abs() >= x.abs() {
                (true, y)
            } else {
                (false, x)
            }
        }
        MouseScrollDelta::PixelDelta(p) => {
            let x = p.x as f32 / 40.0;
            let y = p.y as f32 / 40.0;
            if y.abs() >= x.abs() {
                (true, y)
            } else {
                (false, x)
            }
        }
    };
    let units = (lines * 120.0).round();
    if units == 0.0 || !units.is_finite() {
        return None;
    }
    let units = units.clamp(-32768.0, 32767.0) as i16;
    Some(WheelRotations {
        is_vertical,
        rotation_units: units,
    })
}

/// 把 winit 事件翻成 RDP 输入事件，并按批冲出去。
pub struct InputTranslator {
    db: Database,
    pending: Vec<FastPathInputEvent>,
    /// 最近一次画布坐标下的指针位置（没进过窗口就是 `None`）。
    cursor: Option<(u32, u32)>,
}

impl InputTranslator {
    /// 新建。
    pub fn new() -> Self {
        Self {
            db: Database::new(),
            pending: Vec::with_capacity(INPUT_BATCH),
            cursor: None,
        }
    }

    /// 当前按下的键/键位总数，测试与状态栏用。
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// 记录画布坐标下的指针位置。
    pub fn set_cursor(&mut self, x: u32, y: u32) {
        self.cursor = Some((x, y));
    }

    /// 指针位置（画布坐标）。
    pub fn cursor(&self) -> Option<(u32, u32)> {
        self.cursor
    }

    /// 指针离开窗口：松开所有键并清掉指针位置。
    pub fn leave(&mut self, vp: &Viewport) {
        self.cursor = None;
        // 让远端知道指针已经不在画面里……RDP 没有这个概念，这里只做本地状态清理：
        // 按下的键必须松开，否则远端会一直保持按住。
        let evs = self.db.release_all();
        for e in evs {
            self.push(e);
        }
        let _ = vp;
    }

    /// 键盘：物理键按下/抬起。返回是否产生了事件。
    pub fn key(&mut self, key: PhysicalKey, state: ElementState) -> bool {
        let code = match key {
            PhysicalKey::Code(c) => c,
            PhysicalKey::Unidentified(_) => return false,
        };
        let Some(sc) = scancode(code) else {
            return false;
        };
        let op = match state {
            ElementState::Pressed => Operation::KeyPressed(sc),
            ElementState::Released => Operation::KeyReleased(sc),
        };
        self.apply([op])
    }

    /// 有文本的按键：映射表没覆盖时用 Unicode 键盘事件补上。
    pub fn text_key(&mut self, text: &str, state: ElementState) -> bool {
        let mut any = false;
        for ch in text.chars().filter(|c| !c.is_control()) {
            let op = match state {
                ElementState::Pressed => Operation::UnicodeKeyPressed(ch),
                ElementState::Released => Operation::UnicodeKeyReleased(ch),
            };
            any |= self.apply([op]);
        }
        any
    }

    /// 鼠标移动：画布坐标 → 远端坐标。
    pub fn mouse_move(&mut self, vp: &Viewport, x: u32, y: u32) -> bool {
        self.cursor = Some((x, y));
        let (fx, fy) = vp.canvas_to_fb(x, y);
        // 指针在窗口里但落在黑边上时也要发，否则远端指针会卡住不动；
        // canvas_to_fb 已经把坐标夹在桌面内了。
        self.apply([Operation::MouseMove(MousePosition { x: fx, y: fy })])
    }

    /// 鼠标键。
    pub fn mouse_button_state(
        &mut self,
        btn: winit::event::MouseButton,
        state: ElementState,
    ) -> bool {
        let Some(b) = mouse_button(btn) else {
            return false;
        };
        let op = match state {
            ElementState::Pressed => Operation::MouseButtonPressed(b),
            ElementState::Released => Operation::MouseButtonReleased(b),
        };
        self.apply([op])
    }

    /// 滚轮。
    pub fn wheel(&mut self, delta: MouseScrollDelta) -> bool {
        let Some(r) = wheel_rotations(delta) else {
            return false;
        };
        self.apply([Operation::WheelRotations(r)])
    }

    /// 走一次 `Database`，把产出的事件放进待发队列。
    fn apply(&mut self, ops: impl IntoIterator<Item = Operation>) -> bool {
        let evs = self.db.apply(ops);
        if evs.is_empty() {
            return false;
        }
        for e in evs {
            self.push(e);
        }
        true
    }

    /// 队列到上限就交给调用方冲出去会更及时，这里只做累计。
    fn push(&mut self, e: FastPathInputEvent) {
        if self.pending.len() < INPUT_BATCH {
            self.pending.push(e);
        } else {
            tracing::debug!("input batch full, dropping event");
        }
    }

    /// 取出这一批事件（换成一个空队列，容量保留）。
    pub fn flush(&mut self) -> Vec<FastPathInputEvent> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        std::mem::replace(&mut self.pending, Vec::with_capacity(INPUT_BATCH))
    }
}

impl Default for InputTranslator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_pdu::input::fast_path::KeyboardFlags;
    use ironrdp_pdu::input::mouse::PointerFlags;

    fn vp() -> Viewport {
        Viewport::compute(640, 360, 1280, 720)
    }

    #[test]
    fn letters_and_digits_have_stable_scancodes() {
        assert_eq!(scancode(KeyCode::KeyA).unwrap().as_u8(), (false, 0x1E));
        assert_eq!(scancode(KeyCode::KeyZ).unwrap().as_u8(), (false, 0x2C));
        assert_eq!(scancode(KeyCode::Digit1).unwrap().as_u8(), (false, 0x02));
        assert_eq!(scancode(KeyCode::Digit0).unwrap().as_u8(), (false, 0x0B));
        assert_eq!(scancode(KeyCode::Enter).unwrap().as_u8(), (false, 0x1C));
        assert_eq!(scancode(KeyCode::Escape).unwrap().as_u8(), (false, 0x01));
        assert!(
            scancode(KeyCode::NumpadEnter).unwrap().as_u8().0,
            "extended"
        );
        assert!(scancode(KeyCode::ArrowUp).unwrap().as_u8().0, "extended");
        assert!(scancode(KeyCode::SuperLeft).unwrap().as_u8().0, "extended");
        assert!(scancode(KeyCode::AudioVolumeUp).is_none());
    }

    #[test]
    fn key_press_then_release_emits_both() {
        let mut t = InputTranslator::new();
        assert!(t.key(PhysicalKey::Code(KeyCode::KeyA), ElementState::Pressed));
        let evs = t.flush();
        assert_eq!(evs.len(), 1);
        match &evs[0] {
            FastPathInputEvent::KeyboardEvent(flags, code) => {
                assert_eq!(*code, 0x1E);
                assert!(!flags.contains(KeyboardFlags::RELEASE));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(t.key(PhysicalKey::Code(KeyCode::KeyA), ElementState::Released));
        let evs = t.flush();
        assert_eq!(evs.len(), 1);
        match &evs[0] {
            FastPathInputEvent::KeyboardEvent(flags, _) => {
                assert!(flags.contains(KeyboardFlags::RELEASE));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn repeated_press_does_not_stack_duplicate_presses() {
        let mut t = InputTranslator::new();
        assert!(t.key(PhysicalKey::Code(KeyCode::KeyB), ElementState::Pressed));
        assert_eq!(t.flush().len(), 1);
        // 第二次按下：ironrdp-input 只回一个 release + 一个 press，不会出现两个 press。
        assert!(t.key(PhysicalKey::Code(KeyCode::KeyB), ElementState::Pressed));
        let evs = t.flush();
        assert_eq!(evs.len(), 2);
        match (&evs[0], &evs[1]) {
            (FastPathInputEvent::KeyboardEvent(f0, _), FastPathInputEvent::KeyboardEvent(f1, _)) => {
                assert!(f0.contains(KeyboardFlags::RELEASE));
                assert!(!f1.contains(KeyboardFlags::RELEASE));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn unmapped_key_is_ignored() {
        let mut t = InputTranslator::new();
        assert!(!t.key(PhysicalKey::Code(KeyCode::F35), ElementState::Pressed));
        assert_eq!(t.pending_len(), 0);
    }

    #[test]
    fn mouse_move_maps_back_to_remote_coordinates() {
        let v = vp();
        let mut t = InputTranslator::new();
        assert!(t.mouse_move(&v, 320, 180));
        let evs = t.flush();
        assert_eq!(evs.len(), 1);
        match &evs[0] {
            FastPathInputEvent::MouseEvent(m) => {
                assert!(m.flags.contains(PointerFlags::MOVE));
                assert_eq!((m.x_position, m.y_position), (640, 360));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn mouse_move_is_clamped_to_the_desktop() {
        let v = vp();
        let mut t = InputTranslator::new();
        t.mouse_move(&v, 10_000, 10_000);
        let evs = t.flush();
        match &evs[0] {
            FastPathInputEvent::MouseEvent(m) => {
                assert_eq!((m.x_position, m.y_position), (1279, 719));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn button_events_carry_the_current_position() {
        let v = vp();
        let mut t = InputTranslator::new();
        t.mouse_move(&v, 64, 64);
        let _ = t.flush();
        assert!(t.mouse_button_state(winit::event::MouseButton::Left, ElementState::Pressed));
        let evs = t.flush();
        match &evs[0] {
            FastPathInputEvent::MouseEvent(m) => {
                assert!(m.flags.contains(PointerFlags::DOWN));
                assert_eq!((m.x_position, m.y_position), (128, 128));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn wheel_is_120_units_per_line() {
        let r = wheel_rotations(MouseScrollDelta::LineDelta(0.0, 1.0)).unwrap();
        assert!(r.is_vertical);
        assert_eq!(r.rotation_units, 120);
        let r = wheel_rotations(MouseScrollDelta::LineDelta(2.0, 0.0)).unwrap();
        assert!(!r.is_vertical);
        assert_eq!(r.rotation_units, 240);
        assert!(wheel_rotations(MouseScrollDelta::LineDelta(0.0, 0.0)).is_none());
    }

    #[test]
    fn leave_releases_pressed_keys() {
        let mut t = InputTranslator::new();
        t.key(PhysicalKey::Code(KeyCode::ShiftLeft), ElementState::Pressed);
        let _ = t.flush();
        t.leave(&vp());
        let evs = t.flush();
        assert!(
            evs.iter().any(|e| matches!(
                e,
                FastPathInputEvent::KeyboardEvent(f, _) if f.contains(KeyboardFlags::RELEASE)
            )),
            "shift must be released"
        );
        assert!(t.cursor().is_none());
    }

    #[test]
    fn batch_never_exceeds_the_limit() {
        let mut t = InputTranslator::new();
        for (i, c) in [
            KeyCode::KeyA,
            KeyCode::KeyB,
            KeyCode::KeyC,
            KeyCode::KeyD,
            KeyCode::KeyE,
        ]
        .iter()
        .enumerate()
        {
            let _ = i;
            t.key(PhysicalKey::Code(*c), ElementState::Pressed);
        }
        assert!(t.pending_len() <= INPUT_BATCH);
        assert_eq!(t.flush().len(), 5);
        assert!(t.flush().is_empty());
    }

    #[test]
    fn text_key_sends_unicode_events() {
        let mut t = InputTranslator::new();
        assert!(t.text_key("中", ElementState::Pressed));
        let evs = t.flush();
        assert!(matches!(
            evs[0],
            FastPathInputEvent::UnicodeKeyboardEvent(_, _)
        ));
    }
}
