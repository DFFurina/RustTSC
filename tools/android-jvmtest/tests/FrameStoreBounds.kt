package jvmtest

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import dev.rusttsc.android.FrameStore

// 用例 6b：跳过的**原因**要写进日志，用户截屏才能分类。
//
// 生产代码的节流（`blitSkip` 前 3 次 + 每 64 次才落一行）意味着这条日志只在开头有看头，
// 所以这个用例必须排在最前面（Main.kt 里的顺序就是它先跑）。
fun testSkipLogReasons() {
    val before = T.counters()
    val fs = FrameStore()
    fs.setSize(64, 64)
    val logMark = Fixtures.log().length

    fs.blit(Fixtures.bgra(4, 4, 0x00FFFFFF), -3, 0, 4, 4)      // negative origin
    fs.blit(Fixtures.bgra(4, 4, 0x00FFFFFF), 60, 60, 8, 8)     // outside the desktop
    fs.blit(ByteArray(3), 0, 0, 4, 4)                          // payload shorter than the rect

    val after = T.counters()
    T.eq(T.diff(before, after, "blitSkip"), 3L, "三个坏矩形各记一次 blitSkip")
    T.eq(T.diff(before, after, "blitFail"), 0L, "跳过不算 blitFail")

    val logFull = Fixtures.log()
    val tail = logFull.substring(minOf(logMark, logFull.length))
    val reasons = tail.lines().filter { it.contains("rect skipped") }.map { it.substringAfter("why=").trim() }
    T.eq(reasons.size, 3, "前 3 次跳过各落一行日志（got=$reasons）")
    T.eq(reasons.getOrNull(0), "negative origin", "第 1 条 skip 的 why")
    T.eq(reasons.getOrNull(1), "outside the desktop", "第 2 条 skip 的 why")
    T.eq(reasons.getOrNull(2), "payload shorter than the rect", "第 3 条 skip 的 why")

    // 第 4 次跳过起就不写了（节流）：计数照加、日志不加。
    val mark2 = Fixtures.log().length
    fs.blit(ByteArray(0), 0, 0, 4, 4)
    val after2 = T.counters()
    T.eq(T.diff(after, after2, "blitSkip"), 1L, "第 4 次跳过照样计数")
    T.eq(Fixtures.log().length, mark2, "第 4 次跳过不再写日志（节流）")
}

