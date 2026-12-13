package jvmtest

import android.graphics.Rec
import android.view.FakeSurfaceHolder
import dev.rusttsc.android.FrameView

// 渲染线程相关的等待：一致性都在这里，用例里不再手写轮询。
private fun waitPixel(h: FakeSurfaceHolder, x: Int, y: Int, want: Int, ms: Long = 3000): Boolean {
    val t0 = System.currentTimeMillis()
    while (System.currentTimeMillis() - t0 < ms) {
        if (h.pixelAt(x, y) == want) return true
        Thread.sleep(10)
    }
    return false
}

private fun waitLocks(h: FakeSurfaceHolder, over: Int, ms: Long = 3000): Boolean {
    val t0 = System.currentTimeMillis()
    while (System.currentTimeMillis() - t0 < ms) {
        if (h.lockCount > over) return true
        Thread.sleep(10)
    }
    return false
}

// 用例 8：FrameView 的渲染线程 —— 真的起线程、真的 lockCanvas、真的把内容画到 surface 上。
//
// 这条是「端到端」的那一点：FrameStore 写进去的像素，经过 renderLoop 的 fit() / drawTo()
// 之后能在 surface 上读到。桩的 surface 就是一块 Bitmap，所以有真实像素可读。
fun testRenderLoop() {
    val vw = 512
    val vh = 384
    val (v, holder) = Fixtures.view(vw, vh)
    // 视口尺寸就是 fit() 用的 width/height；远端桌面尺寸由 setSize 给。
    v.frames.setSize(1024, 768)
    v.frames.blit(Fixtures.bgra(64, 64, 0x0000CC55), 0, 0, 64, 64)

    val beforeThreads = T.counters()
    Rec.reset()
    holder.fireCreated()

    // 等渲染线程画第一下。
    T.ok(waitLocks(holder, 0), "渲染线程锁到了 canvas（lockCount=${holder.lockCount}）")
    T.ok(waitPixel(holder, 10, 10, 0x0000CC55), "渲染线程把矩形颜色画到了 surface (10,10)")

    val afterThreads = T.counters()
    T.eq(T.diff(beforeThreads, afterThreads, "threads"), 1L, "起了一条渲染线程")
    T.eq(T.diff(beforeThreads, afterThreads, "threadExits"), 0L, "渲染线程还在跑（没退出）")

    // 1024x768 的桌面画进 512x384 的视口：scale=0.5，目标矩形就是 (0,0,512,384)。
    T.ok(Rec.draws.isNotEmpty(), "Canvas.drawBitmap 被调过（got=${Rec.draws}）")
    T.eq(Rec.draws.lastOrNull(), "src=(0,0,1024,768)->dst=(0,0,512,384)", "drawTo 的目标矩形是整屏等比缩放")
    T.eq(holder.pixelAt(400, 300), 0, "远端矩形之外仍是 drawColor 的黑")

    // fit() / toDesktop / desktopCenter 的口算。
    val r = v.fit()
    T.eq(r.left, 0, "fit().left")
    T.eq(r.top, 0, "fit().top")
    T.eq(r.width(), vw, "fit().width() 用满了视口宽")
    T.eq(r.height(), vh, "fit().height() 用满了视口高")
    val pt = v.toDesktop(256f, 192f)
    T.eq(pt.first, 512, "视口中心映射到桌面中心 x")
    T.eq(pt.second, 384, "视口中心映射到桌面中心 y")
    val c = v.desktopCenter()
    T.eq(c.first, 512, "desktopCenter x")
    T.eq(c.second, 384, "desktopCenter y")

    // 再塞一个矩形：渲染线程应该再画一次（serial 变了）。
    val locksBefore = holder.lockCount
    v.frames.blit(Fixtures.bgra(32, 32, 0x00FF88AA), 900, 700, 32, 32)
    T.ok(waitLocks(holder, locksBefore), "新帧之后又画了一次（lockCount=${holder.lockCount}）")
    T.ok(waitPixel(holder, 460, 360, 0x00FF88AA), "新矩形 (900,700) 缩放后在 surface 上的位置有颜色")
    T.ok(waitPixel(holder, 10, 10, 0x0000CC55), "重画之后旧的矩形颜色还在")

    // 静止时不空转：没有新内容就不再 lockCanvas。
    //
    // 量的是**空闲一秒**里的重画次数，必须是 0。
    //
    // 这里原来写的是 `in 0..6`，理由是「`awaitNextFrame(drawn, 200)` 到点返回一次，循环于是
    // 再走一遍，一秒最多约 5 次」。那是把当时的实现当成了规格：静止画面上每秒合成 4-5 次整屏，
    // 手机上就是实打实的耗电。渲染循环已经改成「序号没变就睡回去」，所以这里钉死 0 ——
    // 放宽回区间等于给这个 bug 留门。
    val locksIdle = holder.lockCount
    Thread.sleep(1000)
    val idleDraws = holder.lockCount - locksIdle
    T.eq(idleDraws, 0, "静止一秒里一次重画都没有（实测 $idleDraws 次）")

    // surface 销毁：渲染线程必须退出，而且不能卡住调用的（主）线程。
    val beforeDestroy = T.counters()
    val td = System.currentTimeMillis()
    holder.fireDestroyed()
    val destroyMs = System.currentTimeMillis() - td
    T.ok(destroyMs < 2500, "surfaceDestroyed 不长时间阻塞主线程（实测 ${destroyMs}ms）")
    val t2 = System.currentTimeMillis()
    while (T.diff(beforeDestroy, T.counters(), "threadExits") < 1L && System.currentTimeMillis() - t2 < 3000) Thread.sleep(20)
    T.eq(T.diff(beforeDestroy, T.counters(), "threadExits"), 1L, "surface 销毁后渲染线程退出了")
    T.eq(T.diff(beforeDestroy, T.counters(), "surfDestroyed"), 1L, "surfaceEvent(destroyed) 记了一次")
    T.ok(v.frames.hasFrame, "surface 销毁不清帧缓冲（切后台回来还能重画）")

    // 销毁后再来一次：surfaceCreated 会要求重画并准备好新线程。
    holder.reset(vw, vh)
    val beforeSecond = T.counters()
    holder.fireCreated()
    T.ok(waitLocks(holder, locksIdle), "surface 重建后新的渲染线程画了一次")
    T.ok(waitPixel(holder, 10, 10, 0x0000CC55), "重建后旧缓冲仍在，重画出来的颜色对")
    T.eq(T.diff(beforeSecond, T.counters(), "threads"), 1L, "重建时又起了一条线程")
    holder.fireDestroyed()
    T.eq(T.diff(beforeThreads, T.counters(), "sizeFail"), 0L, "整条渲染路径上没有一次 sizeFail（相对本用例开头）")
}
