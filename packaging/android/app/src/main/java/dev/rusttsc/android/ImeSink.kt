package dev.rusttsc.android

import android.content.Context
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.view.inputmethod.EditorInfo
import android.widget.EditText

// 收输入法字符的隐式输入框。
//
// 只当 IME 的落点：文本变化时把差异（新增的字符、删掉的字符数）转给远端，然后把
// 输入框清空，屏幕上不留打字痕迹，也就没有光标闪烁的问题。
//
// 删除走 `sendKey`（VK_BACK 的按下+抬起）：native 侧只有单字符入口，
// 发 `'\b'` 那样的字符会被服务端当成普通字符。
//
// 局限：RDP 的 Unicode 键盘事件是 16 位码元，emoji 这类增补平面字符发不出去；
// 另外服务端会不会把 Unicode 键盘事件交给远端当前输入法，得在真机上确认。
class ImeSink(
    context: Context,
    private val sendText: (CharSequence) -> Unit,
    private val sendKey: (Int) -> Unit,
) : EditText(context) {

    /// 上一次输入框里的文本，用来算差异。
    private var mirror = ""

    init {
        inputType = InputType.TYPE_CLASS_TEXT
        // 横屏时别把整个屏幕让给输入法。
        imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN
        isSingleLine = true
        setTextColor(Color.TRANSPARENT)
        setHintTextColor(Color.TRANSPARENT)
        background = ColorDrawable(Color.TRANSPARENT)
        addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, after: Int) = Unit
            override fun afterTextChanged(s: Editable?) {
                val now = s?.toString() ?: ""
                if (now == mirror) return
                val added = now.removePrefix(mirror)
                val removed = mirror.length + added.length - now.length
                if (removed > 0) {
                    // 删掉的字符数就是远端要退格的次数（设上限，防一次全选删光）。
                    val n = removed.coerceAtMost(MAX_BACKSPACES)
                    for (i in 0 until n) sendKey(KeyMap.VK_BACK)
                }
                if (added.isNotEmpty()) sendText(added)
                // 清空自己：下一次打字从空文本开始，镜像与文本永远一致。
                mirror = ""
                setText("")
            }
        })
    }

    /// 清空镜像与文本（断开连接时调，免得下一段输入带着旧状态）。
    fun resetMirror() {
        mirror = ""
        setText("")
    }

    private companion object {
        const val MAX_BACKSPACES = 16
    }
}
