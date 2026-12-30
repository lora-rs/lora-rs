#!/usr/bin/env bash
# Build from each crate directory to pick up its .cargo/config.toml.
set -euo pipefail
cd "$(dirname "$0")/.."
build() (
    cd "$1"
    image="$2-$3"
    shift 2
    if [[ -z "${HIL_EXPORT:-}" ]]; then
        cargo test --locked --release --no-run --test "$@"
    else
        # Read the exact test executable path from Cargo (the two STM32WL
        # builds share a crate and test name but use different features).
        elf=$(cargo test --locked --release --no-run --message-format=json-render-diagnostics --test "$@" |
            jq -er 'select(.reason == "compiler-artifact" and .profile.test and .executable) | .executable')
        install -Dm644 "$elf" "$HIL_EXPORT/$image"
    fi
)
case "${1:-all}" in
    US915|EU868|all) region=${1:-all} ;;
    *) echo "expected US915, EU868 or all" >&2; exit 2 ;;
esac
if [[ "$region" != EU868 ]]; then
    build tests-hil-fw wl55 join
    build tests-hil-fw wl55 nvm
    build tests-hil-fw-l072 l072 join
    build tests-hil-fw-lr1110 lr1110 join
fi
if [[ "$region" != US915 ]]; then
    build tests-hil-fw e5 join --no-default-features --features wio-e5-mini,eu868
    build tests-hil-fw-wio wio join
fi
