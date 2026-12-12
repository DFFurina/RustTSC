package dev.rusttsc.android

import android.view.KeyEvent

// Android 虚拟键码 → Windows 虚拟键码（VK）。
//
// Android 的 `KeyEvent.keyCode` 只是「按键的语义」，不是 Windows VK：字母在 Android 上是
// 小写 0x61..0x7a，Windows 要的是大写 0x41..0x5a；符号键（`-` `=` `,` `.` `/` `;` `'`
// `[` `]` `\` `` ` ``）Android 用的是自己的编号。直接把 keyCode 当 VK 发出去，字母和标点
// 全是错的，Ctrl+C 这类组合键也会失效。
//
// 所以：能对上表的按键走 `key(vk, scan, ...)`；对不上的用 `KeyEvent.getUnicodeChar`
// 取字符，再走 `text(ch, ...)`（native 侧编成 Unicode 键盘事件），中文输入法就走这条路。

object KeyMap {

    /// Windows 退格键 VK。输入法删除时用（控制器实例方法上没法发「删除若干字符」）。
    const val VK_BACK = 0x08

    /// Android 键码 → Windows VK。表里没有的按「对不上」处理。
    private val vkTable: Map<Int, Int> = mapOf(
        // 字母：Android 是小写，Windows VK 是大写。
        KeyEvent.KEYCODE_A to 0x41,
        KeyEvent.KEYCODE_B to 0x42,
        KeyEvent.KEYCODE_C to 0x43,
        KeyEvent.KEYCODE_D to 0x44,
        KeyEvent.KEYCODE_E to 0x45,
        KeyEvent.KEYCODE_F to 0x46,
        KeyEvent.KEYCODE_G to 0x47,
        KeyEvent.KEYCODE_H to 0x48,
        KeyEvent.KEYCODE_I to 0x49,
        KeyEvent.KEYCODE_J to 0x4A,
        KeyEvent.KEYCODE_K to 0x4B,
        KeyEvent.KEYCODE_L to 0x4C,
        KeyEvent.KEYCODE_M to 0x4D,
        KeyEvent.KEYCODE_N to 0x4E,
        KeyEvent.KEYCODE_O to 0x4F,
        KeyEvent.KEYCODE_P to 0x50,
        KeyEvent.KEYCODE_Q to 0x51,
        KeyEvent.KEYCODE_R to 0x52,
        KeyEvent.KEYCODE_S to 0x53,
        KeyEvent.KEYCODE_T to 0x54,
        KeyEvent.KEYCODE_U to 0x55,
        KeyEvent.KEYCODE_V to 0x56,
        KeyEvent.KEYCODE_W to 0x57,
        KeyEvent.KEYCODE_X to 0x58,
        KeyEvent.KEYCODE_Y to 0x59,
        KeyEvent.KEYCODE_Z to 0x5A,
        // 符号：这些键 Android 的编号与 VK 完全不同，必须查表。
        KeyEvent.KEYCODE_MINUS to 0xBD,
        KeyEvent.KEYCODE_EQUALS to 0xBB,
        KeyEvent.KEYCODE_LEFT_BRACKET to 0xDB,
        KeyEvent.KEYCODE_RIGHT_BRACKET to 0xDD,
        KeyEvent.KEYCODE_BACKSLASH to 0xDC,
        KeyEvent.KEYCODE_SEMICOLON to 0xBA,
        KeyEvent.KEYCODE_APOSTROPHE to 0xDE,
        KeyEvent.KEYCODE_GRAVE to 0xC0,
        KeyEvent.KEYCODE_COMMA to 0xBC,
        KeyEvent.KEYCODE_PERIOD to 0xBE,
        KeyEvent.KEYCODE_SLASH to 0xBF,
        // 控制键：Android 与 VK 数值相同，仍然显式列出，免得以后被「优化」掉。
        KeyEvent.KEYCODE_ESCAPE to 0x1B,
        KeyEvent.KEYCODE_TAB to 0x09,
        KeyEvent.KEYCODE_ENTER to 0x0D,
        KeyEvent.KEYCODE_DEL to 0x08,
        KeyEvent.KEYCODE_FORWARD_DEL to 0x2E,
        KeyEvent.KEYCODE_INSERT to 0x2D,
        KeyEvent.KEYCODE_MOVE_HOME to 0x24,
        KeyEvent.KEYCODE_MOVE_END to 0x23,
        KeyEvent.KEYCODE_PAGE_UP to 0x21,
        KeyEvent.KEYCODE_PAGE_DOWN to 0x22,
        KeyEvent.KEYCODE_DPAD_UP to 0x26,
        KeyEvent.KEYCODE_DPAD_DOWN to 0x28,
        KeyEvent.KEYCODE_DPAD_LEFT to 0x25,
        KeyEvent.KEYCODE_DPAD_RIGHT to 0x27,
        KeyEvent.KEYCODE_SHIFT_LEFT to 0xA0,
        KeyEvent.KEYCODE_SHIFT_RIGHT to 0xA1,
        KeyEvent.KEYCODE_CTRL_LEFT to 0xA2,
        KeyEvent.KEYCODE_CTRL_RIGHT to 0xA3,
        KeyEvent.KEYCODE_ALT_LEFT to 0xA4,
        KeyEvent.KEYCODE_ALT_RIGHT to 0xA5,
        KeyEvent.KEYCODE_META_LEFT to 0x5B,
        KeyEvent.KEYCODE_META_RIGHT to 0x5C,
        KeyEvent.KEYCODE_CAPS_LOCK to 0x14,
        KeyEvent.KEYCODE_NUM_LOCK to 0x90,
        KeyEvent.KEYCODE_SCROLL_LOCK to 0x91,
        KeyEvent.KEYCODE_SYSRQ to 0x2C,
        KeyEvent.KEYCODE_BREAK to 0x13,
        KeyEvent.KEYCODE_PAUSE to 0x13,
        // 数字行（含 Shift 后的符号，与 Windows 一致）。
        KeyEvent.KEYCODE_0 to 0x30,
        KeyEvent.KEYCODE_1 to 0x31,
        KeyEvent.KEYCODE_2 to 0x32,
        KeyEvent.KEYCODE_3 to 0x33,
        KeyEvent.KEYCODE_4 to 0x34,
        KeyEvent.KEYCODE_5 to 0x35,
        KeyEvent.KEYCODE_6 to 0x36,
        KeyEvent.KEYCODE_7 to 0x37,
        KeyEvent.KEYCODE_8 to 0x38,
        KeyEvent.KEYCODE_9 to 0x39,
        // F1..F12：Android 是 131..142，与 VK 的 0x70..0x7B 差得远。
        KeyEvent.KEYCODE_F1 to 0x70,
        KeyEvent.KEYCODE_F2 to 0x71,
        KeyEvent.KEYCODE_F3 to 0x72,
        KeyEvent.KEYCODE_F4 to 0x73,
        KeyEvent.KEYCODE_F5 to 0x74,
        KeyEvent.KEYCODE_F6 to 0x75,
        KeyEvent.KEYCODE_F7 to 0x76,
        KeyEvent.KEYCODE_F8 to 0x77,
        KeyEvent.KEYCODE_F9 to 0x78,
        KeyEvent.KEYCODE_F10 to 0x79,
        KeyEvent.KEYCODE_F11 to 0x7A,
        KeyEvent.KEYCODE_F12 to 0x7B,
        // 小键盘：Android 没有区分「函数键区」，按 NumLock 开着的情况映射到 VK_NUMPAD*。
        KeyEvent.KEYCODE_NUMPAD_0 to 0x60,
        KeyEvent.KEYCODE_NUMPAD_1 to 0x61,
        KeyEvent.KEYCODE_NUMPAD_2 to 0x62,
        KeyEvent.KEYCODE_NUMPAD_3 to 0x63,
        KeyEvent.KEYCODE_NUMPAD_4 to 0x64,
        KeyEvent.KEYCODE_NUMPAD_5 to 0x65,
        KeyEvent.KEYCODE_NUMPAD_6 to 0x66,
        KeyEvent.KEYCODE_NUMPAD_7 to 0x67,
        KeyEvent.KEYCODE_NUMPAD_8 to 0x68,
        KeyEvent.KEYCODE_NUMPAD_9 to 0x69,
        KeyEvent.KEYCODE_NUMPAD_DOT to 0x6E,
        KeyEvent.KEYCODE_NUMPAD_COMMA to 0x6C,
        KeyEvent.KEYCODE_NUMPAD_ENTER to 0x0D,
        KeyEvent.KEYCODE_NUMPAD_ADD to 0x6B,
        KeyEvent.KEYCODE_NUMPAD_SUBTRACT to 0x6D,
        KeyEvent.KEYCODE_NUMPAD_MULTIPLY to 0x6A,
        KeyEvent.KEYCODE_NUMPAD_DIVIDE to 0x6F,
        KeyEvent.KEYCODE_NUMPAD_EQUALS to 0xBB,
        KeyEvent.KEYCODE_NUMPAD_LEFT_PAREN to 0x5B,
        KeyEvent.KEYCODE_NUMPAD_RIGHT_PAREN to 0x5D,
        // 媒体键：Windows 也认这几个 VK。
        KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE to 0xB3,
        KeyEvent.KEYCODE_MEDIA_STOP to 0xB2,
        KeyEvent.KEYCODE_MEDIA_NEXT to 0xB0,
        KeyEvent.KEYCODE_MEDIA_PREVIOUS to 0xB1,
        KeyEvent.KEYCODE_VOLUME_UP to 0xAF,
        KeyEvent.KEYCODE_VOLUME_DOWN to 0xAE,
        KeyEvent.KEYCODE_VOLUME_MUTE to 0xAD,
    )

