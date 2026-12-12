#!/usr/bin/env bash
# 本机编译体检 Android 侧的 Kotlin（**不是构建 APK**，只做类型检查）。
#
# 为什么需要它：`cargo check` 管不到 Kotlin，Gradle 构建只在 CI 上跑。写 Android 的
# Kotlin 时如果每次都要等一轮 CI（十几分钟）才知道编译过不过，迭代会慢到离谱。
# 这个脚本用独立的 kotlinc + android.jar 做一次等价于 `compileDebugKotlin` 的类型检查，
# 本机几秒出结果。
#
# 怎么用：
#   export KOTLINC=/path/to/kotlinc/bin/kotlinc
#   export ANDROID_JAR=/path/to/platforms/android-35/android.jar
#   bash tools/check-android-kotlin.sh
#
# 工具从哪来（都不需要完整 Android SDK）：
#   kotlinc     https://github.com/JetBrains/kotlin/releases/download/v2.0.21/kotlin-compiler-2.0.21.zip
#   android.jar https://dl.google.com/android/repository/platform-35_r02.zip  （解压后 android-35/android.jar）
# 需要 JDK 17（和 CI 的 `actions/setup-java` 一致）。
#
# 已知不等价：kotlinc 单独跑没有 AGP 的资源处理与 R 类。这些代码不用 `R.*`，
# 所以够用；哪天用上了，要么补 R.java，要么回到 CI 验证。
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
src="$here/packaging/android/app/src/main/java"

kc="${KOTLINC:-kotlinc}"
aj="${ANDROID_JAR:-}"

if [ -z "$aj" ] || [ ! -f "$aj" ]; then
  echo "请设置 ANDROID_JAR 指向 android.jar（见本脚本头部注释）" >&2
  exit 2
fi
if ! command -v "$kc" >/dev/null 2>&1 && [ ! -x "$kc" ]; then
  echo "找不到 kotlinc：$kc" >&2
  exit 2
fi

out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT

# shellcheck disable=SC2046
files=$(find "$src" -name '*.kt' | sort)
count=$(printf '%s\n' "$files" | wc -l | tr -d ' ')
echo "compiling $count Kotlin files against $aj"

# -Werror：把警告也当失败。CI 的 Gradle 构建不会，但这里严格一点没坏处：
# 这个脚本存在的意义就是尽早发现问题。
if ! "$kc" -Werror -cp "$aj" -d "$out" $files; then
  echo "Kotlin check FAILED" >&2
  exit 1
fi
echo "Kotlin check OK ($count files, no warnings)"
