#!/bin/bash
set -euo pipefail
IMG=$1
OUT=$2
FIRMWARE=${3:-ovmf}
SECONDS_MAX=${SECONDS_MAX:-600}
EVERY=${EVERY:-2}
SMP=${SMP:-4}
MEM=${MEM:-4096}
SNAPSHOT=${SNAPSHOT:-on}
CPU=${CPU:-max}
CTL="$(cd "$(dirname "$0")" && pwd)/qemu-ctl.py"
mkdir -p "$OUT/frames"
rm -f "$OUT/qmp.sock"
FW=()
case "$FIRMWARE" in
  ovmf)
    cp /usr/share/OVMF/OVMF_VARS_4M.fd "$OUT/vars.fd"
    FW=(-drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd -drive if=pflash,format=raw,file="$OUT/vars.fd")
    ;;
  seabios) FW=(-bios /usr/share/seabios/bios-256k.bin) ;;
  *) echo "firmware is ovmf or seabios" >&2; exit 2 ;;
esac
qemu-system-x86_64 -machine q35 -accel tcg,thread=multi -cpu "$CPU" -smp "$SMP" -m "$MEM" "${FW[@]}" \
  -device qemu-xhci,id=xhci \
  -drive if=none,id=stick,format=raw,file="$IMG",snapshot="$SNAPSHOT",cache=unsafe \
  -device usb-storage,bus=xhci.0,drive=stick,removable=on,bootindex=0 \
  -device usb-tablet -device usb-kbd -vga std -display none -net none \
  -qmp unix:"$OUT/qmp.sock",server=on,wait=off > "$OUT/qemu.log" 2>&1 &
QEMU=$!
echo "$QEMU" > "$OUT/qemu.pid"
START=$(date +%s%N)
n=0
while kill -0 "$QEMU" 2>/dev/null; do
  now=$(date +%s%N)
  ms=$(( (now - START) / 1000000 ))
  [ "$ms" -gt $(( SECONDS_MAX * 1000 )) ] && break
  python3 "$CTL" "$OUT/qmp.sock" shot "$OUT/frames/f$(printf %07d "$ms").png" 2>/dev/null || true
  n=$((n + 1))
  sleep "$EVERY"
done
if [ "${KEEP_RUNNING:-0}" != 1 ]; then
  python3 "$CTL" "$OUT/qmp.sock" quit 2>/dev/null || kill "$QEMU" 2>/dev/null || true
fi
echo "frames $n"
