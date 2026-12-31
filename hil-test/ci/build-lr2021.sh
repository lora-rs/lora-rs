#!/usr/bin/env bash
# Build the ESP32-S3 firmware with a private Xtensa toolchain. Keep it off
# the PATH used for host tests and the other boards.
set -euo pipefail
cd "$(dirname "$0")/../tests-hil-fw-lr2021"
root=${RUNNER_TEMP:?}/xtensa
mkdir -p "$root"
fetch() {
    curl -fsSL --retry 3 "$1" -o "$root/$2"
    echo "$3  $root/$2" | sha256sum -c -
    tar -xJf "$root/$2" -C "$root"
}
rust=https://github.com/esp-rs/rust-build/releases/download/v1.100.0.0
fetch "$rust/rust-1.100.0.0-x86_64-unknown-linux-gnu.tar.xz" rust.tar.xz \
    5a9fad3e2f842dd72719e47e38d58d76dfb8e26074c641083e02d7f66a340a0c
fetch "$rust/rust-src-1.100.0.0.tar.xz" src.tar.xz \
    bec4a2e7d914c237391f9dda1f530975d92fda6fb15b3c7ccc3053cb116f9d4e
fetch https://github.com/espressif/crosstool-NG/releases/download/esp-16.2.0_20261109/xtensa-esp-elf-16.2.0_20261109-x86_64-linux-gnu.tar.xz gcc.tar.xz \
    085098d02d56c7b2c8942ccb3c934b610adb57aa5b687e3fc1fc4e26b8f2fe40
"$root/rust-nightly-x86_64-unknown-linux-gnu/install.sh" --prefix="$root/tool" --disable-ldconfig \
    --components=rustc,rust-std-x86_64-unknown-linux-gnu,cargo
"$root/rust-src-nightly/install.sh" --prefix="$root/tool" --disable-ldconfig
python3 -m venv "$root/venv"
"$root/venv/bin/pip" install esptool==5.7.0
export PATH="$root/tool/bin:$root/xtensa-esp-elf/bin:$root/venv/bin:$PATH"
elf=$(cargo test --release --locked --test join --no-run --message-format=json-render-diagnostics |
    jq -er 'select(.reason == "compiler-artifact" and .profile.test and .executable) | .executable')
install -Dm644 "$elf" "${HIL_EXPORT:?}/lr2021-join"
./image.sh "$elf" "$HIL_EXPORT/lr2021-join.bin"
