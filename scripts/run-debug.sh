#!/usr/bin/env bash

set -eo pipefail

# Suppress macOS malloc warnings by REMOVING the env vars (not setting to 0).
# Setting to 0 triggers "can't turn off malloc stack logging" warnings.
unset MallocStackLogging
unset MallocStackLoggingDirectory
unset MALLOCSTACKTOOLSDIR
unset MallocErrorAbort
unset MallocNanoZone

if [[ -z "${DIAPASON_SESSION_DIR:-}" ]]; then
	case "$(uname -s)" in
	Darwin)
		DIAPASON_STATE_DIR="$HOME/Library/Application Support/diapason"
		;;
	*)
		if [[ "${XDG_STATE_HOME:-}" = /* ]]; then
			DIAPASON_STATE_DIR="$XDG_STATE_HOME/diapason"
		else
			DIAPASON_STATE_DIR="$HOME/.local/state/diapason"
		fi
		;;
	esac
	export DIAPASON_SESSION_DIR="$DIAPASON_STATE_DIR/sessions"
fi

if [[ ! -f "Cargo.toml" ]]; then
	printf 'Error: Please run this script from the diapason project root directory\n' >&2
	exit 1
fi

# On Apple Silicon, pin Cargo to the P-core count for faster debug rebuilds.
if [[ -z "${CARGO_BUILD_JOBS}" && "$(uname -s)" == "Darwin" ]] &&
	sysctl -n hw.perflevel0.physicalcpu >/dev/null 2>&1; then
	export CARGO_BUILD_JOBS="$(sysctl -n hw.perflevel0.physicalcpu)"
fi

EXTRA_ARGS=()
if [[ -n "$MODEL" ]]; then
	EXTRA_ARGS+=(--model "$MODEL")
fi
if [[ -n "$PROVIDER" ]]; then
	EXTRA_ARGS+=(--provider "$PROVIDER")
fi
if [[ -n "$WORKSPACE" ]]; then
	EXTRA_ARGS+=(--workspace "$WORKSPACE")
fi

if [[ ${#EXTRA_ARGS[@]} -eq 0 && $# -eq 0 ]]; then
	EXTRA_ARGS+=(--help)
fi

export RUST_MIN_STACK="${RUST_MIN_STACK:-16777216}"
exec cargo run --quiet --locked -- "${EXTRA_ARGS[@]}" --debug "$@"
