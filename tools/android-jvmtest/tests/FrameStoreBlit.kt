package jvmtest

import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rec
import android.graphics.Rect
import dev.rusttsc.android.FrameStore

// 用的都是不透明的 ARGB（最高位不置，免得 Kotlin 的 Int 字面量写成负数看不清）。
private const val C1 = 0x00FF0000
private const val C2 = 0x0000FF00
private const val C3 = 0x000000FF

private fun drawCount(): Int = Rec.draws.size

// 用例 1：setSize 之后 blit 多个互不重叠的矩形，drawTo 应该看到**所有**矩形都在同一块 bitmap 上。
//
// 这是上一轮那个 bug 的回归测试：旧实现每个矩形都翻转缓冲，同一屏的两个矩形会落进两块
// Bitmap，渲染线程只能看到其中一块 → 大面积黑。旧实现下本用例必失败（第二个矩形画到另一块
// Bitmap 上，drawTo 只画得到其中一块）。
fun testBlitAllRectsSameBitmap() {
    val fs = FrameStore()
    val before = T.counters()
    fs.setSize(1024, 768)
    T.eq(fs.width, 1024, "setSize 之后 width")
    T.eq(fs.height, 768, "setSize 之后 height")
    T.ok(fs.hasFrame, "setSize 之后 hasFrame")
    val afterSize = T.counters()
    T.eq(T.diff(before, afterSize, "sizes"), 1L, "setSize 成功记一次 sizes")
    T.eq(T.diff(before, afterSize, "sizeFail"), 0L, "setSize 成功不记 sizeFail")

    // 两个矩形隔得很远：一个在左上，一个在右下，中间大片空白。
    val r1 = (0 to 0) to (32 to 32)
    val r2 = (900 to 700) to (48 to 24)
    fs.blit(Fixtures.bgra(r1.second.first, r1.second.second, C1), r1.first.first, r1.first.second, r1.second.first, r1.second.second)
    fs.blit(Fixtures.bgra(r2.second.first, r2.second.second, C2), r2.first.first, r2.first.second, r2.second.first, r2.second.second)

    val afterBlit = T.counters()
    T.eq(T.diff(afterSize, afterBlit, "blits"), 2L, "两个矩形都落进了缓冲")
    T.eq(T.diff(afterSize, afterBlit, "blitSkip"), 0L, "没有矩形被跳过")
    T.eq(T.diff(afterSize, afterBlit, "blitFail"), 0L, "没有矩形画失败")

    // 画到一块干净的目标画布上：两个位置的颜色都必须对。
    val dst = Fixtures.target(1024, 768)
    val ok = fs.drawTo(Canvas(dst), Rect(0, 0, 1024, 768), Paint(Paint.FILTER_BITMAP_FLAG))
    T.ok(ok, "drawTo 返回 true（有内容）")
    T.eq(dst.pixelAt(10, 10), C1, "矩形 1 内部 (10,10) 的颜色")
    T.eq(dst.pixelAt(920, 710), C2, "矩形 2 内部 (920,710) 的颜色")
    // 关键点：两次 drawTo 画的是**同一块** Bitmap（单缓冲）。旧实现每次翻转，这里会变两次。
    val d1 = drawCount()
    val dst2 = Fixtures.target(1024, 768)
    fs.drawTo(Canvas(dst2), Rect(0, 0, 1024, 768), Paint(0))
    T.eq(drawCount() - d1, 1, "drawTo 记一次 Canvas.drawBitmap")
    T.eq(dst2.pixelAt(10, 10), C1, "第二次 drawTo 里矩形 1 还在")
    T.eq(dst2.pixelAt(920, 710), C2, "第二次 drawTo 里矩形 2 还在")
}

