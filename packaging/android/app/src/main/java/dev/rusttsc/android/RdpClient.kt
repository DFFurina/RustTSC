package dev.rusttsc.android

import android.os.Handler
import android.os.Looper
import android.view.KeyEvent
import android.view.MotionEvent

// 一次会话的 Kotlin 侧：接 native 回调，转成 View 的像素与输入。
//
// 回调都在 native 的网络线程上；像素进 FrameStore（内部换页+锁），键盘走
// `Activity.dispatchKeyEvent` → `KeyMap` 换成 Windows VK，触摸按等比视口换算成远端
// 桌面坐标。中文等输入法字符经 `text()`（隐式输入框的 InputConnection）走 Unicode 键盘事件。
//
// 这一层不许让异常逃出去：回调是 native 经 JNI 调进来的，抛出去会被 ART 记成
// 「异常穿过 JNI 边界」，release 下直接 abort 整个进程（屏幕黑掉，什么都看不到）。
// 所以每个回调与每条 native 调用都包了兜底捕获，出错只记进状态行。

class RdpClient(
    private val view: FrameView,
    private val onStatus: (String) -> Unit,
    private val onError: (String) -> Unit,
    private val onClosed: (String) -> Unit,
    // 第一帧真的到过（画面里第一次有像素）：界面靠它把「connecting」占位收起来。
    private val onFirstFrame: () -> Unit = {},
) : Native.Callbacks {

    private val ui = Handler(Looper.getMainLooper())
    // native 线程写、UI 线程读，必须是 volatile，否则输入会被 stale 值挡住。
    @Volatile private var live = false
    // 本次连接有没有收到过第一帧。占位文案与鼠标键行的显示都按它走。
    @Volatile private var sawFrame = false
    // 上一次落盘的会话状态。心跳（`state=live ...`）每 500ms 来一行，只有状态**变了**
    // 才写盘：否则几分钟就把日志文件写满，崩溃前最后几行反而留不下来。
    // 进展由 FrameStats 的计数行（每 3 秒一次）记录，不靠心跳。
    @Volatile private var loggedState: String? = null

    /// 会话是否在跑。
    val connected: Boolean get() = live

    /// 新一次连接开始：清掉第一帧标记，让 [onFirstFrame] 再报一次。
    fun armFirstFrame() {
        sawFrame = false
    }

    // ---- native 回调 ----

    override fun onSize(w: Int, h: Int) {
        guard("onSize") { view.frames.setSize(w, h) }
    }

    override fun onFrame(bgra: ByteArray, x: Int, y: Int, w: Int, h: Int, scale: Float) {
        // 计数在 blit 之前：没画进去（尺寸没建出来、越界、缓冲不够）才算差异，
        // 于是「frames 有值但 blits=0」就直接指向那一类故障。
        FrameStats.onFrame()
        guard("onFrame") { view.frames.blit(bgra, x, y, w, h) }
        if (!sawFrame) {
            sawFrame = true
            // 延一小步再收占位：blit 之后渲染线程才把这一帧画上 surface，立刻收起会闪一下黑，
            // 用户看到的又是「黑屏」。
            ui.postDelayed({ guard("onFirstFrame") { onFirstFrame() } }, FIRST_FRAME_GRACE_MS)
        }
    }

    // 这两个方法的形参必须与 `Native.Callbacks` 声明的一致（非空 `String`）：
    // Kotlin 不允许覆盖时把形参改成可空。但 native 侧是 Java，运行期仍可能送 null
    // （platform type），所以先转成可空局部变量再兜底。
    override fun onStatus(text: String) {
        val raw: String? = text
        val line = raw ?: "state=unknown (native sent null)"
        // 状态行落盘：崩溃后能看出会话走到哪一步（connecting / connected / live / closed）。
        val state = line.substringBefore(' ')
        if (state != loggedState) {
            loggedState = state
            CrashLog.log("status", line)
        }
        guard("onStatus") {
            when {
                line.startsWith("state=connected") || line.startsWith("state=live") -> live = true
                line.startsWith("state=closed") || line.startsWith("state=failed") -> {
                    live = false
                    ui.post { guard("onClosed") { onClosed(line) } }
                }
            }
            ui.post { guard("onStatus/UI") { onStatus(line) } }
        }
    }

    override fun onError(text: String) {
        val raw: String? = text
        val line = raw ?: "native error (null message)"
        CrashLog.log("error", line)
        guard("onError") {
            live = false
            ui.post { guard("onError/UI") { onError(line) } }
        }
    }

    // ---- 输入 ----

    /// 触摸：单指左键，第二指右键；坐标按视口换算后回传。
    fun touch(ev: MotionEvent): Boolean {
        if (!live) return false
        return guard("touch") {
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
            true
        } ?: true
    }

    /// 滚轮：一格按 120 单位（与 RDP 一致）。
    fun scroll(ev: MotionEvent): Boolean {
        if (!live) return false
        return guard("scroll") {
            val (x, y) = view.toDesktop(ev.x, ev.y)
            val v = ev.getAxisValue(MotionEvent.AXIS_VSCROLL) * 120f
            val h = ev.getAxisValue(MotionEvent.AXIS_HSCROLL) * 120f
            if (v != 0f) Native.pointer(x, y, Native.ACT_WHEEL_V, 0, v.toInt())
            if (h != 0f) Native.pointer(x, y, Native.ACT_WHEEL_H, 0, h.toInt())
            true
        } ?: true
    }

    /// 键盘：先用 `KeyMap` 把 Android 键码换成 Windows VK；换不出来就退回 Unicode 字符。
    ///
    /// 返回 true 表示这条键已经被远端接手（Activity 不要再交给本地控件）。
    fun key(ev: KeyEvent): Boolean {
        if (!live) return false
        val vk = KeyMap.vk(ev.keyCode)
        if (vk != 0) {
            val down = ev.action == KeyEvent.ACTION_DOWN
            return guard("key") {
                Native.key(vk, ev.scanCode, down, KeyMap.isExtended(ev.keyCode))
            } ?: true
        }
        // 表里没有的键：取它面上的字符（Shift 已经算进去），按 Unicode 键盘事件发。
        val ch = KeyMap.unicodeChar(ev)
        if (ch != 0 && ev.action == KeyEvent.ACTION_DOWN) {
            guard("key/text") { Native.text(ch, false) }
            return true
        }
        // 完全无字符又无 VK 的键（媒体键以外的新键）：不拦，交回本地。
        return false
    }

    /// 直接发一个 Windows VK（输入法删除走这里：`VK_BACK` 的按下+抬起）。
    ///
    /// 与 `key(KeyEvent)` 的区别：这里的参数已经是 Windows VK，不再查 Android 键码表。
    fun keyCode(vk: Int, down: Boolean) {
        if (!live) return
        guard("keyCode") { Native.key(vk, 0, down, false) }
    }

    /// 输入法提交的一串字符：每个字符发一对「按下 + 抬起」Unicode 事件。
    ///
    /// RDP 的 Unicode 键盘事件是 16 位码元，代理对（emoji 等增补平面字符）这里发不出去。
    fun sendText(text: CharSequence) {
        if (!live) return
        guard("sendText") {
            for (c in text) {
                val code = c.code
                Native.text(code, false)
                Native.text(code, true)
            }
        }
    }

    /// 设备尺寸变化：把手机当前可用尺寸交给服务端做动态分辨率。
    fun resize(width: Int, height: Int, dpi: Int) {
        guard("resize") { Native.resize(width, height, dpi) }
    }

    /// 虚拟鼠标键（没有触摸板时用）。
    fun button(mask: Int, down: Boolean) {
        if (!live) return
        guard("button") {
            val (x, y) = view.desktopCenter()
            Native.pointer(x, y, if (down) Native.ACT_DOWN else Native.ACT_UP, mask, 0)
        }
    }

    /// 松开所有按键：切到后台或画面被抢走时调，免得远端一直保持按住。
    fun releaseAll() {
        if (!live) return
        guard("releaseAll") {
            val (x, y) = view.desktopCenter()
            Native.pointer(x, y, Native.ACT_UP, Native.BTN_LEFT, 0)
            Native.pointer(x, y, Native.ACT_UP, Native.BTN_RIGHT, 0)
            Native.pointer(x, y, Native.ACT_UP, Native.BTN_MIDDLE, 0)
        }
    }

    /// 停止会话。回调由 native 侧经 `onStatus(state=closed)` 送来，这里不重复通知。
    fun stop() {
        live = false
        CrashLog.log("session", "stop requested ${FrameStats.line()}")
        guard("stop") { Native.stop() }
    }

    /// 所有 native 调用的兜底：异常只记进状态行，绝不逃出 JNI 边界。
    private fun <T> guard(where: String, body: () -> T): T? = try {
        body()
    } catch (e: Throwable) {
        val line = "$where failed: $e"
        // 先落盘：这条异常可能就是崩溃前最后一个信号。
        CrashLog.log("guard", line)
        // 报告本身失败了就只剩日志，不能再抛。
        try {
            ui.post { onError(line) }
        } catch (_: Throwable) {
            // 忽略：UI 线程已经不在了。
        }
        null
    }

    private companion object {
        /// 第一帧到过之后等这么久再收占位：给渲染线程一步时间把这一帧画上 surface。
        const val FIRST_FRAME_GRACE_MS = 250L
    }
}
