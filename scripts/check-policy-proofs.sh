#!/usr/bin/env bash
# Run from the repository root. The proof toolchain is independent of Cargo's MSRV.
set -euo pipefail

prover_tools() {
    env -u RUSTUP_TOOLCHAIN uv tool run --python 3.14 \
        --from git+https://github.com/leynos/rust-prover-tools@592558f7183b554fc749696246984c5d7300d029 \
        prover-tools "$@"
}

prover_tools kani check-version
kani crates/codegen/diapason-policy/src/precedence.rs \
    --harness appending_a_restriction_cannot_create_eligibility
prover_tools verus run --proof-file verus/policy.rs \
    --install-dir "${DIAPASON_VERUS_DIR:-target/verus/$(cat tools/verus/VERSION)}"
