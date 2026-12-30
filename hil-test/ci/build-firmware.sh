#!/usr/bin/env bash
# Build from each crate directory to pick up its .cargo/config.toml.
set -euo pipefail
cd "$(dirname "$0")/.."
build() (
    cd "$1"
    shift
    cargo test --locked --release --no-run --test "$@"
)
case "${1:-all}" in
    US915|EU868|all) region=${1:-all} ;;
    *) echo "expected US915, EU868 or all" >&2; exit 2 ;;
esac
if [[ "$region" != EU868 ]]; then
    build tests-hil-fw join
    build tests-hil-fw nvm
    build tests-hil-fw-l072 join
    build tests-hil-fw-lr1110 join
fi
if [[ "$region" != US915 ]]; then
    build tests-hil-fw join --no-default-features --features wio-e5-mini,eu868
    build tests-hil-fw-wio join
fi
