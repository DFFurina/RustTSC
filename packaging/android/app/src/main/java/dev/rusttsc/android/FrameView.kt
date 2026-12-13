package dev.rusttsc.android

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Rect
import android.view.SurfaceHolder
import android.view.SurfaceView
import java.nio.ByteBuffer

// 远端画面的显示：SurfaceView + 一块远端桌面尺寸的 Bitmap。
//
// 等比缩放（fit contain）居中画，四周留黑边，不拉伸变形；输入坐标用同一套视口反算，
// 所以点哪儿就是哪儿。
//
// 像素路径：native 线程把每个脏矩形画进「后台」Bitmap（`FrameStore`），画完换页；
// 渲染线程只借「前台」那一份画。锁定时间很短，两边不会同时碰同一块 Bitmap。
//
// 生命周期：渲染线程只在 surface 活着时跑，surfaceCreated 起、surfaceDestroyed 停。
// surface 已销毁还去 lockCanvas 会抛异常，那条异常在渲染线程上是「未捕获」→ 直接崩 App，
// 所以渲染循环里所有可能抛的地方都在 try 里，锁不到就退出这一轮/退出循环。

/// 远端帧的双缓冲：native 线程写，渲染线程读。
class FrameStore {
    private val lock = Any()
    private val gate = Object()
    private var a: Bitmap? = null
    private var b: Bitmap? = null
    private var frontIsA = true
    private var w = 0
    private var h = 0
    // 每个脏矩形复用的小画布，避免每帧新建 Bitmap 触发 GC。
    private var tile: Bitmap? = null
    private var tileBuf: ByteBuffer? = null
    // 已画进缓冲的帧序号（换页时 +1）；渲染线程按它判断「有没有新内容」。
    @Volatile private var serial = 0L

    /// 远端桌面宽；0 表示还没有帧。
    val width: Int get() = synchronized(lock) { w }

    /// 远端桌面高。
    val height: Int get() = synchronized(lock) { h }

    /// 尺寸变了就重建两块缓冲（旧内容丢弃，服务端会重画整屏）。
    fun setSize(width: Int, height: Int) {
        if (width <= 0 || height <= 0) return
        synchronized(lock) {
            if (w == width && h == height) return
            // 先算尺寸再分配：Bitmap.createBitmap 在尺寸离谱时抛异常，抛出去就是崩溃。
            val px = width.toLong() * height.toLong()
            if (px <= 0L || px > MAX_PIXELS) return
            val na = try {
                Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
            } catch (_: Throwable) {
                // 分配失败（内存不够）：保持旧缓冲，下一次 onSize 还会来。
                return
            }
            val nb = try {
                Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
            } catch (_: Throwable) {
                na.recycle()
                return
            }
            w = width
            h = height
            frontIsA = true
            a = na
            b = nb
            serial++
        }
        post()
    }

    /// 一个脏矩形的 BGRA 字节画进后台缓冲，然后换页并唤醒渲染线程。
    fun blit(bgra: ByteArray, x: Int, y: Int, bw: Int, bh: Int) {
        if (bw <= 0 || bh <= 0) return
        synchronized(lock) {
            val back = if (frontIsA) b else a
            if (back == null || w == 0 || h == 0) return
            if (x < 0 || y < 0) return
            // 用 Long 算：bw*bh*4 在 Int 上会回绕，回绕成负数再用作长度就是越界。
            val need = bw.toLong() * bh.toLong() * 4L
            val endX = x.toLong() + bw.toLong()
            val endY = y.toLong() + bh.toLong()
            if (endX > w.toLong() || endY > h.toLong()) return
            if (need > bgra.size.toLong()) return
            val t = ensureTile(bw, bh) ?: return
            val buf = tileBuf ?: return
            buf.clear()
            // 长版本 put(byte[], off, len)：给足长度，别让 ByteBuffer 自己抛。
            buf.put(bgra, 0, need.toInt())
            buf.flip()
            // ARGB_8888 的内存布局就是 BGRA 小端，字节可以直接喂。
            try {
                t.copyPixelsFromBuffer(buf)
                Canvas(back).drawBitmap(t, x.toFloat(), y.toFloat(), null)
            } catch (_: Throwable) {
                // 画不进去就丢这一块：下一帧服务端还会重画这个区域。
                return
            }
            frontIsA = !frontIsA
            serial++
        }
        post()
    }

    /// 借出当前要画的那一份；没有帧时返回 null。
    ///
    /// 返回引用之后 native 侧换页只会改 `frontIsA`，不会回收这块 Bitmap，所以引用仍然有效。
    fun front(): Bitmap? = synchronized(lock) { if (frontIsA) a else b }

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

    /// 要求渲染线程把当前前台缓冲重画一次，并叫醒正在等帧的它。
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
            a = null
            b = null
            w = 0
            h = 0
            serial++
        }
        post()
    }

    /// 一块不小于 `bw×bh` 的复用画布，配套一块同大的字节缓冲。
    ///
    /// 字节缓冲要按「需要的大小」建：`ByteBuffer.put(byte[], off, len)` 的长版本
    /// 在装不下时会抛异常，所以容量必须真的够这一块矩形用。
    private fun ensureTile(bw: Int, bh: Int): Bitmap? {
        val need = bw.toLong() * bh.toLong() * 4L
        if (need <= 0L || need > MAX_PIXELS * 4L) return null
        val cur = tile
        if (cur != null && cur.width >= bw && cur.height >= bh) {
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

// SurfaceView：渲染线程取前台帧画，输入事件交给 Activity 里的 Client。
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
        if (t != null) {
            try {
                t.join(1500)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            }
            // 超时也别硬等主线程：循环里锁 canvas 前会再查一次 surfaceAlive。
        }
    }

    /// 循环画前台帧；有新帧或有人要求重画时才画，没内容就睡着。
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
        while (thread === self) {
            // surface 还没回来（切后台、正在重建）时别走到 lockCanvas，有上限地睡一下。
            if (!running || !surfaceAlive) {
                drawn = frames.awaitNextFrame(drawn, 32)
                continue
            }
            // 没有新内容就不重画：静止画面下渲染线程一直睡，不烧电。
            drawn = frames.awaitNextFrame(drawn, 200)
            if (thread !== self) break
            val bmp = frames.front()
            if (bmp == null) continue
            val canvas = try {
                holder.lockCanvas()
            } catch (_: Throwable) {
                // surface 正在被销毁 / 已经没了：睡一下再看。**不要在这里退出循环** ——
                // 这条线程的生死只由 `thread` 决定（surfaceDestroyed 清它），自己退出会留下
                // 一个没人画的空 surface，等症状变成永久黑屏。
                drawn = frames.awaitNextFrame(drawn, 32)
                continue
            }
            if (canvas == null) continue
            try {
                canvas.drawColor(Color.BLACK)
                val r = fit()
                if (r.width() > 0 && r.height() > 0) {
                    canvas.drawBitmap(bmp, null, r, blit)
                }
            } catch (_: Throwable) {
                // 画不动就丢这一帧；unlock 在 finally 里照做，别把 surface 锁死。
            } finally {
                try {
                    holder.unlockCanvasAndPost(canvas)
                } catch (_: Throwable) {
                    // surface 已经没了：忽略，循环条件会让线程退出。
                }
            }
            reportScale()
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
