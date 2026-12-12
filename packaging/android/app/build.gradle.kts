// app 模块：把 Rust 侧编出的 .so 与 Kotlin 壳一起打成 APK。
// 怎么用：先 bash packaging/android/build-so.sh 生成 jniLibs，再 gradle :app:assembleDebug。
//
// Kotlin 侧只用系统 API，不引 AndroidX：画面是 SurfaceView + Bitmap（见 FrameView.kt），
// 表单与输入都在 MainActivity.kt / RdpClient.kt 里，native 出口在 Native.kt。
plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "dev.rusttsc.android"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.rusttsc.android"
        // 与 build-so.sh 里的 --platform 24 对齐。
        minSdk = 24
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"

        // .so 是 cargo-ndk 预编译好放进 jniLibs 的，这里只声明要打进包的 ABI。
        ndk {
            abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86", "x86_64")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // 发布签名从环境变量读，缺任何一个就走 debug 签名，CI 上不会因为没密钥而失败。
            val store = System.getenv("RUSTTSC_KEYSTORE")
            val storePass = System.getenv("RUSTTSC_KEYSTORE_PASSWORD")
            val alias = System.getenv("RUSTTSC_KEY_ALIAS")
            val keyPass = System.getenv("RUSTTSC_KEY_PASSWORD")
            if (store != null && storePass != null && alias != null && keyPass != null) {
                signingConfig = signingConfigs.create("release") {
                    storeFile = file(store)
                    storePassword = storePass
                    keyAlias = alias
                    keyPassword = keyPass
                }
            }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    // .so 保持未压缩，安装时可以直接 mmap，省一次解压。
    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }

    // 只保留四个 ABI 的原生库，避免把构建机上的其它产物带进包。
    sourceSets["main"].jniLibs.srcDir("src/main/jniLibs")
}

dependencies {
    // 骨架只用系统 API，不引 AndroidX，减少离线构建的依赖面。
}
