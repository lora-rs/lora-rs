#!/usr/bin/env bash
set -euo pipefail
exec esptool --chip esp32s3 elf2image --flash-mode dio --flash-size 16MB --flash-freq 80m -o "$2" "$1"
