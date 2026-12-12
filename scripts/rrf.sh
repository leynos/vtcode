#!/usr/bin/env bash

set -euo pipefail

if [[ ! -f "Cargo.toml" ]]; then
	printf 'Error: Please run this script from the diapason project root directory\n' >&2
	exit 1
fi

if (($# == 0)); then
	set -- --help
fi

export RUST_MIN_STACK="${RUST_MIN_STACK:-16777216}"
exec cargo run --quiet --locked --profile release-fast -- "$@"
