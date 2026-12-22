#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
nice -n 15 cargo build -j "${JOBS:-4}" --release --locked -p ingot-app -p ingot
APP=dist/Ingot.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/ingot-app "$APP/Contents/MacOS/Ingot"
WIMLIB=${WIMLIB:-$(brew --prefix wimlib 2>/dev/null || true)}
if [ -n "$WIMLIB" ] && [ -f "$WIMLIB/lib/libwim.15.dylib" ]; then
  WIMID=$(otool -D "$WIMLIB/lib/libwim.15.dylib" | tail -n 1)
  if otool -L "$WIMLIB/lib/libwim.15.dylib" | tail -n +2 | awk '{print $1}' | grep -v -x -F "$WIMID" | grep -v -E '^(/usr/lib/|/System/)' | grep -q .; then
    echo "libwim links non-system libraries; refusing to bundle it" >&2
    exit 1
  fi
  mkdir -p "$APP/Contents/Frameworks" "$APP/Contents/Resources/licenses/wimlib"
  cp "$WIMLIB/lib/libwim.15.dylib" "$APP/Contents/Frameworks/"
  chmod u+w "$APP/Contents/Frameworks/libwim.15.dylib"
  install_name_tool -id @rpath/libwim.15.dylib "$APP/Contents/Frameworks/libwim.15.dylib"
  cp "$WIMLIB/COPYING" "$WIMLIB/COPYING.LGPL" "$APP/Contents/Resources/licenses/wimlib/"
  WIMVER=$(basename "$(readlink -f "$WIMLIB")" | cut -d_ -f1)
  printf 'libwim.15.dylib is wimlib %s, used under the GNU LGPL 2.1 or later (see COPYING and COPYING.LGPL).\nIt is loaded at run time and can be replaced with any compatible build.\nSource: https://wimlib.net/downloads/wimlib-%s.tar.gz\n' "$WIMVER" "$WIMVER" > "$APP/Contents/Resources/licenses/wimlib/NOTICE.txt"
else
  echo "wimlib not found: the app will not write Windows installers" >&2
fi
ICON_KEY=""
if [ -f assets/AppIcon.icns ]; then
  cp assets/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
  ICON_KEY="<key>CFBundleIconFile</key><string>AppIcon</string>"
fi
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Ingot</string>
  <key>CFBundleDisplayName</key><string>Ingot</string>
  <key>CFBundleIdentifier</key><string>org.ingot.Ingot</string>
  <key>CFBundleExecutable</key><string>Ingot</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  ${ICON_KEY}
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist" >/dev/null
if [ -f "$APP/Contents/Frameworks/libwim.15.dylib" ]; then
  codesign --force --sign - "$APP/Contents/Frameworks/libwim.15.dylib" >/dev/null 2>&1 || true
fi
mkdir -p "$APP/Contents/Helpers"
cp target/release/ingot "$APP/Contents/Helpers/ingot"
codesign --force --sign - "$APP/Contents/Helpers/ingot" >/dev/null 2>&1 || true
codesign --force --sign - "$APP" >/dev/null 2>&1 || echo "ad-hoc signing skipped"
cp target/release/ingot dist/ingot
BYTES=$(find "$APP" -type f -exec stat -f %z {} + | awk '{s += $1} END {print s}')
echo "app bundle: $BYTES bytes in files, $(du -sk "$APP" | cut -f1) KiB on disk ($APP)"
echo "app binary: $(stat -f %z "$APP/Contents/MacOS/Ingot") bytes"
echo "cli:        $(stat -f %z "$APP/Contents/Helpers/ingot") bytes (Contents/Helpers/ingot)"
