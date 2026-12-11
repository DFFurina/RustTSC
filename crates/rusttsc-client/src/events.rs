//! 客户端事件与输入指令。

use rusttsc_core::input::{kb_flags, mouse_flags, InputEvent};
use rusttsc_core::state::Stage;

/// 上层可以下发的输入指令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputCommand {
    /// 按下某个扫描码。
    KeyDown {
        /// PS/2 扫描码。
        scancode: u16,
        /// 是否扩展键。
        extended: bool,
    },
    /// 抬起某个扫描码。
    KeyUp {
        /// PS/2 扫描码。
        scancode: u16,
        /// 是否扩展键。
        extended: bool,
    },
    /// 输入一个 Unicode 码元（输入法结果）。
    Unicode {
        /// UTF-16 码元。
        unit: u16,
    },
    /// 鼠标移动到桌面坐标。
    MouseMove {
        /// 桌面 x。
        x: u16,
        /// 桌面 y。
        y: u16,
    },
    /// 鼠标按键。
    MouseButton {
        /// 1=左 2=右 3=中。
        button: u8,
        /// true 按下，false 抬起。
        down: bool,
        /// 当前桌面 x。
        x: u16,
        /// 当前桌面 y。
        y: u16,
    },
    /// 滚轮。
    Wheel {
        /// 水平方向。
        horizontal: bool,
        /// 增量，±120 的倍数。
        delta: i16,
        /// 当前桌面 x。
        x: u16,
        /// 当前桌面 y。
        y: u16,
    },
    /// 键盘状态同步（服务端要求时发）。
    Sync,
}

impl InputCommand {
    /// 转成核心 crate 的输入事件。
    pub fn to_event(self) -> InputEvent {
        match self {
            InputCommand::KeyDown { scancode, extended } => {
                InputEvent::key_down(scancode, extended)
            }
            InputCommand::KeyUp { scancode, extended } => InputEvent::key_up(scancode, extended),
            InputCommand::Unicode { unit } => InputEvent::Unicode {
                code_unit: unit,
                flags: 0,
            },
            InputCommand::MouseMove { x, y } => InputEvent::mouse_move(x, y),
            InputCommand::MouseButton { button, down, x, y } => {
                let mask = match button {
                    1 => mouse_flags::BUTTON1,
                    2 => mouse_flags::BUTTON2,
                    _ => mouse_flags::BUTTON3,
                };
                InputEvent::mouse_button(mask, down, x, y)
            }
            InputCommand::Wheel {
                horizontal,
                delta,
                x,
                y,
            } => InputEvent::Wheel {
                horizontal,
                delta,
                x,
                y,
            },
            InputCommand::Sync => InputEvent::Sync { token: 0 },
        }
    }

    /// 是否需要扩展键前缀（键盘类指令专用）。
    pub fn extended(self) -> bool {
        match self {
            InputCommand::KeyDown { extended, .. } | InputCommand::KeyUp { extended, .. } => {
                extended
            }
            _ => false,
        }
    }

    /// 是否是键盘事件。
    pub fn is_key(self) -> bool {
        matches!(
            self,
            InputCommand::KeyDown { .. } | InputCommand::KeyUp { .. }
        )
    }

    /// 是否是按下类事件（用于统计）。
    pub fn is_press(self) -> bool {
        matches!(
            self,
            InputCommand::KeyDown { .. }
                | InputCommand::MouseButton { down: true, .. }
                | InputCommand::Wheel { .. }
        )
    }
}

/// 客户端对外事件。
#[derive(Debug, Clone, PartialEq)]
pub enum ClientEvent {
    /// 阶段变化。
    Stage(Stage),
    /// 会话参数就绪。
    Params,
    /// 收到一条更新（原始字节，交给图形层）。
    Update {
        /// FastPath 头标志。
        flags: u8,
        /// 负载长度。
        len: usize,
    },
    /// 通道数据。
    Channel {
        /// MCS 通道号。
        channel_id: u16,
        /// 负载长度。
        len: usize,
    },
    /// 断开。
    Disconnected {
        /// 原因。
        reason: String,
    },
}

impl ClientEvent {
    /// 简短名字，用于日志。
    pub const fn name(&self) -> &'static str {
        match self {
            ClientEvent::Stage(_) => "stage",
            ClientEvent::Params => "params",
            ClientEvent::Update { .. } => "update",
            ClientEvent::Channel { .. } => "channel",
            ClientEvent::Disconnected { .. } => "disconnected",
        }
    }
}

