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
## Fix Round 1

### Changes

- Narrowed testing-verification ownership and key files to disjoint contract and provider/command/domain fixture directories; generated AGENTS, Claude, and OMP surfaces were regenerated from agents/registry.json.
- Made tests/fixtures/agents/registry.json a deterministic expected_outputs entry. Both --write and --check now render and byte-compare it from the canonical registry.
- Added explicit parent-owned path validation for generated manifests, registry/template inputs, the registry golden/test, shared test manifests, root API/app/provider registry files, and migration ordering. Equal file/glob prefixes now overlap.
- Strengthened tests/test_sync_agents.py: it asserts fixture rendering, validates every structured prompt value within the matching per-role AGENTS/Claude/OMP-registry/OMP-definition block, and parameterizes parent-owned-path rejections.

### TDD evidence

- RED: python -m unittest tests/test_sync_agents.py exited 1 with three failures: fixture absent from expected_outputs, missing parent-owned-path rejection, and insufficient whole-surface value coverage.
- Additional RED: the parameterized parent-path test exited 1 for tests/manifests/**, src/app.rs/**, src/api/mod.rs/**, src/providers/registry.rs/**, and migrations/**; each was accepted before the invariant was extended.
- GREEN: python -m unittest tests/test_sync_agents.py output Ran 3 tests ... OK after the generator, registry, and tests were corrected.

### Exact verification results

| Command | Result |
| --- | --- |
| python -m py_compile tools/sync_agents.py tests/test_sync_agents.py | passed; no output |
| python -m unittest tests/test_sync_agents.py | passed: 3 tests, OK |
| python tools/sync_agents.py --check | passed: agent registry and generated outputs are current |
| cargo test | passed: 1 test (tests::rejects_unknown_transfer_mode) |
| git diff --check | passed: no whitespace errors |
| Python LSP diagnostics for tools/sync_agents.py and tests/test_sync_agents.py | passed: 0 diagnostics |

### Fix Round 1 self-review

- Confirmed the fixture is generated rather than hand-maintained, parent-owned files and globs are rejected before ownership overlap checks, and every structured prompt value is checked in its own role block on every applicable surface.
- No concerns known; this remains a standard-library-only registry-generator change.
- Final RED: python -m unittest tests/test_sync_agents.py exited 1 because src/main.rs/**, src/lib.rs/**, and src/providers/mod.rs/** were accepted; after reserving them, the final GREEN run again reported Ran 3 tests ... OK.

## Fix Round 2

### Changes

- Replaced obsolete reserved paths with the actual parent-owned shared manifests at tests/parity/** and migration ordering file at src/db/migrations.rs; retained the other concrete generated, registry, root-module, and test-harness paths.
- Assigned testing-verification the plan-owned tests/*.rs and tests/e2e/** paths alongside its contract and fixture directories. The ownership matcher now distinguishes top-level file globs from recursive directories, preserving disjoint ownership.
- Strengthened renderer coverage to assert canonical name, description, dependencies, owns, tools, role, and every structured prompt list in its rendered section across root AGENTS, Claude AGENTS and role definitions, OMP role definitions, and the OMP registry.
- Regenerated all derived AGENTS, Claude, OMP, and golden-fixture surfaces from agents/registry.json.

### TDD evidence

- Focused RED: python -m unittest tests/test_sync_agents.py ran 4 tests and exited 1 with StopIteration for the missing OMP-registry description assertion.
- Focused RED: python -m unittest tests/test_sync_agents.py ran 4 tests and exited 1 with AssertionError: RegistryError not raised for scratch/bar* and scratch/*baz.
- GREEN: python -m unittest tests/test_sync_agents.py passed all 4 tests after the registry renderer, matcher, reservations, and generated outputs were corrected.

### Exact verification results

| Command | Result |
| --- | --- |
| python -m py_compile tools/sync_agents.py tests/test_sync_agents.py | passed; no output |
| python -m unittest tests/test_sync_agents.py | passed: 4 tests, OK |
| python tools/sync_agents.py --check | passed: agent registry and generated outputs are current |
| cargo test | passed: 1 suite, 1 test |
| git diff --check | passed; no output |

### Files changed

- agents/registry.json; tests/fixtures/agents/registry.json
- tools/sync_agents.py; tests/test_sync_agents.py
- AGENTS.md; .claude/AGENTS.md; .claude/agents/testing-verification.md
- .omp/agents/registry.yaml; .omp/agents/testing-verification.yaml

### Fix Round 2 self-review

- Confirmed tests/parity/** and src/db/migrations.rs are explicitly reserved, while testing-verification owns only disjoint test targets and cannot claim the parent paths.
- Confirmed the new assertions parse and compare each list within its own section rather than searching the whole role block, so duplicated key-file text cannot mask a missing or misplaced field.
- No concerns known; implementation remains deterministic and uses only the Python standard library.

### Fix Round 2 completion follow-up

- Added each canonical description and tool list to its OMP registry entry, then regenerated .omp/agents/registry.yaml.
- RED: python -m unittest tests/test_sync_agents.py exited 1 with StopIteration for the missing OMP-registry description assertion.
- GREEN: python tools/sync_agents.py --write && python -m unittest tests/test_sync_agents.py && python tools/sync_agents.py --check passed; output was wrote 28 generated registry outputs, Ran 4 tests ... OK, and agent registry and generated outputs are current.
- Files: tools/sync_agents.py, tests/test_sync_agents.py, .omp/agents/registry.yaml, and this report.
- Self-review: OMP registry entries now render and independently assert all canonical identity, ownership, tool, and prompt fields in their exact sections; no concerns known.

### Fix Round 2 ownership-validation follow-up

- RED: python -m unittest tests/test_sync_agents.py exited 1 with AssertionError: RegistryError not raised for scratch/bar* and scratch/*baz.
- Implemented a deterministic supported-ownership grammar: exact paths, trailing /** recursive globs, and tests/*.rs; ambiguous partial wildcards now fail closed before overlap checks.
- GREEN: python -m unittest tests/test_sync_agents.py && python tools/sync_agents.py --check passed; output was Ran 4 tests ... OK and agent registry and generated outputs are current.
- Verification: python -m py_compile tools/sync_agents.py tests/test_sync_agents.py && cargo test passed; cargo output reported 1 passed, 0 failed.
- Files: tools/sync_agents.py, tests/test_sync_agents.py, and this report.
- Self-review: supported ownership forms make the overlap validator complete for all accepted patterns and reject the previously accepted ambiguous overlap; no concerns known.

### Fix Round 2 final ownership-metacharacter follow-up

- RED: python -m unittest tests/test_sync_agents.py ran 4 tests and exited 1 with two failures: scratch/file? and scratch/file[ab] were accepted.
- Added regressions for partial-star, question-mark, and character-class forms; all unsupported ownership metacharacters now fail closed.
- GREEN: python -m unittest tests/test_sync_agents.py && python tools/sync_agents.py --check passed: Ran 4 tests ... OK; agent registry and generated outputs are current.
- Final gates: python -m py_compile tools/sync_agents.py tests/test_sync_agents.py && cargo test passed; cargo output reported 1 passed, 0 failed. git diff --check passed with no output.
- Files: tools/sync_agents.py, tests/test_sync_agents.py, and this report.
- Self-review: accepted ownership syntax is now exactly paths, trailing /** recursive globs, and tests/*.rs; the validator has no synthesized-sample gap for accepted forms. No concerns known.
