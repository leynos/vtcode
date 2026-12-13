# Diapason policy feasibility probe

Run from the workspace root on Linux with procfs mounted. The supervisor polls
a process descriptor for each worker. Linux must allow `pidfd_open` and
polling. If monitoring fails, the supervisor terminates and reaps the worker
and reports `fault:worker`.

```sh
printf '%s\n' 'echo example' | cargo run --locked -q -p diapason-policy
```

The probe prints `review` and exits with status 2. A fault prints a fixed
reason and exits with status 1. Never use this experimental binary to grant
permission. It has no dispatch path. The built-in worker switches are private
to the supervisor and their exit codes have no authorization meaning.

See [shell policy examples](../../../docs/guides/shell-policy-examples.md) for
offline rule comparisons, review decisions and a proposed worktree boundary.
The probe cannot grant execution permission.

## Check a manifest offline

The [example manifest](tests/fixtures/manifest.json) requests replacement of a
specific unit at a pinned digest. Check the declarations from the workspace
root on Linux.

```sh
cargo run --locked -q -p diapason-policy -- --check-manifest \
    < crates/codegen/diapason-policy/tests/fixtures/manifest.json
```

A valid declaration prints `declarations_valid` and exits with status 2. A
malformed manifest prints `fault:manifest` and exits with status 1. The worker
accepts a single JSON object up to 64 KiB. Version 1 permits at most 128
relative file paths and 32 dependency pins. Module paths end in `.rego`. Data
and fixture paths end in `.json`. Use lowercase ASCII letters, digits,
underscores, hyphens and interior dots in path components.

Use `mode` set to `add` and omit `replaces` for a new unit. For `replace`,
supply the target unit ID and a `sha256:` digest with 64 lowercase hex digits.
The checker validates the spelling of these pins. It opens no declared files,
checks no installed digests and grants no replacement authority.

## Load declared files on Linux

The library entry point `source::Source::load` accepts an open directory
descriptor from the host. The host must first select a trusted, stable
installation directory. Loading uses Linux `openat2` beneath that descriptor
and rejects symlinks, mount crossings, multiply linked files, unexpected
entries and non-regular files. The loader fails if the kernel cannot enforce
these constraints. It reads up to 256 KiB per declared file and 1 MiB in total,
including the manifest. Directory nesting is limited to 32 levels. Modules must
be UTF-8. Each data file and fixture must contain a JSON object with unique
keys at every level.

The snapshot retains the exact bytes for later evaluation. Its SHA-256 input
starts with the ASCII string `diapason-policy-source-v1` and a zero byte. For
each relative path in byte order, including `manifest.json`, append the path
length, path, content length and content. Lengths are unsigned 64-bit
big-endian byte counts. Formatting changes affect the digest. The host still
has to verify pins, check authority and validate the complete set of units.
Concurrent changes to a live installation do not constitute an atomic update.

## Resolve a candidate set on Linux

For offline discovery, pass open `policies.d` directories to
`discovery::Candidates::discover`. The host chooses every root and principal.
Include all required administrator roots with their exact non-empty sets of
trusted source digests. Omit workspace roots until the user opts in. An empty
root list discovers nothing. The caller must detect missing required roots
before discovery and keep staging directories private throughout the scan.

On Linux, `discovery::PolicyDirectory::user` opens `policies.d` beneath the
account configuration descriptor. After explicit workspace opt-in,
`PolicyDirectory::trusted_workspace` opens `.vtcode/policies.d` beneath the
checkout descriptor. Both reject missing directories, symbolic links and mount
crossings. Pass each handle's `root()` to the same discovery call as the
administrator roots. An open handle pins the directory across renames. It does
not freeze its contents or establish trust in the parent.

Discovery accepts up to 64 roots and 64 units in total. It loads immediate
child directories in lexical order. A stray file, symbolic link, conflicting
unit or mismatched managed inventory rejects the whole set. The returned
`Candidates` exposes the resolved catalogue and a digest-based owner lookup for
the same snapshots. No file becomes active through discovery.

Run `target/debug/diapason-policy --check-root <policies.d>` to check a
non-empty directory as one offline user candidate set. The probe resolves the
entire inventory first. It sends each retained snapshot to a fresh worker in a
sealed memory file, without reopening the source paths. Each worker has 500 ms
to compile its unit and replay its fixtures. The probe reports
`root_fixtures_valid` and exits with status 2 only when every unit passes. A
bad root, dependency or fixture produces a fault and status 1. This offline
check stages the complete root in a temporary generation with a 60-second
deadline. It rejects replacements because the probe holds no delegations. The
generation disappears when the check returns.

