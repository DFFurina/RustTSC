package jvmtest

// 测试入口：不依赖 JUnit，自己打 ok / FAIL，退出码表达结果（0 全通过，1 有用例失败）。
fun main(args: Array<String>) {
    // Native 那个 object 一初始化就 System.loadLibrary，失败会往 stderr 抖一段堆栈。
    // 那是**预期的**（本机没有 .so），先静音，跑完再恢复。
    TestStub.quietNativeLoadFailure()

    val root = java.io.File("build/jvmtest-run")
    root.mkdirs()
    Fixtures.init(root)
    // 时钟推过 3000ms：FrameStats.logIfDue 的 3 秒节流才不会把我们要读的日志吞掉。
    android.os.SystemClock.reset()
    android.os.SystemClock.advance(10_000)

    val cases: List<Pair<String, () -> Unit>> = listOf(
        "stub 自检（BGRA→ARGB 映射与缓冲约束）" to ::testStubSelfCheck,
        // 这条必须排最前：blitSkip 的日志节流只让前 3 次落盘（见 FrameStats.blitSkip）。
        "跳过原因写进日志（前 3 次）+ 节流之后不写" to ::testSkipLogReasons,
        "blit 多个互不重叠矩形都在同一块 bitmap 上" to ::testBlitAllRectsSameBitmap,
        "ensureTile 大矩形之后的小矩形也要画上" to ::testTileShrink,
        "serial 语义与 awaitNextFrame 唤醒" to ::testSerialAndAwait,
        "clear 之后 hasFrame=false、再 blit 不崩" to ::testClear,
        "越界/长度不足的矩形安全跳过且计数正确" to ::testBounds,
        "FrameStats 计数与 brief/hint" to ::testStats,
        "FrameView 渲染线程：能看到内容并提交到 surface" to ::testRenderLoop,
        "FrameView 视口计算与 surface 生命周期" to ::testViewSizeAndLifecycle,
    )

    for ((name, fn) in cases) {
        T.caseName = name
        println("case: $name")
        try {
            fn()
        } catch (e: Throwable) {
            T.failed++
            T.failures.add("$name 抛异常: ${e.javaClass.name}: ${e.message}")
            println("    FAIL: unexpected throwable ${e.javaClass.name}: ${e.message}")
            e.stackTrace.take(6).forEach { println("        at $it") }
        }
    }

    println()
    println("passed=${T.passed} failed=${T.failed}")
    if (T.failures.isNotEmpty()) {
        println("--- failures ---")
        for (f in T.failures) println("  $f")
    }
    println(if (T.failed == 0) "ok" else "FAIL")
    TestStub.restoreStderr()
    if (T.failed != 0) System.exit(1)
}
