# Resolve capabilities for the selected provider instance

## Purpose and scope

Issue #41 covers the request snapshot in the first stage of #39. Two
configurations can have the same display name and model while disagreeing on
tools and reasoning. The selected provider must determine both flags. Leave
adapter selection, routing, shared quota and wire formats unchanged.

## Progress

- [x] Remove the shared name and model cache while retaining the existing
  helper signature for callers.
- [x] Exercise both lookup orders, concurrent instances, model switching,
  configuration replacement and ACP request shaping.
- [x] Check formatting, lint the ACP and LLM targets and run six focused
  regression cases.
- [ ] Verify hosted checks and review against the published commit.

## Decision log

Use the resolved provider instance on each call. This removes invalidation
state and avoids introducing an identity derived from secrets. ACP snapshots
the flags once when preparing a prompt. The public helper retains its name for
source compatibility.

## Surprises and risks

The removed cache had the only discarded insertion result in its module. Clippy
identified the resulting stale lint expectation, which was removed. A later
optimization must preserve isolation across instances.

## Validation and outcomes

From the workspace root run `cargo fmt --all -- --check`, then
`cargo clippy --locked -p diapason-llm -p diapason-acp --all-targets -- -D warnings`.
Run the focused regressions with the following command.

```sh
cargo nextest run --locked -p diapason-llm -p diapason-acp \
    -E 'test(capability_snapshots) | test(acp_prompt_snapshot_shapes_tools_and_reasoning_for_each_instance)'
```

On the 12 December 2026 candidate based on `c800fb384`, all six cases passed.
The two ACP cases check both tool admission and the selected reasoning effort.
The four provider cases cover the other orderings and profile transitions.
