package dev.rusttsc.android

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Rect
import android.os.SystemClock
import android.view.SurfaceHolder
import android.view.SurfaceView
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicLong

// 黑屏分型用的计数。
//
// 光看「黑」分不出是没收到帧、没建出缓冲、没画、还是视口算空了，所以每一段各留一个数：
//   frames=0 sizes=0              → 一帧都没收到：会话或协议层
//   frames>0 blitSkip>0 sizeFail=0 → 帧到了但矩形被跳过：坐标越界 / 长度对不上
//   frames>0 sizeFail>0           → 桌面尺寸没建出来（太大或分配失败），矩形全进不去
//   blits>0 draws=0 threads=0     → 渲染线程没起来
//   blits>0 draws=0 lockFail>0    → surface 锁不到（生命周期问题）
//   draws>0 emptyFit>0            → fit() 算出空矩形：视口或 surface 尺寸
//   draws>0 noFrame>0             → 画的时候手上没内容（surface 重建后没重画）
object FrameStats {
    private val frames = AtomicLong()
    private val sizes = AtomicLong()
    private val sizeFail = AtomicLong()
    private val blits = AtomicLong()
    private val blitSkip = AtomicLong()
    private val blitFail = AtomicLong()
    private val draws = AtomicLong()
    private val drawFail = AtomicLong()
    private val emptyFit = AtomicLong()
    private val noFrame = AtomicLong()
    private val lockFail = AtomicLong()
    private val surfCreated = AtomicLong()
    private val surfChanged = AtomicLong()
    private val surfDestroyed = AtomicLong()
    private val threads = AtomicLong()
    private val threadExits = AtomicLong()
    // 首次尺寸与最近尺寸：0 表示还没有。
    @Volatile private var firstW = 0
    @Volatile private var firstH = 0
    @Volatile private var lastW = 0
    @Volatile private var lastH = 0
    // 上一次落盘的时间（uptime 毫秒）。
    @Volatile private var lastLog = 0L

    /// native 送来一个脏矩形。
    fun onFrame() {
        frames.incrementAndGet()
        logIfDue()
    }

    /// 远端桌面尺寸建出来了。
    fun sizeOk(w: Int, h: Int) {
        sizes.incrementAndGet()
        if (firstW == 0) {
            firstW = w
            firstH = h
        }
        lastW = w
        lastH = h
        CrashLog.log("frames", "onSize ${w}x${h} stats=${line()}")
    }

    /// 尺寸被拒（太大 / 分配失败）。
    fun sizeFail(w: Int, h: Int, why: String) {
        sizeFail.incrementAndGet()
        CrashLog.log("frames", "size rejected ${w}x${h} why=$why stats=${line()}")
    }

    /// 一个矩形真的画进了缓冲。
    fun blitOk() {
        blits.incrementAndGet()
    }

    /// 矩形被跳过（越界、长度对不上、还没有缓冲）。前几次与每 64 次记一行，别刷爆日志。
    fun blitSkip(why: String) {
        val n = blitSkip.incrementAndGet()
        if (n <= 3L || n % 64L == 0L) CrashLog.log("frames", "rect skipped n=$n why=$why")
    }

    /// 画进缓冲时抛了异常（copyPixelsFromBuffer / drawBitmap）。
    fun blitFail(e: Throwable) {
        blitFail.incrementAndGet()
        CrashLog.log("frames", "rect draw failed: $e stats=${line()}")
    }

    /// 一次完整的 canvas 提交（drawColor + drawBitmap + unlockCanvasAndPost 都没抛）。
    fun drawOk() {
        draws.incrementAndGet()
    }

    /// 画或提交失败。
    fun drawFail(e: Throwable?) {
        drawFail.incrementAndGet()
        if (e != null) CrashLog.log("render", "draw failed: $e stats=${line()}")
    }

    /// fit() 算出来的矩形是空的。
    fun fitEmpty(vw: Int, vh: Int) {
        emptyFit.incrementAndGet()
        CrashLog.log("render", "empty viewport surface=${vw}x${vh} stats=${line()}")
    }

    /// 轮到画的时候手上没有内容。
    fun noContent() {
        noFrame.incrementAndGet()
    }

