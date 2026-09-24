# Task 0 Report — Normalize the Three Harness Registries

## Status

COMPLETE

## Implementation summary

- Added `agents/registry.json` as the sole hand-edited canonical registry for exactly the 12 required roles. Every entry has exactly the required identity, dependency, ownership, tool, and structured prompt-section fields.
- Added deterministic, standard-library-only `tools/sync_agents.py` and committed templates in `agents/templates/`. `--write` renders root and Claude registries, all Claude/OMP role definitions, and the OMP registry; it removes legacy OMP aliases. `--check` validates canonical shape, role set/aliases, dependency names/cycles, clean-room text, ownership overlap, stale/missing outputs, and leftover alias definitions by byte comparison.
- Regenerated all three harness surfaces. Claude definitions now explicitly include Dependencies and Owns; OMP definitions include matching `name`, `version`, `author`, explicit `dependencies: []` where applicable, all structured prompt sections, and registry filenames that resolve to the generated files.
- Added a golden round-trip fixture and focused unittest coverage for generated outputs, all 12 resolvable OMP definition files, identity metadata, explicit empty dependency lists, and required validation failures.
- Added ignore rules for `__pycache__/` and `*.pyc`; the final commit contains no generated Python bytecode.

## RED and GREEN evidence

- Initial RED: `python -m unittest tests/test_sync_agents.py` exited 1 before production implementation. Its focused test failed because `tools/sync_agents.py` did not exist: `/usr/bin/python: can't open file .../tools/sync_agents.py: [Errno 2] No such file or directory`.
- Initial GREEN: after adding the canonical registry, templates, generator, and generated outputs, `python tools/sync_agents.py --write && python -m unittest tests/test_sync_agents.py` passed (initial focused test: 1 test, OK).
- Corrective RED: strengthened identity/path coverage failed against the earlier generated definitions because Claude outputs lacked `## Dependencies`; the test also specified explicit empty-list rendering.
- Corrective GREEN: after adding Claude dependency/ownership sections, OMP identity metadata, and explicit empty lists, the focused suite passed (2 tests, OK).

## Exact verification results

| Command | Result |
| --- | --- |
| `python -m py_compile tools/sync_agents.py tests/test_sync_agents.py` | passed |
| `python tools/sync_agents.py --check` | passed: `agent registry and generated outputs are current` |
| `python -m unittest tests/test_sync_agents.py` | passed: 2 tests |
| `cargo test` | passed: 1 test (`tests::rejects_unknown_transfer_mode`) |
| `git diff --check` | passed: no whitespace errors |

## Files changed

- Canonical inputs and generator: `agents/registry.json`, `agents/templates/agents-md.txt`, `agents/templates/claude-md.txt`, `agents/templates/omp-yaml.txt`, `tools/sync_agents.py`.
- Golden coverage: `tests/fixtures/agents/registry.json`, `tests/test_sync_agents.py`.
- Generated surfaces: `AGENTS.md`, `.claude/AGENTS.md`, all 12 `.claude/agents/<canonical-role>.md` files, `.omp/agents/registry.yaml`, and all 12 `.omp/agents/<canonical-role>.yaml` files.
- Removed obsolete OMP aliases: `command-queue-scheduler.yaml`, `download-client-qbittorrent.yaml`, `horizontal-expansion.yaml`, `indexer-torznab.yaml`, and `ui-feature-parity.yaml`.
- Task artifacts and hygiene: `.gitignore`, restored `.superpowers/sdd/ultrasonic-full-sonarr-parity-plan/task-0-brief.md`, and this report.

## Self-review findings

- Completeness: confirmed the exact canonical role set, exact entry field set, disjoint owned source globs, acyclic dependencies, required prompt sections, clean-room constraint, fixture round trip, generated-output byte checks, and 12 registry-to-file identity resolutions.
- Quality: the generator has no third-party dependencies, validates before writing, writes deterministically, and scopes cleanup to generated definition directories. Empty dependencies render as YAML flow sequences rather than null.
- YAGNI: no YAML/templating dependencies, dispatcher framework, or additional registry abstractions were introduced; Python's standard library and three required templates are sufficient.
- Test behavior: negative tests cover missing fields, aliases/missing canonical role, unknown dependency, cycle, and ownership overlap. The generated-output test executes the actual `--check` CLI and validates Claude/OMP identity metadata and paths.

## Concerns

None known. The frontend has no configured test script, and this registry-only task does not alter frontend production code.
