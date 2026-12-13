package jvmtest

import android.graphics.Bitmap
import android.graphics.Rect
import java.nio.ByteBuffer
import java.nio.ByteBuffer.allocate
import java.nio.BufferOverflowException

// 桩自检：先把「桩本身对不对」钉住，后面那些像素断言才有意义。
//
// 覆盖：BGRA 字节 → ARGB 像素的映射、copyPixelsFromBuffer 的长度约束、drawBitmap 的矩形拷贝。
fun testStubSelfCheck() {
    // 1. BGRA → ARGB：0x11223344 应该是 a=0x11 r=0x22 g=0x33 b=0x44。
    run {
        val b = Bitmap.createBitmap(2, 2, Bitmap.Config.ARGB_8888)
        val buf = allocate(16)
        buf.put(Fixtures.bgra(2, 2, 0x11223344))
        buf.flip()
        b.copyPixelsFromBuffer(buf)
        T.eq(b.pixelAt(0, 0), 0x11223344, "2x2 全块拷进来后 (0,0) 的颜色")
        T.eq(b.pixelAt(1, 1), 0x11223344, "2x2 全块拷进来后 (1,1) 的颜色")
    }

    // 2. 缓冲不足必须抛（真机的 "Buffer not large enough for pixels"）。
    run {
        val b = Bitmap.createBitmap(4, 4, Bitmap.Config.ARGB_8888)
        val buf = allocate(8)
        var threw = false
        try {
            b.copyPixelsFromBuffer(buf)
        } catch (_: BufferOverflowException) {
            threw = true
        }
        T.ok(threw, "缓冲只有 8 字节、bitmap 要 64 字节时 copyPixelsFromBuffer 抛异常")
    }

    // 3. drawBitmap：整块（source=null）拷到目标左上角。
    run {
        val src = Bitmap.createBitmap(2, 2, Bitmap.Config.ARGB_8888)
        val buf = allocate(16)
        buf.put(Fixtures.bgra(2, 2, 0xAABBCCDD.toInt()))
        buf.flip()
        src.copyPixelsFromBuffer(buf)
        val dst = Bitmap.createBitmap(4, 4, Bitmap.Config.ARGB_8888)
        android.graphics.Canvas(dst).drawBitmap(src, null, Rect(1, 1, 3, 3), null)
        T.eq(dst.pixelAt(1, 1), 0xAABBCCDD.toInt(), "drawBitmap 后目标 (1,1)")
        T.eq(dst.pixelAt(2, 2), 0xAABBCCDD.toInt(), "drawBitmap 后目标 (2,2)")
        T.eq(dst.pixelAt(0, 0), 0, "源之外的区域没被写")
    }

    // 4. createBitmap(w<=0) 抛（setSize 的尺寸守卫靠这个）。
    run {
        var threw = false
        try {
            Bitmap.createBitmap(0, 10, Bitmap.Config.ARGB_8888)
        } catch (_: Throwable) {
            threw = true
        }
        T.ok(threw, "createBitmap(0,10) 抛异常")
    }
}
