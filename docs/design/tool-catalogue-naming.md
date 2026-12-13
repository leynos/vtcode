# Tool catalogue naming and compatibility

- Status: accepted
- Applies to: 0.157.0 and later
- Related:
  [0.157.0 release notes](../releases/0.157.0.md#catalogue-spelling-renames)
- Related: [developer guide](../developers-guide.md#catalogue-naming)

## Context

Diapason's Rust API mixed two spellings of the same concept. Types such as
`ToolCatalog` and `SessionToolCatalog` used the American `catalog`, while the
project's documentation, prompts and user-facing text used the British
`catalogue`. The split made symbol search unreliable, produced near-duplicate
names in review diffs, and left contributors guessing which spelling a new item
should take.

The spelling is not purely internal. Some `catalog` strings are part of
contracts that outlive a release:

- configuration keys read from `config.toml`;
- wire fields exchanged with providers and ACP clients;
- telemetry metric names consumed by dashboards;
- the persisted pod file `catalog.json`;
- runtime prompt section headers that embedders may already supply.

Renaming those strings would break existing deployments, dashboards and
third-party prompts. So the rename is confined to Rust items, with one
explicitly handled exception: the runtime prompt header moves to the
`catalogue` spelling, and a prompt that still carries the old header is
refreshed in place rather than left alongside the new one (see decision 5).
Every other external contract keeps its existing spelling.

## Decision

1. Rust items use the native `catalogue` spelling. This covers types, traits,
   functions, modules and fields, for example `ToolCatalogue`,
   `SessionToolCatalogueSnapshot`, `PodsStore::load_catalogue`,
   `catalogue_provider_keys` and the `pods::catalogue` module.
2. Old Rust spellings are removed, not deprecated. No `#[deprecated]` aliases
   and no `pub use` shims are added, so the compiler reports every
   in-repository caller that still uses the old name.
3. Serialized names keep their existing `catalog` spelling. Where a Rust field
   is renamed, the serialized name is pinned with an explicit
   `#[serde(rename = "...")]` rather than relying on a default.
4. Persisted data is never rewritten. The pod store continues to read and write
   `catalog.json`; only the accessor names change.
5. Runtime prompt metadata uses the `[Runtime Tool Catalogue]` header.
   Refreshing a prompt removes a legacy `[Runtime Tool Catalog]` section, keeps
   notices that follow it, and `stable_system_prefix_hash` ignores metadata
   under either header so prompt-cache prefixes stay stable across the rename.

## Consumer ports

A catalogue lookup resolves a public name. It conveys no permission to run the
tool. The registry implements admission separately so consumers cannot
substitute fresh arguments after approval. The executor accepts the prepared
value produced by its admission port. A runner can therefore test discovery and
dispatch with fakes, while ACP can keep approval tied to one session.

The legacy registry trait remains available to existing adapters. Its
`resolve_tool_name` method is deprecated in favour of the consumer catalogue's
`resolve_public_name`, which makes public visibility explicit.

## Consequences

- A single spelling is searchable across the workspace, and new items have an
  unambiguous name.
- Library consumers must update call sites; the
  [release notes](../releases/0.157.0.md#catalogue-spelling-renames) list every
  removed and replacement name.
- External contracts are unchanged apart from the runtime prompt header
  described above, so configuration files, dashboards, ACP clients and existing
  pod stores keep working without migration. A legacy `[Runtime Tool Catalog]`
  section is still recognized and removed on refresh, and prompt-cache hashing
  ignores metadata under either spelling.
- The rename is mechanical and reviewable: a diff that changes a serialized
  name, a metric name or a persisted filename is a defect, not a rename.

## Identifier spelling rule

- Status: **proposed**
- Applies to: Diapason-authored identifiers in source and prose

Diapason-authored Rust identifiers use the native spelling, while spellings
that leave the source keep their published form:

1. Rust types, traits, functions, modules and fields take the native spelling,
   for example `ToolCatalogue`, `analyse_workspace`, `fulfilment` and
   `cancelled`.
2. Serialized wire keys, exported schema names and configuration keys keep
   their external spelling. Where a Rust item is renamed, pin the serialized
   name with an explicit `#[serde(rename = "...")]`.
3. Escape sequences, published paths such as `catalog.json`, and fixed foreign
   APIs such as `anstyle::Color` keep their published form.
4. Foreign names, including Git's `color.*` configuration keys, stay backticked
   in prose so the spelling gate ignores them while readers still see the
   original spelling.

The policy is **proposed** because it belongs to the proposed-policy train, and
the spelling gate that would enforce it is not enabled yet. Authoring rules are
in the [documentation style guide](../documentation-style-guide.md).

## Analyse command-skill alias

- Status: **proposed**
- Applies to: the bundled analysis command skill

The command skill has one canonical ID, `cmd-analyse`, which names the bundled
path `.system/cmd-analyse`, and one legacy alias, `cmd-analyze`. Existing
prompts, persisted preload names and saved disable selectors keep resolving
through either spelling.

Alias resolution has one precedence rule, expressed by skill scope: `Repo`
outranks `User`, which outranks `Admin`, which outranks bundled `System`.
Within one scope the first discovered root wins, so the pair is never resolved
by sorted order. Both IDs stay out of the model-invocable catalogue, and
unrelated exact-name duplicates keep the existing last-entry preload contract.

See the [developer guide](../developers-guide.md) for the resolution paths.

## Alternatives considered

- **Keep both spellings and add aliases.** Rejected: aliases hide stale call
  sites and double the public surface for no behavioural gain.
- **Rename the serialized names too.** Rejected: it breaks deployed
  configuration, telemetry dashboards and existing pod stores for a cosmetic
  change.
- **Rewrite persisted data to the new spelling.** Rejected: it would require a
  migration path and would strand older binaries reading the same workspace.
