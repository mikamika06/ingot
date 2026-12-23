#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
JOBS=${JOBS:-4}
OUT=${OUT:-$ROOT/dist/linux}
WORK=${WORK:-$ROOT/target/package-linux}
WIMLIB_VERSION=1.14.5
WIMLIB_SHA256=84221a3abd5b91228f15f8e6065c335a336237b5738197b75bf419eea561a194
APPIMAGETOOL_URL=https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
APPIMAGETOOL_SHA256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
RUNTIME_URL=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d

fetch() {
  local url=$1 sum=$2 dest=$3
  if [ -f "$dest" ] && { [ -z "$sum" ] || echo "$sum  $dest" | sha256sum -c --quiet; }; then return; fi
  curl -fsSL --retry 3 -o "$dest.part" "$url"
  if [ -n "$sum" ]; then echo "$sum  $dest.part" | sha256sum -c --quiet; else sha256sum "$dest.part"; fi
  mv "$dest.part" "$dest"
}

mkdir -p "$WORK" "$OUT"
cargo build --release --locked -j "$JOBS" -p ingot-app

fetch "https://wimlib.net/downloads/wimlib-$WIMLIB_VERSION.tar.gz" "$WIMLIB_SHA256" "$WORK/wimlib-$WIMLIB_VERSION.tar.gz"
rm -rf "$WORK/wimlib-src" "$WORK/wimlib-prefix"
mkdir -p "$WORK/wimlib-src"
tar -xzf "$WORK/wimlib-$WIMLIB_VERSION.tar.gz" -C "$WORK/wimlib-src" --strip-components=1
(
  cd "$WORK/wimlib-src"
  ./configure --prefix="$WORK/wimlib-prefix" --without-ntfs-3g --without-fuse --disable-static --disable-dependency-tracking >/dev/null
  make -j "$JOBS" >/dev/null
  make install >/dev/null
)
LIBWIM="$WORK/libwim.so.15"
cp -L "$WORK/wimlib-prefix/lib/libwim.so.15" "$LIBWIM"
strip --strip-unneeded "$LIBWIM"
if ldd "$LIBWIM" | grep -E -i 'ntfs|fuse'; then
  echo "libwim was linked with ntfs-3g or FUSE; refusing to ship it under the LGPL" >&2
  exit 1
fi

licenses() {
  local dir=$1
  mkdir -p "$dir/wimlib"
  cp LICENSE-MIT LICENSE-APACHE "$dir/"
  cp "$WORK/wimlib-src/COPYING" "$WORK/wimlib-src/COPYING.LGPL" "$dir/wimlib/"
  printf 'libwim.so.15 is wimlib %s, built with --without-ntfs-3g --without-fuse and used under the GNU LGPL 2.1 or later (see COPYING).\nIt is loaded at run time and can be replaced with any compatible build.\nSource: https://wimlib.net/downloads/wimlib-%s.tar.gz\n' "$WIMLIB_VERSION" "$WIMLIB_VERSION" > "$dir/wimlib/NOTICE.txt"
}

NAME=ingot-linux-x86_64
STAGE="$WORK/$NAME"
rm -rf "$STAGE"
mkdir -p "$STAGE/lib"
cp target/release/ingot-app "$STAGE/"
ln -s ingot-app "$STAGE/ingot"
cp "$LIBWIM" "$STAGE/lib/"
cp README.md "$STAGE/"
licenses "$STAGE/licenses"
tar -C "$WORK" -czf "$OUT/$NAME.tar.gz" "$NAME"

APPDIR="$WORK/Ingot.AppDir"
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/lib" "$APPDIR/usr/share/applications" "$APPDIR/usr/share/icons/hicolor/512x512/apps"
cp target/release/ingot-app "$APPDIR/usr/bin/"
ln -s ingot-app "$APPDIR/usr/bin/ingot"
cp "$LIBWIM" "$APPDIR/usr/lib/"
licenses "$APPDIR/usr/share/licenses/ingot"
for soname in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
  path=$(PATH="$PATH:/usr/sbin:/sbin" ldconfig -p | awk -v so="$soname" '$1 == so && /x86-64/ { print $NF; exit }')
  [ -n "$path" ] || { echo "$soname is not installed on the build machine" >&2; exit 1; }
  mkdir -p "$APPDIR/usr/lib/fallback/$soname"
  cp -L "$path" "$APPDIR/usr/lib/fallback/$soname/$soname"
done
cp assets/ingot.png "$APPDIR/ingot.png"
cp assets/ingot.png "$APPDIR/usr/share/icons/hicolor/512x512/apps/ingot.png"
cat > "$APPDIR/ingot.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Ingot
Comment=Flash OS images and Windows installers to USB sticks and SD cards
Exec=ingot-app %f
Icon=ingot
Categories=Utility;System;
Terminal=false
DESKTOP
cp "$APPDIR/ingot.desktop" "$APPDIR/usr/share/applications/ingot.desktop"
cat > "$APPDIR/AppRun" <<'APPRUN'
#!/bin/sh
HERE=$(dirname "$(readlink -f "$0")")
for lib in "$HERE"/usr/lib/fallback/*; do
  found=
  for dir in /usr/lib/x86_64-linux-gnu /usr/lib64 /lib/x86_64-linux-gnu /lib64; do
    if [ -e "$dir/${lib##*/}" ]; then found=1; fi
  done
  if [ -z "$found" ]; then LD_LIBRARY_PATH="$lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"; fi
done
if [ -n "${LD_LIBRARY_PATH:-}" ]; then export LD_LIBRARY_PATH; fi
if [ "${1:-}" = "cli" ]; then
  shift
  exec "$HERE/usr/bin/ingot-app" cli "$@"
fi
exec "$HERE/usr/bin/ingot-app" "$@"
APPRUN
chmod +x "$APPDIR/AppRun"

fetch "$APPIMAGETOOL_URL" "$APPIMAGETOOL_SHA256" "$WORK/appimagetool"
fetch "$RUNTIME_URL" "$RUNTIME_SHA256" "$WORK/runtime-x86_64"
chmod +x "$WORK/appimagetool"
ARCH=x86_64 "$WORK/appimagetool" --appimage-extract-and-run --no-appstream --runtime-file "$WORK/runtime-x86_64" \
  "$APPDIR" "$OUT/$NAME.AppImage" >/dev/null
chmod +x "$OUT/$NAME.AppImage"

echo "tarball:  $(stat -c %s "$OUT/$NAME.tar.gz") bytes ($OUT/$NAME.tar.gz)"
echo "AppImage: $(stat -c %s "$OUT/$NAME.AppImage") bytes ($OUT/$NAME.AppImage)"
echo "ingot-app $(stat -c %s target/release/ingot-app) bytes (the ingot CLI is a link to it), libwim $(stat -c %s "$LIBWIM") bytes"
