//! 输入回传：Android 触摸 / 按键 → RDP FastPath 输入事件。
//!
//! 坐标由 Kotlin 侧按等比视口换算成远端桌面坐标后传进来，本模块只做协议编码。
//! 按键优先用虚拟键码（`KeyEvent.keyCode` = Windows VK），映射不出来的再退化成
//! Unicode 键盘事件（服务端按 VK_UNICODE 处理），这样中文输入法也能走通。
//!
//! 注意快通道的键标志与慢通道（`input::scan_code::KeyboardFlags`）**不是一套**：
//! 快通道只有 `RELEASE = 0x01` / `EXTENDED = 0x02` / `EXTENDED1 = 0x04`，
//! 「按下」是不置 `RELEASE`，没有单独的 DOWN 位。别把慢通道的 0x4000/0x8000 搬过来。

use ironrdp_pdu::input::fast_path::{FastPathInputEvent, KeyboardFlags};
use ironrdp_pdu::input::mouse::{MousePdu, PointerFlags};

/// 鼠标键掩码：与 Android `MotionEvent.BUTTON_*` 的取值一致（左 1 / 右 2 / 中 4）。
pub mod button {
    /// 左键。
    pub const LEFT: i32 = 1;
    /// 右键。
    pub const RIGHT: i32 = 2;
    /// 中键。
    pub const MIDDLE: i32 = 4;
}

/// 一次指针操作。
#[derive(Debug, Clone, Copy)]
pub enum PointerOp {
    /// 移动（不带任何键）。
    Move,
    /// 按下或抬起某个键。
    Button {
        /// 键掩码，见 [`button`]。
        mask: i32,
        /// true 为按下。
        down: bool,
    },
    /// 滚轮。
    Wheel {
        /// 120 为一格。
        units: i32,
        /// true 为垂直滚轮。
        vertical: bool,
    },
}

/// 指针事件编码器：记住当前按下的键，编码时带上键掩码，与 mstsc 的行为一致。
#[derive(Debug, Default)]
pub struct Pointer {
    buttons: u16,
    x: u16,
    y: u16,
}

impl Pointer {
    /// 把一次操作编成待发事件。返回 `None` 表示这次操作不产生事件。
    pub fn encode(&mut self, op: PointerOp, x: i32, y: i32) -> Option<FastPathInputEvent> {
        // 负坐标（指针落在黑边上）夹到桌面内，避免 u16 回绕成远端的随机位置。
        self.x = x.clamp(0, i32::from(u16::MAX)) as u16;
        self.y = y.clamp(0, i32::from(u16::MAX)) as u16;
        let mut flags = match op {
            PointerOp::Move => PointerFlags::MOVE,
            PointerOp::Button { mask, down } => {
                let bit = match mask {
                    button::LEFT => PointerFlags::LEFT_BUTTON,
                    button::RIGHT => PointerFlags::RIGHT_BUTTON,
                    button::MIDDLE => PointerFlags::MIDDLE_BUTTON_OR_WHEEL,
                    _ => return None,
                };
                if down {
                    self.buttons |= bit.bits();
                    bit | PointerFlags::DOWN
                } else {
                    self.buttons &= !bit.bits();
                    bit
                }
            }
            PointerOp::Wheel { units, vertical } => {
                if units == 0 {
                    return None;
                }
                let dir = if vertical {
                    PointerFlags::VERTICAL_WHEEL
                } else {
                    PointerFlags::HORIZONTAL_WHEEL
                };
                return Some(self.mouse(dir, units.clamp(-256, 255) as i16));
            }
        };
        // 除了滚轮，其余事件都带上 MOVE，服务端才会把指针挪到位。
        flags |= PointerFlags::MOVE;
        flags |= self.mask();
        Some(self.mouse(flags, 0))
    }

    /// 组一个鼠标 PDU，位置取最近一次记录的坐标。
    fn mouse(&self, flags: PointerFlags, wheel: i16) -> FastPathInputEvent {
        FastPathInputEvent::MouseEvent(MousePdu {
            flags,
            number_of_wheel_rotation_units: wheel,
            x_position: self.x,
            y_position: self.y,
        })
    }

    /// 当前按下的键在协议位图里对应的位。
    fn mask(&self) -> PointerFlags {
        PointerFlags::from_bits_retain(self.buttons)
    }

