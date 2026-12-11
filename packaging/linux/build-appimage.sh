#!/usr/bin/env bash
# 打包成 AppImage。
# 这是什么：把二进制、桌面入口、图标按 AppDir 结构摆好，再用 appimagetool 打成一个自包含的可执行文件。
# 怎么用：  bash packaging/linux/build-appimage.sh
#           APPIMAGETOOL=/usr/local/bin/appimagetool bash packaging/linux/build-appimage.sh
# 依赖：    appimagetool（本机没有时脚本会去 GitHub 下载到临时目录，不落在仓库里）。
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"

triple=""
out=""
with_gui=0
target_dir="${CARGO_TARGET_DIR:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --triple) triple="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --target-dir) target_dir="$2"; shift 2 ;;
    --gui) with_gui=1; shift ;;
    -h|--help) sed -n '2,7p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

if [ -z "$triple" ]; then
  case "$(uname -m)" in
    x86_64) triple="x86_64-unknown-linux-gnu" ;;
    aarch64|arm64) triple="aarch64-unknown-linux-gnu" ;;
    *) echo "unsupported host arch: $(uname -m), pass --triple" >&2; exit 2 ;;
  esac
fi
[ -n "$out" ] || out="$repo/packaging/dist"

version="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$repo/Cargo.toml" | head -n1)"
[ -n "$version" ] || version="0.0.0"

cd "$repo"
echo "cargo build --release --target $triple -p rusttsc-cli"
if [ -n "$target_dir" ]; then
  CARGO_TARGET_DIR="$target_dir" cargo build --release --target "$triple" -p rusttsc-cli
else
  cargo build --release --target "$triple" -p rusttsc-cli
fi
if [ "$with_gui" = "1" ]; then
  echo "cargo build --release --target $triple -p rusttsc-gui"
  if [ -n "$target_dir" ]; then
    CARGO_TARGET_DIR="$target_dir" cargo build --release --target "$triple" -p rusttsc-gui
  else
    cargo build --release --target "$triple" -p rusttsc-gui
  fi
fi

root_dir="${target_dir:-$repo/target}"
rel="$root_dir/$triple/release"
[ -x "$rel/rusttsc" ] || { echo "missing binary: $rel/rusttsc" >&2; exit 1; }

appdir="$repo/packaging/stage/RustTSC.AppDir"
rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/applications" \
         "$appdir/usr/share/icons/hicolor/256x256/apps"
cp "$rel/rusttsc" "$appdir/usr/bin/rusttsc"
chmod 0755 "$appdir/usr/bin/rusttsc"

exec_line="Exec=rusttsc"
terminal="Terminal=true"
if [ "$with_gui" = "1" ] && [ -x "$rel/rusttsc-gui" ]; then
  cp "$rel/rusttsc-gui" "$appdir/usr/bin/rusttsc-gui"
  chmod 0755 "$appdir/usr/bin/rusttsc-gui"
  exec_line="Exec=rusttsc-gui"
  terminal="Terminal=false"
fi
sed -e "s/^Exec=rusttsc /${exec_line} /" -e "s/^Terminal=true/${terminal}/" \
  "$here/rusttsc.desktop" > "$appdir/usr/share/applications/rusttsc.desktop"

# AppImage 顶层必须有一个 .desktop 和一个同名图标。
cp "$appdir/usr/share/applications/rusttsc.desktop" "$appdir/rusttsc.desktop"
if [ -f "$repo/packaging/icons/rusttsc-256.png" ]; then
  cp "$repo/packaging/icons/rusttsc-256.png" "$appdir/usr/share/icons/hicolor/256x256/apps/rusttsc.png"
  cp "$repo/packaging/icons/rusttsc-256.png" "$appdir/rusttsc.png"
else
  echo "note: packaging/icons/rusttsc-256.png not found, appimagetool needs an icon"
fi

install -m 0755 "$here/AppRun" "$appdir/AppRun"

tool="${APPIMAGETOOL:-}"
if [ -z "$tool" ] && command -v appimagetool >/dev/null 2>&1; then
  tool="$(command -v appimagetool)"
fi
tmp_dir=""
if [ -z "$tool" ]; then
  tmp_dir="$(mktemp -d)"
  echo "appimagetool not found, downloading the continuous build into $tmp_dir"
  curl -fsSL -o "$tmp_dir/appimagetool" \
    "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-$(uname -m).AppImage"
  chmod 0755 "$tmp_dir/appimagetool"
  tool="$tmp_dir/appimagetool"
fi

mkdir -p "$out"
# 目标架构要显式告诉 appimagetool，它是交叉打包的必填项。
case "$triple" in
  x86_64-*) appimage_arch="x86_64" ;;
  aarch64-*) appimage_arch="aarch64" ;;
  i686-*) appimage_arch="i686" ;;
  *) appimage_arch="$(uname -m)" ;;
esac

appimage="$out/RustTSC-$version-$appimage_arch.AppImage"
rm -f "$appimage"
ARCH="$appimage_arch" "$tool" --appimage-extract-and-run "$appdir" "$appimage" 2>/dev/null \
  || ARCH="$appimage_arch" "$tool" "$appdir" "$appimage"

[ -n "$tmp_dir" ] && rm -rf "$tmp_dir"
ls -l "$appimage" | awk '{print "appimage size: " $5 " bytes"}'
echo "built $appimage"
