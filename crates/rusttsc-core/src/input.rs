//! 输入事件模型与 FastPath 输入 PDU 的语义类型。
//!
//! 只描述"用户做了什么"，不负责编码；编码在 `wire` 层。
//! 坐标一律用桌面坐标系，显示器内偏移由上层换算。

/// 键盘事件标志（TS_KEYBOARD_EVENT.keyboardFlags / TS_INPUT_EVENT）。
pub mod kb_flags {
    /// 按键按下（对应 FASTPATH_INPUT_KBDFLAGS_DOWN）。
    pub const DOWN: u16 = 0x4000;
    /// 按键释放。
    pub const RELEASE: u16 = 0x8000;
    /// 扩展键（对应 E0 前缀）。
    pub const EXTENDED: u16 = 0x0100;
    /// 扩展键的第二组（对应 E1 前缀，比如 Pause）。
    pub const EXTENDED1: u16 = 0x0200;
    /// 重复计数高位提示（FASTPATH_INPUT_KBDFLAGS_REPEAT）。
    pub const REPEAT: u16 = 0x0001;
}

/// 鼠标事件标志位，取自 MS-RDPBCGR 的 TS_POINTER_EVENT.pointerFlags。
pub mod mouse_flags {
    /// 指针移动（有新的 x/y）。
    pub const MOVE: u16 = 0x0800;
    /// 按下（button 字段指明哪个键）。
    pub const DOWN: u16 = 0x8000;
    /// 释放（button 字段指明哪个键）。
    pub const UP: u16 = 0x0000;
    /// 滚轮事件（button 字段放滚动量）。
    pub const WHEEL: u16 = 0x0200;
    /// 横向滚轮（button 字段放滚动量）。
    pub const HWHEEL: u16 = 0x0400;
    /// 左键。
    pub const BUTTON1: u16 = 0x1000;
    /// 右键。
    pub const BUTTON2: u16 = 0x2000;
    /// 中键。
    pub const BUTTON3: u16 = 0x4000;
    /// 在移动事件里同时带按下状态时用（TS_POINTER_EVENT 的 DOWN 语义）。
    pub const MOVE_AND_DOWN: u16 = MOVE | DOWN;
}

/// 鼠标标志的类型别名，wire 层与测试都用它。
pub type MouseFlags = u16;

/// 一条输入事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    /// 键盘：PS/2 扫描码 + 标志。
    Key {
        /// PS/2 扫描码（set 1），扩展键的 E0 由 flags 表达。
        scancode: u16,
        /// `kb_flags::*` 的组合。
        flags: u16,
    },
    /// Unicode 键盘（FASTPATH_INPUT_EVENT_UNICODE），用于输入法合成结果。
    Unicode {
        /// UTF-16 码元。
        code_unit: u16,
        /// 按下/释放。
        flags: u16,
    },
    /// 鼠标。
    Mouse {
        /// `mouse_flags::*` 的组合。
        flags: MouseFlags,
        /// 桌面坐标。
        x: u16,
        /// 桌面坐标。
        y: u16,
    },
    /// 扩展鼠标：支持 5 键与横向滚轮。
    ExtendedMouse {
        /// `mouse_flags::*` 的组合。
        flags: MouseFlags,
        /// 桌面坐标。
        x: u16,
        /// 桌面坐标。
        y: u16,
    },
    /// 滚轮：delta 为 120 的整数倍。
    Wheel {
        /// 水平方向为 true。
        horizontal: bool,
        /// 滚轮增量，正数为向外/向右。
        delta: i16,
        /// 当前桌面坐标。
        x: u16,
        /// 当前桌面坐标。
        y: u16,
    },
    /// 同步事件（FASTPATH_INPUT_SYNC），密钥协商后用来校准键盘状态。
    Sync {
        /// 一个 FASTPATH_INPUT_SYNC 的 token，通常为 0。
        token: u32,
    },
    /// 客户端到服务端的 QoE 反馈（FASTPATH_INPUT_QOE）。
    Qoe {
        /// 目标帧率。
        target_fps: u16,
        /// 期望的位图缓存尺寸上限，0 表示不变。
        max_bitmap_cache: u16,
    },
    /// 触控或笔输入（需要 EI 通道，此处只建模，编码在虚拟通道层）。
    Touch {
        /// 触点 ID。
        contact_id: u8,
        /// 触点事件标志（TS_PEN_EVENT_*）。
        flags: u16,
        /// 桌面坐标。
        x: u16,
        /// 桌面坐标。
        y: u16,
    },
}

impl InputEvent {
    /// 构造一个按键按下事件。
    pub fn key_down(scancode: u16, extended: bool) -> Self {
        let mut flags = kb_flags::DOWN;
        if extended {
            flags |= kb_flags::EXTENDED;
        }
        InputEvent::Key { scancode, flags }
    }

