package jvmtest

import android.view.FakeSurfaceHolder
import dev.rusttsc.android.FrameStats
import dev.rusttsc.android.FrameStore

private fun waitLocks(h: FakeSurfaceHolder, over: Int, ms: Long = 3000): Boolean {
    val t0 = System.currentTimeMillis()
    while (System.currentTimeMillis() - t0 < ms) {
        if (h.lockCount > over) return true
        Thread.sleep(10)
    }
    return false
}

// 用例 9：FrameView 里 FrameStore 之外的几个纯计算与生命周期入口。
//
// 这些是「黑屏但计数不报警」时最容易被怀疑的地方：视口算空了（emptyFit）、surface 重建后
// 没要求重画（noFrame）、lockCanvas 失败后线程自己退出（永久黑屏）。
fun testViewSizeAndLifecycle() {
    // --- fit() 的等比居中：竖屏视口放横屏桌面，上下留黑边 ---
    val (v, holder) = Fixtures.view(200, 600)
    T.eq(v.width, 200, "视口宽")
    T.eq(v.height, 600, "视口高")
    v.frames.setSize(1024, 768)
    val r = v.fit()
    // scale = min(200/1024, 600/768) = min(0.195, 0.781) = 0.195 → cw=200, ch=150
    T.eq(r.width(), 200, "fit() 的宽按较小的那个比例算")
    T.eq(r.height(), 150, "fit() 的高按同一个比例算（等比）")
    T.eq(r.left, 0, "fit() 水平居中 left")
    T.eq(r.top, 225, "fit() 垂直居中 top = (600-150)/2")

    // 视口坐标 → 桌面坐标的换算与夹取。
    val mid = v.toDesktop(100f, 300f)
    T.eq(mid.first, 512, "内容矩形中心 → 桌面 x 中心")
    T.eq(mid.second, 384, "内容矩形中心 → 桌面 y 中心")
    val clampLo = v.toDesktop(-999f, -999f)
    T.eq(clampLo.first, 0, "视口左上角之外夹到 x=0")
    T.eq(clampLo.second, 0, "视口左上角之外夹到 y=0")
    val clampHi = v.toDesktop(9_999f, 9_999f)
    T.eq(clampHi.first, 1023, "视口右下角之外夹到 x=宽-1")
    T.eq(clampHi.second, 767, "视口右下角之外夹到 y=高-1")

    // --- 还没有桌面尺寸时不能算出负矩形（fit() 会返回整个视口，不是空的）---
    val (v0, _) = Fixtures.view(200, 600)
    val rz = v0.fit()
    T.eq(rz.left, 0, "没有帧时 fit() 退回 (0,0,vw,vh)：left")
    T.eq(rz.top, 0, "没有帧时 fit() 退回：top")
    T.eq(rz.width(), 200, "没有帧时 fit() 退回：width")
    val z0 = v0.toDesktop(50f, 50f)
    T.eq(z0.first, 0, "没有帧时 toDesktop 回 0")
    T.eq(z0.second, 0, "没有帧时 toDesktop 回 0")
    T.eq(v0.desktopCenter().first, 0, "没有帧时 desktopCenter 回 0")

    // --- 渲染线程：surface 锁不到时不许自己退出（退出了就是永久黑屏）---
    val (v1, h1) = Fixtures.view(300, 200)
    v1.frames.setSize(300, 200)
    h1.lockThrows = true
    h1.fireCreated()
    val lockBefore = T.counters()
    T.ok(waitLocks(h1, 0), "lockCanvas 抛异常后线程仍在重试（lockCount=${h1.lockCount}）")
    T.eq(T.diff(lockBefore, T.counters(), "threadExits"), 0L, "lockCanvas 失败不让渲染线程退出")
    T.ok(T.diff(lockBefore, T.counters(), "lockFail") >= 1L, "lockCanvas 失败记了 lockFail")
    h1.lockThrows = false
    h1.lockReturnsNull = true
    val locksNow = h1.lockCount
    T.ok(waitLocks(h1, locksNow), "lockCanvas 返回 null 时也继续重试")
    T.ok(T.diff(lockBefore, T.counters(), "threadExits") == 0L, "lockCanvas 返回 null 也不退出线程")
    h1.lockReturnsNull = false

    // 恢复后要能真的画上。
    v1.frames.blit(Fixtures.bgra(300, 200, 0x00224466), 0, 0, 300, 200)
    val t0 = System.currentTimeMillis()
    while (h1.pixelAt(150, 100) != 0x00224466 && System.currentTimeMillis() - t0 < 3000) Thread.sleep(10)
    T.eq(h1.pixelAt(150, 100), 0x00224466, "lock 恢复后把内容画上了")

    // --- surfaceChanged 要要求重画一次（静态桌面下服务端不会发新帧）---
    val serialBefore = v1.frames.frameSerial()
    h1.fireChanged()
    T.ok(v1.frames.frameSerial() > serialBefore, "surfaceChanged 递增 serial（要求重画）")

    // --- 视口尺寸为 0：fit() 算出空矩形 → emptyFit 计数（真机上就是布局还没量出来）---
    val v3Before = T.counters()
    val (v3, h3) = Fixtures.view(0, 0)
    v3.frames.setSize(100, 100)
    v3.frames.blit(Fixtures.bgra(100, 100, 0x00112233), 0, 0, 100, 100)
    h3.fireCreated()
    val t3 = System.currentTimeMillis()
    while (T.diff(v3Before, T.counters(), "emptyFit") < 1L && System.currentTimeMillis() - t3 < 3000) Thread.sleep(10)
    T.ok(T.diff(v3Before, T.counters(), "emptyFit") >= 1L, "视口为 0 时记 emptyFit（不是崩溃）")
    h3.fireDestroyed()

    // --- 没有内容时：noFrame 计数 + 不崩 ---
    val v2Before = T.counters()
    val (v2, h2) = Fixtures.view(100, 100)
    h2.fireCreated()
    val t1 = System.currentTimeMillis()
    while (T.diff(v2Before, T.counters(), "noFrame") < 1L && System.currentTimeMillis() - t1 < 3000) Thread.sleep(10)
    T.ok(T.diff(v2Before, T.counters(), "noFrame") >= 1L, "有帧序号变化但没有内容时记 noFrame")
    T.eq(h2.lockCount, 0, "没有内容时不去 lockCanvas")
    h2.fireDestroyed()
    h1.fireDestroyed()

    // 显示的 brief 行在这之后仍然可读。
    T.ok(FrameStats.brief().startsWith("frames="), "跑完生命周期用例后 brief() 仍可读")
    // 顺手确认 FrameStore 在没有 setSize 时的两个 getter 不炸。
    val empty = FrameStore()
    T.eq(empty.width, 0, "空 FrameStore 的 width")
    T.eq(empty.height, 0, "空 FrameStore 的 height")
}
