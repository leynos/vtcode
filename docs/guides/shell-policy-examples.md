# Shell policy examples

The Linux `diapason-policy` probe evaluates snapshots offline. It does not
install policies, approve requests or execute the command being analysed. The
worktree rule below is a tested design example with synthetic inputs. The
current shell analyser cannot prove these path facts.

## Quick reference

| Question                                                     | Example                                       | Result                                    |
| ------------------------------------------------------------ | --------------------------------------------- | ----------------------------------------- |
| Does an existing inventory denial win over a matching allow? | [Compare a snapshot](#compare-a-snapshot)     | Forbidden for that rule family            |
| What happens when analysis is incomplete?                    | [Opaque input](#opaque-input)                 | Review                                    |
| Can a recursive forced deletion reach outside this worktree? | [Worktree confinement](#worktree-confinement) | Deny unless every target is proven inside |

## Check a drop-in directory on Linux

Start with the
[advisory example](../../crates/codegen/diapason-policy/tests/fixtures/advisory/manifest.json).
Its
[fixture](../../crates/codegen/diapason-policy/tests/fixtures/advisory/case.json)
asks for review of effect 1. Copy the whole directory, including the module,
private data and expected finding, into an empty staging directory.

```sh
root=$(mktemp -d) || exit 1
cp -R crates/codegen/diapason-policy/tests/fixtures/advisory "$root/example"
cargo run --locked -q -p diapason-policy -- --check-root "$root"
```

A successful offline check prints `root_fixtures_valid` and exits with status
2. The copy stays in the temporary directory for experimentation. Change the
expected finding in the copy to `deny`, leaving the data unchanged. The same
command now prints `fault:fixtures` and exits with status 1. A duplicate unit
ID or an unauthorized replacement produces `fault:source`.

### Where the host looks

The host API opens account units under `<user-config>/policies.d/<unit>/`. Only
an explicit trust decision by the host can include
`<workspace>/.vtcode/policies.d/<unit>/`. The offline probe reads only the
directory you specify. Copying files into a checkout cannot activate rules in a
running session.

### What can change

An ordinary addition keeps existing units active. A replacement must name the
exact target ID and content digest. For example, a user can replace a product
default only when the host supplies a verified permission for both digests and
this workspace. Another administrator restriction still applies. A workspace
can replace only its own rules. A manifest cannot grant itself permission, and
the offline checker supplies none.

The host reviews changes to ownership, active units and replacement authority
before publication. A required update that fails verification blocks new
reservations until a complete installation succeeds. A failed optional update
leaves the previous inventory in force until expiry or revocation. See the
[host contract](../../crates/codegen/diapason-policy/README.md#publish-a-checked-snapshot)
for deadline and verification requirements.

## Compare a snapshot

The following snapshot has a raw allow prefix and a more restrictive deny glob.
The text is a sample string. The comparison uses only the supplied inventory
and environment.

```json
{
  "schema_version": 1,
  "expected": "forbidden",
  "command": {
    "family": "inventory",
    "text": "sample one",
    "config": {"allow_list": ["sample"], "deny_glob": ["*one"]},
    "environment": {}
  }
}
```

From the repository root, run the matching
[fixture](../../crates/codegen/diapason-policy/tests/fixtures/migration.jsonl)
through the
[legacy rule selector](../../crates/codegen/diapason-policy/src/legacy.rego).

```sh
cargo build --locked -p diapason-policy
sed -n '4p' crates/codegen/diapason-policy/tests/fixtures/migration.jsonl |
    target/debug/diapason-policy --compare-legacy
```

Exit status 2 denotes a report. Check `agrees` against the frozen expectation.
Status 1 means the comparison failed. An allow in one family leaves all other
permission checks in force. The
[probe guide](../../crates/codegen/diapason-policy/README.md#compare-legacy-rules-offline)
covers token rules, compound commands, limits and source positions.

## Opaque input

The
[uncertainty rule](../../crates/codegen/diapason-policy/src/uncertainty.rego)
asks for review of effect IDs supplied by the host. Even a simple command
requires review while the probe lacks enough evidence to classify it.

```sh
printf '%s\n' 'echo example' | target/debug/diapason-policy
```

Expect `review` and exit status 2. An evaluator fault blocks the request.

## Worktree confinement

The
[Rego example](../../crates/codegen/diapason-policy/examples/worktree_delete/policy.rego)
expresses the requirement “do not run recursive forced removal outside the
assigned worktree”. It evaluates deletion effects. The spelling of `rm -rf`
alone does not establish which paths a process can affect.

For example, a host could present the following synthetic node after resolving
two operands, one inside and one outside the assigned worktree.

```json
{
  "schema_version": 1,
  "graph": {
    "schema_version": 2,
    "nodes": [{
      "id": 3,
      "operation": "delete",
      "recursive": true,
      "force": true,
      "all_targets_inside_assigned_worktree": false
    }]
  }
}
```

The rule denies effect 3 with reason `worktree_containment_unproven`. It also
denies a missing, null or non-boolean containment assertion. With a boolean
`true` this rule contributes no denial. Without a separate authorized grant the
host still requests review. Ordinary deletions without both flags are outside
this particular rule's scope.

On Linux the
[read-only observer](../../crates/codegen/diapason-policy/src/worktree.rs) can
supply this fact in tests. It starts at an already assigned worktree descriptor
and takes the complete list of expanded relative operands. Use
`observed_inside` when the worktree root is the working directory. For a
command launched from a subdirectory, `observed_from` also takes the host's
working directory descriptor and its worktree-relative path. For example, for
`rm -rf build` in `pkg`, the host supplies `pkg` and the operand `build`. The
observer checks `pkg/build` from the assigned root. It matches the mount and
inode of `pkg` against the working directory descriptor before and after the
walk. A sibling checkout, a replaced directory or unavailable identity evidence
leaves containment unproven.

The observer checks every target and descendant. Absolute paths, empty
components, `.`, `..`, symlinks, mount crossings, special files and missing
entries all leave containment unproven. This conservative subset also protects
the root itself. A new check after a file becomes a symlink yields a denial.
The observation does not keep a path from changing afterwards.

A production host would need to perform the following steps before relying on
such a rule.

1. Bind a trusted worktree identity to the session. A sibling checkout of
   the same repository is outside the boundary.
2. Normalize flags and resolve every expanded operand from the effective
   working directory. Include intermediate symlink traversal and mount
   boundaries. A string prefix is insufficient. Reject malformed effect records
   and keep unknown executable behaviour opaque.
3. Require a confinement profile that enforces the boundary through dispatch
   and execution, including changes after analysis. Block when enforcement is
   unavailable. Protecting the worktree root itself requires an additional
   restriction.

On Linux, replay the
[unit](../../crates/codegen/diapason-policy/examples/worktree_delete/manifest.json)
with the inside, outside and unknown fixtures. The checker reads synthetic
facts and never runs a deletion command.

```sh
cargo run --locked -q -p diapason-policy -- --check-unit \
    crates/codegen/diapason-policy/examples/worktree_delete
```

Expect `fixtures_valid` and exit status 2. That confirms all three expected
results, including the denials. Run the reducer tests to verify the final
decision when no other policy grants the request.

```sh
cargo nextest run --locked -p diapason-policy --test worktree_delete
```

For another proposed policy, see the
[secret-egress example](../design/diapason-shell-policy-design.md#6-regorus-contract-and-decision-algebra).
