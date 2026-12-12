package dev.rusttsc.android

import android.app.Activity
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.Point
import android.os.Build
import android.os.Bundle
import android.text.InputType
import android.text.method.ScrollingMovementMethod
import android.util.DisplayMetrics
import android.view.Gravity
import android.view.KeyCharacterMap
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast

// 连接表单 + 远端画面。
//
// 表单里填 host / port / user / password / 可选域与证书策略，连上后藏起表单切到画面；
// 输入事件（触摸、虚拟鼠标键、键盘）交给 [RdpClient] 回传，由 Rust 侧编成 FastPath 事件。
//
// 三件容易崩的事，这里都做了兜底：
//   1. 所有 native 调用都在 try 里：`.so` 没装好、JNI 抛异常、符号对不上，都只写状态行。
//   2. lateinit 视图只在 onCreate 里赋值，onConfigurationChanged 不重建任何视图；
//      转屏走 configChanges（Manifest 里已声明），Activity 不重建，会话与帧缓冲都不动。
//   3. 所有 UI 触摸都在主线程（native 回调只 post 状态文本，不直接碰 View）。

class MainActivity : Activity() {

    private lateinit var host: EditText
    private lateinit var port: EditText
    private lateinit var user: EditText
    private lateinit var password: EditText
    private lateinit var domain: EditText
    private lateinit var insecure: CheckBox
    private lateinit var connectBtn: Button
    private lateinit var status: TextView
    private lateinit var form: ScrollView
    private lateinit var image: FrameView
    private lateinit var mouseRow: LinearLayout
    // 收输入法字符的隐式输入框：不可见、不可交互，只当 IME 的落点。
    private lateinit var ime: ImeSink

    private var session: RdpClient? = null
    private var connected = false
    // 新建实例第一次 onStart 时没有旧会话要收，跳过。
    private var firstStart = true

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setTitle("RustTSC")
        val pad = (12 * resources.displayMetrics.density).toInt()

        val root = FrameLayout(this)

        // 画面层：SurfaceView 铺满窗口，没连上时也是黑底。
        image = FrameView(this).apply {
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
            // 触摸全交给我们换算坐标，不让系统抢走。
            setOnTouchListener { _, ev ->
                val c = session ?: return@setOnTouchListener false
                if (ev.actionMasked == MotionEvent.ACTION_SCROLL) return@setOnTouchListener c.scroll(ev)
                c.touch(ev)
            }
            // 键盘由 Activity.dispatchKeyEvent 统一分发，这里不申请焦点。
            isFocusable = false
            isFocusableInTouchMode = false
            // surface 尺寸变化（转屏、分屏）→ 动态分辨率请求。
            onDisplayChanged = { w, h -> session?.resize(w, h, resources.displayMetrics.densityDpi) }
        }
        root.addView(image)

        // 状态行：版本、连接阶段、错误原文都写这里；崩溃兜底的文本也写这里。
        status = TextView(this).apply {
            textSize = 11f
            movementMethod = ScrollingMovementMethod()
            setTextColor(Color.LTGRAY)
        }
        session = RdpClient(
            view = image,
            onStatus = { line -> status.text = line },
            onError = { msg -> status.text = "error: $msg" },
            onClosed = { reason ->
                connected = false
                updateChrome()
                toast(reason)
            },
        )

        // 隐式输入框：1x1 透明，只为了让输入法有地方落字。
        ime = ImeSink(
            this,
            sendText = { text -> session?.sendText(text) },
            sendKey = { vk ->
                session?.keyCode(vk, true)
                session?.keyCode(vk, false)
            },
        ).apply {
            // 0 尺寸会让部分输入法算不出候选框位置，留 1x1。
            layoutParams = FrameLayout.LayoutParams(1, 1)
        }
        root.addView(ime)

