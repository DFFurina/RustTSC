package jvmtest

import dev.rusttsc.android.FrameStore
import java.util.concurrent.atomic.AtomicLong

// 用例 4：serial 语义 —— blit 与 requestRepaint 都递增；awaitNextFrame(seen, ms) 在
// serial != seen 时立刻返回；serial == seen 时真的睡到超时（不是空转）。
fun testSerialAndAwait() {
    val fs = FrameStore()
    T.eq(fs.frameSerial(), 0L, "新建的 FrameStore serial 从 0 开始")
    T.ok(!fs.hasFrame, "新建的 FrameStore 没有内容")

    fs.setSize(320, 240)
    val s1 = fs.frameSerial()
    T.eq(s1, 1L, "setSize 之后 serial == 1（尺寸变了也是一次内容变化）")

    // serial 已经比 seen 新：立刻返回，不等。
    val t0 = System.nanoTime()
    val r1 = fs.awaitNextFrame(0L, 10_000L)
    val ms1 = (System.nanoTime() - t0) / 1_000_000
    T.eq(r1, s1, "awaitNextFrame 返回当前 serial")
    T.ok(ms1 < 500, "serial != seen 时不等，直接返回（实测 ${ms1}ms）")

    // 没有变化时真的等：给 300ms，用时应该落在 250ms 与 2s 之间。
    val t1 = System.nanoTime()
    val r2 = fs.awaitNextFrame(s1, 300L)
    val ms2 = (System.nanoTime() - t1) / 1_000_000
    T.eq(r2, s1, "等超时后返回的还是同一个 serial")
    T.ok(ms2 >= 250L, "serial == seen 时真的等到超时（实测 ${ms2}ms，应 >= 250ms）")
    T.ok(ms2 < 2000L, "超时等待没有失控（实测 ${ms2}ms）")

    // ms <= 0 不能进 Object.wait(0)：那是无限等待，会把调用线程挂死。
    val t2 = System.nanoTime()
    val r3 = fs.awaitNextFrame(s1, 0L)
    val ms3 = (System.nanoTime() - t2) / 1_000_000
    T.eq(r3, s1, "ms=0 时返回当前 serial")
    T.ok(ms3 < 300L, "ms=0 不会挂死（实测 ${ms3}ms）")

    // blit 成功递增 serial。
    fs.blit(Fixtures.bgra(8, 8, 0x00112233), 0, 0, 8, 8)
    val s2 = fs.frameSerial()
    T.ok(s2 > s1, "blit 递增 serial")

    // requestRepaint 递增 serial（surface 重建后靠这一下让渲染线程重画一次）。
    fs.requestRepaint()
    val s3 = fs.frameSerial()
    T.ok(s3 > s2, "requestRepaint 递增 serial")
}

// 用例 4b：requestRepaint 叫醒正在 awaitNextFrame 的线程（不是等满超时）。
//
// 判据是**用时**：等待方给 10 秒超时，主线程在 200ms 内 requestRepaint，
// 若真的被唤醒，返回用时应在 1 秒内；没有被唤醒就要等满 10 秒。
fun testRepaintWakesWaiter() {
    val fs = FrameStore()
    fs.setSize(640, 480)
    val seen = fs.frameSerial()

    val done = AtomicLong(-1L)
    val started = AtomicLong(0L)
    val th = Thread(
        {
            started.set(System.nanoTime())
            done.set(fs.awaitNextFrame(seen, 10_000L))
        },
        "jvmtest-waiter",
    )
    th.isDaemon = true
    th.start()
    // 等它真的进到 wait（睡一会儿就够，awaitNextFrame 里没有别的准备动作）。
    Thread.sleep(200)

    val t0 = System.nanoTime()
    fs.requestRepaint()
    th.join(5_000)
    val ms = (System.nanoTime() - t0) / 1_000_000

    T.ok(!th.isAlive, "被叫醒的等待线程已结束")
    T.ok(done.get() > seen, "唤醒后返回了更新的 serial（got=${done.get()} seen=$seen）")
    T.ok(ms < 2_000L, "requestRepaint 及时叫醒了等待线程（实测 ${ms}ms，超时是 10000ms）")
}
