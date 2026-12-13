package android.graphics

import java.nio.BufferOverflowException
import java.nio.ByteBuffer

// android.graphics.Bitmap 桩：**带真像素缓冲**。
//
// 存的是 ARGB_8888 的 int 像素（内存布局同真机：BGRA8888 的小端读法），所以
// copyPixelsFromBuffer / Canvas.drawBitmap 之后可以逐像素读回来断言。
//
// 刻意实现的约束（用来复现真机行为）：
//   1. copyPixelsFromBuffer 要求剩余字节数 >= width*height*4，否则抛
//      BufferOverflowException —— 真机抛的是 "Buffer not large enough for pixels"；
//   2. createBitmap 在宽或高 <= 0 时抛 IllegalArgumentException；
//   3. recycled 之后再用就抛 IllegalStateException。
//
// 测试用开关（被测代码看不到）：
//   failNextCreate / failCreateAlways —— 模拟 createBitmap 抛 OutOfMemoryError；
//   failNextCopy / failCopyAlways     —— 模拟 copyPixelsFromBuffer 抛异常。
class Bitmap private constructor(
    val width: Int,
    val height: Int,
    val config: Config,
    initial: IntArray,
) {
    enum class Config { ARGB_8888 }

    private var raster: IntArray? = initial

    // 读像素；越界或已回收返回 0。
    fun pixelAt(x: Int, y: Int): Int {
        val r = raster ?: return 0
        if (x < 0 || y < 0 || x >= width || y >= height) return 0
        return r[y * width + x]
    }

    fun setPixelAt(x: Int, y: Int, color: Int) {
        val r = raster ?: return
        if (x < 0 || y < 0 || x >= width || y >= height) return
        r[y * width + x] = color
    }

    // 整块填色 / 填一个矩形（Canvas 桩用）。
    fun fill(color: Int) {
        val r = raster ?: throw IllegalStateException("recycled (stub)")
        java.util.Arrays.fill(r, color)
    }

    fun fillRect(x: Int, y: Int, w: Int, h: Int, color: Int) {
        val r = raster ?: throw IllegalStateException("recycled (stub)")
        for (yy in y until (y + h)) {
            if (yy < 0 || yy >= height) continue
            for (xx in x until (x + w)) {
                if (xx < 0 || xx >= width) continue
                r[yy * width + xx] = color
            }
        }
    }

    val isRecycled: Boolean get() = raster == null

    fun recycle() {
        raster = null
    }

    // 从缓冲拷像素：按 ARGB_8888 的字节序（BGRA）解出来。
    fun copyPixelsFromBuffer(buffer: ByteBuffer) {
        if (failNextCopy) {
            failNextCopy = false
            throw RuntimeException("copyPixelsFromBuffer forced failure (stub)")
        }
        if (failCopyAlways) throw RuntimeException("copyPixelsFromBuffer always fails (stub)")
        if (raster == null) throw IllegalStateException("recycled (stub)")
        val need = width * height * 4
        if (buffer.remaining() < need) {
            // 真机在这里抛 Buffer not large enough for pixels；桩同样抛，语义取字节数。
            throw BufferOverflowException()
        }
        val r = raster!!
        var i = 0
        val off = buffer.position()
        val base = buffer.arrayOffset()
        val n = width * height
        while (i < n) {
            val p = base + off + i * 4
            // 括号必须写全：Kotlin 的 shl / or 都是 infix，同优先级、左结合，
            // `a shl 24 or b shl 16` 会被算成 ((a shl 24) or b) shl 16。
            val blue = buffer.get(p).toInt() and 0xFF
            val green = buffer.get(p + 1).toInt() and 0xFF
            val red = buffer.get(p + 2).toInt() and 0xFF
            val alpha = buffer.get(p + 3).toInt() and 0xFF
            r[i] = (alpha shl 24) or (red shl 16) or (green shl 8) or blue
            i++
        }
        buffer.position(off + need)
    }

    // 内部用：把 dst 矩形区填成 fill 色（drawColor）。
    internal fun fillAll(color: Int) = fill(color)

    // 内部用：查询有没有像素存在（drawTo 之后用来判空）。
    internal fun rasterOrNull(): IntArray? = raster

    // 内部用：拆出来的 BGRA 字节序常量说明——每个像素在缓冲里是
    // [B, G, R, A]，小端读作 0xAARRGGBB。
    companion object {
        // 置 true 时下一次 copyPixelsFromBuffer 抛异常；由测试设置。
        @JvmStatic
        var failNextCopy = false

        @JvmStatic
        var failCopyAlways = false

        // 置 true 时下一次 createBitmap 抛 OutOfMemoryError；由测试设置。
        @JvmStatic
        var failNextCreate = false

        @JvmStatic
        var failCreateAlways = false

        fun createBitmap(w: Int, h: Int, cfg: Config): Bitmap {
            if (failNextCreate) {
                failNextCreate = false
                throw OutOfMemoryError("createBitmap forced failure (stub)")
            }
            if (failCreateAlways) throw OutOfMemoryError("createBitmap always fails (stub)")
            if (w <= 0 || h <= 0) throw IllegalArgumentException("width and height must be > 0")
            Rec.creates++
            return Bitmap(w, h, cfg, IntArray(w * h))
        }
    }
}