    /// lockCanvas 抛异常或返回 null。
    fun lockFail(e: Throwable?) {
        lockFail.incrementAndGet()
        val n = lockFail.get()
        if (n <= 3L || n % 64L == 0L) {
            CrashLog.log("render", "lockCanvas failed n=$n${if (e == null) "" else " $e"}")
        }
    }

    /// surface 生命周期。
    fun surfaceEvent(what: String) {
        when (what) {
            "created" -> surfCreated.incrementAndGet()
            "changed" -> surfChanged.incrementAndGet()
            "destroyed" -> surfDestroyed.incrementAndGet()
        }
        CrashLog.log("surface", "$what ${line()}")
    }

    /// 渲染线程起停。
    fun threadStart(name: String) {
        threads.incrementAndGet()
        CrashLog.log("render", "thread start $name ${line()}")
    }

    fun threadExit(name: String) {
        threadExits.incrementAndGet()
        CrashLog.log("render", "thread exit $name ${line()}")
    }

    /// 计数按 3 秒一次落盘：看得到进展，又不会把日志文件写满（一行约 110 字节）。
    fun logIfDue() {
        val now = SystemClock.elapsedRealtime()
        if (now - lastLog < 3000L) return
        lastLog = now
        CrashLog.log("stats", "${line()} hint=${hint()}")
    }

    /// 一行计数。
    fun line(): String = "frames=$frames sizes=$sizes size=${firstW}x${firstH}->${lastW}x${lastH}" +
        " blits=$blits blitSkip=$blitSkip blitFail=$blitFail sizeFail=$sizeFail" +
        " draws=$draws drawFail=$drawFail emptyFit=$emptyFit noFrame=$noFrame lockFail=$lockFail" +
        " surface=+$surfCreated/~$surfChanged/-$surfDestroyed threads=$threads/$threadExits"

    /// 画面上那行短计数（键名与分型表对齐：skip 是矩形被跳过、fail 是任何一步抛异常）。
    ///
    /// 存在的理由：日志导不出来时，用户截一张屏就能看出黑屏属于哪一类。
    fun brief(): String = "frames=$frames sizes=$sizes blits=$blits draw=$draws" +
        " skip=$blitSkip fail=${blitFail.get() + drawFail.get() + sizeFail.get()}" +
        " lockFail=$lockFail surface=+$surfCreated/-$surfDestroyed"

    /// 按计数给一句最可能的原因。
    fun hint(): String = when {
        frames.get() == 0L -> "no frame ever arrived: session or protocol layer"
        sizes.get() == 0L && sizeFail.get() > 0L -> "frames arrived but no bitmap was built: size rejected"
        blits.get() == 0L -> "frames arrived but no rect landed: bounds or buffer"
        draws.get() == 0L && threads.get() == 0L -> "render thread never started"
        draws.get() == 0L && lockFail.get() > 0L -> "render thread cannot lock the surface"
        draws.get() == 0L -> "render thread is not drawing"
        emptyFit.get() > 0L -> "empty viewport while drawing"
        noFrame.get() > 0L -> "content was missing when the render thread woke up"
        else -> "bytes were drawn: check surface lifetime and the remote desktop itself"
    }
}

// 远端帧缓冲：native 线程写，渲染线程画。
//
// 只有一块 Bitmap，两边都在同一把锁下操作它（`blit` 写、`drawTo` 读）。
//
// 为什么不是双缓冲：服务端一屏会拆成多个脏矩形分别回调，而「一个矩形结束」不等于
// 「这一屏结束」；按矩形翻页会让同一屏的矩形交替落进两块缓冲，两块都不完整，渲染线程
// 画哪块都是大面积黑——这就是用户看到的「连上后黑屏」。要按帧翻页得先有帧边界信号，
// 客户端拿不到（tap 只按矩形回调），所以改成单缓冲：代价是渲染线程 drawBitmap 时
// native 线程要等这一小步（锁只在这一步持有），换来的是「画出来的永远是同一块、
// 且是已经写进去的全部内容」。
class FrameStore {
    private val lock = Any()
    private val gate = Object()
    private var bmp: Bitmap? = null
    private var w = 0
    private var h = 0
    // 每个脏矩形复用的小画布，避免每帧新建 Bitmap 触发 GC。
    private var tile: Bitmap? = null
    private var tileBuf: ByteBuffer? = null
    // 有新内容就 +1；渲染线程按它判断要不要重画，`requestRepaint` 也靠它叫醒。
    @Volatile private var serial = 0L

