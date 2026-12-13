package android.graphics

// 桩的调用记录：JVM 上跑 FrameStore 时用它断言「Canvas 被画了几次、源/目标矩形是什么」。
// 被测代码不碰这个对象，只有测试读它。
object Rec {
    // 每次 (bitmap, src, dst) 一组；src 为 null 表示整块。
    val draws = ArrayList<String>()
    // createBitmap 的调用次数（含 tile）。
    var creates = 0
    // drawColor 的调用次数。
    var fills = 0

    fun reset() {
        draws.clear()
        creates = 0
        fills = 0
    }
}