// 用例 2：ensureTile 的复用规则 —— 先来大矩形（400x300），再来小矩形（100x50），小矩形也要画上。
//
// 旧实现复用一块**更大**的 tile，缓冲只填到当前矩形大小，copyPixelsFromBuffer 抛
// "Buffer not large enough for pixels"，异常被宽 catch 吃掉 → 那个矩形整块丢失。
fun testTileShrink() {
    val fs = FrameStore()
    Rec.reset()
    fs.setSize(1024, 768)
    val base = T.counters()

    // 先大后小：这条顺序正是旧实现丢块的地方。
    fs.blit(Fixtures.bgra(400, 300, C1), 0, 0, 400, 300)
    val afterBig = T.counters()
    T.eq(T.diff(base, afterBig, "blits"), 1L, "400x300 落了进去")
    val createsAfterBig = Rec.creates

    fs.blit(Fixtures.bgra(100, 50, C2), 500, 400, 100, 50)
    val afterSmall = T.counters()
    T.eq(T.diff(afterBig, afterSmall, "blits"), 1L, "400x300 之后来的 100x50 也落了进去")
    T.eq(T.diff(base, afterSmall, "blitFail"), 0L, "两次都没有 blitFail（旧实现这里会抛）")
    T.eq(T.diff(base, afterSmall, "blitSkip"), 0L, "两次都没有跳过")
    T.ok(Rec.creates > createsAfterBig, "尺寸变小后新建了 tile（不是复用更大的那块）")

    // 回到大一点的矩形：tile 又被换掉一次，同样必须画上。
    // （注意方向：`tileBuf` 只在尺寸不变时才复用；尺寸变大时新建后面更大的那块，
    //  所以真正会踩「缓冲比 bitmap 小」的是从大换到小的那一步。）
    fs.blit(Fixtures.bgra(200, 200, C3), 700, 500, 200, 200)
    val afterBack = T.counters()
    T.eq(T.diff(afterSmall, afterBack, "blits"), 1L, "100x50 之后来的 200x200 也落了进去")
    T.eq(T.diff(base, afterBack, "blitFail"), 0L, "三种尺寸都没有 blitFail")

    // 再补一个 100x50：尺寸和当前 tile（这时是 200x200）不同，所以要新建一块，
    // 但这一次的**缓冲必然装得下自己那块 bitmap**（旧实现是复用更大那块、缓冲没跟上）。
    val createsBeforeReuse = Rec.creates
    fs.blit(Fixtures.bgra(100, 50, C2), 600, 100, 100, 50)
    val afterReuse = T.counters()
    T.eq(T.diff(afterBack, afterReuse, "blits"), 1L, "换回 100x50 的那次也落了进去")
    T.eq(T.diff(afterBack, afterReuse, "blitFail"), 0L, "换尺寸没有 blitFail")
    T.ok(Rec.creates - createsBeforeReuse >= 1, "tile 尺寸不同就新建（不复用更大的那块）")

    // 紧接着再来一个同尺寸的 100x50：这次必须复用，不再新建。
    val createsBeforeSame = Rec.creates
    fs.blit(Fixtures.bgra(100, 50, C3), 300, 60, 100, 50)
    val afterSame = T.counters()
    T.eq(T.diff(afterReuse, afterSame, "blits"), 1L, "同尺寸的下一块也落了进去")
    T.eq(Rec.creates - createsBeforeSame, 0, "尺寸完全相同的矩形复用 tile，不新建 Bitmap")

    // 四块内容都要能在同一块缓冲里看到。
    val dst = Fixtures.target(1024, 768)
    fs.drawTo(Canvas(dst), Rect(0, 0, 1024, 768), Paint(0))
    T.eq(dst.pixelAt(200, 150), C1, "大矩形内部 (200,150) 的颜色")
    T.eq(dst.pixelAt(550, 425), C2, "小矩形内部 (550,425) 的颜色")
    T.eq(dst.pixelAt(800, 600), C3, "中等矩形内部 (800,600) 的颜色")
    T.eq(dst.pixelAt(650, 125), C2, "复用 tile 那次的小矩形内部 (650,125) 的颜色")
    T.eq(dst.pixelAt(700, 700), 0, "大矩形与小矩形之外还是空的（像素没被挪位）")
}

// 用例 5：clear() 之后 hasFrame=false，再 blit 不崩（缓冲为 null 时直接返回）。
fun testClear() {
    val fs = FrameStore()
    fs.setSize(640, 480)
    fs.blit(Fixtures.bgra(16, 16, C1), 0, 0, 16, 16)
    T.ok(fs.hasFrame, "blit 之后 hasFrame")

    fs.clear()
    T.ok(!fs.hasFrame, "clear 之后 hasFrame == false")
    T.eq(fs.width, 0, "clear 之后 width == 0")
    T.eq(fs.height, 0, "clear 之后 height == 0")
    val before = T.counters()
    var threw = false
    try {
        fs.blit(Fixtures.bgra(16, 16, C1), 0, 0, 16, 16)
    } catch (_: Throwable) {
        threw = true
    }
    val after = T.counters()
    T.ok(!threw, "clear 之后 blit 不抛异常")
    T.eq(T.diff(before, after, "blitSkip"), 1L, "清空后的矩形记一次 blitSkip")
    T.eq(T.diff(before, after, "blitFail"), 0L, "清空后的矩形不算 blitFail")
    T.ok(!fs.hasFrame, "清空后再 blit 也不会变回有内容")

    // requestRepaint 与 clear 都会递增 serial（渲染线程靠它醒一次）。
    val s0 = fs.frameSerial()
    fs.clear()
    val s1 = fs.frameSerial()
    T.ok(s1 > s0, "clear 递增 serial")
    fs.requestRepaint()
    T.ok(fs.frameSerial() > s1, "requestRepaint 递增 serial")
}