Pass up to 64 snapshots to `catalogue::Catalogue::resolve`. Each dependency and
replacement must name a supplied unit and its exact digest. Duplicate IDs,
shared namespaces, cycles and competing replacements fail validation. The
result retains all targets, including units nominated for replacement. It
orders referenced units first and breaks ties by logical ID.

Pass that catalogue to `replacement::select` with the host workspace, time,
revocation epoch and two lookups from one trusted installation snapshot. The
first lookup identifies each owner. The second supplies a verified direct
permission for each replacement. Both content digests, principals, workspace,
epoch and expiry must match. A session cannot replace a persistent control, and
a workspace can replace only its own units. Missing authority rejects the whole
selection. Keep the catalogue for provenance. Selection neither installs units
nor delegates any execution grant.

## Publish a checked snapshot

On Linux, `generation::Barrier<Installed, _>::install` takes the complete set
of host-selected roots and a trust snapshot. The host must include every
required root, exclude untrusted workspaces and supply only verified
permissions. Pass a verifier that compiles and checks the retained bytes of
each unit, including replacement targets. The barrier retains the entire
inventory for audit and exposes surviving sources in catalogue order.

Pass product defaults as `Root::Defaults` with an exact, non-empty inventory of
pinned digests. Keep mandatory administrator controls in separate
`Root::Administrator` inventories. A user replacement requires permission from
the default owner and cannot supersede an administrator control. The final
review callback receives changed logical IDs with before and after values. Each
value identifies the digest, owner, active status and any verified replacement
permission. The callback runs outside the lock. Publication rechecks the
baseline and deadline after review.

For a two-step decision, use `install_with_authority` and supply
`Authority::Delegated` from the host trust store. Authenticate both the product
owner's `Mandate` and the named administrator's approval before calling the
barrier. Both must cover the same user, exact source digests, workspace and
current epoch. Review retains the administrator and both deadlines. The earlier
deadline limits the entire generation. Only this two-step route and direct
permission are representable. A direct approval confers no right to delegate.
These records never come from a unit manifest.

Use `Update::Required` at startup and after revocation. An increased trust
epoch freezes the old generation and requires a fresh submission. A failed
required check keeps the barrier frozen. An optional update needs a live
baseline and cannot revive frozen authority. Sample the barrier clock before
reading Unix time with subsecond precision. Each replacement permission can
shorten the supplied deadline, including time spent checking the candidate.

Use `generation::Barrier` for one installation. Capture a baseline before
validating a candidate. Publish only after every required check succeeds, using
the earliest authority expiry as the monotonic deadline. Discard an invalid
optional update. Freeze the barrier on revocation or invalid mandatory input.
Frozen snapshots remain available for diagnosis.

Pin before analysis and pass the pin to `commit` with a synchronous host
reservation for the exact request. A changed snapshot or expired deadline
rejects the request before reservation. A successful reservation commits the
dispatch, so start the process after leaving the barrier. The host still owns
approval identity, one-use consumption and the sandbox. The offline checker
does not install a live generation.

## Replay one unit's fixtures on Linux

Use the [advisory example](tests/fixtures/advisory/manifest.json) to test a
local unit without installing it.

```sh
cargo run --locked -q -p diapason-policy -- --check-unit \
    crates/codegen/diapason-policy/tests/fixtures/advisory
```

A match prints `fixtures_valid` and exits with status 2. A failed check exits
with status 1. Each run gets a fresh Regorus engine with Rego v1 and strict
builtin errors. Every module must declare exactly the manifest namespace.
Private data is keyed by relative filename, for example
`data.private["data.json"]`. The worker has 500 ms for the entire unit.

Provide at least one [case](tests/fixtures/advisory/case.json). Each case
supplies synthetic version 1 `input`, non-empty positive `effect_ids` and the
exact `expected` result. The checker validates findings with one profile and no
delegated grants. A denial can be a correct test result. Undefined outputs,
unknown effects and printed diagnostics fail the check.

Before running a case, the checker inspects calls in every rule, including
unused rules and nested comprehensions. The offline profile accepts direct
calls to `count`, `is_array` and `min`. It rejects functions defined by the
unit, `with` substitutions and expressions or queries nested 64 levels deep. The
[worktree deletion example](examples/worktree_delete/manifest.json) uses this
profile to test three synthetic containment cases.

