#!/usr/bin/env bash
# 组装 RustTSC.app（macOS 应用包）。
# 这是什么：调 cargo 编出客户端，再按 bundle 结构摆好 Contents/MacOS、Contents/Resources、Info.plist。
# 怎么用：  bash packaging/macos/build-app.sh
#           bash packaging/macos/build-app.sh --triple x86_64-apple-darwin --out packaging/dist
# 说明：    脚本必须在 macOS 上跑（要 sips/iconutil/codesign）；在别的系统上只会编出裸二进制。
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"

triple=""
out=""
profile="release"
target_dir="${CARGO_TARGET_DIR:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --triple) triple="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --target-dir) target_dir="$2"; shift 2 ;;
    --debug) profile="debug"; shift ;;
    -h|--help) sed -n '2,8p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

if [ -z "$triple" ]; then
  case "$(uname -m)" in
    arm64) triple="aarch64-apple-darwin" ;;
    x86_64) triple="x86_64-apple-darwin" ;;
    *) echo "unsupported host arch: $(uname -m), pass --triple" >&2; exit 2 ;;
  esac
fi
[ -n "$out" ] || out="$repo/packaging/dist"

# 版本号取根 Cargo.toml 的 workspace.package.version。
version="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$repo/Cargo.toml" | head -n1)"
[ -n "$version" ] || version="0.0.0"

cd "$repo"

cargo_args=(build)
[ "$profile" = "release" ] && cargo_args+=(--release)
cargo_args+=(--target "$triple" -p rusttsc-cli)
echo "cargo ${cargo_args[*]}"
if [ -n "$target_dir" ]; then
  CARGO_TARGET_DIR="$target_dir" cargo "${cargo_args[@]}"
else
  cargo "${cargo_args[@]}"
fi

# 图形客户端存在就一起带上；编不出来不阻断打包。
gui_built=0
if [ -f "$repo/crates/rusttsc-gui/Cargo.toml" ]; then
  if cargo "${cargo_args[@]}" -p rusttsc-gui; then
    gui_built=1
    echo "rusttsc-gui built"
  else
    echo "warning: rusttsc-gui failed to build, bundling the CLI client only" >&2
  fi
fi

root_dir="${target_dir:-$repo/target}"
rel="$(cd "$root_dir" 2>/dev/null && pwd || echo "$root_dir")/$triple/$profile"
if [ ! -x "$rel/rusttsc" ]; then
  echo "missing binary: $rel/rusttsc" >&2
  exit 1
fi

app="$out/RustTSC.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

cp "$rel/rusttsc" "$app/Contents/MacOS/rusttsc"
chmod 0755 "$app/Contents/MacOS/rusttsc"
# 有图形客户端时让它当主可执行文件，finder 双击才有窗口。
executable="rusttsc"
if [ "$gui_built" = "1" ] && [ -x "$rel/rusttsc-gui" ]; then
  cp "$rel/rusttsc-gui" "$app/Contents/MacOS/rusttsc-gui"
  chmod 0755 "$app/Contents/MacOS/rusttsc-gui"
  executable="rusttsc-gui"
fi

sed -e "s/__VERSION__/$version/g" -e "s/__EXECUTABLE__/$executable/g" \
  "$here/Info.plist" > "$app/Contents/Info.plist"
printf 'APPL????' > "$app/Contents/PkgInfo"

# 图标是可选输入：packaging/icons/RustTSC.icns 存在就放进去。
if [ -f "$repo/packaging/icons/RustTSC.icns" ]; then
  cp "$repo/packaging/icons/RustTSC.icns" "$app/Contents/Resources/RustTSC.icns"
else
  echo "note: packaging/icons/RustTSC.icns not found, the bundle uses the default icon"
  echo "      generate it on macOS with: bash packaging/macos/make-icns.sh packaging/icons/rusttsc-1024.png"
fi

# 本地未签名的包在新系统上会被拦；ad-hoc 签名至少让本机自用能直接打开。
if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "$app" >/dev/null 2>&1 || echo "warning: ad-hoc codesign failed" >&2
fi

du -sh "$app" | awk '{print "bundle size: " $1}'
echo "built $app"
