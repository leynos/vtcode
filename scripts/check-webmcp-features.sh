#!/usr/bin/env bash
# Inspect normal product dependencies independently of workspace test features.
set -euo pipefail

check_bridge() {
    local expected=$1 graph actual=absent
    shift
    graph=$("${CARGO:-cargo}" tree --locked -p diapason --edges normal --prefix none "$@")
    if grep -q '^diapason-webmcp v' <<<"$graph"; then
        actual=present
    fi
    if [[ "$actual" != "$expected" ]]; then
        printf 'Expected diapason-webmcp %s with [%s], found %s\n' "$expected" "$*" "$actual" >&2
        exit 1
    fi
}

check_bridge absent
check_bridge absent --no-default-features
check_bridge present --features webmcp
check_bridge present --no-default-features --features webmcp