    /// 远端桌面宽；0 表示还没有帧。
    val width: Int get() = synchronized(lock) { w }

    /// 远端桌面高。
    val height: Int get() = synchronized(lock) { h }

    /// 有没有可画的内容。
    val hasFrame: Boolean get() = synchronized(lock) { bmp != null }

    /// 尺寸变了就重建缓冲（旧内容丢弃，服务端会重画整屏）。
    fun setSize(width: Int, height: Int) {
        if (width <= 0 || height <= 0) {
            FrameStats.sizeFail(width, height, "not a size")
            return
        }
        var note = "ok"
        synchronized(lock) {
            if (w == width && h == height) {
                note = "same"
                return@synchronized
            }
            // 先算尺寸再分配：Bitmap.createBitmap 在尺寸离谱时抛异常，抛出去就是崩溃。
            val px = width.toLong() * height.toLong()
            if (px <= 0L || px > MAX_PIXELS) {
                note = "too large"
                return@synchronized
            }
            val nb = try {
                Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
            } catch (_: Throwable) {
                // 分配失败（内存不够）：保持旧缓冲，下一次 onSize 还会来。
                note = "alloc failed"
                return@synchronized
            }
            bmp = nb
            w = width
            h = height
            serial++
        }
        if (note == "same") return
        if (note == "ok") {
            FrameStats.sizeOk(width, height)
        } else {
            FrameStats.sizeFail(width, height, note)
        }
        post()
    }

    /// 一个脏矩形的 BGRA 字节画进缓冲，然后唤醒渲染线程。
    fun blit(bgra: ByteArray, x: Int, y: Int, bw: Int, bh: Int) {
        if (bw <= 0 || bh <= 0) {
            FrameStats.blitSkip("empty rect")
            return
        }
        synchronized(lock) {
            val b = bmp
            if (b == null || w == 0 || h == 0) {
                FrameStats.blitSkip("no bitmap yet")
                return
            }
            if (x < 0 || y < 0) {
                FrameStats.blitSkip("negative origin")
                return
            }
            // 用 Long 算：bw*bh*4 在 Int 上会回绕，回绕成负数再用作长度就是越界。
            val need = bw.toLong() * bh.toLong() * 4L
            val endX = x.toLong() + bw.toLong()
            val endY = y.toLong() + bh.toLong()
            if (endX > w.toLong() || endY > h.toLong()) {
                FrameStats.blitSkip("outside the desktop")
                return
            }
            if (need > bgra.size.toLong()) {
                FrameStats.blitSkip("payload shorter than the rect")
                return
            }
            val t = ensureTile(bw, bh)
            if (t == null) {
                FrameStats.blitSkip("tile alloc failed")
                return
            }
            val buf = tileBuf
            if (buf == null) {
                // 今天走不到（ensureTile 成功时必然同时写好 tileBuf），但这里以前是裸
                // `return`：一旦将来在 ensureTile 里加分支，就会变成「静默丢弃且计数不动」。
                FrameStats.blitSkip("tile buffer missing")
                return
            }
            buf.clear()
            // 长版本 put(byte[], off, len)：给足长度，别让 ByteBuffer 自己抛。
            buf.put(bgra, 0, need.toInt())
            buf.flip()
            // ARGB_8888 的内存布局就是 BGRA 小端，字节可以直接喂。
            // 这里不再静默丢：抛了就走 blitFail 计数 + 日志（靠读代码发现丢帧的亏吃过一次）。
            try {
                t.copyPixelsFromBuffer(buf)
                Canvas(b).drawBitmap(t, x.toFloat(), y.toFloat(), null)
            } catch (e: Throwable) {
                FrameStats.blitFail(e)
                return
            }
            FrameStats.blitOk()
            serial++
        }
        post()
    }