    /// 构造一个按键释放事件。
    pub fn key_up(scancode: u16, extended: bool) -> Self {
        let mut flags = kb_flags::RELEASE;
        if extended {
            flags |= kb_flags::EXTENDED;
        }
        InputEvent::Key { scancode, flags }
    }

    /// 构造鼠标移动事件。
    pub fn mouse_move(x: u16, y: u16) -> Self {
        InputEvent::Mouse {
            flags: mouse_flags::MOVE,
            x,
            y,
        }
    }

    /// 构造鼠标按键事件。
    pub fn mouse_button(button: u16, down: bool, x: u16, y: u16) -> Self {
        let f = if down {
            mouse_flags::MOVE | mouse_flags::DOWN
        } else {
            mouse_flags::MOVE
        };
        InputEvent::Mouse {
            flags: f | button,
            x,
            y,
        }
    }

    /// 该事件是否为 FastPath 输入（而非虚拟通道输入）。
    pub fn is_fastpath(&self) -> bool {
        !matches!(self, InputEvent::Touch { .. })
    }

    /// FastPath 输入事件类型码（FASTPATH_INPUT_EVENT 的 eventCode）。
    pub fn event_code(&self) -> u8 {
        match self {
            InputEvent::Sync { .. } => 0x00,
            InputEvent::Key { .. } => 0x04,
            InputEvent::Unicode { .. } => 0x05,
            InputEvent::Mouse { .. } => 0x06,
            InputEvent::ExtendedMouse { .. } => 0x07,
            InputEvent::Qoe { .. } => 0x0F,
            InputEvent::Wheel { .. } => 0x06,
            InputEvent::Touch { .. } => 0x00,
        }
    }

    /// 把事件按 FASTPATH_INPUT_EVENT 编码进 `out`。
    ///
    /// 布局：`eventCode << 5 | flags`，随后是类型专属载荷，全程小端。
    pub fn encode_fastpath(&self, out: &mut Vec<u8>) {
        match *self {
            InputEvent::Sync { token } => {
                out.push(0x00);
                out.extend_from_slice(&token.to_le_bytes());
            }
            InputEvent::Key { scancode, flags } => {
                // TS_KEYBOARD_EVENT：2 字节 scancode + 2 字节 keyboardFlags
                out.push(0x04 << 5);
                out.extend_from_slice(&scancode.to_le_bytes());
                out.extend_from_slice(&flags.to_le_bytes());
            }
            InputEvent::Unicode { code_unit, flags } => {
                // TS_UNICODE_KEYBOARD_EVENT：flags 占 2 字节，随后是 UTF-16 码元
                out.push(0x05 << 5);
                out.extend_from_slice(&flags.to_le_bytes());
                out.extend_from_slice(&code_unit.to_le_bytes());
            }
            InputEvent::Mouse { flags, x, y } => {
                // TS_POINTER_EVENT：pointerFlags + xPos + yPos
                out.push(0x06 << 5);
                out.extend_from_slice(&flags.to_le_bytes());
                out.extend_from_slice(&x.to_le_bytes());
                out.extend_from_slice(&y.to_le_bytes());
            }
            InputEvent::ExtendedMouse { flags, x, y } => {
                // TS_POINTERX_EVENT：同 TS_POINTER_EVENT，但按键数是 5
                out.push(0x07 << 5);
                out.extend_from_slice(&flags.to_le_bytes());
                out.extend_from_slice(&x.to_le_bytes());
                out.extend_from_slice(&y.to_le_bytes());
            }
            InputEvent::Wheel {
                horizontal,
                delta,
                x,
                y,
            } => {
                let mut flags = if horizontal {
                    mouse_flags::HWHEEL
                } else {
                    mouse_flags::WHEEL
                };
                flags |= mouse_flags::MOVE;
                out.push(0x06 << 5);
                out.extend_from_slice(&flags.to_le_bytes());
                out.extend_from_slice(&delta.to_le_bytes());
                out.extend_from_slice(&x.to_le_bytes());
                out.extend_from_slice(&y.to_le_bytes());
            }
            InputEvent::Qoe {
                target_fps,
                max_bitmap_cache,
            } => {
                // TS_FP_QOET_EVENT：帧率上限 + 位图缓存上限 + 一个保留填充字节
                out.push(0x0F << 5);
                out.extend_from_slice(&target_fps.to_le_bytes());
                out.extend_from_slice(&max_bitmap_cache.to_le_bytes());
                out.push(0);
            }
            InputEvent::Touch { .. } => {
                // 触控走 EI 虚拟通道，这里不产出 FastPath 字节。
            }
        }
    }
}

/// 一次要发送的输入批次。上层按事件循环节拍聚合，减少 PDU 数量。
#[derive(Debug, Default, Clone)]
pub struct InputBatch {
    events: Vec<InputEvent>,
}

impl InputBatch {
    /// 新建空批次。
    pub fn new() -> Self {
        Self {
            events: Vec::with_capacity(8),
        }
    }

