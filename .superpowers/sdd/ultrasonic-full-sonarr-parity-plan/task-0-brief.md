# Task 0: Normalize the three harness registries

## Requirements

Before coding worktrees, add `agents/registry.json` as the sole canonical registry. Each of 12 entries has exactly `name`, `description`, `dependencies`, `owns`, `tools`, and structured prompt sections `role`, `context`, `responsibilities`, `key_files`, `constraints`, `success_criteria`, and `handoff`; `owns` source globs do not overlap.

- Add `tools/sync_agents.py` using the Python standard library plus committed templates in `agents/templates/{agents-md,claude-md,omp-yaml}.txt`. `--write` deterministically renders root `AGENTS.md`, Claude definitions, and Oh My Pi definitions/registry without losing prompt sections; `--check` byte-compares golden output and rejects missing roles/fields, aliases, dependency names/cycles, or overlapping ownership.
- Clean-cut over narrower Oh My Pi aliases to canonical names, add missing notification/metadata/import-list/testing roles, and remove aliases after generation drops references. Preserve first-deliverable specialization in structured responsibilities, not a lossy description.
- Add `tests/fixtures/agents/registry.json` golden round-trip coverage; generated definitions must retain every constraint/handoff/acceptance section.
- After `python tools/sync_agents.py --check`, the parent will launch one read-only identity task per canonical role; each must report name/dependencies/owned globs and success criteria before writing dispatch.

## Gate

Generated definitions are byte-current/lossless, dependency graph acyclic, ownership disjoint, and all 12 identity dispatches resolve.

## Binding global constraints

- Canonical roles are exactly: `schema-migration`, `provider-framework`, `indexer-providers`, `download-client-providers`, `command-queue`, `search-grab-pipeline`, `import-pipeline`, `ui-features`, `notification-providers`, `metadata-providers`, `import-list-providers`, and `testing-verification`.
- The registry is the sole hand-edited source; generated AGENTS/Claude/OMP files are deterministic outputs.
- `owns` globs must be disjoint across roles and must not assign parent-owned shared manifests, root module registries, `src/app.rs`, `src/api/mod.rs`, provider registry composition, or migration ordering.
- Use only Python standard library. Do not add third-party Python dependencies.
- Preserve the GPL clean-room boundary in every generated prompt: Sonarr source is requirements/behavior reference only; never port C# logic directly.
- Follow TDD: first create a focused failing validation/golden test or invoke `--check` against deliberately absent outputs and record the failure; then implement minimally and make the focused tests pass.
- Commit all task changes on the task branch. Do not edit another worktree or dispatch subagents.
