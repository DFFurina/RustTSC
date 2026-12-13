package jvmtest

import dev.rusttsc.android.FrameStats

// 断言与计数读取：不引 JUnit，失败就记一条并继续（跑完所有用例一次看全）。
object T {
    var passed = 0
    var failed = 0
    val failures = ArrayList<String>()

    // 当前用例名，失败信息里带上它。
    var caseName = ""

    fun ok(cond: Boolean, what: String) {
        if (cond) {
            passed++
        } else {
            failed++
            failures.add("[$caseName] $what")
            println("    FAIL: $what")
        }
    }

    fun eq(actual: Any?, expected: Any?, what: String) {
        ok(actual == expected, "$what (expected=$expected, actual=$actual)")
    }

    // ---- FrameStats.line() 的计数读取 ----
    //
    // line() 的格式是生产代码定的（"frames=1 sizes=1 size=1024x768->..."），这里只读不写。
    // 计数器是进程级单例，所以一律取「前后两次 line() 的差值」来断言。

    fun counters(): Map<String, Long> {
        val m = HashMap<String, Long>()
        for (tok in FrameStats.line().split(' ')) {
            val i = tok.indexOf('=')
            if (i <= 0) continue
            val k = tok.substring(0, i)
            val v = tok.substring(i + 1)
            val n = v.toLongOrNull()
            if (n != null) {
                m[k] = n
                continue
            }
            // 两个 a/b 形式的计数：threads=<起>/<退>、surface=+a/~b/-c
            if (k == "threads") {
                val parts = v.split('/')
                if (parts.size == 2) {
                    m["threads"] = parts[0].toLongOrNull() ?: 0L
                    m["threadExits"] = parts[1].toLongOrNull() ?: 0L
                }
            } else if (k == "surface" && v.startsWith("+")) {
                val parts = v.split('/')
                if (parts.size == 3) {
                    m["surfCreated"] = parts[0].drop(1).toLongOrNull() ?: 0L
                    m["surfChanged"] = parts[1].drop(1).toLongOrNull() ?: 0L
                    m["surfDestroyed"] = parts[2].drop(1).toLongOrNull() ?: 0L
                }
            }
        }
        return m
    }

    // b 相对 a 的增量；键不存在按 0 算。
    fun diff(a: Map<String, Long>, b: Map<String, Long>, key: String): Long =
        (b[key] ?: 0L) - (a[key] ?: 0L)
}