    /// 当前按下的键掩码（诊断与测试用）。
    #[cfg(test)]
    pub fn buttons(&self) -> u16 {
        self.buttons
    }

    /// 松开所有键：指针离开画面时该调，免得远端一直保持按住。
    ///
    /// 目前没有「指针离开画面」的入口（`SurfaceView` 收不到 pointer-exit），先留着。
    #[allow(dead_code)]
    pub fn release_all(&mut self) -> Vec<FastPathInputEvent> {
        let mut out = Vec::new();
        for mask in [button::LEFT, button::RIGHT, button::MIDDLE] {
            if self.buttons & mask_of(mask) != 0 {
                if let Some(e) = self.encode(
                    PointerOp::Button { mask, down: false },
                    i32::from(self.x),
                    i32::from(self.y),
                ) {
                    out.push(e);
                }
            }
        }
        out
    }
}

/// 键掩码 → 协议位图。
fn mask_of(mask: i32) -> u16 {
    match mask {
        button::LEFT => PointerFlags::LEFT_BUTTON.bits(),
        button::RIGHT => PointerFlags::RIGHT_BUTTON.bits(),
        button::MIDDLE => PointerFlags::MIDDLE_BUTTON_OR_WHEEL.bits(),
        _ => 0,
    }
}

/// 把 Android 虚拟键码（VK，与 Windows VK 基本一致）编成键盘事件。
///
/// `down` 为按下；`extended` 是左侧 Ctrl / Alt 之外的那批（Android 用 metaState 报）。
/// 事件里带的是 VK，服务端按虚拟键码处理；`scan` 目前不用，留着给需要物理键位的场景。
pub fn key_event(vk: i32, scan: i32, down: bool, extended: bool) -> Option<FastPathInputEvent> {
    if vk <= 0 || vk > 0xff {
        return None;
    }
    let _ = scan;
    Some(FastPathInputEvent::KeyboardEvent(
        key_flags(down, extended),
        vk as u8,
    ))
}

/// 映射不出来的字符退化成 Unicode 键盘事件。
pub fn unicode_event(ch: char, down: bool) -> Option<FastPathInputEvent> {
    Some(FastPathInputEvent::UnicodeKeyboardEvent(
        key_flags(down, false),
        ch as u16,
    ))
}