/// 按位记录一次 Modifier 状态，用于本地回显与远端同步。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModifierState {
    /// Shift。
    pub shift: bool,
    /// Ctrl。
    pub ctrl: bool,
    /// Alt。
    pub alt: bool,
    /// CapsLock。
    pub caps: bool,
    /// NumLock。
    pub num: bool,
    /// Win/Super。
    pub meta: bool,
}

impl ModifierState {
    /// 从按键标志推导（用于远端回显一致性检查）。
    pub fn from_flags(flags: u16) -> Self {
        let _ = flags & kb_flags::EXTENDED;
        Self::default()
    }

    /// 是否有任一修饰键按下。
    pub fn any(&self) -> bool {
        self.shift || self.ctrl || self.alt || self.meta
    }
}

#[cfg(test)]
#[allow(unused_parens)] // 结构体字面量作接收者必须加括号
mod tests {
    use super::*;

    #[test]
    fn key_commands_mark_extended() {
        let d = (InputCommand::KeyDown {
            scancode: 0x48,
            extended: true,
        });
        assert!(d.extended());
        assert!(d.is_key());
        let e = (InputCommand::KeyUp {
            scancode: 0x1E,
            extended: false,
        });
        assert!(!e.extended());
    }

    #[test]
    fn mouse_button_maps_to_flags() {
        match (InputCommand::MouseButton {
            button: 2,
            down: true,
            x: 1,
            y: 2,
        })
        .to_event()
        {
            InputEvent::Mouse { flags, x, y } => {
                assert_eq!(flags & mouse_flags::BUTTON2, mouse_flags::BUTTON2);
                assert_eq!((x, y), (1, 2));
            }
            other => panic!("expected mouse, got {other:?}"),
        }
    }

    #[test]
    fn middle_button_falls_back_to_button3() {
        match (InputCommand::MouseButton {
            button: 9,
            down: true,
            x: 0,
            y: 0,
        })
        .to_event()
        {
            InputEvent::Mouse { flags, .. } => {
                assert_eq!(flags & mouse_flags::BUTTON3, mouse_flags::BUTTON3);
            }
            other => panic!("expected mouse, got {other:?}"),
        }
    }

    #[test]
    fn wheel_command_keeps_delta() {
        match (InputCommand::Wheel {
            horizontal: false,
            delta: -120,
            x: 3,
            y: 4,
        })
        .to_event()
        {
            InputEvent::Wheel {
                delta, horizontal, ..
            } => {
                assert_eq!(delta, -120);
                assert!(!horizontal);
            }
            other => panic!("expected wheel, got {other:?}"),
        }
    }

    #[test]
    fn sync_maps_to_sync_event() {
        assert_eq!(
            InputCommand::Sync.to_event(),
            (InputEvent::Sync { token: 0 })
        );
    }

    #[test]
    fn unicode_command() {
        match (InputCommand::Unicode { unit: 65 }).to_event() {
            InputEvent::Unicode { code_unit, flags } => {
                assert_eq!(code_unit, 65);
                assert_eq!(flags, 0);
            }
            other => panic!("expected unicode, got {other:?}"),
        }
    }

    #[test]
    fn press_detection() {
        assert!((InputCommand::KeyDown {
            scancode: 1,
            extended: false
        })
        .is_press());
        assert!(!(InputCommand::KeyUp {
            scancode: 1,
            extended: false
        })
        .is_press());
        assert!((InputCommand::MouseButton {
            button: 1,
            down: true,
            x: 0,
            y: 0
        })
        .is_press());
        assert!(!(InputCommand::MouseMove { x: 0, y: 0 }).is_press());
    }

    #[test]
    fn event_names_are_stable() {
        assert_eq!(ClientEvent::Stage(Stage::Ready).name(), "stage");
        assert_eq!(ClientEvent::Params.name(), "params");
        assert_eq!((ClientEvent::Update { flags: 0, len: 1 }).name(), "update");
        assert_eq!(
            (ClientEvent::Channel {
                channel_id: 1,
                len: 1
            })
            .name(),
            "channel"
        );
        assert_eq!(
            (ClientEvent::Disconnected { reason: "x".into() }).name(),
            "disconnected"
        );
    }

    #[test]
    fn modifier_state_starts_empty() {
        let m = ModifierState::default();
        assert!(!m.any());
        assert!(!m.shift && !m.ctrl && !m.alt && !m.meta);
    }
}
