#!/usr/bin/env bash
# 打包成 .deb。
# 这是什么：把 cargo 出来的客户端二进制按 Debian 目录规范摆好，再调 dpkg-deb 生成安装包。
# 怎么用：  bash packaging/linux/build-deb.sh
#           bash packaging/linux/build-deb.sh --arch arm64 --gui
# 依赖：    dpkg-deb（dpkg 自带），以及能编出目标二进制的 rust 目标。
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"

arch=""
triple=""
out=""
with_gui=0
target_dir="${CARGO_TARGET_DIR:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --arch) arch="$2"; shift 2 ;;
    --triple) triple="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --target-dir) target_dir="$2"; shift 2 ;;
    --gui) with_gui=1; shift ;;
    -h|--help) sed -n '2,7p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

if [ -z "$arch" ]; then
  case "$(uname -m)" in
    x86_64) arch="amd64" ;;
    aarch64|arm64) arch="arm64" ;;
    i686|i386) arch="i386" ;;
    *) echo "unsupported host arch: $(uname -m), pass --arch" >&2; exit 2 ;;
  esac
fi
if [ -z "$triple" ]; then
  case "$arch" in
    amd64) triple="x86_64-unknown-linux-gnu" ;;
    arm64) triple="aarch64-unknown-linux-gnu" ;;
    i386) triple="i686-unknown-linux-gnu" ;;
  esac
fi
[ -n "$out" ] || out="$repo/packaging/dist"

version="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$repo/Cargo.toml" | head -n1)"
[ -n "$version" ] || version="0.0.0"

cd "$repo"
build=(cargo build --release --target "$triple" -p rusttsc-cli)
echo "${build[*]}"
if [ -n "$target_dir" ]; then CARGO_TARGET_DIR="$target_dir" "${build[@]}"; else "${build[@]}"; fi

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

pkg="$repo/packaging/stage/deb-$arch"
rm -rf "$pkg"
mkdir -p "$pkg/DEBIAN" \
         "$pkg/usr/bin" \
         "$pkg/usr/share/applications" \
         "$pkg/usr/share/metainfo" \
         "$pkg/usr/share/icons/hicolor/256x256/apps" \
         "$pkg/usr/share/doc/rusttsc"

install -m 0755 "$rel/rusttsc" "$pkg/usr/bin/rusttsc"
[ -f "$repo/LICENSE" ] && install -m 0644 "$repo/LICENSE" "$pkg/usr/share/doc/rusttsc/LICENSE"
install -m 0644 "$here/rusttsc.appdata.xml" "$pkg/usr/share/metainfo/dev.rusttsc.RustTSC.appdata.xml"

# 桌面入口：有图形客户端就用它当 Exec，并把 Terminal 关掉。
desktop="$pkg/usr/share/applications/rusttsc.desktop"
if [ "$with_gui" = "1" ] && [ -x "$rel/rusttsc-gui" ]; then
  install -m 0755 "$rel/rusttsc-gui" "$pkg/usr/bin/rusttsc-gui"
  sed -e 's/^Exec=rusttsc /Exec=rusttsc-gui /' -e 's/^TryExec=rusttsc$/TryExec=rusttsc-gui/' \
      -e 's/^Terminal=true/Terminal=false/' "$here/rusttsc.desktop" > "$desktop"
else
  install -m 0644 "$here/rusttsc.desktop" "$desktop"
fi
chmod 0644 "$desktop"

if [ -f "$repo/packaging/icons/rusttsc-256.png" ]; then
  install -m 0644 "$repo/packaging/icons/rusttsc-256.png" "$pkg/usr/share/icons/hicolor/256x256/apps/rusttsc.png"
else
  echo "note: packaging/icons/rusttsc-256.png not found, no icon installed"
fi

depends="libc6, libgcc-s1"
if [ "$with_gui" = "1" ]; then
  depends="$depends, libx11-6, libwayland-client0, libxkbcommon0, libgl1, libasound2"
fi

cat > "$pkg/DEBIAN/control" <<EOF
Package: rusttsc
Version: $version
Section: net
Priority: optional
Architecture: $arch
Maintainer: DFFurina <dffurina@users.noreply.github.com>
Homepage: https://github.com/DFFurina/RustTSC
Depends: $depends
Installed-Size: $(du -sk "$pkg" | cut -f1)
Description: RustTSC RDP remote desktop client
 Cross-platform RDP client written in Rust. Strict certificate checking and
 NLA are on by default; capability negotiation falls back from EGFX to bitmap.
EOF

# md5sums 是 Debian 包的常规内容，dpkg-deb 不会自己生成。
( cd "$pkg" && find usr -type f -exec md5sum {} + > DEBIAN/md5sums )

mkdir -p "$out"
deb="$out/rusttsc_${version}_${arch}.deb"
rm -f "$deb"
dpkg-deb --build --root-owner-group "$pkg" "$deb"

dpkg-deb -I "$deb" | sed -n '1,20p'
ls -l "$deb" | awk '{print "deb size: " $5 " bytes"}'
echo "built $deb"
