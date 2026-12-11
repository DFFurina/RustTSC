#!/usr/bin/env bash
# 把一张 1024x1024 的 PNG 转成 macOS 的 .icns。
# 怎么用：bash packaging/macos/make-icns.sh packaging/icons/rusttsc-1024.png
# 产物：  packaging/icons/RustTSC.icns，build-app.sh 会自动捡走。
# 说明：  sips 与 iconutil 是 macOS 自带工具，必须在 macOS 上执行。
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"

src="${1:-$repo/packaging/icons/rusttsc-1024.png}"
dst="$repo/packaging/icons/RustTSC.icns"

if [ ! -f "$src" ]; then
  echo "source png not found: $src" >&2
  exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
iconset="$work/RustTSC.iconset"
mkdir -p "$iconset"

# iconutil 要求的固定尺寸清单。
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$src" --out "$iconset/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z "$double" "$double" "$src" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done

iconutil -c icns "$iconset" -o "$dst"
ls -l "$dst" | awk '{print "icns size: " $5 " bytes"}'
echo "built $dst"
