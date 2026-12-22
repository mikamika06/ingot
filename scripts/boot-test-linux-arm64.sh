#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
ISO=${1:-test-images/boot/debian-13.8.0-arm64-netinst.iso}
OUT=test-out/boot-arm64
INGOT=${INGOT:-target/release/ingot}
FW=/opt/homebrew/share/qemu
mkdir -p "$OUT"
rm -f "$OUT"/stick.img "$OUT"/*.png "$OUT"/qmp.sock
truncate -s 1g "$OUT/stick.img"
DEV=$(hdiutil attach -nomount -imagekey diskimage-class=CRawDiskImage "$OUT/stick.img" 2>/dev/null | awk 'NR==1{print $1}')
QEMU_PID=""
cleanup() {
  if [ -n "$QEMU_PID" ] && kill -0 "$QEMU_PID" 2>/dev/null; then kill "$QEMU_PID"; fi
  if [ -n "${DEV:-}" ] && diskutil info "$DEV" >/dev/null 2>&1; then hdiutil detach "$DEV" >/dev/null 2>&1 || hdiutil detach -force "$DEV" >/dev/null 2>&1 || true; fi
}
trap cleanup EXIT
echo "attached $OUT/stick.img as $DEV"
"$INGOT" check "$DEV" --debug
/usr/bin/time -l "$INGOT" flash "$ISO" "$DEV" --debug --yes 2> "$OUT/flash-time.txt"
tail -n 20 "$OUT/flash-time.txt" | grep -E 'real|maximum resident' || true
hdiutil detach "$DEV" >/dev/null 2>&1
DEV=""
A=$(shasum -a 256 < "$ISO" | cut -d' ' -f1)
B=$(head -c "$(stat -f %z "$ISO")" "$OUT/stick.img" | shasum -a 256 | cut -d' ' -f1)
[ "$A" = "$B" ] && echo "stick image matches the ISO byte for byte (sha256 $A)"
cp "$FW/edk2-arm-vars.fd" "$OUT/vars.fd"
qemu-system-aarch64 -M virt -accel hvf -cpu host -smp 2 -m 2048 \
  -drive if=pflash,format=raw,readonly=on,file="$FW/edk2-aarch64-code.fd" \
  -drive if=pflash,format=raw,file="$OUT/vars.fd" \
  -device virtio-gpu-pci -device qemu-xhci -device usb-kbd \
  -drive if=none,id=stick,format=raw,file="$OUT/stick.img",snapshot=on \
  -device usb-storage,drive=stick,removable=on \
  -display none -serial file:"$OUT/serial.log" \
  -qmp unix:"$OUT/qmp.sock",server=on,wait=off &
QEMU_PID=$!
T0=$(date +%s)
sleep 12
python3 scripts/qmp.py "$OUT/qmp.sock" shot "$PWD/$OUT/1-boot-menu.png"
python3 scripts/qmp.py "$OUT/qmp.sock" keys ret
sleep 30
python3 scripts/qmp.py "$OUT/qmp.sock" shot "$PWD/$OUT/2-installer.png"
echo "seconds since start: $(( $(date +%s) - T0 ))"
python3 scripts/qmp.py "$OUT/qmp.sock" quit || true
wait "$QEMU_PID" || true
QEMU_PID=""
rm -f "$OUT/vars.fd"
ls -la "$OUT"
