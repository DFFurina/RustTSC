package android.graphics

// android.graphics.Rect 桩：FrameView.fit() / drawTo 用到的那几个成员。
class Rect(var left: Int = 0, var top: Int = 0, var right: Int = 0, var bottom: Int = 0) {
    val width: Int get() = right - left
    val height: Int get() = bottom - top

    fun width(): Int = right - left
    fun height(): Int = bottom - top
    fun isEmpty(): Boolean = right <= left || bottom <= top

    fun set(l: Int, t: Int, r: Int, b: Int) {
        left = l
        top = t
        right = r
        bottom = b
    }

    override fun toString(): String = "Rect($left, $top, $right, $bottom)"
}
