// 根构建脚本：只声明插件版本，具体配置在 app 模块里。
// 怎么用：gradle :app:assembleDebug（或 assembleRelease，需要提供签名环境变量）。
plugins {
    id("com.android.application") version "8.7.3" apply false
    id("org.jetbrains.kotlin.android") version "2.0.21" apply false
}
