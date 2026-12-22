#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
THEME=${1:-light}
APP=${APP:-target/debug/ingot-app}
IMAGE=${IMAGE:-test-images/big-1g.img.bz2}
OUT=${OUT:-test-out/gui}
mkdir -p "$OUT" test-out
swiftc -O -o test-out/winid scripts/winid.swift 2>/dev/null
DEV=$(hdiutil attach -nomount ram://2105344 2>/dev/null | awk 'NR==1{print $1}')
APP_PID=""
cleanup() {
  if [ -n "$APP_PID" ] && kill -0 "$APP_PID" 2>/dev/null; then kill "$APP_PID"; fi
  if [ -n "${DEV:-}" ]; then hdiutil detach "$DEV" >/dev/null 2>&1 || hdiutil detach -force "$DEV" >/dev/null 2>&1 || true; fi
}
trap cleanup EXIT
echo "RAM disk $DEV"
FIFO=test-out/tour.fifo
rm -f "$FIFO"; mkfifo "$FIFO"
INGOT_TOUR=1 INGOT_THEME=$THEME "$APP" --debug "$IMAGE" > "$FIFO" &
APP_PID=$!
WIN=""
while read -r line; do
  case "$line" in
    "TOUR "*)
      name=${line#TOUR }
      if [ -z "$WIN" ]; then WIN=$(test-out/winid "$APP_PID" || true); fi
      if [ -n "$WIN" ] && screencapture -x -o -l"$WIN" "$OUT/$THEME-$name.png"; then echo "captured $name"; else echo "could not capture $name"; fi
      ;;
  esac
done < "$FIFO"
wait "$APP_PID" || true
APP_PID=""
rm -f "$FIFO"
