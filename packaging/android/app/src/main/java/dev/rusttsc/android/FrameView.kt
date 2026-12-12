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

    /// 远端桌面宽；0 表示还没有帧。
    val width: Int get() = synchronized(lock) { w }

    /// 远端桌面高。
    val height: Int get() = synchronized(lock) { h }

    /// 尺寸变了就重建两块缓冲（旧内容丢弃，服务端会重画整屏）。
    fun setSize(width: Int, height: Int) {
        if (width <= 0 || height <= 0) return
        synchronized(lock) {
            if (w == width && h == height) return
            w = width
            h = height
            a = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
            b = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
            frontIsA = true
        }
        post()
    }

    /// 一个脏矩形的 BGRA 字节画进后台缓冲，然后换页并唤醒渲染线程。
    fun blit(bgra: ByteArray, x: Int, y: Int, bw: Int, bh: Int) {
        if (bw <= 0 || bh <= 0) return
        synchronized(lock) {
            val back = if (frontIsA) b else a
            if (back == null || w == 0 || h == 0) return
            if (x < 0 || y < 0 || x + bw > w || y + bh > h) return
            val need = bw * bh * 4
            if (bgra.size < need) return
            val t = ensureTile(bw, bh) ?: return
            val buf = tileBuf ?: return
            buf.clear()
            buf.put(bgra, 0, need)
            buf.flip()
            // ARGB_8888 的内存布局就是 BGRA 小端，字节可以直接喂。
            t.copyPixelsFromBuffer(buf)
            Canvas(back).drawBitmap(t, x.toFloat(), y.toFloat(), null)
            frontIsA = !frontIsA
        }
        post()
    }

    /// 借出当前要画的那一份；没有帧时返回 null。
    ///
    /// 返回引用之后 native 侧换页只会改 `frontIsA`，不会回收这块 Bitmap，所以引用仍然有效。
    fun front(): Bitmap? = synchronized(lock) { if (frontIsA) a else b }

    /// 等一次新帧，最多 `ms` 毫秒。
    fun awaitFrame(ms: Long) {
        synchronized(gate) {
            try {
                gate.wait(ms)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            }
        }
    }

    /// 清空缓冲（断开时调，画个黑屏）。
    fun clear() {
        synchronized(lock) {
            a = null
            b = null
            w = 0
            h = 0
        }
        post()
    }

    /// 一块不小于 `bw×bh` 的复用画布，配套一块同大的字节缓冲。
    ///
    /// 字节缓冲要按「需要的大小」建：`ByteBuffer.put(byte[], off, len)` 的长版本
    /// 在装不下时会抛异常，所以容量必须真的够这一块矩形用。
    private fun ensureTile(bw: Int, bh: Int): Bitmap? {
        val need = bw * bh * 4
        val cur = tile
        if (cur != null && cur.width >= bw && cur.height >= bh) {
            val buf = tileBuf
            if (buf != null && buf.capacity() >= need) return cur
        }
        val t = Bitmap.createBitmap(bw, bh, Bitmap.Config.ARGB_8888)
        tile = t
        tileBuf = ByteBuffer.allocate(need)
        return t
    }

    /// 唤醒等帧的渲染线程。
    private fun post() {
        synchronized(gate) { gate.notifyAll() }
    }
}

// SurfaceView：渲染线程取前台帧画，输入事件交给 Activity 里的 Client。
class FrameView(context: Context) : SurfaceView(context), SurfaceHolder.Callback {

    val frames = FrameStore()
    private val blit = Paint(Paint.FILTER_BITMAP_FLAG)
    @Volatile private var running = false
    private var thread: Thread? = null

    init {
        holder.addCallback(this)
    }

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
        val r = fit()
        val fw = frames.width
        val fh = frames.height
        if (r.width() <= 0 || r.height() <= 0 || fw <= 0 || fh <= 0) return 0 to 0
        val dx = ((x - r.left) * fw / r.width()).toInt().coerceIn(0, fw - 1)
        val dy = ((y - r.top) * fh / r.height()).toInt().coerceIn(0, fh - 1)
        return dx to dy
    }

    /// 远端桌面中心（虚拟鼠标键用）。
    fun desktopCenter(): Pair<Int, Int> = (frames.width / 2) to (frames.height / 2)

    // ---- 渲染 ----

    override fun surfaceCreated(holder: SurfaceHolder) {
        running = true
        thread = Thread({ renderLoop() }, "rusttsc-render").apply { start() }
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, w: Int, h: Int) {
        reportScale()
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        running = false
        frames.awaitFrame(0)
        thread?.join(1000)
        thread = null
    }

    /// 循环画前台帧；没有新帧时睡一会儿，不空转烧 CPU。
    private fun renderLoop() {
        while (running) {
            val bmp = frames.front()
            if (bmp == null) {
                frames.awaitFrame(32)
                continue
            }
            val canvas = holder.lockCanvas()
            if (canvas == null) {
                frames.awaitFrame(16)
                continue
            }
            try {
                canvas.drawColor(Color.BLACK)
                val r = fit()
                if (r.width() > 0 && r.height() > 0) {
                    canvas.drawBitmap(bmp, null, r, blit)
                }
                reportScale()
            } finally {
                holder.unlockCanvasAndPost(canvas)
            }
            frames.awaitFrame(8)
        }
    }

    /// 把当前缩放倍率报给 native（只用于状态显示）。
    private fun reportScale() {
        val r = fit()
        val fw = frames.width
        if (fw <= 0 || r.width() <= 0) return
        Native.setScale(r.width().toFloat() / fw.toFloat())
    }
}