/// 快通道键盘标志：「按下」不置 `RELEASE`。
fn key_flags(down: bool, extended: bool) -> KeyboardFlags {
    let mut flags = KeyboardFlags::empty();
    if !down {
        flags |= KeyboardFlags::RELEASE;
    }
    if extended {
        flags |= KeyboardFlags::EXTENDED;
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pdu(e: &FastPathInputEvent) -> &MousePdu {
        match e {
            FastPathInputEvent::MouseEvent(m) => m,
            other => panic!("expected mouse, got {other:?}"),
        }
    }

    #[test]
    fn a_move_carries_move_flag_and_the_new_position() {
        let mut p = Pointer::default();
        let e = p.encode(PointerOp::Move, 12, 34).expect("event");
        let m = pdu(&e);
        assert!(m.flags.contains(PointerFlags::MOVE));
        assert_eq!((m.x_position, m.y_position), (12, 34));
        assert_eq!(p.buttons(), 0);
    }

    #[test]
    fn a_left_press_sets_down_and_the_button_bit() {
        let mut p = Pointer::default();
        let e = p
            .encode(
                PointerOp::Button {
                    mask: button::LEFT,
                    down: true,
                },
                1,
                2,
            )
            .expect("event");
        let m = pdu(&e);
        assert!(m.flags.contains(PointerFlags::DOWN));
        assert!(m.flags.contains(PointerFlags::LEFT_BUTTON));
        assert_eq!(p.buttons(), mask_of(button::LEFT));
    }

    #[test]
    fn a_release_clears_the_bit_and_keeps_the_position() {
        let mut p = Pointer::default();
        let _ = p.encode(
            PointerOp::Button {
                mask: button::MIDDLE,
                down: true,
            },
            7,
            8,
        );
        let e = p
            .encode(
                PointerOp::Button {
                    mask: button::MIDDLE,
                    down: false,
                },
                9,
                10,
            )
            .expect("event");
        let m = pdu(&e);
        assert!(!m.flags.contains(PointerFlags::DOWN));
        assert!(m.flags.contains(PointerFlags::MIDDLE_BUTTON_OR_WHEEL));
        assert_eq!((m.x_position, m.y_position), (9, 10));
        assert_eq!(p.buttons(), 0);
    }

    #[test]
    fn a_move_keeps_the_button_held() {
        let mut p = Pointer::default();
        let _ = p.encode(
            PointerOp::Button {
                mask: button::RIGHT,
                down: true,
            },
            0,
            0,
        );
        let e = p.encode(PointerOp::Move, 5, 5).expect("event");
        let m = pdu(&e);
        assert!(m.flags.contains(PointerFlags::MOVE));
        assert!(m.flags.contains(PointerFlags::RIGHT_BUTTON));
        assert!(!m.flags.contains(PointerFlags::DOWN));
    }

    #[test]
    fn negative_coordinates_are_clamped_instead_of_wrapping() {
        let mut p = Pointer::default();
        let e = p.encode(PointerOp::Move, -40, -1).expect("event");
        let m = pdu(&e);
        assert_eq!((m.x_position, m.y_position), (0, 0));
    }

    #[test]
    fn a_vertical_wheel_carries_120_units() {
        let mut p = Pointer::default();
        let e = p
            .encode(
                PointerOp::Wheel {
                    units: 120,
                    vertical: true,
                },
                3,
                4,
            )
            .expect("event");
        let m = pdu(&e);
        assert!(m.flags.contains(PointerFlags::VERTICAL_WHEEL));
        assert_eq!(m.number_of_wheel_rotation_units, 120);
        assert_eq!((m.x_position, m.y_position), (3, 4));
    }

    #[test]
    fn a_zero_wheel_produces_nothing() {
        let mut p = Pointer::default();
        assert!(p
            .encode(
                PointerOp::Wheel {
                    units: 0,
                    vertical: true
                },
                0,
                0
            )
            .is_none());
    }

    #[test]
    fn an_unknown_button_is_ignored() {
        let mut p = Pointer::default();
        assert!(p
            .encode(
                PointerOp::Button {
                    mask: 99,
                    down: true
                },
                0,
                0
            )
            .is_none());
        assert_eq!(p.buttons(), 0);
    }

    #[test]
    fn release_all_only_releases_pressed_buttons() {
        let mut p = Pointer::default();
        let _ = p.encode(
            PointerOp::Button {
                mask: button::LEFT,
                down: true,
            },
            1,
            1,
        );
        let evs = p.release_all();
        assert_eq!(evs.len(), 1);
        assert!(!pdu(&evs[0]).flags.contains(PointerFlags::DOWN));
        assert_eq!(p.buttons(), 0);
        assert!(p.release_all().is_empty());
    }

    #[test]
    fn a_key_down_leaves_release_clear_and_a_key_up_sets_it() {
        match key_event(0x41, 0, true, false).expect("event") {
            FastPathInputEvent::KeyboardEvent(f, code) => {
                assert!(!f.contains(KeyboardFlags::RELEASE));
                assert_eq!(code, 0x41);
            }
            other => panic!("unexpected {other:?}"),
        }
        match key_event(0x25, 0, false, true).expect("event") {
            FastPathInputEvent::KeyboardEvent(f, _) => {
                assert!(f.contains(KeyboardFlags::RELEASE));
                assert!(f.contains(KeyboardFlags::EXTENDED));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn a_missing_vk_is_dropped() {
        assert!(key_event(0, 0, true, false).is_none());
        assert!(key_event(-5, 0, true, false).is_none());
    }

    #[test]
    fn unicode_keys_go_out_as_unicode_events() {
        match unicode_event('中', true).expect("event") {
            FastPathInputEvent::UnicodeKeyboardEvent(f, code) => {
                assert!(!f.contains(KeyboardFlags::RELEASE));
                assert_eq!(code, '中' as u16);
            }
            other => panic!("unexpected {other:?}"),
        }
        match unicode_event('中', false).expect("event") {
            FastPathInputEvent::UnicodeKeyboardEvent(f, _) => {
                assert!(f.contains(KeyboardFlags::RELEASE));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn the_fastpath_release_bit_is_the_1_bit_not_0x8000() {
        // 快通道：RELEASE 是 0x01；慢通道的 0x8000 是另一套，不能混。
        assert_eq!(KeyboardFlags::RELEASE.bits(), 0x01);
        assert_eq!(KeyboardFlags::EXTENDED.bits(), 0x02);
    }
}
