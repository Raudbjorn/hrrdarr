# RR re-implementation workspace

- Specs: `docs/superpowers/specs/` (process spec and the Open Design overlay spec)
- Plans: `docs/superpowers/plans/`
- Tools: `tools/` (uv project `rrtools`; `snapshot.sh`, `inventory.sh`)
- Tests: `cd tools && uv run pytest -q`
- Pins: `pins.json`, written by `tools/snapshot.sh`
- Private fixtures: `private/` (gitignored, never committed)
