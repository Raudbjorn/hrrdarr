# Agent specs

Canonical source for the 12 specialist agent definitions. `.claude/agents/*.md`
and `.codex/agents/*.toml` are generated from `agents/*.yaml` — edit the spec,
never the output.

## Usage

    python3 tools/agent-specs/sync.py           # regenerate outputs
    python3 tools/agent-specs/sync.py --check   # verify, exit 1 on drift

`--check` never writes. It reports generated files that differ from the specs,
generated files missing from disk, and agent files in `.claude/agents/` or
`.codex/agents/` that have no spec.

## Spec format

`agents/<name>.yaml`; `name` must match the filename.

| key | goes to |
| --- | --- |
| `name`, `description` | both outputs |
| `tools` | `.claude` frontmatter |
| `role`, `role_description`, `when_to_invoke` | `.codex` `## Assignment` block |

Everything after the closing `---` is the shared instruction body: verbatim in
`.claude`, and prepended with the assignment block (outer blank lines trimmed)
in `.codex`.

Frontmatter is parsed line by line (`key: value`), not as YAML, so values may
contain `: ` — except `name`, `description` and `tools`, which become Claude's
YAML frontmatter and must stay plain scalars.

## Stale OMP agents

`.omp/agents/*.yaml` predate this layout and are not generated. `sync.py` writes
`.omp/agents/README.md` marking them stale and listing them; the YAML files are
kept, not deleted.