    /// 追加事件。
    pub fn push(&mut self, e: InputEvent) {
        self.events.push(e);
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// 事件数量。
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// 取走事件并清空，缓冲留给下一次复用。
    pub fn take(&mut self) -> Vec<InputEvent> {
        core::mem::take(&mut self.events)
    }

    /// 只保留鼠标移动的最新一条，其余按顺序保留。
    ///
    /// 鼠标移动是高频事件，只发最后一条即可，能显著省流。
    pub fn coalesce(&mut self) {
        let mut last_move: Option<usize> = None;
        for (i, e) in self.events.iter().enumerate() {
            if matches!(e, InputEvent::Mouse { flags, .. } if *flags == mouse_flags::MOVE) {
                last_move = Some(i);
            }
        }
        match last_move {
            Some(idx) => {
                let keep = self.events[idx];
                let mut out = Vec::with_capacity(self.events.len());
                for (i, e) in self.events.iter().enumerate() {
                    let is_pure_move =
                        matches!(e, InputEvent::Mouse { flags, .. } if *flags == mouse_flags::MOVE);
                    if is_pure_move && i != idx {
                        continue;
                    }
                    out.push(*e);
                }
                debug_assert!(out.contains(&keep));
                self.events = out;
            }
            None => {
                // 没有纯移动事件，检查扩展鼠标是否也能合并
                if self.events.len() > 1 {
                    self.events.dedup_by(|a, b| {
                        matches!(a, InputEvent::Mouse { flags, .. } if *flags == mouse_flags::MOVE)
                            && a == b
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_down_sets_down_bit() {
        let e = InputEvent::key_down(0x1E, false);
        match e {
            InputEvent::Key { scancode, flags } => {
                assert_eq!(scancode, 0x1E);
                assert_eq!(flags & kb_flags::DOWN, kb_flags::DOWN);
                assert_eq!(flags & kb_flags::EXTENDED, 0);
            }
            _ => panic!("expected key"),
        }
    }

    #[test]
    fn key_up_has_release_not_down() {
        let e = InputEvent::key_up(0x1E, false);
        match e {
            InputEvent::Key { flags, .. } => {
                assert_eq!(flags & kb_flags::RELEASE, kb_flags::RELEASE);
                assert_eq!(flags & kb_flags::DOWN, 0);
            }
            _ => panic!("expected key"),
        }
    }

    #[test]
    fn event_codes_match_spec() {
        assert_eq!(InputEvent::Sync { token: 0 }.event_code(), 0x00);
        assert_eq!(InputEvent::key_down(1, false).event_code(), 0x04);
        assert_eq!(
            InputEvent::Unicode {
                code_unit: 65,
                flags: 0
            }
            .event_code(),
            0x05
        );
        assert_eq!(InputEvent::mouse_move(0, 0).event_code(), 0x06);
        assert_eq!(
            InputEvent::ExtendedMouse {
                flags: 0,
                x: 0,
                y: 0
            }
            .event_code(),
            0x07
        );
        assert_eq!(
            InputEvent::Qoe {
                target_fps: 30,
                max_bitmap_cache: 0
            }
            .event_code(),
            0x0F
        );
    }

    #[test]
    fn touch_is_not_fastpath() {
        assert!(!InputEvent::Touch {
            contact_id: 0,
            flags: 0,
            x: 0,
            y: 0
        }
        .is_fastpath());
        assert!(InputEvent::mouse_move(1, 1).is_fastpath());
    }

    #[test]
    fn mouse_button_encodes_button_bits() {
        let e = InputEvent::mouse_button(mouse_flags::BUTTON1, true, 5, 6);
        match e {
            InputEvent::Mouse { flags, x, y } => {
                assert_eq!(x, 5);
                assert_eq!(y, 6);
                assert_eq!(flags & mouse_flags::BUTTON1, mouse_flags::BUTTON1);
                assert_eq!(flags & mouse_flags::DOWN, mouse_flags::DOWN);
            }
            _ => panic!("expected mouse"),
        }
    }

    #[test]
    fn batch_coalesce_keeps_only_last_move() {
        let mut b = InputBatch::new();
        b.push(InputEvent::mouse_move(1, 1));
        b.push(InputEvent::mouse_move(2, 2));
        b.push(InputEvent::key_down(0x1E, false));
        b.push(InputEvent::mouse_move(3, 3));
        b.coalesce();
        let ev = b.take();
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0], InputEvent::key_down(0x1E, false));
        assert_eq!(ev[1], InputEvent::mouse_move(3, 3));
    }

    #[test]
    fn batch_take_resets_length() {
        let mut b = InputBatch::new();
        b.push(InputEvent::mouse_move(1, 1));
        let v = b.take();
        assert_eq!(v.len(), 1);
        assert!(b.is_empty());
    }
}
