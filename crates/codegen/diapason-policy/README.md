# Diapason policy feasibility probe

Run from the workspace root on Linux with procfs mounted.

```sh
printf '%s\n' 'echo example' | cargo run --locked -q -p diapason-policy
```

The probe prints `review` and exits with status 2. A fault prints a fixed
reason and exits with status 1. Never use this experimental binary to grant
permission. It has no dispatch path. The built-in worker switches are private
to the supervisor and their exit codes have no authorization meaning.

## Experimental boundary

Brush parser 0.5.0 (MIT, Rust 1.88, default PEG parser) parses up to 256 KiB of
UTF-8 Bash input without executing it. NUL and invalid encoding block. The
parser preserves top-level commands, source adjacency and available UTF-8 spans
in a versioned syntax graph. IDs follow source order within one document. The
supervisor seals an anonymous Linux memory file before passing it to a separate
Regorus 0.13.0 process. The handoff contains no command text. It is limited to
10,000 nodes and 1 MiB. Malformed input or a failed seal blocks the probe.

Every node remains potentially reachable and opaque. Compound commands,
functions and substitutions have no nested model yet. Empty input produces one
unresolved node. Adjacency does not establish control flow. No expansion,
dialect detection or executable identity is claimed. The evaluator checks that
every opaque ID is included in the review finding. It compiles one embedded
Rego v1 module with strict built-in errors, then checks the complete result
against the required review finding. User modules are unsupported.

Regorus declares MIT AND Apache-2.0 AND BSD-3-Clause and no minimum Rust
version. The workspace compiler is 1.93.0. The first local test build took
41.34 seconds with the host cache in its existing state. The optional `std`
feature resolved dependencies requiring Rust 1.95. Disable all default features
and omit `std`. The clock built-in is unavailable in this profile. This finding
does not establish a safe built-in allowlist for drop-ins.

The 250 ms analysis deadline covers input reading and parsing. The 100 ms
policy deadline covers engine creation through result checking. Both include
process startup. Each worker lowers its address-space limit to at most 128 MiB
and disables core dumps before reading data. The supervisor clears the worker
environment, suppresses worker diagnostics and kills and reaps late children.
Unsupported platforms block. These limits are provisional. Measure larger
corpora, memory exhaustion and graph growth before adopting this boundary in
the runtime. Keep legacy authority during shadow evaluation.

See the
[shell policy roadmap](../../../docs/project/diapason-shell-policy-roadmap.md)
for the remaining feasibility and migration gates.

## Decision reduction

The library accepts host-validated findings over one request's reachable
effects. The caller must verify delegation, provenance and coverage of all
required units before constructing grants. Each profile bit identifies a
concrete sandbox configuration in a single host catalogue of up to 64 entries.
Intersect the sets of profiles that satisfy each restriction. A constraint that
no available profile can enforce has an empty mask and blocks dispatch. The
reducer cannot check an OS adapter's enforcement claims.

An unknown ID, duplicate effect, missing graph, evaluator fault or more than
10,000 effects produces a fault. Denials override grants. Uncovered, opaque and
explicitly reviewable effects retain their identifiers for review. Eligibility
still requires final checks, reservation and a bound dispatch token. This
interface has no token issuer.

Run `scripts/check-policy-proofs.sh` with Kani 0.67.0 installed. The script
checks the Kani version through rust-prover-tools and invokes the pinned Verus
toolchain. Set `DIAPASON_VERUS_DIR` to reuse a verified installation. Kani
checks the production precedence function over all boolean inputs and 64-bit
masks. Verus checks the abstract intersection laws and the effect of adding
restrictions. Neither proof covers the conversion of external modules to
findings, OS enforcement, approval binding or the shell analyser.

## Validator boundary

The feasibility worker compares its pinned Rego result and passes the actual
document through `reduce_units`. Supply one slot per active unit, in host
order. An absent unit result is a fault. An explicit empty findings array is
valid and leaves uncovered effects requiring review. A grant can cover only an
ID in the host delegation for that unit. The v1 subset uses a single host ID
per effect and a mask over the current profile catalogue. Unsupported fields,
including host authority claims, fail closed.

The current prototype caps all result documents together at 256 KiB and 10,000
expanded node contributions before deduplication. These conservative limits are
separate from parser limits. Only validated contributions reach the existing
reduction algebra. Eligibility has no dispatch authority. The full request
graph, provenance for explanations, activation and binding remain separate work.
