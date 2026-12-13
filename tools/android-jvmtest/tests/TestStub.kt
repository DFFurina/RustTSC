package jvmtest

import java.io.OutputStream
import java.io.PrintStream

// 测试侧的桩控制（放这里而不是桩里，桩只提供被 Android 依赖的成员）。
object TestStub {
    private var realErr: PrintStream? = null

    // Native 这个 object 初始化时会 System.loadLibrary("rusttsc_android")，本机没有 .so，
    // JVM 会往 stderr 打一段 UnsatisfiedLinkError 堆栈。那是预期行为，先静音。
    fun quietNativeLoadFailure() {
        val orig = System.err
        realErr = orig
        System.setErr(PrintStream(object : OutputStream() {
            override fun write(b: Int) = Unit
            override fun write(b: ByteArray) = Unit
            override fun write(b: ByteArray, off: Int, len: Int) = Unit
        }))
        // 触发一次 Native 初始化（也就是那次 loadLibrary），之后再恢复。
        try {
            dev.rusttsc.android.Native.loaded
        } catch (_: Throwable) {
        }
        System.setErr(orig)
    }

    fun restoreStderr() {
        realErr?.let { System.setErr(it) }
    }
}
