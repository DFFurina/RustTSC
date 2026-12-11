#!/usr/bin/env bash
# 把 RustTSC.app 打成 DMG。
# 这是什么：hdiutil create 出压缩的 .dmg，里面带一个 /Applications 软链接方便拖拽安装。
# 怎么用：  bash packaging/macos/build-app.sh
#           bash packaging/macos/make-dmg.sh
# 说明：    必须在 macOS 上跑（hdiutil 是系统自带工具）。
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"

app="${1:-$repo/packaging/dist/RustTSC.app}"
out_dir="${2:-$repo/packaging/dist}"

if [ ! -d "$app" ]; then
  echo "app bundle not found: $app (run build-app.sh first)" >&2
  exit 1
fi

version="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$repo/Cargo.toml" | head -n1)"
[ -n "$version" ] || version="0.0.0"

# 架构后缀跟着 bundle 里的可执行文件走。
arch="$(lipo -archs "$app/Contents/MacOS/rusttsc" 2>/dev/null || echo unknown)"
dmg="$out_dir/RustTSC-$version-$arch.dmg"

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"

mkdir -p "$out_dir"
rm -f "$dmg"
# UDZO 是 zlib 压缩，体积与挂载速度均衡。
hdiutil create -volname "RustTSC" -srcfolder "$stage" -ov -format UDZO "$dmg"

ls -l "$dmg" | awk '{print "dmg size: " $5 " bytes"}'
echo "built $dmg"
