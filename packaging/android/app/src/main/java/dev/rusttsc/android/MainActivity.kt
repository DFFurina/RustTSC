package dev.rusttsc.android

import android.app.Activity
import android.graphics.Color
import android.os.Bundle
import android.text.InputType
import android.text.method.ScrollingMovementMethod
import android.view.Gravity
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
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
// 姿态变化会重建 Activity；这时会话仍在后台跑，新 Activity 再点一次 Connect 即可重连。
// 已知不足：软键盘（IME）输入没接，中文要靠远端自己的输入法；见 README「未验证部分」。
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

    private var session: RdpClient? = null
    private var connected = false
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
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
        }
        root.addView(image)

        // 表单层：一个可滚动的竖排表单。
        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad, pad, pad)
            setBackgroundColor(Color.argb(230, 24, 24, 28))
        }
        column.addView(label("RustTSC · ${Native.version()}", 16f))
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

        status = TextView(this).apply {
            textSize = 11f
            movementMethod = ScrollingMovementMethod()
            setTextColor(Color.LTGRAY)
        }
        column.addView(status)

        form = ScrollView(this).apply {
            addView(column)
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
        }
        root.addView(form)

        // 没有触摸板时的虚拟鼠标键，外加一个断开按钮。
        mouseRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            visibility = View.GONE
            setPadding(pad, pad, pad, pad)
            addView(mouseButton("L") { down -> session?.button(Native.BTN_LEFT, down) })
            addView(mouseButton("M") { down -> session?.button(Native.BTN_MIDDLE, down) })
            addView(mouseButton("R") { down -> session?.button(Native.BTN_RIGHT, down) })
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

        session = RdpClient(
            view = image,
            onStatus = { line -> status.text = line },
            onError = { msg -> status.text = "error: $msg" },
            onClosed = { reason ->
                connected = false
                updateChrome()
                Toast.makeText(this, reason, Toast.LENGTH_SHORT).show()
            },
        )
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

    /// 连：建配置 → 起会话 → 切到画面。
    private fun connect() {
        val hostText = host.text.toString().trim()
        if (hostText.isEmpty()) {
            Toast.makeText(this, "host is required", Toast.LENGTH_SHORT).show()
            return
        }
        val portNum = port.text.toString().trim().toIntOrNull() ?: 3389
        // 请求的桌面尺寸用当前视图尺寸，缩放失真最小。
        val vw = image.width.coerceAtLeast(320)
        val vh = image.height.coerceAtLeast(240)
        val cfg = Native.sessionCfg(
            hostText.substringBefore(':'),
            portNum,
            user.text.toString().trim(),
            password.text.toString(),
            domain.text.toString().trim(),
            if (insecure.isChecked) "insecure" else "tofu",
            vw,
            vh,
        )
        if (cfg == null) {
            Toast.makeText(this, "config rejected", Toast.LENGTH_SHORT).show()
            return
        }
        status.text = "connecting..."
        val err = Native.start(cfg, session ?: return)
        if (err != null) {
            status.text = "error: $err"
            Toast.makeText(this, err, Toast.LENGTH_LONG).show()
            return
        }
        // 连接在后台线程上做，这里只收掉软键盘。
        (getSystemService(INPUT_METHOD_SERVICE) as? InputMethodManager)
            ?.hideSoftInputFromWindow(host.windowToken, 0)
        host.clearFocus()
        connected = true
        updateChrome()
    }

    /// 断：停会话，回到表单。
    private fun disconnect() {
        session?.stop()
        connected = false
        image.frames.clear()
        updateChrome()
    }

    /// 连上后藏表单、显鼠标键行；断开反过来。
    private fun updateChrome() {
        form.visibility = if (connected) View.GONE else View.VISIBLE
        mouseRow.visibility = if (connected) View.VISIBLE else View.GONE
        connectBtn.text = if (connected) "Disconnect" else "Connect"
    }

    // ---- 键盘：画面视图不取焦点，Activity 统一分发 ----

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        val c = session
        if (c != null && c.connected) {
            // 返回键留给本地，免得在远端里按不出去。
            if (event.keyCode == KeyEvent.KEYCODE_BACK) return super.dispatchKeyEvent(event)
            c.key(event)
            return true
        }
        return super.dispatchKeyEvent(event)
    }

    override fun onDestroy() {
        if (isFinishing) session?.stop()
        super.onDestroy()
    }
}
