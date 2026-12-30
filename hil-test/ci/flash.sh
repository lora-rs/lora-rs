#!/usr/bin/env bash
# DeviceSuite invokes this in place of Cargo when CI has prebuilt firmware.
set -euo pipefail
while [[ $# -gt 0 && "$1" != --test ]]; do shift; done
image="${BANC_TARGET_NAME:?}-${2:?}"
case "$image" in
    lr2021-join) exec ./runner.sh "${HIL_IMAGES:?}/$image" --exact "${BANC_EXPECTED_TEST:?}" ;;
    wl55-join|wl55-nvm|e5-join|l072-join|lr1110-join|wio-join) ;;
    *) echo "Unexpected board/test pair" >&2; exit 1 ;;
esac
exec banc-probe-runner "${HIL_IMAGES:?}/$image" --exact "${BANC_EXPECTED_TEST:?}"
