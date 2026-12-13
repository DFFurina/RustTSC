package android.content

import java.io.File

// android.content.Context 桩：CrashLog.init 只用 filesDir，其他成员一律没实现。
open class Context {
    // 由测试指定：CrashLog.init(ctx) 会往这里写日志。
    var filesDir: File = File("build/log")
}