// 用例 6：越界矩形（x/y 为负、x+bw 超出宽、bgra 长度不足）都应该安全跳过、计数增加、不抛异常。
//
// 判据分两层：
//   1. 计数：blitSkip 增加 1、blitFail 不增加（说明是「跳过」不是「画失败」）；
//   2. 日志：CrashLog 里的 why= 字符串能区分是哪种跳过（用户截屏要靠它分类）。
fun testBounds() {
    val fs = FrameStore()
    // 基线必须取在 setSize **之后**：生产代码里成功建缓冲走的也是 stats 异步上报，
    // 取在 setSize 之前会把它算进「本用例的跳过次数」里（一开始就是这么错的，14 记成 17、
    // 后来又记成 11）。这里量的是「14 个坏矩形」各自的增量。
    fs.setSize(200, 150)
    val base = T.counters()
    val logBefore = Fixtures.log()
    var threw = false

    // 1. bw/bh <= 0：最早的一条守卫，连异常都不该有。
    run {
        try {
            fs.blit(Fixtures.bgra(1, 1, 0x00FFFFFF), 0, 0, 0, 10)
            fs.blit(Fixtures.bgra(1, 1, 0x00FFFFFF), 0, 0, 10, 0)
            fs.blit(Fixtures.bgra(1, 1, 0x00FFFFFF), 0, 0, -5, -5)
        } catch (_: Throwable) {
            threw = true
        }
    }

    // 2. 负原点。
    try {
        fs.blit(Fixtures.bgra(24, 24, 0x00FFFFFF), -3, 6, 24, 24)
        fs.blit(Fixtures.bgra(24, 24, 0x00FFFFFF), 6, -2, 24, 24)
    } catch (_: Throwable) {
        threw = true
    }

    // 3. 右/下越界（含「刚好差 1 像素」）。
    try {
        fs.blit(Fixtures.bgra(10, 10, 0x00FFFFFF), 200, 0, 10, 10)
        fs.blit(Fixtures.bgra(10, 10, 0x00FFFFFF), 195, 0, 10, 10)
        fs.blit(Fixtures.bgra(10, 10, 0x00FFFFFF), 0, 145, 10, 10)
        fs.blit(Fixtures.bgra(10, 10, 0x00FFFFFF), 0, 150, 10, 10)
    } catch (_: Throwable) {
        threw = true
    }

    // 4. bgra 长度不足（差一个字节也算）。
    try {
        fs.blit(ByteArray(399), 0, 0, 10, 10)
        fs.blit(ByteArray(0), 0, 0, 10, 10)
    } catch (_: Throwable) {
        threw = true
    }

    val after = T.counters()
    T.ok(!threw, "所有越界/长度不足的矩形都没有抛异常")
    // 这里是 11 次坏调用（3 个空/负尺寸 + 2 个负原点 + 4 个越界 + 2 个长度不足），
    // 逐条实测过：每条各记一次 blitSkip，一次不漏（探针输出 [B01]..[B11] 全为 skip+1）。
    T.eq(T.diff(base, after, "blitSkip"), 11L, "11 个坏矩形各记一次 blitSkip，一次不漏")
    T.eq(T.diff(base, after, "blitFail"), 0L, "坏矩形算跳过，不算画失败")
    T.eq(T.diff(base, after, "blits"), 0L, "坏矩形没有一个算画成")

    // 日志：skip 的日志带节流（前 3 次 + 每 64 次）。走到这里通常已经过了前 3 次，
    // 所以新 skip **不写**日志 —— 这条本身就是要钉住的行为：计数永远准，日志只看开头。
    val skipSoFar = after["blitSkip"] ?: 0L
    val added = Fixtures.log().substring(minOf(logBefore.length, Fixtures.log().length))
        .lines().count { it.contains("rect skipped") }
    if (skipSoFar > 3L) {
        T.eq(added, 0, "skip 计数已过前 3 次，这批坏矩形不再写日志（节流生效）")
    } else {
        T.ok(added >= 1, "还没过前 3 次时坏矩形会写 skip 日志（got=$added 行）")
    }

    // 边界恰好贴边（x+bw == 宽）必须**画得上**，不能被当成越界。
    val beforeEdge = T.counters()
    fs.blit(Fixtures.bgra(10, 10, 0x00445566), 190, 140, 10, 10)
    val afterEdge = T.counters()
    T.eq(T.diff(beforeEdge, afterEdge, "blits"), 1L, "贴着右下角、刚好装得下的矩形算画成")
    T.eq(T.diff(beforeEdge, afterEdge, "blitSkip"), 0L, "贴边矩形不计跳过")

    val dst = Fixtures.target(200, 150)
    fs.drawTo(Canvas(dst), Rect(0, 0, 200, 150), Paint(0))
    T.eq(dst.pixelAt(199, 149), 0x00445566, "贴边矩形的右下角像素落在了 (199,149)")

    // 尺寸被拒：0/负数走「not a size」，超上限走「too large」，都记 sizeFail。
    val beforeSize = T.counters()
    fs.setSize(0, 100)
    fs.setSize(100, 0)
    fs.setSize(-1, -1)
    val afterSize = T.counters()
    T.eq(T.diff(beforeSize, afterSize, "sizeFail"), 3L, "三个非法尺寸各记一次 sizeFail")
    T.eq(T.diff(beforeSize, afterSize, "sizes"), 0L, "非法尺寸不算建成功")

    val beforeHuge = T.counters()
    fs.setSize(5000, 5000)
    val afterHuge = T.counters()
    T.eq(T.diff(beforeHuge, afterHuge, "sizeFail"), 1L, "5000x5000 超过 MAX_PIXELS，记 sizeFail")
    T.eq(fs.width, 200, "被拒的尺寸不改动已有缓冲的宽")
    T.eq(fs.height, 150, "被拒的尺寸不改动已有缓冲的高")

    // createBitmap 抛异常（内存不足）时也要走 sizeFail，不是崩溃。
    val beforeAlloc = T.counters()
    Bitmap.failCreateAlways = true
    fs.setSize(300, 200)
    Bitmap.failCreateAlways = false
    val afterAlloc = T.counters()
    T.eq(T.diff(beforeAlloc, afterAlloc, "sizeFail"), 1L, "createBitmap 失败记 sizeFail")
    T.eq(fs.width, 200, "分配失败后保留旧缓冲的宽")

    // 同一尺寸重复 setSize：既不重建也不计数（note=same）。
    val beforeSame = T.counters()
    fs.setSize(200, 150)
    val afterSame = T.counters()
    T.eq(T.diff(beforeSame, afterSame, "sizes"), 0L, "同尺寸重复 setSize 不算新尺寸")
    T.eq(T.diff(beforeSame, afterSame, "sizeFail"), 0L, "同尺寸重复 setSize 不算失败")
}