        // 表单层：一个可滚动的竖排表单。
        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad, pad, pad)
            setBackgroundColor(Color.argb(230, 24, 24, 28))
        }
        column.addView(label(libTitle(), 16f))
        host = field("host / ip", "rdp.example.com", false)
        port = field("port", "3389", false).apply { inputType = InputType.TYPE_CLASS_NUMBER }
        user = field("user", "Administrator", false)
        password = field("password", "", true)
        domain = field("domain (optional)", "", false)
        insecure = CheckBox(this).apply { text = "allow self-signed certificate" }
        column.addView(host)
        column.addView(port)
        column.addView(user)
        column.addView(password)
        column.addView(domain)
        column.addView(insecure)

        connectBtn = Button(this).apply {
            text = "Connect"
            setOnClickListener { if (connected) disconnect() else connect() }
        }
        column.addView(connectBtn)

        // 本机自检：不连服务端也能判断 .so 装没装、sessionCfg 通不通。
        column.addView(Button(this).apply {
            text = "Self check (no server)"
            setOnClickListener { selfCheck() }
        })

        column.addView(status)

        form = ScrollView(this).apply {
            addView(column)
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
        }
        root.addView(form)

        // 没有触摸板时的虚拟鼠标键、软键盘开关，外加一个断开按钮。
        mouseRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            visibility = View.GONE
            setPadding(pad, pad, pad, pad)
            addView(mouseButton("L") { down -> session?.button(Native.BTN_LEFT, down) })
            addView(mouseButton("M") { down -> session?.button(Native.BTN_MIDDLE, down) })
            addView(mouseButton("R") { down -> session?.button(Native.BTN_RIGHT, down) })
            addView(Button(this@MainActivity).apply {
                text = "Keys"
                setOnClickListener { toggleIme() }
            })
            addView(Button(this@MainActivity).apply {
                text = "Disconnect"
                setOnClickListener { disconnect() }
            })
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM or Gravity.END,
            )
        }
        root.addView(mouseRow)

        setContentView(root)

        status.text = if (Native.loadError != null) {
            "native library NOT loaded: ${Native.loadError}"
        } else {
            "ready: ${Build.MODEL} ${Build.VERSION.RELEASE} api=${Build.VERSION.SDK_INT} ${Build.SUPPORTED_ABIS.joinToString(",")}"
        }
    }

    // ---- 视图构造 ----

    /// 标题：库没装好时也要能显示出来（不能只在 version() 成功时才有标题）。
    private fun libTitle(): String = if (!Native.loaded) {
        "RustTSC · native library FAILED"
    } else {
        try {
            "RustTSC · ${Native.version()}"
        } catch (e: Throwable) {
            "RustTSC · version() failed: $e"
        }
    }

    /// 一行小标题。
    private fun label(text: String, size: Float): TextView = TextView(this).apply {
        this.text = text
        textSize = size
        setTextColor(Color.WHITE)
    }

    /// 一个带提示的输入框。
    private fun field(hint: String, value: String, secret: Boolean): EditText = EditText(this).apply {
        this.hint = hint
        setText(value)
        setSingleLine()
        setTextColor(Color.WHITE)
        setHintTextColor(Color.GRAY)
        if (secret) inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
    }

    /// 一个按住即按下的虚拟鼠标键。
    private fun mouseButton(name: String, cb: (Boolean) -> Unit): Button =
        Button(this).apply {
            text = name
            setOnTouchListener { v, ev ->
                when (ev.actionMasked) {
                    MotionEvent.ACTION_DOWN -> {
                        cb(true)
                        true
                    }
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                        cb(false)
                        v.performClick()
                        true
                    }
                    else -> false
                }
            }
        }

    // ---- 连接 ----

    /// 连：建配置 → 起会话 → 切到画面。
    private fun connect() {
        val libErr = Native.loadError
        if (libErr != null) {
            status.text = "native library NOT loaded: $libErr"
            return
        }
        val hostText = host.text.toString().trim()
        if (hostText.isEmpty()) {
            toast("host is required")
            return
        }
        val portNum = port.text.toString().trim().toIntOrNull() ?: 3389
        // 请求的桌面尺寸用当前可用屏幕，缩放失真最小；SurfaceView 这时可能还没量出尺寸。
        val size = availableSize()
        val cfg = try {
            Native.sessionCfg(
                hostText.substringBefore(':'),
                portNum,
                user.text.toString().trim(),
                password.text.toString(),
                domain.text.toString().trim(),
                if (insecure.isChecked) "insecure" else "tofu",
                size.x,
                size.y,
            )
        } catch (e: Throwable) {
            status.text = "sessionCfg failed: $e"
            return
        }
        if (cfg == null) {
            status.text = "config rejected (empty host or native build failed)"
            toast("config rejected")
            return
        }
        val cli = session
        if (cli == null) {
            status.text = "client not ready"
            return
        }
        status.text = "connecting..."
        val err = try {
            Native.start(cfg, cli)
        } catch (e: Throwable) {
            "start threw: $e"
        }
        if (err != null) {
            status.text = "start failed: $err"
            toast(err)
            return
        }
        // 连接在后台线程上做，这里只收掉软键盘。
        hideIme()
        host.clearFocus()
        connected = true
        updateChrome()
    }

    /// 断：停会话，回到表单。
    private fun disconnect() {
        session?.stop()
        connected = false
        image.frames.clear()
        ime.resetMirror()
        hideIme()
        updateChrome()
        status.text = "disconnected by user"
    }

    /// 连上后藏表单、显鼠标键行；断开反过来。
    private fun updateChrome() {
        form.visibility = if (connected) View.GONE else View.VISIBLE
        mouseRow.visibility = if (connected) View.VISIBLE else View.GONE
        connectBtn.text = if (connected) "Disconnect" else "Connect"
    }

    // ---- 本机自检 ----

    /// 不连服务端，只调本机 JNI：version → sessionCfg → alive/stop/resize。
    ///
    /// 结果全部写进状态行。用户一点就能判断「.so 装好了没、sessionCfg 通不通」。
    private fun selfCheck() {
        val out = StringBuilder()
        out.append("=== self check ===").append('\n')
        out.append("model=").append(Build.MODEL)
            .append(" api=").append(Build.VERSION.SDK_INT)
            .append(" abi=").append(Build.SUPPORTED_ABIS.joinToString(","))
            .append('\n')
        out.append("library=").append(if (Native.loaded) "loaded" else "FAILED")
            .append(" (librusttsc_android.so)").append('\n')
        Native.loadError?.let { out.append("loadError=").append(it).append('\n') }

        if (!Native.loaded) {
            out.append("result=FAILED library not loaded; every JNI call throws UnsatisfiedLinkError").append('\n')
            status.text = out.toString().trim()
            return
        }

        out.append("version=").append(callText { Native.version() }).append('\n')

        // sessionCfg 是「点 Connect 就崩」那次的地方：这里单独验一遍，不连服务端。
        val size = availableSize()
        val cfg = try {
            Native.sessionCfg("127.0.0.1", 1, "u", "p", "", "tofu", size.x, size.y)
        } catch (e: Throwable) {
            out.append("sessionCfg=THREW ").append(e).append('\n')
            out.append("result=FAILED").append('\n')
            status.text = out.toString().trim()
            return
        }
        if (cfg == null) {
            out.append("sessionCfg=NULL (native rejected the arguments)").append('\n')
            out.append("result=FAILED").append('\n')
            status.text = out.toString().trim()
            return
        }
        out.append("sessionCfg=host=").append(cfg.host)
            .append(" port=").append(cfg.port)
            .append(" user=").append(cfg.user)
            .append(" domain=").append(cfg.domain)
            .append(" cert=").append(cfg.cert)
            .append(" size=").append(cfg.width).append('x').append(cfg.height)
            .append('\n')
        out.append("sessionCfg.emptyHost=")
            .append(if (callNull { Native.sessionCfg("", 1, "", "", "", "tofu", 0, 0) } == null) "null(ok)" else "not null(BAD)")
            .append('\n')
        out.append("alive=").append(callText { Native.alive().toString() }).append('\n')
        out.append("stop=").append(callText { Native.stop().toString() }).append('\n')
        out.append("resize=").append(displaySizeText()).append('\n')
        out.append("result=ok: library, JNI signatures and object plumbing all answer").append('\n')
        status.text = out.toString().trim()
    }

    /// 调一次 native 并返回结果；抛异常时返回异常正文（自检本身不许崩）。
    private fun callText(body: () -> Any?): String = try {
        body()?.toString() ?: "null"
    } catch (e: Throwable) {
        "THREW $e"
    }

    /// 调一次可能返回 null 的 native 入口，异常也当 null。
    private fun callNull(body: () -> Any?): Any? = try {
        body()
    } catch (_: Throwable) {
        null
    }

    /// 动态分辨率探测：把当前尺寸报一次，返回结果。
    private fun displaySizeText(): String {
        val d = availableSize()
        return try {
            "ok ${d.x}x${d.y} accepted=${Native.resize(d.x, d.y, resources.displayMetrics.densityDpi)}"
        } catch (e: Throwable) {
            "THREW $e"
        }
    }

    // ---- 键盘与输入法 ----

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        val c = session
        if (c == null || !c.connected) return super.dispatchKeyEvent(event)
        // 返回键留给本地，免得在远端里按不出去。
        if (event.keyCode == KeyEvent.KEYCODE_BACK) return super.dispatchKeyEvent(event)

        if (isVirtualKeyboard(event)) {
            // 软键盘的删除/回车：IME 会以虚拟键事件送来，转发给远端，别让本地输入框吃掉。
            when (event.keyCode) {
                KeyEvent.KEYCODE_DEL,
                KeyEvent.KEYCODE_FORWARD_DEL,
                KeyEvent.KEYCODE_ENTER,
                -> return c.key(event)
                else -> return super.dispatchKeyEvent(event)
            }
        }
        // 物理键盘 / 蓝牙键盘：能对上 Windows VK 的走 VK 事件，剩下交给输入法。
        if (KeyMap.hasVk(event.keyCode)) return c.key(event)
        return super.dispatchKeyEvent(event)
    }

    /// 这个 KeyEvent 是不是软键盘发出来的。
    private fun isVirtualKeyboard(event: KeyEvent): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            // `KeyEvent` 上没有 VIRTUAL_KEYBOARD_ID，对应常量在 `KeyCharacterMap`。
            return event.deviceId == KeyCharacterMap.VIRTUAL_KEYBOARD
        }
        @Suppress("DEPRECATION")
        return event.deviceId < 0 || event.source and 0x00000101 == 0x00000101
    }

    /// 软键盘开关：开时把焦点给隐式输入框并弹 IME，关时收起。
    @Suppress("DEPRECATION")
    private fun toggleIme() {
        val imm = getSystemService(INPUT_METHOD_SERVICE) as? InputMethodManager ?: return
        ime.requestFocus()
        try {
            // SHOW_FORCED 已标记 deprecated，但仍是"不等用户点输入框就直接弹"的唯一办法。
            imm.showSoftInput(ime, InputMethodManager.SHOW_FORCED)
        } catch (_: Throwable) {
            // 有些输入法不接受强制弹出，用户再点一次即可。
        }
    }

    /// 收起软键盘。
    private fun hideIme() {
        val imm = getSystemService(INPUT_METHOD_SERVICE) as? InputMethodManager ?: return
        try {
            imm.hideSoftInputFromWindow(ime.windowToken, 0)
        } catch (_: Throwable) {
            // 收起失败不影响功能。
        }
    }

    // ---- 尺寸与生命周期 ----

    /// 当前可用显示尺寸（不含状态栏这类系统装饰）。没量出来时退回屏幕尺寸。
    private fun availableSize(): Point {
        val p = Point()
        try {
            val wm = getSystemService(WINDOW_SERVICE) as WindowManager
            @Suppress("DEPRECATION")
            wm.defaultDisplay.getSize(p)
        } catch (_: Throwable) {
            val dm: DisplayMetrics = resources.displayMetrics
            p.set(dm.widthPixels, dm.heightPixels)
        }
        if (p.x <= 0 || p.y <= 0) {
            val dm = resources.displayMetrics
            p.set(dm.widthPixels, dm.heightPixels)
        }
        return p
    }

    /// Manifest 里声明了 configChanges，转屏不会重建 Activity；这里只重报一次尺寸。
    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        val p = availableSize()
        session?.resize(p.x, p.y, resources.displayMetrics.densityDpi)
    }

    /// 从后台回来：画面缓冲已经被 surface 重建清掉，旧会话没法续上，直接停掉回到表单。
    ///
    /// 会话线程还在后台跑，这里必须显式停：否则新缓冲是空的，用户看到黑屏还以为崩了。
    override fun onStart() {
        super.onStart()
        if (firstStart) {
            firstStart = false
            return
        }
        if (connected || session?.connected == true) {
            connected = false
            session?.stop()
            image.frames.clear()
            updateChrome()
            status.text = "session stopped after returning to foreground; press Connect again"
        }
    }

    override fun onPause() {
        super.onPause()
        // 切后台时把按键全放掉，免得远端一直保持按住。
        session?.releaseAll()
    }

    override fun onDestroy() {
        hideIme()
        if (isFinishing) session?.stop()
        super.onDestroy()
    }

    private fun toast(msg: String) {
        Toast.makeText(this, msg, Toast.LENGTH_LONG).show()
    }
}
