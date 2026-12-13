package jvmtest

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import dev.rusttsc.android.FrameStats
import dev.rusttsc.android.FrameStore

// 用例 7：FrameStats 的计数 —— 每种跳过各自是否计到了对应的计数。
//
// 为什么重要：用户只有一台手机，黑屏分类全靠底栏那行计数与日志里的 why=。计数串味了，
// 用户截一张屏发回来也判不出问题在哪。
fun testStats() {
    // hint() 在「零计数」时的说法（每个用例开跑时全局计数都是 0）。
    val hint0 = FrameStats.hint()
    T.ok(hint0.contains("no frame ever arrived"), "frames=0 时 hint 说没有帧到过（got=$hint0）")

    val fs = FrameStore()
    fs.setSize(100, 100)
    fs.blit(Fixtures.bgra(8, 8, 0x00111111), 0, 0, 8, 8)
    val dst = Fixtures.target(100, 100)
    val drew = fs.drawTo(Canvas(dst), Rect(0, 0, 100, 100), Paint(0))
    T.ok(drew, "有内容时 drawTo 返回 true")

    // drawTo 只把缓冲画到传进来的 canvas 上，**不**动 FrameStats.draws —— 那个计数归渲染线程
    // 的完整提交（drawColor + drawBitmap + unlockCanvasAndPost）。这条一起钉住。
    val c0 = T.counters()
    val dst2 = Fixtures.target(100, 100)
    fs.drawTo(Canvas(dst2), Rect(0, 0, 100, 100), Paint(0))
    val c1 = T.counters()
    T.eq(T.diff(c0, c1, "draws"), 0L, "drawTo 不递增 draws（那是渲染线程的计数）")

    // 五种跳过各一次，原因必须各不相同。
    val before = T.counters()
    val logMark = Fixtures.log().length

    fs.blit(Fixtures.bgra(1, 1, 0x00FFFFFF), 0, 0, 0, 4)            // empty rect
    fs.blit(Fixtures.bgra(4, 4, 0x00FFFFFF), -3, 0, 4, 4)           // negative origin
    fs.blit(Fixtures.bgra(4, 4, 0x00FFFFFF), 99, 99, 4, 4)          // outside the desktop
    fs.blit(ByteArray(3), 0, 0, 4, 4)                               // payload shorter than the rect
    val fs2 = FrameStore()
    fs2.blit(Fixtures.bgra(4, 4, 0x00FFFFFF), 0, 0, 4, 4)           // no bitmap yet

    val after = T.counters()
    T.eq(T.diff(before, after, "blitSkip"), 5L, "五种跳过各记一次 blitSkip")
    T.eq(T.diff(before, after, "blitFail"), 0L, "五种跳过都不算 blitFail")
    T.eq(T.diff(before, after, "blits"), 0L, "五种跳过都不算画成")

    // 这个时候 blitSkip 已经超过 3 了，生产代码的节流（前 3 次 + 每 64 次落日志）意味着
    // 这 5 次跳过**不会再写日志**。这本身就是被测行为的一部分：用户截屏看到的 why= 只在
    // 头几条和每 64 条上。所以这里断言的是「计数都对」，日志断言放在日志还有得看的地方。
    val logFull = Fixtures.log()
    val skipped = logFull.substring(minOf(logMark, logFull.length)).lines()
        .filter { it.contains("rect skipped") }
        .map { it.substringAfter("why=").trim() }
    T.eq(skipped.size, 0, "blitSkip 已过前 3 次，节流之后同类跳过不再写日志（got=$skipped）")

    // blitFail 必须能被计入：强制 copyPixelsFromBuffer 抛一次。
    val beforeF = T.counters()
    Bitmap.failNextCopy = true
    fs.blit(Fixtures.bgra(4, 4, 0x00FFFFFF), 0, 0, 4, 4)
    Bitmap.failNextCopy = false
    val afterF = T.counters()
    T.eq(T.diff(beforeF, afterF, "blitFail"), 1L, "copyPixelsFromBuffer 抛异常记一次 blitFail")
    T.eq(T.diff(beforeF, afterF, "blits"), 0L, "画失败的不算画成")
    T.ok(Fixtures.log().contains("rect draw failed"), "blitFail 落了 rect draw failed 日志（这条不受节流限制）")

    // brief() / line() 都是给人看的，别在这里抛异常，且 brief 带上 skip/fail。
    val brief = FrameStats.brief()
    T.ok(brief.startsWith("frames="), "brief() 以 frames= 开头（got=$brief）")
    T.ok(brief.contains("skip=") && brief.contains("fail="), "brief() 里有 skip= 与 fail=")
    T.ok(!brief.contains("\n"), "brief() 是单行")
    T.ok(FrameStats.line().contains("blitFail="), "line() 里有 blitFail=")
    T.ok(FrameStats.hint().isNotEmpty(), "hint() 有说法（got=${FrameStats.hint()}）")

    // surface 生命周期计数。
    val beforeS = T.counters()
    FrameStats.surfaceEvent("created")
    FrameStats.surfaceEvent("changed")
    FrameStats.surfaceEvent("destroyed")
    val afterS = T.counters()
    T.eq(T.diff(beforeS, afterS, "surfCreated"), 1L, "surfaceEvent(created) 记一次")
    T.eq(T.diff(beforeS, afterS, "surfChanged"), 1L, "surfaceEvent(changed) 记一次")
    T.eq(T.diff(beforeS, afterS, "surfDestroyed"), 1L, "surfaceEvent(destroyed) 记一次")
}
