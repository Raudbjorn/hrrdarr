# Slice map: Reactive-Resume @ ef0c187eb (draft for the stage 0 gate)

Snapshot: 2024 files at `ef0c187eb4748dc25c72500a0641c23d889aab12`.
Token inventory: `extract/inventory/token-counts.tsv`; total full 2,389,289 tokens, compressed 1,164,867 (the pre-run estimate was > 1M). Largest packages by full tokens: `packages/pdf` 742,823, `apps/web` 706,718, `packages/api` 266,167, `packages/fonts` 232,575 (7 files, mostly font data; compression barely shrinks it).

## Partition (from `rrtools check-slices`)

`check-slices` result: 2024 files, 0 errors, 0 reports (clean).

| Slice | Files | Route |
|---|---|---|
| S1a | 80 | spec, thin |
| S1b | 25 | port |
| S1c | 48 | port |
| S2 | 201 | port |
| S3 | 47 | port |
| S4 | 44 | spec |
| S5 | 119 | spec |
| S6 | 507 | spec |
| S7 | 194 | spec, classify only |
| ignored | 759 | n/a |

## Cross-slice coupling (top 15 edges by count)

graph not run: Understand-Anything is a multi-agent job over about 2,000 files that draws on the Claude subscription window, and no spend cap had been set for it. The plan marks the step optional and the partition check does not depend on it. Run `/understand` on `source/` later if the coupling table is wanted; the arr-spec bake-off covers the tool on a pilot first.

## Review items for the author

1. **S1 split.** `packages/resume` hides a stylesheet engine (S1b), an ATS analyzer (S1c) and patch/proposals (S1a). The draft encodes the split; confirm or reject it.
2. **`plugins/` (root).** Parked in `ignored` without review. It is `plugins/reactive-resume`, an agent plugin (name `reactive-resume`, MIT, 8 skills plus the Reactive Resume MCP server, with an OpenAI extension block) that packages job-search help for a coding agent. It is packaging, not product source, but its skills describe intended workflows and are usable as `origin: docs` evidence for S4 and S5.
3. **`packages/dsh-plugin`.** Placed in S5 (AI). Confirm.
4. **`packages/api/src/features/{documents,storage,flags,auth}`.** Fall to S7 by default. `documents` is not export plumbing for one slice: `exports.ts` composes resume and cover-letter exports (markdown, export sections, the PDF export rate limit) and calls `resumeService` and `coverLetterService`; `version-history.ts` is a generic version-history factory; `ownership.ts` is a per-user lock. That is behavior, and in S7 it would only be classified, never extracted. Recommendation: move `documents/**` to S1a or S3 (export) before the pilot. Not changed here because it is the author's call.
5. **e2e specs.** All 14 specs are assigned by filename to the slice they exercise. The spec bodies were not read, so nothing confirms that none spans two slices.
6. **Largest coupling.** not run: graph not run (see above), so there is no basis for a build-order claim.
7. **Dead patterns.** None reported by the checker.
8. **Added during the iteration (not in the plan's draft).** Three files were unassigned on the first run and went to `ignored` with written reasons: `.claude-plugin/marketplace.json` (agent marketplace packaging) and `apps/web/.impeccable/**` (design-tool configuration for the web app). Confirm neither holds product behavior.
