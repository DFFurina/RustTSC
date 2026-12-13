package android.os

// android.os.Process 桩：CrashLog 只取 pid。
object Process {
    const val myPid = 12345

    fun myPid(): Int = myPid
}

// android.os.SystemClock 桩：FrameStats 的 3 秒落盘节流用它。
//
// **注意**：真机是开机后的单调毫秒，这里由测试自己推进，所以「3 秒节流」这条路径
// 在桩下可以定时复现，但不代表真机的真实时间行为。
object SystemClock {
    @Volatile
    private var now = 0L

    fun elapsedRealtime(): Long = now

    // 测试推进时钟；advance 一个正数跨过 3000 才会让 logIfDue 真的落盘。
    fun advance(ms: Long) {
        now += ms
    }

    fun reset() {
        now = 0L
    }
}
