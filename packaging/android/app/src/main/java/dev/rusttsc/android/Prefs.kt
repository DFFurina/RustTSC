package dev.rusttsc.android

import android.content.Context
import android.content.SharedPreferences

// 连接表单的持久化：用户抱怨「填好的数据变回了一开始的」。
//
// 只存表单字段，**不存口令**：SharedPreferences 是应用私有目录里的明文 XML，root 过的
// 设备与 adb backup 都能读到，仓库约定也是「凭据落地默认关闭」。口令每次手输。
//
// 用法：onCreate 里 load() 回填，connect()/onPause 里 save()。
object Prefs {
    private const val NAME = "rusttsc-form"
    private const val K_HOST = "host"
    private const val K_PORT = "port"
    private const val K_USER = "user"
    private const val K_DOMAIN = "domain"
    private const val K_INSECURE = "insecure"

    /// 回填用的表单快照。
    class Form(
        val host: String,
        val port: String,
        val user: String,
        val domain: String,
        val insecure: Boolean,
    )

    /// 读表单；从来没存过返回 null（这样默认提示才不会被空串顶掉）。
    fun load(ctx: Context): Form? {
        val p = prefs(ctx) ?: return null
        if (!p.contains(K_HOST)) return null
        return Form(
            host = p.getString(K_HOST, "") ?: "",
            port = p.getString(K_PORT, "") ?: "",
            user = p.getString(K_USER, "") ?: "",
            domain = p.getString(K_DOMAIN, "") ?: "",
            insecure = p.getBoolean(K_INSECURE, false),
        )
    }

    /// 写表单；失败只记日志，不影响连接。
    ///
    /// host 为空就不写：用户只是切了个后台、表单还没填，不该把上次存的值冲掉。
    fun save(
        ctx: Context,
        host: String,
        port: String,
        user: String,
        domain: String,
        insecure: Boolean,
    ) {
        if (host.isBlank()) {
            CrashLog.log("prefs", "form not saved: host is empty")
            return
        }
        val p = prefs(ctx) ?: return
        try {
            p.edit()
                .putString(K_HOST, host)
                .putString(K_PORT, port)
                .putString(K_USER, user)
                .putString(K_DOMAIN, domain)
                .putBoolean(K_INSECURE, insecure)
                .apply()
            CrashLog.log("prefs", "form saved host=$host port=$port user=$user domain=$domain insecure=$insecure")
        } catch (_: Throwable) {
            CrashLog.log("prefs", "form save failed")
        }
    }

    private fun prefs(ctx: Context): SharedPreferences? = try {
        ctx.getSharedPreferences(NAME, Context.MODE_PRIVATE)
    } catch (_: Throwable) {
        null
    }
}
