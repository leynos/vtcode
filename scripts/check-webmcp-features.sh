#!/usr/bin/env bash
# Inspect normal product dependencies independently of workspace test features.
set -euo pipefail

python3 scripts/check_headless.py

check_product() {
    local expected=$1 graph actual=absent
    shift
    graph=$("${CARGO:-cargo}" tree --locked -p diapason --edges normal --target all --prefix none "$@")
    if grep -E '^(diapason-ui|ratatui(-[^ ]+)?|crossterm|ansi-to-tui|arboard|termion) v' <<<"$graph" >&2; then
        printf 'Retired presentation dependency in product graph [%s]\n' "$*" >&2
        exit 1
    fi
    if ! grep -q '^portable-pty v' <<<"$graph"; then
        printf 'Missing PTY backend in product graph [%s]\n' "$*" >&2
        exit 1
    fi
    if [[ "$*" != *--all-features* ]] && grep -q '^notify-rust v' <<<"$graph"; then
        printf 'Unexpected desktop backend in product graph [%s]\n' "$*" >&2
        exit 1
    fi
    if grep -q '^diapason-webmcp v' <<<"$graph"; then
        actual=present
    fi
    if [[ "$actual" != "$expected" ]]; then
        printf 'Expected diapason-webmcp %s with [%s], found %s\n' "$expected" "$*" "$actual" >&2
        exit 1
    fi
}

check_product absent
check_product absent --no-default-features
check_product present --features webmcp
check_product present --no-default-features --features webmcp
check_product present --all-features