    /// 把当前缓冲画到 canvas 的目标矩形里；没有内容返回 false。
    ///
    /// **调用方要先拿到 canvas**：`lockCanvas` 可能阻塞，那一步不能在这把锁里做。
    fun drawTo(canvas: Canvas, dest: Rect, paint: Paint): Boolean = synchronized(lock) {
        val b = bmp ?: return false
        canvas.drawBitmap(b, null, dest, paint)
        true
    }

    /// 等一帧「比 `seen` 更新」的内容；已经有新帧就立刻返回。
    ///
    /// 返回新的帧序号，渲染线程记下来下次用。没有新帧就不重画，省一次整屏合成。
    /// `ms` 必须大于 0：`Object.wait(0)` 是**无限等待**，会直接挂死调用的线程。
    fun awaitNextFrame(seen: Long, ms: Long): Long {
        val s = synchronized(gate) {
            if (serial == seen && ms > 0) {
                try {
                    gate.wait(ms)
                } catch (_: InterruptedException) {
                    Thread.currentThread().interrupt()
                }
            }
            serial
        }
        return s
    }

    /// 当前帧序号。
    fun frameSerial(): Long = serial

    /// 要求渲染线程把当前缓冲重画一次，并叫醒正在等帧的它。
    ///
    /// surface 重建后上面是空的，而服务端在桌面静止时不会发新帧（省流的正常行为）：
    /// 渲染线程只等「帧序号变化」的话，就永远等不到，屏幕一直是黑的。
    /// 把 `serial` 递增相当于「内容又变了一次」，`awaitNextFrame` 会立刻返回一次。
    /// 这里不动 Bitmap：切后台不清缓冲，只有真断开时才 `clear()`。
    fun requestRepaint() {
        synchronized(lock) { serial++ }
        post()
    }

    /// 清空缓冲（断开时调，画个黑屏）。
    fun clear() {
        synchronized(lock) {
            bmp = null
            w = 0
            h = 0
            serial++
        }
        post()
    }

    /// 一块**尺寸与当前矩形完全相同**的复用画布，配套一块同大的字节缓冲。
    ///
    /// 必须尺寸完全相同才能复用：`copyPixelsFromBuffer` 要求源缓冲装得下**整块 Bitmap**。
    /// 复用一块更大的 bitmap 时缓冲只会被填到当前矩形大小，它会抛
    /// "Buffer not large enough for pixels" —— 那个矩形就被丢掉（第一帧整屏画上了、
    /// 之后的小脏矩形全丢 → 大面积黑）。
    private fun ensureTile(bw: Int, bh: Int): Bitmap? {
        val need = bw.toLong() * bh.toLong() * 4L
        if (need <= 0L || need > MAX_PIXELS * 4L) return null
        val cur = tile
        if (cur != null && cur.width == bw && cur.height == bh) {
            val buf = tileBuf
            if (buf != null && buf.capacity() >= need) return cur
        }
        val t = try {
            Bitmap.createBitmap(bw, bh, Bitmap.Config.ARGB_8888)
        } catch (_: Throwable) {
            return null
        }
        tile = t
        tileBuf = ByteBuffer.allocate(need.toInt())
        return t
    }

    /// 唤醒等帧的渲染线程。
    private fun post() {
        synchronized(gate) { gate.notifyAll() }
    }

    private companion object {
        // 单块画布像素上限（约 4096x4096）：比 Rust 侧 MAX_SIDE 严，挡住骗内存的尺寸。
        const val MAX_PIXELS = 4096L * 4096L
    }
}

// SurfaceView：渲染线程取缓冲画，输入事件交给 Activity 里的 Client。
class FrameView(context: Context) : SurfaceView(context), SurfaceHolder.Callback {

    val frames = FrameStore()
    private val blit = Paint(Paint.FILTER_BITMAP_FLAG)
    @Volatile private var running = false
    // 主线程写，渲染线程在循环条件里读（`thread === self`），所以必须是 volatile：
    // 不加的话渲染线程可能一直读到自己那个旧值，surfaceDestroyed 之后也不退出。
    @Volatile private var thread: Thread? = null

    // 画面尺寸变化（转屏、分屏、surface 重建）时报给外层，用来发动态分辨率请求。
    var onDisplayChanged: ((Int, Int) -> Unit)? = null

