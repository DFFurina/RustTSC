package dev.rusttsc.android

import android.graphics.Bitmap
import android.os.Handler
import android.os.Looper
import android.view.KeyEvent
import android.view.MotionEvent

// 一次会话的 Kotlin 侧：接 native 回调，转成 View 的像素与输入。
//
// 回调都在 native 的网络线程上；像素进 FrameStore（内部换页+锁），键盘走
// `Activity.dispatchKeyEvent`（Android 发的虚拟键码就是 Windows VK），触摸按等比
// 视口换算成远端桌面坐标。
//
// 已知不足：软键盘（IME）输入没接，中文输入法打不出字；见 README「未验证部分」。
class RdpClient(
    private val view: FrameView,
    private val onStatus: (String) -> Unit,
    private val onError: (String) -> Unit,
    private val onClosed: (String) -> Unit,
) : Native.Callbacks {

    private val ui = Handler(Looper.getMainLooper())
    private var live = false

    /// 会话是否在跑。
    val connected: Boolean get() = live

    // ---- native 回调 ----

    override fun onSize(w: Int, h: Int) {
        view.frames.setSize(w, h)
        view.postInvalidate()
    }

    override fun onFrame(bgra: ByteArray, x: Int, y: Int, w: Int, h: Int, scale: Float) {
        view.frames.blit(bgra, x, y, w, h)
    }

    override fun onStatus(text: String) {
        when {
            text.startsWith("state=connected") || text.startsWith("state=live") -> live = true
            text.startsWith("state=closed") || text.startsWith("state=failed") -> {
                live = false
                ui.post { onClosed(text) }
            }
        }
        ui.post { onStatus(text) }
    }

    override fun onError(text: String) {
        live = false
        ui.post { onError(text) }
    }

    // ---- 输入 ----

    /// 触摸：单指左键，第二指右键；坐标按视口换算后回传。
    fun touch(ev: MotionEvent): Boolean {
        if (!live) return false
        val (x, y) = view.toDesktop(ev.x, ev.y)
        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                Native.pointer(x, y, Native.ACT_MOVE, 0, 0)
                Native.pointer(x, y, Native.ACT_DOWN, Native.BTN_LEFT, 0)
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                if (ev.pointerCount >= 2) {
                    Native.pointer(x, y, Native.ACT_DOWN, Native.BTN_RIGHT, 0)
                }
            }
            MotionEvent.ACTION_MOVE -> Native.pointer(x, y, Native.ACT_MOVE, 0, 0)
            MotionEvent.ACTION_POINTER_UP -> {
                if (ev.pointerCount >= 2) {
                    Native.pointer(x, y, Native.ACT_UP, Native.BTN_RIGHT, 0)
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                // 抬起时把两个键都放掉，免得远端卡在按下状态。
                Native.pointer(x, y, Native.ACT_UP, Native.BTN_LEFT, 0)
                Native.pointer(x, y, Native.ACT_UP, Native.BTN_RIGHT, 0)
            }
        }
        return true
    }

    /// 滚轮：一格按 120 单位（与 RDP 一致）。
    fun scroll(ev: MotionEvent): Boolean {
        if (!live) return false
        val (x, y) = view.toDesktop(ev.x, ev.y)
        val v = ev.getAxisValue(MotionEvent.AXIS_VSCROLL) * 120f
        val h = ev.getAxisValue(MotionEvent.AXIS_HSCROLL) * 120f
        if (v != 0f) Native.pointer(x, y, Native.ACT_WHEEL_V, 0, v.toInt())
        if (h != 0f) Native.pointer(x, y, Native.ACT_WHEEL_H, 0, h.toInt())
        return true
    }

    /// 键盘：Android 的 `keyCode` 就是 Windows VK，直接当 VK 发。
    fun key(ev: KeyEvent): Boolean {
        if (!live) return false
        val down = ev.action == KeyEvent.ACTION_DOWN
        return Native.key(ev.keyCode, ev.scanCode, down, isExtended(ev.keyCode))
    }

    /// 虚拟鼠标键（没有触摸板时用）。
    fun button(mask: Int, down: Boolean) {
        if (!live) return
        val (x, y) = view.desktopCenter()
        Native.pointer(x, y, if (down) Native.ACT_DOWN else Native.ACT_UP, mask, 0)
    }

    /// 这些键在 RDP 里算扩展键（E0 前缀）。
    private fun isExtended(code: Int): Boolean = when (code) {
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
        -> true
        else -> false
    }

    /// 停止会话。
    fun stop() {
        live = false
        Native.stop()
    }
}
