#!/bin/sh
set -u
cd "$(dirname "$0")/.."
REG=target/ingot-test-ramdisks.txt
[ -f "$REG" ] || exit 0
RAMS=$(/usr/bin/hdiutil info -plist | /usr/bin/python3 -I -c '
import plistlib, sys, os
d = plistlib.loads(sys.stdin.buffer.read())
for img in d.get("images", []):
    if str(img.get("image-path", "")).startswith("ram://") and img.get("owner-uid") == os.getuid():
        for e in img.get("system-entities", []):
            print(e.get("dev-entry", ""))
')
while read -r node; do
  [ -n "$node" ] || continue
  if printf '%s\n' "$RAMS" | grep -qx "$node"; then
    /usr/bin/hdiutil detach "$node" >/dev/null 2>&1 || /usr/bin/hdiutil detach -force "$node" >/dev/null 2>&1
    echo "detached leftover RAM disk $node"
  fi
done < "$REG"
: > "$REG"
