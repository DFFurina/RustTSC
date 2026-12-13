package dev.rusttsc.android

import android.content.Context
import android.os.Process
import java.io.File
import java.io.FileOutputStream
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

// 崩溃与运行状态落盘。
//
// 用户真机上出现过「连上 → 黑屏 → 闪退 → 表单数据变回默认值」：表单重置说明进程死了、
// Activity 被重建。本机没有真机也没有模拟器，复现不了，所以让 App 自己把崩溃原因与最后
// 状态写进应用私有目录，下一次启动时显示出来。
//
// 落盘位置：context.filesDir（应用私有目录），不用 /data/local/tmp。
//   crash-log.txt       本次运行的日志（每次启动新开一份）
//   crash-log.prev.txt  上一次运行的日志（启动时把上一份改名过来，供用户回传）
//   run.marker          本次运行开始时间；正常退出时删除，还在就说明上次是异常结束的
//
// 为什么每写一行就 flush：进程被 native abort 时没有任何收尾机会，只靠内存缓冲会丢掉最后
// 几行——那几行正好是崩溃原因。flush 把数据推进内核页缓存，进程随后死掉数据仍在，下一次
// 启动读得到（fsync 只在断电场景有区别，这里不做）。
//
// 用法：MainActivity.onCreate 里 CrashLog.init(this)，之后随手 CrashLog.log(tag, text)；
// 正常退出走 CrashLog.markCleanExit()，下次启动用 prevCrashed / prevText 判断并回显。
// 「Log」按钮展开的内容就是 CrashLog.snapshot()：路径 + 本次运行 + 上一次运行。
object CrashLog {
    private const val LOG_NAME = "crash-log.txt"
    private const val PREV_NAME = "crash-log.prev.txt"
    private const val MARKER_NAME = "run.marker"
    // 内存环形缓冲保留的行数。
    private const val RING = 200
    // 落盘体积上限与轮转后保留的行数：超过上限就用环形缓冲的最后几行重写文件，
    // 保证盘上留下的是**最近**的日志（尾部才是崩溃现场），而不是一串最早的记录。
    private const val FILE_MAX = 256 * 1024
    private const val KEEP = 200
    // 回显给状态区时的字符数上限：崩溃原因在最后几行，所以留尾部。
    private const val SHOW_CHARS = 6000
    // 「Log」面板里本次运行那段的最大字符数（面板要摊在屏幕上，太长会卡住滚动）。
    private const val SHOW_FILE = 20000
    // 单行长度上限，防止一次异常把整条堆栈挤成一行看不见。
    private const val LINE_MAX = 400

