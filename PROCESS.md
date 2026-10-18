# arr-spec workspace

- Design: `docs/superpowers/specs/2026-10-18-arr-spec-design.md`; vocabulary: `CONTEXT.md`
- Plans: `docs/superpowers/plans/`
- Tools: `tools/` (uv project `arrtools`; `rrscript` runs Plan 1's shell scripts from the pinned commit)
- Tests: `cd tools && uv run pytest -q`
- Pins: `pins.json` (sources and the rrtools commit); run configuration and call caps: `run.toml`
- Snapshots: `source/radarr`, `source/sonarr` (gitignored)
- Private fixtures: `private/` (gitignored, never committed)
