package dev.rusttsc.android

import android.app.Activity
import android.os.Bundle
import android.text.method.ScrollingMovementMethod
import android.view.Gravity
import android.view.ViewGroup
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.concurrent.thread

// 最小可用的界面：输入主机名，调用 Rust 侧的 dumpPlan，把计划文本显示出来。
// 真正把远端画面画出来还需要 NDK 侧的画面回调，见 packaging/android/README.md。
class MainActivity : Activity() {

    private lateinit var host: EditText
    private lateinit var output: TextView

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val pad = (16 * resources.displayMetrics.density).toInt()
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad, pad, pad)
        }

        root.addView(TextView(this).apply {
            text = Native.version()
        })

        host = EditText(this).apply {
            hint = "rdp.example.com"
            setSingleLine()
        }
        root.addView(host)

        root.addView(Button(this).apply {
            text = "Dump connection plan"
            setOnClickListener { dump() }
        })

        output = TextView(this).apply {
            movementMethod = ScrollingMovementMethod()
            textSize = 12f
        }
        root.addView(
            output,
            LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f).apply {
                gravity = Gravity.FILL
            }
        )

        setContentView(root)
    }

    // JNI 调用放到后台线程，别卡住主线程。
    private fun dump() {
        val target = host.text.toString().trim()
        output.text = "working..."
        thread {
            val text = runCatching { Native.dumpPlan(target) }.getOrElse { "error: ${it.message}" }
            runOnUiThread { output.text = text }
        }
    }
}
