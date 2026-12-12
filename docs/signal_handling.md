# Signal Handling Architecture

Editor clients use ACP cancellation. The double-interrupt gesture belonged to
terminal chat and has been removed. See
[Headless command migration](development/diapason-headless-migration.md#authentication-and-interruption).

## Process Group Management

Child processes are managed using process groups to ensure clean termination.
The implementation remains in
`crates/codegen/diapason-bash-runner/src/process_group.rs`:

- Child processes are spawned in their own process groups.
- On Linux, `PR_SET_PDEATHSIG` ensures children receive SIGTERM when the parent
  exits.
- `graceful_kill_process_group()` implements staged termination (SIGTERM then
  SIGKILL).

The former emergency terminal cleanup and interactive exit command sections are
retired with the renderer.
