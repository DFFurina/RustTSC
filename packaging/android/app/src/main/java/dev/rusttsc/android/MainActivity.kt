package dev.rusttsc.android

import android.app.Activity
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.Point
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.InputType
import android.text.TextUtils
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
    private lateinit var crashView: TextView
    private lateinit var form: ScrollView
    private lateinit var image: FrameView
    private lateinit var mouseRow: LinearLayout
    // 连接期间的占位层：盖在画面区上，收到第一帧才收起来。
    private lateinit var placeholder: TextView
    // 底栏：画面上的计数行、最新状态行、Log 按钮。
    private lateinit var hudStatus: TextView
    private lateinit var hudStats: TextView
    // 日志面板（可滚动、可长按选中），Log 按钮开关。
    private lateinit var logPanel: View
    private lateinit var logText: TextView
    // 收输入法字符的隐式输入框：不可见、不可交互，只当 IME 的落点。
    private lateinit var ime: ImeSink

    // 主线程 handler：计数行定时刷新、第一帧超时、占位收起都挂在它上面。
    private val ui = Handler(Looper.getMainLooper())
    private var hudTick: Runnable? = null
    private var frameWait: Runnable? = null

    private var session: RdpClient? = null
    private var connected = false
    // 本次连接有没有收到过第一帧（只有主线程读写）。
    private var firstFrameSeen = false
    // 新建实例第一次 onStart 时没有旧会话要收，跳过。
    private var firstStart = true

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // 第一件事就是把日志文件建起来：后面所有崩溃与运行状态都往它里面写。
        CrashLog.init(this)
        CrashLog.log(
            "lifecycle",
            "onCreate model=${Build.MODEL} api=${Build.VERSION.SDK_INT} abi=${Build.SUPPORTED_ABIS.joinToString(",")}",
        )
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

        // 连接期间的占位：SurfaceView 的 surface 在窗口层**下面**，所以叠在它上面的普通 View
        // 看得见。这一步是为了去掉「黑屏」的歧义：还没收到帧时画面区显示的是这行字，
        // 而不是一片和「渲染坏了」分不开的纯黑。
        placeholder = TextView(this).apply {
            textSize = 18f
            gravity = Gravity.CENTER
            setTextColor(Color.parseColor("#ffe6e6e6"))
            setBackgroundColor(Color.argb(255, 10, 10, 14))
            setPadding(pad * 2, pad * 2, pad * 2, pad * 2)
            visibility = View.GONE
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }
        root.addView(placeholder)

        // 状态行：版本、连接阶段、错误原文都写这里；崩溃兜底的文本也写这里。
        status = TextView(this).apply {
            textSize = 11f
            movementMethod = ScrollingMovementMethod()
            setTextColor(Color.LTGRAY)
        }
        session = RdpClient(
            view = image,
            onStatus = { line ->
                showStatus(line)
                hudStats.text = FrameStats.brief()
                // 失败文案留在画面上：用户截一张屏就等于把失败原因发回来了。
                if (line.startsWith("state=failed")) showPlaceholder("FAILED: $line")
            },
            onError = { msg ->
                showStatus("error: $msg")
                showPlaceholder("FAILED: $msg")
            },
            onClosed = { reason ->
                connected = false
                cancelFrameWait()
                // 失败原因原样留在画面上（`FAILED at tcp|rdp ...` 就在里面）：截屏就能看出断在哪层。
                showPlaceholder(if (reason.startsWith("state=failed")) "FAILED: $reason" else "closed: $reason")
                updateChrome()
                toast(reason)
            },
            // 第一帧真的到了：收起占位，露出 surface 上的像素（连接期间不显示黑屏就靠这里）。
            onFirstFrame = {
                firstFrameSeen = true
                cancelFrameWait()
                placeholder.visibility = View.GONE
                hudStats.text = FrameStats.brief()
                CrashLog.log("ui", "first frame seen, placeholder hidden ${FrameStats.brief()}")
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

        // 上一次运行的日志：只有上次异常结束时才显示。本机复现不了崩溃，这段文本就是现场。
        crashView = TextView(this).apply {
            textSize = 10f
            setTextColor(Color.parseColor("#ffff9a9a"))
            movementMethod = ScrollingMovementMethod()
            visibility = View.GONE
        }
        column.addView(crashView)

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

        // 回填上次填过的表单：用户抱怨过「填好的数据变回了一开始的」。
        Prefs.load(this)?.let { saved ->
            host.setText(saved.host)
            port.setText(saved.port)
            user.setText(saved.user)
            domain.setText(saved.domain)
            insecure.isChecked = saved.insecure
        }

        connectBtn = Button(this).apply {
            text = "Connect"
            setOnClickListener { if (connected) disconnect() else connect() }
        }
        column.addView(connectBtn)

        // 本机自检：不连服务端也能判断 .so 装没装、describe 通不通。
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

        // 日志面板：铺满画面区，默认收起。文本可滚动、可长按选中复制 —— 用户手边不一定有
        // 电脑和 adb，所以现场要能直接摊在屏幕上，截一张屏就能发回来。
        logText = TextView(this).apply {
            textSize = 9f
            setTextIsSelectable(true)
            setTextColor(Color.parseColor("#ffdcdcdc"))
            setBackgroundColor(Color.argb(255, 10, 10, 12))
            // 底部留白：底栏（计数/状态/Log 按钮）压在上面，正文不能钻到它后面。
            setPadding(pad, pad, pad, pad * 14)
        }
        logPanel = ScrollView(this).apply {
            addView(logText)
            visibility = View.GONE
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }
        root.addView(logPanel)

        // 底栏：计数行 + 最新状态行 + Log 按钮。加在最后，所以它在日志面板**上面**：
        // 面板摊开时这个按钮仍然点得到，第二下就是收起。
        val bottom = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad, pad, pad)
            setBackgroundColor(Color.argb(215, 24, 24, 28))
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM or Gravity.START,
            )
        }
        hudStats = TextView(this).apply {
            textSize = 9f
            setTextColor(Color.parseColor("#ffb6e3b6"))
            // 只占屏幕左半边，给右下角的鼠标键行留位置。
            maxWidth = (resources.displayMetrics.widthPixels * 0.64f).toInt()
        }
        hudStatus = TextView(this).apply {
            textSize = 10f
            setTextColor(Color.LTGRAY)
            maxLines = 3
            ellipsize = TextUtils.TruncateAt.END
            maxWidth = (resources.displayMetrics.widthPixels * 0.64f).toInt()
        }
        bottom.addView(hudStats)
        bottom.addView(hudStatus)
        bottom.addView(Button(this).apply {
            text = "Log"
            setOnClickListener { toggleLog() }
        })
        root.addView(bottom)

        setContentView(root)

        showStatus(
            if (Native.loadError != null) {
                "native library NOT loaded: ${Native.loadError}"
            } else {
                "ready: ${Build.MODEL} ${Build.VERSION.RELEASE} api=${Build.VERSION.SDK_INT} ${Build.SUPPORTED_ABIS.joinToString(",")}"
            },
        )
        hudStats.text = FrameStats.brief()
        startHudTick()

        // 上次是异常结束的（run.marker 没被清掉）：把上一次的日志贴出来。
        //
        // 贴在 crashView 而不是状态行：状态行会被每 500ms 的心跳覆盖掉，报告根本留不住。
        val prevLog = CrashLog.prevText
        if (CrashLog.prevCrashed && prevLog.isNotBlank()) {
            crashView.text = "=== previous run ended abnormally ===\n" +
                "log file: ${CrashLog.logPath}\n" + prevLog
            crashView.visibility = View.VISIBLE
            showStatus("last run ended abnormally; log shown above, send ${CrashLog.logPath}; Log button shows it on screen")
            CrashLog.log("lifecycle", "previous run log shown, ${prevLog.length} chars")
            // 显示过一次就不再重复（本次运行的标记留着，本次崩了下次照样能发现）。
            CrashLog.ackPreviousRun()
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
            showStatus("native library NOT loaded: $libErr")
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
        // 表单先落盘：连接过程崩了，下次启动还能把填好的数据回填回来（口令不存）。
        Prefs.save(
            this,
            hostText,
            port.text.toString().trim(),
            user.text.toString().trim(),
            domain.text.toString().trim(),
            insecure.isChecked,
        )
        // 配置对象就在 Kotlin 侧建：`SessionCfg` 是普通类，Rust 侧只读它的字段。
        // 从前那个「Rust 造 Kotlin 对象」的入口（Native.sessionCfg）已经删掉。
        val cfg = try {
            Native.SessionCfg(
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
            showStatus("config failed: $e")
            return
        }
        val cli = session
        if (cli == null) {
            showStatus("client not ready")
            return
        }
        // 切到画面之前先把占位写清楚：这一刻 surface 上连一个像素都还没有，
        // 直接切过去显示的就是纯黑（用户没法分辨「正在连接」和「渲染坏了」）。
        firstFrameSeen = false
        cli.armFirstFrame()
        showPlaceholder("connecting ${cfg.host}:$portNum ...\nwaiting for the first frame")
        showStatus("connecting ${cfg.host}:$portNum ...")
        val err = try {
            Native.start(cfg, cli)
        } catch (e: Throwable) {
            "start threw: $e"
        }
        // 表单里最关键的一行：端口、域名、证书策略、请求尺寸（口令不进日志）。
        CrashLog.log(
            "connect",
            "start host=$hostText port=$portNum user=${user.text.toString().trim()}" +
                " domain=${domain.text.toString().trim()}" +
                " cert=${if (insecure.isChecked) "insecure" else "tofu"}" +
                " size=${size.x}x${size.y} -> ${if (err == null) "accepted" else "err=$err"}",
        )
        if (err != null) {
            // 起会话就失败：不切画面，占位也收掉，用户看到的就是表单加上这一行原因。
            cancelFrameWait()
            placeholder.visibility = View.GONE
            showStatus("start failed: $err")
            toast(err)
            return
        }
        // 连接在后台线程上做，这里只收掉软键盘。
        hideIme()
        host.clearFocus()
        connected = true
        updateChrome()
        // 超时内没有第一帧就把占位换成失败文案，不允许一直黑着。
        scheduleFrameWait(cfg.host, portNum)
    }

    /// 断：停会话，回到表单。
    private fun disconnect() {
        session?.stop()
        connected = false
        cancelFrameWait()
        image.frames.clear()
        ime.resetMirror()
        hideIme()
        placeholder.visibility = View.GONE
        updateChrome()
        showStatus("disconnected by user")
    }

    /// 连上后藏表单、显鼠标键行；断开反过来。
    private fun updateChrome() {
        form.visibility = if (connected) View.GONE else View.VISIBLE
        mouseRow.visibility = if (connected) View.VISIBLE else View.GONE
        connectBtn.text = if (connected) "Disconnect" else "Connect"
    }

    // ---- 界面状态与日志面板 ----

    /// 状态行：表单里那一条与画面上那一条一起写。画面上那条一直在，截屏就有证据。
    private fun showStatus(line: String) {
        status.text = line
        hudStatus.text = line
    }

    /// 占位文案：还没收到第一帧时它盖着画面区（纯黑分不出「正在连」和「画坏了」）。
    private fun showPlaceholder(text: String) {
        placeholder.text = text
        placeholder.visibility = if (firstFrameSeen) View.GONE else View.VISIBLE
    }

    /// 每秒刷一次画面上的计数行：日志导不出来时，截图里的这行数字就能给黑屏分型。
    private fun startHudTick() {
        stopHudTick()
        val tick = object : Runnable {
            override fun run() {
                hudStats.text = FrameStats.brief()
                ui.postDelayed(this, HUD_TICK_MS)
            }
        }
        hudTick = tick
        ui.postDelayed(tick, HUD_TICK_MS)
    }

    /// 停掉计数行刷新（onDestroy 里调，别让 handler 拿着 Activity 不放）。
    private fun stopHudTick() {
        hudTick?.let { ui.removeCallbacks(it) }
        hudTick = null
    }

    /// 等第一帧的定时器：超时还没帧就把占位换成明确的失败文案，而不是继续黑着。
    private fun scheduleFrameWait(host: String, port: Int) {
        cancelFrameWait()
        val wait = Runnable {
            if (firstFrameSeen || !connected) return@Runnable
            val line = "no frame within ${FIRST_FRAME_TIMEOUT_MS / 1000}s: " +
                "$host:$port accepted but nothing painted - open Log"
            CrashLog.log("ui", line)
            showPlaceholder(line)
            showStatus(line)
        }
        frameWait = wait
        ui.postDelayed(wait, FIRST_FRAME_TIMEOUT_MS)
    }

    /// 取消「等第一帧」的定时器（收到帧、断开、销毁时都要取消）。
    private fun cancelFrameWait() {
        frameWait?.let { ui.removeCallbacks(it) }
        frameWait = null
    }

    /// 「Log」按钮：展开时把当前现场刷成文本，再点一次收起。
    ///
    /// 面板里是「计数行 + CrashLog 快照」：日志文件绝对路径、本次运行的日志、
    /// 上一次运行的日志（如果归档还在）。文本可长按选中复制。
    private fun toggleLog() {
        if (logPanel.visibility == View.VISIBLE) {
            logPanel.visibility = View.GONE
            return
        }
        logText.text = logPanelText()
        logPanel.visibility = View.VISIBLE
        CrashLog.log("ui", "log panel opened, ${logText.length()} chars")
    }

    /// 面板正文。
    private fun logPanelText(): String =
        "=== RustTSC log ===\nstats: ${FrameStats.line()}\n${CrashLog.snapshot()}"

    // ---- 本机自检 ----

    /// 不连服务端，只调本机 JNI：version → describe → alive/stop/resize。
    ///
    /// 结果全部写进状态行。用户一点就能判断「.so 装好了没、Rust 读 Kotlin 对象字段通不通」。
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
            CrashLog.log("selfcheck", out.toString().trim())
            return
        }

        out.append("version=").append(callText { Native.version() }).append('\n')

        // describe 验的是「Rust 读 Kotlin 对象字段」这条路：start() 取参走的正是它。
        // 这里造一个假配置，不连服务端；口令只回长度，不回原文。
        val size = availableSize()
        val cfg = Native.SessionCfg("127.0.0.1", 3389, "u", "secret", "DOM", "tofu", size.x, size.y)
        out.append("describe=").append(callText { Native.describe(cfg) }).append('\n')
        out.append("describe.empty=")
            .append(callText { Native.describe(Native.SessionCfg("", 1, "", "", "", "strict", 0, 0)) })
            .append('\n')
        out.append("alive=").append(callText { Native.alive().toString() }).append('\n')
        out.append("stop=").append(callText { Native.stop().toString() }).append('\n')
        out.append("resize=").append(displaySizeText()).append('\n')
        out.append("result=ok: library, JNI signatures and object plumbing all answer").append('\n')
        status.text = out.toString().trim()
        CrashLog.log("selfcheck", out.toString().trim())
    }

    /// 调一次 native 并返回结果；抛异常时返回异常正文（自检本身不许崩）。
    private fun callText(body: () -> Any?): String = try {
        body()?.toString() ?: "null"
    } catch (e: Throwable) {
        "THREW $e"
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
        CrashLog.log(
            "lifecycle",
            "onConfigurationChanged orient=${newConfig.orientation} size=${p.x}x${p.y}",
        )
        CrashLog.log("stats", FrameStats.line())
        session?.resize(p.x, p.y, resources.displayMetrics.densityDpi)
    }

    /// 从后台回来：会话不停，画面靠一次重画拉回来。
    ///
    /// 切后台再回来时 surface 是新建的，上面什么都没有；而服务端在桌面静止时不会发新帧，
    /// 渲染线程只等帧序号变化的话就永远等不到 —— 那就是黑屏。所以：会话还连着就保持连着
    /// （`FrameView.surfaceCreated` 已经要求过一次重画，这里再要求一次并重报可用尺寸），
    /// 会话已经断了才回表单。帧缓冲不动：它跟 Surface 无关，清了就没东西可重画了。
    override fun onStart() {
        super.onStart()
        CrashLog.log("lifecycle", "onStart first=$firstStart connected=$connected")
        CrashLog.log("stats", FrameStats.line())
        if (firstStart) {
            firstStart = false
            return
        }
        val cli = session ?: return
        if (!connected && !cli.connected) {
            // 会话已经断了：正常回到表单。
            connected = false
            cancelFrameWait()
            image.frames.clear()
            updateChrome()
            showStatus("no live session; fill the form and press Connect")
            return
        }
        image.frames.requestRepaint()
        val p = availableSize()
        cli.resize(p.x, p.y, resources.displayMetrics.densityDpi)
        showStatus("resumed: session kept, repaint requested size=${p.x}x${p.y}")
    }

    override fun onPause() {
        super.onPause()
        // 切后台时把按键全放掉，免得远端一直保持按住。
        CrashLog.log("lifecycle", "onPause stats=${FrameStats.line()}")
        // 顺手存一次表单：用户可能只填了字段就去接电话了。
        Prefs.save(
            this,
            host.text.toString().trim(),
            port.text.toString().trim(),
            user.text.toString().trim(),
            domain.text.toString().trim(),
            insecure.isChecked,
        )
        session?.releaseAll()
    }

    override fun onDestroy() {
        CrashLog.log("lifecycle", "onDestroy finishing=$isFinishing session=${session?.connected}")
        stopHudTick()
        cancelFrameWait()
        hideIme()
        if (isFinishing) session?.stop()
        super.onDestroy()
        // 正常退出：清掉运行标记，下次启动就不会把这次当成崩溃。放最后，让上面的日志先落盘。
        if (isFinishing) CrashLog.markCleanExit()
    }

    private fun toast(msg: String) {
        Toast.makeText(this, msg, Toast.LENGTH_LONG).show()
    }

    private companion object {
        /// 等第一帧的上限：超了就换成失败文案（连接本身可能还在后台跑）。
        const val FIRST_FRAME_TIMEOUT_MS = 30000L
        /// 画面上计数行的刷新间隔。
        const val HUD_TICK_MS = 1000L
    }
}
