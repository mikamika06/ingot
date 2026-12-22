#!/bin/bash
set -euo pipefail
IMG=$1
OUT=${2:-boot-win}
MINUTES=${MINUTES:-25}
CPU=${CPU:-max}
BUS=${BUS:-usb}
mkdir -p "$OUT"
cp /usr/share/OVMF/OVMF_VARS_4M.fd "$OUT/vars.fd"
[ -f "$OUT/hd.qcow2" ] || qemu-img create -q -f qcow2 "$OUT/hd.qcow2" 64G
rm -f "$OUT/qmp.sock"
case "$BUS" in
  usb) STICK=(-device usb-storage,bus=xhci.0,drive=stick,removable=on,bootindex=0) ;;
  ahci) STICK=(-device ide-hd,bus=ide.0,drive=stick,bootindex=0) ;;
  *) echo "BUS is usb or ahci" >&2; exit 2 ;;
esac
qemu-system-x86_64 -machine q35 -accel tcg,thread=multi -cpu "$CPU" -smp 2 -m 2048 \
  -drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd \
  -drive if=pflash,format=raw,file="$OUT/vars.fd" \
  -device qemu-xhci,id=xhci \
  -drive if=none,id=stick,format=raw,file="$IMG",snapshot=on \
  "${STICK[@]}" \
  -drive if=none,id=hd,format=qcow2,file="$OUT/hd.qcow2" \
  -device nvme,drive=hd,serial=ingot0 \
  -device usb-tablet -vga std -display none -net none \
  -qmp unix:"$OUT/qmp.sock",server=on,wait=off &
QEMU=$!
echo "$QEMU" > "$OUT/qemu.pid"
echo "qemu pid $QEMU"
START=$(date +%s)
END=$(( START + MINUTES * 60 ))
while [ "$(date +%s)" -lt "$END" ] && kill -0 "$QEMU" 2>/dev/null; do
  sleep 30
  python3 "$(dirname "$0")/qmp.py" "$OUT/qmp.sock" shot "$PWD/$OUT/t$(printf %05d $(( $(date +%s) - START ))).png" || true
done
