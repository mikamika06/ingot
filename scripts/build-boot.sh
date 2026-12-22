#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../crates/ingot-core/boot"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for name in mbr fat32; do
  nasm -f bin -o "$tmp/$name.bin" "$name.asm"
  if [ "${1:-}" = "--write" ]; then
    cp "$tmp/$name.bin" "$name.bin"
  elif ! cmp -s "$tmp/$name.bin" "$name.bin"; then
    echo "$name.bin does not match $name.asm; run scripts/build-boot.sh --write" >&2
    exit 1
  fi
done
echo "boot code matches its source"