    init {
        holder.addCallback(this)
    }

    /// surface 是否还活着；渲染线程只在活着时碰 Canvas。
    private val surfaceAlive: Boolean get() = holder.surface?.isValid == true

    // ---- 视口 ----

    /// 等比居中后的内容矩形（四周留黑边）。
    fun fit(): Rect {
        val vw = width
        val vh = height
        val fw = frames.width
        val fh = frames.height
        if (vw <= 0 || vh <= 0 || fw <= 0 || fh <= 0) return Rect(0, 0, vw, vh)
        val scale = minOf(vw.toDouble() / fw, vh.toDouble() / fh)
        val cw = Math.round(fw * scale).toInt().coerceIn(1, vw)
        val ch = Math.round(fh * scale).toInt().coerceIn(1, vh)
        val left = (vw - cw) / 2
        val top = (vh - ch) / 2
        return Rect(left, top, left + cw, top + ch)
    }

    /// 屏幕坐标 → 远端桌面坐标（夹在桌面内）。
    fun toDesktop(x: Float, y: Float): Pair<Int, Int> {
        val fw = frames.width
        val fh = frames.height
        if (fw <= 0 || fh <= 0) return 0 to 0
        val r = fit()
        if (r.width() <= 0 || r.height() <= 0) return 0 to 0
        val dx = ((x - r.left) * fw / r.width()).toInt().coerceIn(0, fw - 1)
        val dy = ((y - r.top) * fh / r.height()).toInt().coerceIn(0, fh - 1)
        return dx to dy
    }

    /// 远端桌面中心（虚拟鼠标键用）。
    fun desktopCenter(): Pair<Int, Int> = (frames.width / 2) to (frames.height / 2)

    // ---- surface 生命周期 ----
    //
    // SurfaceView 转屏、切到后台再回来都会走一遍 destroy → create。每条回调都在
    // 主线程上，所以这里不用加锁；要防的是「surface 没了渲染线程还在 lockCanvas」。

    override fun surfaceCreated(holder: SurfaceHolder) {
        // 新 surface 上面什么都没有：先把 running 置回 true 并要求重画一次，再决定要不要
        // 另起线程。旧线程若还活着（surfaceDestroyed 里 join 超时），这两步会让它继续画，
        // 而不是留下一个没人画的空 surface —— 那在服务端静止不发帧时就是永久黑屏。
        running = true
        frames.requestRepaint()
        FrameStats.surfaceEvent("created")
        // 上一次的线程还在就别再起一条：两条线程同时 lockCanvas/unlockCanvasAndPost
        // 会把画面互相撕掉。旧线程在循环开头发现「自己已经不是当前线程」就会退出。
        val old = thread
        if (old != null && old.isAlive) return
        // 传线程自己：`renderLoop` 用 `thread === self` 判退出，在 runnable 里拿不到
        // 尚未赋值的 `t`，所以用 `Thread.currentThread()`。
        val t = Thread({ renderLoop(Thread.currentThread()) }, "rusttsc-render")
        thread = t
        t.start()
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, w: Int, h: Int) {
        // 尺寸或格式变了也是整屏重来：要求重画一次，别等下一帧（静止时没有下一帧）。
        frames.requestRepaint()
        FrameStats.surfaceEvent("changed")
        CrashLog.log("surface", "changed size=${w}x${h}")
        reportScale()
        reportDisplay()
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        running = false
        val t = thread
        thread = null
        // 叫醒可能正在等帧的渲染线程：它一觉醒来看到 `thread` 已经不是自己，就退出循环。
        // 别用「等 0 毫秒」去叫醒别人：`Object.wait(0)` 是无限等待，那会把主线程挂死
        // （切后台时表现就是整个界面卡住不动）。
        frames.requestRepaint()
        FrameStats.surfaceEvent("destroyed")
        if (t != null) {
            try {
                t.join(1500)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            }
            // 超时也别硬等主线程：循环里锁 canvas 前会再查一次 surfaceAlive。
        }
    }

