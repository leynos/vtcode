#!/usr/bin/env bash
set -euo pipefail

# Measure headless process startup without provider credentials. Use a release
# binary when available.
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
binary="${DIAPASON_BIN:-${repo_root}/target/release/diapason}"
runs="${DIAPASON_BENCH_RUNS:-5}"

if [[ ! -x "$binary" ]]; then
    cargo build --release --locked --manifest-path "${repo_root}/Cargo.toml"
fi

measure() {
    local label="$1"; shift
    local i start end
    for ((i = 1; i <= runs; i++)); do
        start="$(python3 -c 'import time; print(time.perf_counter_ns())')"
        DIAPASON_STARTUP_TRACE="${DIAPASON_STARTUP_TRACE:-0}" "$binary" "$@" >/dev/null
        end="$(python3 -c 'import time; print(time.perf_counter_ns())')"
        awk -v l="$label" -v n="$i" -v s="$start" -v e="$end" \
            'BEGIN { printf "%s run=%d elapsed_ms=%.3f\n", l, n, (e-s)/1000000 }'
    done
}

echo "binary=$binary runs=$runs"
measure version --version
measure help --help
