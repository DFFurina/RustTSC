package android.view

import android.graphics.Bitmap
import android.graphics.Canvas

// android.view.SurfaceHolder 桩：FrameView 用到的只有 addCallback / surface / lockCanvas /
// unlockCanvasAndPost。lockCanvas 拿到的 Canvas 直接绑到一块真 Bitmap 上，画完能读像素。
interface SurfaceHolder {
    fun addCallback(cb: Callback)

    val surface: Surface?

    fun lockCanvas(): Canvas?

    fun unlockCanvasAndPost(canvas: Canvas)

    interface Callback {
        fun surfaceCreated(holder: SurfaceHolder)
        fun surfaceChanged(holder: SurfaceHolder, format: Int, w: Int, h: Int)
        fun surfaceDestroyed(holder: SurfaceHolder)
    }
}

// Surface 桩：只有 isValid 参与逻辑。
class Surface(var valid: Boolean) {
    val isValid: Boolean get() = valid
}

// 测试用的 SurfaceHolder 实现：surface 的有效性与 lockCanvas 的成败都可控。
class FakeSurfaceHolder(vw: Int, vh: Int) : SurfaceHolder {
    // surface 是否有效，测试里直接改它模拟切后台 / 重建。
    var surfaceValid = true
    // 置 true 时 lockCanvas 抛异常（模拟 surface 已被销毁）。
    var lockThrows = false
    // 置 true 时 lockCanvas 返回 null（模拟锁不到但不抛）。
    var lockReturnsNull = false
    // 渲染线程画过的目标画布：unlockCanvasAndPost 之后内容留在这里。
    // 尺寸为 0 时不预先分配：Bitmap.createBitmap(0,0) 在真机与桩上都会抛。
    private var canvasW = vw.coerceAtLeast(1)
    private var canvasH = vh.coerceAtLeast(1)
    private var target: Bitmap? = null

    val canvasTarget: Bitmap
        get() {
            val cur = target
            if (cur != null) return cur
            val made = Bitmap.createBitmap(canvasW, canvasH, Bitmap.Config.ARGB_8888)
            target = made
            return made
        }

    var lockCount = 0
    var unlockCount = 0
    var addCallbackCount = 0

    // 已提交到 surface 的像素值；没画过返回 0。
    fun pixelAt(x: Int, y: Int): Int = canvasTarget.pixelAt(x, y)

    // surface 重建：换一块空的画布（内容丢光，真机上也是）。
    fun reset(vw: Int, vh: Int) {
        canvasW = vw.coerceAtLeast(1)
        canvasH = vh.coerceAtLeast(1)
        target = if (vw <= 0 || vh <= 0) null else Bitmap.createBitmap(vw, vh, Bitmap.Config.ARGB_8888)
    }

    private val surf = Surface(true)
    private var cb: SurfaceHolder.Callback? = null

    override fun addCallback(cb: SurfaceHolder.Callback) {
        this.cb = cb
        addCallbackCount++
    }

    override val surface: Surface
        get() = surf.also { it.valid = surfaceValid }

    override fun lockCanvas(): Canvas? {
        lockCount++
        if (lockThrows) throw IllegalStateException("surface has been destroyed (stub)")
        if (lockReturnsNull) return null
        // 每次锁到的都是同一块目标画布：内容累积，便于读回。
        return Canvas(canvasTarget)
    }

    override fun unlockCanvasAndPost(canvas: Canvas) {
        // 真机这一步才把画面推给屏幕；桩里内容早就在 canvasTarget 上了，只记次数。
        unlockCount++
    }

    // 手动触发生命周期回调（真机上由主线程回调，这里测试自己触发）。
    fun fireCreated() {
        cb?.surfaceCreated(this)
    }

    fun fireChanged(format: Int = 1, w: Int = canvasTarget.width, h: Int = canvasTarget.height) {
        cb?.surfaceChanged(this, format, w, h)
    }
    fun fireDestroyed() {
        cb?.surfaceDestroyed(this)
    }
}
