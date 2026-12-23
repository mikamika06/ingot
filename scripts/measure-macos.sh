#!/bin/bash
set -uo pipefail
cd "$(dirname "$0")/.."
APP=dist/Ingot.app
BIN="$APP/Contents/MacOS/Ingot"
CLI="$APP/Contents/Helpers/ingot"
IMG=test-images/big-1g.img
OUT=test-out/measure
mkdir -p "$OUT"
DEVS=""
cleanup() {
  for d in $DEVS; do hdiutil detach "$d" >/dev/null 2>&1 || hdiutil detach -force "$d" >/dev/null 2>&1 || true; done
}
trap cleanup EXIT
echo "== machine"
sysctl -n machdep.cpu.brand_string; sw_vers -productVersion; sysctl -n vm.loadavg
echo "== size"
echo "app bundle: $(du -sk "$APP" | cut -f1) KiB on disk, $(find "$APP" -type f -exec stat -f %z {} + | awk '{s+=$1} END {print s}') bytes in files"
rm -f "$OUT/Ingot.zip"; ditto -c -k --keepParent "$APP" "$OUT/Ingot.zip"; echo "zipped app: $(stat -f %z "$OUT/Ingot.zip") bytes"
echo "cli: $CLI -> $(readlink "$CLI")"
echo "== startup"
python3 scripts/startup.py "$BIN" 15
echo "== idle memory"
"$BIN" >/dev/null 2>&1 &
P=$!
sleep 4
echo "GUI idle RSS: $(ps -o rss= -p $P) KiB"
kill $P; wait $P 2>/dev/null
echo "== RAM disk throughput (1 GiB raw image)"
SECTORS=$(( (1073741824 + 4194304) / 512 ))
for run in 1 2 3; do
  DEV=$(hdiutil attach -nomount ram://$SECTORS 2>/dev/null | awk 'NR==1{print $1}')
  DEVS="$DEVS $DEV"
  RAW=${DEV/disk/rdisk}
  /usr/bin/time -l "$CLI" flash "$IMG" "$DEV" --debug --yes 2> "$OUT/ingot-$run.txt" > "$OUT/ingot-$run.out"
  grep -E '^(wrote|verified)' "$OUT/ingot-$run.out" | tr '\n' ' '
  echo "maxrss=$(awk '/maximum resident set size/{print $1}' "$OUT/ingot-$run.txt")"
  T0=$(python3 -c 'import time;print(time.perf_counter())')
  cp "$IMG" "$RAW"
  T1=$(python3 -c 'import time;print(time.perf_counter())')
  python3 -c "print(f'cp to $RAW: {1073741824/($T1-$T0)/1e6:.0f} MB/s ({$T1-$T0:.2f} s)')"
  T0=$(python3 -c 'import time;print(time.perf_counter())')
  cp "$IMG" "$DEV"
  T1=$(python3 -c 'import time;print(time.perf_counter())')
  python3 -c "print(f'cp to $DEV (buffered): {1073741824/($T1-$T0)/1e6:.0f} MB/s ({$T1-$T0:.2f} s)')"
  hdiutil detach "$DEV" >/dev/null 2>&1 || hdiutil detach -force "$DEV" >/dev/null
done
