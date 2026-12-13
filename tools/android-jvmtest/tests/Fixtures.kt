package jvmtest

import android.content.Context
import android.graphics.Bitmap
import android.view.FakeSurfaceHolder
import dev.rusttsc.android.CrashLog
import dev.rusttsc.android.FrameView
import java.io.File

// 夹具：造 BGRA 像素、造 FrameView、读日志。
//
// 用法：main 开头 Fixtures.init()，之后 Fixtures.rect(...) / Fixtures.view(...) / Fixtures.log()。
object Fixtures {
    // CrashLog 的生产 API 只有一个 init(Context) + log(tag, text)，所以给个假 Context 就够。
    var ctx: Context? = null
    lateinit var logDir: File

    fun init(root: File) {
        logDir = File(root, "crashlog")
        logDir.mkdirs()
        val c = Context()
        c.filesDir = logDir
        ctx = c
        // 把 CrashLog 真的初始化：被测代码调用 CrashLog.log 时日志会落到 logDir，
        // 测试就能读到每条 skip 的具体原因。未 init 时 log 是空实现，什么都读不到。
        CrashLog.init(c)
    }

    // 一整块 BGRA8 像素（每个像素 4 字节，顺序 B G R A）。
    fun bgra(bw: Int, bh: Int, argb: Int): ByteArray {
        val out = ByteArray(bw * bh * 4)
        val b = (argb and 0xFF).toByte()
        val g = ((argb shr 8) and 0xFF).toByte()
        val r = ((argb shr 16) and 0xFF).toByte()
        val a = ((argb ushr 24) and 0xFF).toByte()
        var i = 0
        while (i < out.size) {
            out[i] = b
            out[i + 1] = g
            out[i + 2] = r
            out[i + 3] = a
            i += 4
        }
        return out
    }

    // 本机日志文件的全部内容（CrashLog 每条都 flush，读到的就是最新的）。
    fun log(): String = try {
        File(logDir, "crash-log.txt").readText()
    } catch (_: Throwable) {
        ""
    }

    // 造一个 FrameView：视口尺寸由参数给（真机上来自窗口布局）。
    //
    // 桩的 SurfaceView 默认给的是 1x1 的 surface（只有 holder 存在，尺寸没有意义），
    // 而真机 surface 的尺寸等于视图尺寸；所以这里要按视口把 surface 也摆成同尺寸，
    // 否则渲染线程的锁 canvas 会画在一块 1x1 的位图上（一开始就是这么错的）。
    fun view(vw: Int, vh: Int): Pair<FrameView, FakeSurfaceHolder> {
        val v = FrameView(ctx!!)
        v.width = vw
        v.height = vh
        v.holder.reset(vw, vh)
        return v to v.holder
    }

    // 直接造一个画布当 drawTo 的目标。
    fun target(w: Int, h: Int): Bitmap = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
}