    private val lock = Any()
    // 两个格式化器只在持锁时用：SimpleDateFormat 不是线程安全的。
    private val stamp = SimpleDateFormat("HH:mm:ss.SSS", Locale.US)
    private val wall = SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.US)
    // 最近 RING 行，落盘不可用时它就是唯一的现场。
    private val ring = ArrayDeque<String>()

    private var out: FileOutputStream? = null
    private var written = 0
    private var inited = false
    private var live: File? = null
    private var archive: File? = null
    private var marker: File? = null
    // 上一次运行的日志正文：`prev` 一直留着给「Log」面板看，`prevAcked` 只管红块显示过一次。
    private var prev = ""
    private var prevAcked = false
    private var crashed = false

    /// 上一次运行是异常结束的吗（run.marker 没被清掉）。
    val prevCrashed: Boolean get() = synchronized(lock) { crashed }

    /// 上一次运行的日志尾部；没崩溃时是空串。红块只显示一次，之后回空串（[snapshot] 仍拿得到）。
    val prevText: String get() = synchronized(lock) { if (prevAcked) "" else prev }

    /// 当前日志文件的绝对路径（回显时写给用户，让他把这个文件发回来）。
    val logPath: String? get() = synchronized(lock) { live?.absolutePath }

    /// 上一次运行的日志文件绝对路径（归档后的那一份）。
    val prevPath: String? get() = synchronized(lock) { archive?.absolutePath }

    /// 建立本次运行的日志文件并装上未捕获异常处理器。重复调用只有第一次生效。
    fun init(ctx: Context) {
        val logFile = File(ctx.filesDir, LOG_NAME)
        val prevFile = File(ctx.filesDir, PREV_NAME)
        val mark = File(ctx.filesDir, MARKER_NAME)
        synchronized(lock) {
            if (inited) return
            inited = true
            live = logFile
            archive = prevFile
            marker = mark
            // 上一次的标记还在 = 上次没走到正常退出（abort、崩溃、被系统低内存杀掉都算）。
            crashed = mark.exists()
            if (crashed) {
                // 上一次的日志就是当前这份文件：先读出来显示用，再归档。
                prev = readTail(logFile, SHOW_CHARS)
                if (prev.isBlank()) prev = ringText(RING)
            }
            try {
                if (logFile.exists()) {
                    prevFile.delete()
                    if (!logFile.renameTo(prevFile)) logFile.delete()
                }
            } catch (_: Throwable) {
                // 归档失败不影响本次运行：最坏是上一次的内容被冲掉。
            }
            ring.clear()
            written = 0
            out = try {
                FileOutputStream(logFile, true)
            } catch (_: Throwable) {
                null
            }
            writeLine("=== run start ${wall.format(Date())} pid=${Process.myPid()} ===")
            try {
                mark.writeText("pid=${Process.myPid()} start=${wall.format(Date())}\n")
            } catch (_: Throwable) {
                // 标记写不下去：本次崩溃检测不到，别的功能不受影响。
            }
        }
        installHandler()
        // native 侧的 panic hook 直接写这个文件（Rust 自己拿不到 filesDir）。
        if (Native.loaded) {
            try {
                Native.setLogFile(logFile.absolutePath)
            } catch (_: Throwable) {
                // 旧 .so 没这个符号：Rust 侧只走状态行，Kotlin 侧照常落盘。
            }
        }
    }

    /// 写一行运行日志：进环形缓冲 + 立刻落盘。多行正文按行拆开写。
    fun log(tag: String, text: String) {
        synchronized(lock) {
            if (!inited) return
            for (line in text.split('\n')) {
                if (line.isEmpty()) continue
                val t = if (line.length > LINE_MAX) line.take(LINE_MAX) + "..." else line
                writeLine("${stamp.format(Date())} [$tag] $t")
            }
        }
    }

    /// 正常退出：记一行、清掉运行标记。下次启动就不会把这次当成崩溃。
    ///
    /// 不关文件流：Activity 重建后（同一个进程）继续往同一个文件写更简单，
    /// 每行都 flush 过，进程死掉也不会丢数据。
    fun markCleanExit() {
        synchronized(lock) {
            if (!inited) return
            writeLine("${stamp.format(Date())} [lifecycle] clean exit")
            try {
                marker?.delete()
            } catch (_: Throwable) {
                // 删不掉标记：大不了下次多显示一次上次的日志。
            }
        }
    }

    /// 上一次的日志已经显示过了：清掉待显示状态，本次运行不再重复显示。
    ///
    /// 不能在这里删 run.marker：它此刻代表的是**本次**运行，删了本次崩溃就检测不到。
    /// 「不重复显示」由 init 的归档保证：上次那份日志已经被移走，本次是新文件。
    fun ackPreviousRun() {
        synchronized(lock) {
            crashed = false
            prevAcked = true
        }
    }

    /// 「Log」按钮要摊开的一整块：绝对路径 + 本次运行 + 上一次运行。
    ///
    /// 本次运行优先读落盘的那份（最全，含 Rust panic hook 写的 `[native]` 行）；文件还没建
    /// 起来或写不进去时才用内存环形缓冲。环形缓冲只留最后 RING 行，正常运行时它的内容本来就
    /// 在文件尾部里，重复贴一遍只会把面板撑长、把截图挤到看不见。
    fun snapshot(): String {
        val sb = StringBuilder()
        synchronized(lock) {
            sb.append("this run log: ").append(live?.absolutePath ?: "unavailable").append('\n')
            sb.append("prev run log: ").append(archive?.absolutePath ?: "unavailable")
                .append(if (prev.isBlank()) " (empty)" else "").append('\n')
            sb.append("memory ring: ").append(ring.size)
                .append(" lines (fallback when the file cannot be read)").append('\n')
            sb.append("=== this run (oldest first) ===").append('\n')
            val onDisk = live?.let { readTail(it, SHOW_FILE) } ?: ""
            if (onDisk.isBlank()) {
                sb.append(ringText(RING)).append('\n')
            } else {
                sb.append(onDisk)
                if (!onDisk.endsWith("\n")) sb.append('\n')
            }
            if (prev.isNotBlank()) {
                sb.append("=== previous run ===").append('\n').append(prev)
                if (!prev.endsWith("\n")) sb.append('\n')
            }
        }
        return sb.toString()
    }

    /// 环形缓冲里最后 n 行（调用方已持锁）。
    private fun ringText(n: Int): String = ring.toList().takeLast(n).joinToString("\n")

    /// 读文件尾部最多 max 个字符；读不到返回空串。
    private fun readTail(f: File, max: Int): String = try {
        val text = f.readText()
        if (text.length <= max) text else "(truncated, older lines dropped)\n" + text.takeLast(max)
    } catch (_: Throwable) {
        ""
    }

    /// 一行落盘（调用方已持锁）。
    private fun writeLine(line: String) {
        ring.addLast(line)
        while (ring.size > RING) ring.removeFirst()
        if (!writeRaw(line)) return
        if (written > FILE_MAX) rotate()
    }

    /// 追加一行并 flush；写不进去返回 false（之后只留环形缓冲，不再重试）。
    private fun writeRaw(line: String): Boolean {
        val stream = out ?: return false
        val bytes = (line + "\n").toByteArray(Charsets.UTF_8)
        return try {
            stream.write(bytes)
            stream.flush()
            written += bytes.size
            true
        } catch (_: Throwable) {
            out = null
            false
        }
    }

    /// 文件超过上限：用环形缓冲里的最后 KEEP 行重写它。
    ///
    /// 不这样做的话，长会话会把文件写满、之后所有日志都只在内存里，进程一 abort 就全丢；
    /// 尾部（崩溃现场）反而是最先丢的那部分。
    private fun rotate() {
        val f = live ?: return
        val keep = ring.toList().takeLast(KEEP)
        try {
            out?.close()
        } catch (_: Throwable) {
            // 关不掉就算，下面按截断模式重开。
        }
        out = try {
            FileOutputStream(f, false)
        } catch (_: Throwable) {
            null
        }
        written = 0
        if (!writeRaw("(log rotated, keeping the most recent $KEEP lines)")) return
        for (l in keep) {
            if (!writeRaw(l)) return
        }
    }

    /// 未捕获异常：写异常类型、message 与完整堆栈，然后把原 handler 也调一遍。
    private fun installHandler() {
        val prevHandler = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { t, e ->
            // log 内部把多行拆成一行一条，堆栈不会挤成一行。
            log("uncaught", "thread=${t.name} ${e.javaClass.name}: ${e.message}")
            log("stack", e.stackTrace.joinToString("\n") { "  at $it" })
            try {
                prevHandler?.uncaughtException(t, e)
            } catch (_: Throwable) {
                // 原 handler 自己炸了：落盘已经做完，什么都不做。
            }
        }
    }
}
