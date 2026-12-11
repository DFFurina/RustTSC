// RustTSC Android 壳工程的模块清单与仓库来源。
// 怎么用：在 packaging/android 下执行 gradle wrapper（可选）或直接 gradle assembleDebug。
pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "RustTSC"
include(":app")
