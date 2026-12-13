package android.graphics

// android.graphics.Canvas 桩：所有绘制都落到它绑定的那块真 Bitmap 上，画完可以读回像素。
//
// 记录：每次 drawBitmap 都会往 Rec.draws 里记一行 "src=..->dst=.."，
// 用来断言「源矩形 / 目标矩形 / 调了几次」。
//
// 简化：这里只支持「目标矩形与源矩形逐一对应」的像素拷贝（缩放要真机才有意义，
// 测试里 dest 恒等于源尺寸）。dest 与源尺寸不同时按最近邻取，不做质量模拟。
class Canvas(val target: Bitmap) {
    val width: Int get() = target.width
    val height: Int get() = target.height

    // 与真机一致：source 为 null 表示整块；dst 为 null 表示 (0,0) 起、源尺寸。
    fun drawBitmap(bmp: Bitmap, source: Rect?, dest: Rect?, paint: Paint?) {
        val dst = dest ?: Rect(0, 0, bmp.width, bmp.height)
        blit(bmp, source, dst)
    }

    // 真机有 (bitmap, left, top, paint) 这个重载（FrameStore.blit 用的就是它）：
    // 源是整块，目标是 (left, top) 起、源尺寸。
    fun drawBitmap(bmp: Bitmap, left: Float, top: Float, paint: Paint?) {
        blit(bmp, null, Rect(left.toInt(), top.toInt(), left.toInt() + bmp.width, top.toInt() + bmp.height))
    }

    fun drawBitmap(bmp: Bitmap, left: Int, top: Int, paint: Paint?) {
        blit(bmp, null, Rect(left, top, left + bmp.width, top + bmp.height))
    }

    fun drawBitmap(bmp: Bitmap, source: Rect?, left: Float, top: Float, paint: Paint?) {
        val sw = source?.width() ?: bmp.width
        val sh = source?.height() ?: bmp.height
        blit(bmp, source, Rect(left.toInt(), top.toInt(), left.toInt() + sw, top.toInt() + sh))
    }

    private fun blit(bmp: Bitmap, source: Rect?, dst: Rect) {
        val sx = source?.left ?: 0
        val sy = source?.top ?: 0
        val sw = source?.width() ?: bmp.width
        val sh = source?.height() ?: bmp.height
        Rec.draws.add("src=($sx,$sy,${sx + sw},${sy + sh})->dst=(${dst.left},${dst.top},${dst.right},${dst.bottom})")
        if (sw <= 0 || sh <= 0) return
        val dw = dst.width()
        val dh = dst.height()
        if (dw <= 0 || dh <= 0) return
        // 逐像素直拷（缩放按最近邻）。
        //
        // 为什么不做 alpha 混合：真机上「32 位源 Bitmap 画进不透明的目标」走的是
        // 拷贝路径，像素原样落上去，不做 src-over。被测代码本来就是这么用的
        // （ARGB_8888 的 tile 画进 ARGB_8888 的帧缓冲），所以这里必须直拷。
        // 一开始按 src-over 混，结果 alpha 不为 255 的源被混出偏色、alpha 为 0 的源
        // 干脆被当成透明丢掉 —— 那是桩自己的 bug，会让产品断言全部失去意义。
        for (yy in 0 until dh) {
            val syy = sy + (yy.toLong() * sh / dh).toInt()
            for (xx in 0 until dw) {
                val sxx = sx + (xx.toLong() * sw / dw).toInt()
                target.setPixelAt(dst.left + xx, dst.top + yy, bmp.pixelAt(sxx, syy))
            }
        }
    }

    fun drawColor(color: Int) {
        Rec.fills++
        target.fillAll(color)
    }
}
