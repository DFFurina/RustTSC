package android.graphics

// android.graphics.Paint 桩：FrameStore 只把 Paint 透传给 drawBitmap，所以这里只留常量。
class Paint(flags: Int = 0) {
    // 由 flags 换算的缩放开关；drawTo 的 dest 与源同尺寸时不生效。
    val filterBitmap: Boolean = (flags and FILTER_BITMAP_FLAG) != 0

    companion object {
        const val FILTER_BITMAP_FLAG = 0x02
    }
}