The Linux `worktree::observed_inside` helper checks literal relative targets
and descendants from an assigned directory descriptor. For nested working
directories, `worktree::observed_from` binds a relative path to the effective
directory descriptor using Linux `statx` mount and inode identities. The prefix
counts towards both path limits. Each call can inspect up to 1,024 entries
across the whole request, with at most 32 path components and 4,095 bytes per
path. Exceeding a limit leaves containment unproven. The
[example guide](../../../docs/guides/shell-policy-examples.md) describes the
working directory assumption and the need for enforcement during execution.

This local test does not resolve dependency pins, approve a replacement or
verify installation ownership. Keep secrets out of fixtures. Only use the
checker on local directories selected for testing.

## Experimental boundary

Brush parser 0.5.0 (MIT, Rust 1.88, default PEG parser) parses up to 256 KiB of
UTF-8 Bash input without executing it. NUL and invalid encoding block. The
parser preserves command nesting, source adjacency and available UTF-8 spans in
syntax graph version 2. IDs follow depth-first source order within one
document. A parent ID refers to an enclosing compound command or function. The
evaluator rejects forward links and references to closed branches. The
supervisor seals an anonymous Linux memory file before passing it to a separate
Regorus 0.13.0 process. The handoff contains no command text. It is limited to
10,000 nodes and 1 MiB. Malformed input or a failed seal blocks the probe.

Every node remains potentially reachable and opaque. The parser visits each
conditional arm, loop body, group, subshell, coprocess and function body once.
A function body records syntax without asserting invocation. Each nested list
item starts with a containment edge. Pipeline and conditional operators connect
siblings. Nesting beyond 16 parent links faults the entire probe. This syntax
limit is independent of the proposed function call depth. Substitutions within
words remain opaque. Empty input produces one unresolved node. Adjacency does
not establish control flow. No expansion, dialect detection or executable
identity is claimed. The evaluator checks that every opaque ID is included in
the review finding. It compiles one embedded Rego v1 module with strict
built-in errors, then checks the complete result against the required review
finding. User modules are unsupported.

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

## Compare legacy rules offline

The Linux probe can compare a frozen decision with an embedded Rego module.
Supply a single JSON object on stdin. This command runs no proposed command. It
does not install policy or change execution permissions.

```sh
cargo build --locked -p diapason-policy
head -n 1 crates/codegen/diapason-policy/tests/fixtures/migration.jsonl |
    target/debug/diapason-policy --compare-legacy
```

Exit code 2 means a comparison is available. Read `agrees` to identify a
difference. Exit code 1 indicates a fault. Do not treat any exit code or
reported `allow` as permission. A finding applies to a single legacy family.
Other approval, sandbox and tool controls still apply.

The [shared corpus](tests/fixtures/migration.jsonl) uses schema version 1. Set
`expected` to `allow`, `prompt` or `forbidden`. Set `command.family` to one of
the following values.

- `inventory` takes raw `text`, a `config` object containing the six optional
  allow and deny lists, and an explicit `environment` object. Supply the
  effective lists after default resolution. An empty object selects no
  configured patterns. Environment values use the original comma separator. A
  raw prefix can match part of a word. A regex searches within the text. An
  anchored glob treats only `*` and `?` as wildcards. A malformed regex never
  matches but a malformed allow regex still disables default allowance.
- `agent` takes `text`, `deny_regex` and `deny_glob`. The legacy agent
  checker splits on double ampersand, double pipe and semicolon, including
  inside quotes. Its report includes the first matching segment index.
- `argv` takes `words` and ordered `rules`. Each rule has a token array
  `pattern` and a `decision`. The first matching prefix wins. No match gives
  the legacy prompt fallback.

The worker imports the supplied snapshot independently of the launcher
environment. Rego sees only match facts and source metadata. The report
identifies the selected rule and malformed rules by origin, dialect, decision
and zero-based position in the source list. Blank entries retain their
positions. The probe limits input to 64 KiB and 256 non-empty inventory
patterns or token rules. The combined import and evaluation deadline is 100 ms.
The supervisor reads a sealed report and admits only the typed response shape.

Use the following tests to replay the same inventory and token cases against
the existing matchers and the probe. The core suite also covers compound
splitting and the distinction between strict and fallback shell parsing.

```sh
cargo nextest run --locked -p diapason-core --test legacy_policy_compatibility
cargo nextest run --locked -p diapason-policy
```

The command compares individual decisions only. Live shadow comparison,
obligation parity and approval migration remain open.