    /// 扩展键（E0 前缀）：方向键、右 Ctrl/Alt、小键盘带 `extended` 的那几个。
    private val extendedKeys: Set<Int> = setOf(
        KeyEvent.KEYCODE_DPAD_LEFT,
        KeyEvent.KEYCODE_DPAD_RIGHT,
        KeyEvent.KEYCODE_DPAD_UP,
        KeyEvent.KEYCODE_DPAD_DOWN,
        KeyEvent.KEYCODE_MOVE_HOME,
        KeyEvent.KEYCODE_MOVE_END,
        KeyEvent.KEYCODE_PAGE_UP,
        KeyEvent.KEYCODE_PAGE_DOWN,
        KeyEvent.KEYCODE_INSERT,
        KeyEvent.KEYCODE_FORWARD_DEL,
        KeyEvent.KEYCODE_NUM_LOCK,
        KeyEvent.KEYCODE_CTRL_RIGHT,
        KeyEvent.KEYCODE_ALT_RIGHT,
        KeyEvent.KEYCODE_META_LEFT,
        KeyEvent.KEYCODE_META_RIGHT,
        KeyEvent.KEYCODE_NUMPAD_ENTER,
        KeyEvent.KEYCODE_NUMPAD_DIVIDE,
        KeyEvent.KEYCODE_SYSRQ,
        KeyEvent.KEYCODE_MEDIA_PREVIOUS,
        KeyEvent.KEYCODE_MEDIA_NEXT,
    )