    /// 循环画缓冲；有新帧或有人要求重画时才画，没内容就睡着。
    ///
    /// `self` 是这条线程自己：`thread` 还指着它才继续画。surface 重建时新线程会顶掉
    /// `thread`，旧线程下一轮就自行退出，不会两条线程一起往同一个 surface 上画。
    ///
    /// 退出只看 `thread === self`，不看 `running`：`surfaceDestroyed` 会同时把 `running`
    /// 置 false 并清 `thread`，单看 `running` 会让「surface 销毁后立刻重建」时旧线程先退出、
    /// 新线程又因为旧线程还活着而直接返回 —— 那就没人画了。
    private fun renderLoop(self: Thread) {
        // 初值比当前序号退一档：这条线程第一轮必须画一次（surface 是刚建的，上面什么都没有）。
        var drawn = frames.frameSerial() - 1
        FrameStats.threadStart(self.name)
        while (thread === self) {
            // surface 还没回来（切后台、正在重建）时别走到 lockCanvas，有上限地睡一下。
            if (!running || !surfaceAlive) {
                drawn = frames.awaitNextFrame(drawn, 32)
                continue
            }
            // 没有新内容就不重画：静止画面下渲染线程一直睡，不烧电。
            // `awaitNextFrame` 到点也会返回（超时），所以这里必须比对序号：
            // 序号没变 = 这一轮是被超时叫醒的，没有新内容，直接睡回去。
            // 少了这一比，静止画面也会每 200ms 合成一次整屏（实测每秒 4-5 次）。
            val s = frames.awaitNextFrame(drawn, 200)
            if (thread !== self) break
            if (s == drawn) continue
            if (!frames.hasFrame) {
                drawn = s
                FrameStats.noContent()
                continue
            }
            // 锁 canvas 可能阻塞，所以放在锁外先拿：拿到之后再在 FrameStore 的锁里画。
            val canvas = try {
                holder.lockCanvas()
            } catch (e: Throwable) {
                // surface 正在被销毁 / 已经没了：睡一下再看。**不要在这里退出循环** ——
                // 这条线程的生死只由 `thread` 决定（surfaceDestroyed 清它），自己退出会留下
                // 一个没人画的空 surface，等症状变成永久黑屏。
                // 这里**不消费帧序号**：下一轮还会走到 lockCanvas，surface 回来了就能画上。
                FrameStats.lockFail(e)
                holdBack()
                continue
            }
            if (canvas == null) {
                FrameStats.lockFail(null)
                holdBack()
                continue
            }
            var ok = false
            try {
                canvas.drawColor(Color.BLACK)
                val r = fit()
                if (r.width() > 0 && r.height() > 0) {
                    ok = frames.drawTo(canvas, r, blit)
                } else {
                    FrameStats.fitEmpty(width, height)
                }
            } catch (e: Throwable) {
                FrameStats.drawFail(e)
            } finally {
                try {
                    holder.unlockCanvasAndPost(canvas)
                    if (ok) FrameStats.drawOk()
                } catch (e: Throwable) {
                    FrameStats.drawFail(e)
                }
            }
            // 画过了才消费帧序号：锁失败时不消费，下一轮还会试。
            drawn = s
            reportScale()
        }
        FrameStats.threadExit(self.name)
    }

    /// 锁不到 canvas 时的退避：睡 32ms 再试。
    ///
    /// 不能用 `awaitNextFrame` 当这个睡（序号此时已经变了，它会立刻返回，变成忙等）。
    private fun holdBack() {
        try {
            Thread.sleep(32)
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        }
    }

    /// 把当前缩放倍率报给 native（只用于状态显示）。
    private fun reportScale() {
        val r = fit()
        val fw = frames.width
        if (fw <= 0 || r.width() <= 0) return
        // 库没装好时任何 external 调用都会抛 UnsatisfiedLinkError。
        if (!Native.loaded) return
        try {
            Native.setScale(r.width().toFloat() / fw.toFloat())
        } catch (_: Throwable) {
            // 倍率只是状态显示，失败不打断渲染。
        }
    }

    /// 把当前可用尺寸报给外层（Activity 再转成动态分辨率请求）。
    private fun reportDisplay() {
        val w = width
        val h = height
        if (w <= 0 || h <= 0) return
        try {
            onDisplayChanged?.invoke(w, h)
        } catch (_: Throwable) {
            // 上报失败不影响画面。
        }
    }
}
