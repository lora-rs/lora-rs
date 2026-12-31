#!/usr/bin/env bash
# probe-rs reads embedded-test names and addresses from the ELF. Its default
# IDF loader also writes the bootloader and partition table. Keep the ELF as
# a prefix for discovery and flash only the factory app following it.
set -euo pipefail
elf=$1
shift
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
if [[ -n "${HIL_IMAGES:-}" ]]; then
    app="$HIL_IMAGES/lr2021-join.bin"
else
    app="$tmp/app.bin"
    ./image.sh "$elf" "$app"
fi
size=$(stat -c%s "$app")
((size > 0 && size <= 0x600000)) || { echo "Invalid factory app size" >&2; exit 1; }
cat "$elf" "$app" > "$tmp/test.elf"
banc-probe-runner --binary-format bin --base-address 0x10000 --skip "$(stat -c%s "$elf")" "$tmp/test.elf" "$@"