    /// 这个 Android 键码有没有对应的 Windows VK。
    fun hasVk(keyCode: Int): Boolean = vkTable.containsKey(keyCode)

    /// Android 键码 → Windows VK；没有对应项时返回 0。
    fun vk(keyCode: Int): Int = vkTable[keyCode] ?: 0

    /// 是否是扩展键。
    fun isExtended(keyCode: Int): Boolean = extendedKeys.contains(keyCode)

    /// 取按键面上的字符（已经把 Shift 算进去），取不到返回 0。
    ///
    /// `event.unicodeChar` 读的是 `getUnicodeChar()`（无 meta），带 Shift 的符号要靠
    /// `getUnicodeChar(metaState)`。返回值 <= 0 表示这个键不产生字符（方向键、F 键等）。
    fun unicodeChar(event: KeyEvent): Int {
        val v = event.getUnicodeChar(event.metaState and META_PRINTABLE)
        return if (v > 0) v else 0
    }

    // 只保留 Shift / Alt / Ctrl 三位：别的位（CapsLock 等）传给 getUnicodeChar 会改变
    // 大小写，而 Windows 侧的大小写由它自己的 CapsLock 状态决定，客户端别再叠一层。
    private const val META_SHIFT = 0x01
    private const val META_ALT = 0x02
    private const val META_CTRL = 0x1000

    /// 这三个修饰键的位（`KeyEvent.getMetaState()` 的取值）。
    private const val META_PRINTABLE = META_SHIFT or META_ALT or META_CTRL
}
