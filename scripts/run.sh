#!/usr/bin/env bash

set -euo pipefail

if [[ ! -f "Cargo.toml" ]]; then
	printf 'Error: Please run this script from the diapason project root directory\n' >&2
	exit 1
fi

export RUST_MIN_STACK="${RUST_MIN_STACK:-16777216}"

profile_args=()
if [[ "${1:-}" == "debug" ]]; then
	shift
else
	profile_args+=(--release)
fi

if (($# == 0)); then
	set -- --help
fi

exec cargo run --quiet --locked "${profile_args[@]}" -- "$@"
