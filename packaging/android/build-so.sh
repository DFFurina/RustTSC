#!/usr/bin/env bash
# 把 rusttsc-android 编成四个 ABI 的 .so，直接落到 Gradle 的 jniLibs 目录。
# 怎么用：  bash packaging/android/build-so.sh
#           bash packaging/android/build-so.sh --abis arm64-v8a
# 依赖：    cargo install cargo-ndk --locked
#           ANDROID_NDK_HOME 指向 NDK（或用 ANDROID_SDK_ROOT/ndk/<版本>）
#           rustup target add aarch64-linux-android armv7-linux-androideabi \
#                             i686-linux-android x86_64-linux-android
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
crate_dir="$here/rusttsc-android"
jni_root="$here/app/src/main/jniLibs"

abis=(arm64-v8a armeabi-v7a x86 x86_64)
api=24

while [ $# -gt 0 ]; do
  case "$1" in
    --abis) IFS=',' read -r -a abis <<< "$2"; shift 2 ;;
    --platform) api="$2"; shift 2 ;;
    -h|--help) sed -n '2,9p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

triple_of() {
  case "$1" in
    arm64-v8a) echo "aarch64-linux-android" ;;
    armeabi-v7a) echo "armv7-linux-androideabi" ;;
    x86) echo "i686-linux-android" ;;
    x86_64) echo "x86_64-linux-android" ;;
    *) echo "" ;;
  esac
}

if ! cargo ndk --version >/dev/null 2>&1; then
  echo "cargo-ndk not found. Install it with: cargo install cargo-ndk --locked" >&2
  exit 1
fi

# NDK 路径：cargo-ndk 认 ANDROID_NDK_HOME，其次 ANDROID_NDK_ROOT。
if [ -z "${ANDROID_NDK_HOME:-}" ] && [ -n "${ANDROID_NDK_ROOT:-}" ]; then
  export ANDROID_NDK_HOME="$ANDROID_NDK_ROOT"
fi
if [ -z "${ANDROID_NDK_HOME:-}" ]; then
  echo "ANDROID_NDK_HOME is not set. Point it at your NDK install, for example:" >&2
  echo "  ANDROID_NDK_HOME=\$HOME/Android/Sdk/ndk/26.1.10909125 bash packaging/android/build-so.sh" >&2
  exit 1
fi

installed="$(rustup target list --installed)"
missing=()
for abi in "${abis[@]}"; do
  triple="$(triple_of "$abi")"
  [ -n "$triple" ] || { echo "unknown abi: $abi" >&2; exit 2; }
  echo "$installed" | grep -qx "$triple" || missing+=("$triple")
done
if [ ${#missing[@]} -gt 0 ]; then
  echo "missing rust targets: ${missing[*]}" >&2
  echo "add them with: rustup target add ${missing[*]}" >&2
  exit 1
fi

cd "$crate_dir"
for abi in "${abis[@]}"; do
  echo "cargo ndk -t $abi --platform $api build --release"
  # --output-dir 直接指向 jniLibs，cargo-ndk 会按 <abi>/librusttsc_android.so 摆好。
  cargo ndk -t "$abi" --platform "$api" --output-dir "$jni_root" build --release
done

find "$jni_root" -name 'librusttsc_android.so' -printf '%p %s bytes\n' | sort
