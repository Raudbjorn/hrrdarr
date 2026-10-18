# arr-spec: combining Radarr and Sonarr into a single spec

Status: **derived from the author's answers in the grilling session of 2026-10-18; not yet reviewed as a document.**
Vocabulary is in `CONTEXT.md` (Single spec, Stapled spec, Concept, Record, Media kind, Variation, Drift). The process
this tests is `~/dev/rr-reimpl/docs/superpowers/specs/2026-10-17-rr-reimplementation-process-design.md`.

## 1. Purpose

An **instrument**, not a product build. Two closely related codebases (`~/drr/radarr`, `~/drr/sonarr`) are extracted
into one spec, to measure how much the extraction process and the candidate tools generalise, where they duplicate
work, and what the output of a formalised process looks like.

Success is what generalised and what broke, not completeness. The single spec must be implementable as one codebase and
must cost less to implement than the two codebases' specs implemented in sequence (CONTEXT: Single spec; Stapled spec is
the failure). Nothing is built in this challenge.

## 2. Settled decisions

| Topic | Decision |
|---|---|
| Unification depth | Shared concepts are written once, with per-media-kind variations. An abstraction ("media item") is added only where two concepts are identical modulo nouns, and is flagged `abstraction: proposed` for the author. |
| Drift | A difference not driven by media kind is **drift**. It is never silently kept: it becomes a `decide` item citing both sides, with a proposal (default: adopt the superset unless the extra is stack-incidental). |
| Target stack | Unknown at extraction time. Nothing assumes TCP, HTTP, OpenAPI or any transport. Interfaces other tools use are recorded as capabilities; their transport is a stage 5 decision. |
| Scope | Everything, written as concepts (feature, capability, data). Source tests are **evidence for records**, not the boundary; the target's test bar does not depend on the source's tests. |
| Structure | Three tiers: records (per file, small model), concepts (per directory, large model), reconciliation (across the codebases, large model). A concept makes no claim without a record id; a deterministic check verifies the ids exist and that every record is covered. |
| Pairing | Before any model call, files are paired by path after normalising product names. `same` files are extracted once; `near` files are extracted once plus a delta extraction for the sibling; `far` and unpaired files are extracted separately. |
| Stages | 0-3 plus pairing, reconciliation and a spec-kit export sketch. Stages 4-6 are not run, but the spec must say exactly what each needs (section 6). Every output carries the evidence label "oracle: none; weaker evidence" (citations and refutation are the only evidence). |
| Tools under test | Understand-Anything and Reversa (the installed `@pnocera/reversa` 1.2.50, unchanged). `codebase-audit` and `whats-left` are out. Tools run on throwaway copies of the snapshots, pilot first. |
| spec-kit | An export format. Records are exportable to a spec-kit project; evaluated by a converter sketch for one concept. Its workflow is not adopted. |
| Workspace | `~/dev/arr-spec/`, reusing `rrtools` as a library pinned by commit. |
| Spend | The cap is expressed in calls per tier per run (no dollar metering is built). Pilot figures: at most 300 file-tier calls and 30 directory-tier calls, retries included. The figure lives in `run.toml`. |

## 3. Pipeline

```
snapshot (pinned, git archive) -> pairing -> extraction (file tier) -> verify (rrtools) ->
concept synthesis (directory tier) -> reconciliation -> concept checks -> handoff + proxies + export
```

1. **Snapshot.** `tools/snapshot.sh` from `rrtools`, run by pinned commit, into `source/radarr` and `source/sonarr`.
2. **Pairing.** `arrtools pair` writes `extract/pairs.tsv`. Classes: `same`, `near`, `far`, `radarr-only`, `sonarr-only`.
3. **File tier.** One headless call per extraction unit produces rule records and entity records, each citing lines.
   Rule records are verified by `rrtools verify-citations` unchanged; entity records by `arrtools verify-entities`.
4. **Directory tier.** One call per scope directory writes concept documents from the records of both codebases, plus
   one reconciliation call per scope.
5. **Checks and views.** `arrtools check-concepts`, then generated `handoff/`, `reports/proxies.md`, `export/speckit/`.

Model tiers (author's mapping): the file tier uses `gpt-6-luna` through `codex exec`; the directory tier and
reconciliation use `gpt-6-astra`; refuters are the other vendor (Claude `haiku` for the file tier, `opus` for
directories). Both CLIs are driven headless with the prompt on stdin and schema-constrained output. This is a hypothesis
the pilot tests, not a result.

## 4. Output shape

```
~/dev/arr-spec/
  CONTEXT.md  pins.json  run.toml
  source/{radarr,sonarr}/              snapshots, gitignored
  extract/pairs.tsv                    pairing result
  extract/inventory/dirs-{radarr,sonarr}.tsv
  extract/pilot-scope.txt              directories in scope for the pilot
  extract/<repo>/records/*.jsonl       tier 1: rule and entity records, cited
  spec/concepts/<slug>.md              tiers 2-3: THE single spec
  spec/index.md  spec/drift.md         generated views
  handoff/stage4-oracle.md  stage5-target.md  stage6-build.md
  reports/proxies.md
  bakeoff/<tool>/<repo>/  bakeoff/comparison.md
  export/speckit/specs/NNN-slug/spec.md
```

A concept file is YAML front matter (machine-checked) plus a prose body in which every claim line ends with record ids in
square brackets:

```yaml
id: C-0042
title: Quality profile evaluation
tier: capability                 # feature | capability | data
applies_to: [movie, series]
abstraction: none                # none | proposed
records: [RQUA-001, SQUA-004, ENT-QUA-001]
variations: [{media_kind: movie, summary: "...", records: [RQUA-009]}]
drift: [{id: D-0007, summary: "...", sides: {radarr: [RIDX-012], sonarr: []}, verdict: decide, question: "..."}]
evidence: {cites_verified: true, refuted_sample: 0.2, oracle: none}
needs:
  stage4: {scenarios: [{id: S-0301, given: "...", when: "...", then: "...", records: [RQUA-001]}], fixtures: [], external: []}
  stage5: {decisions: [D-0007], stack_capabilities: [scheduled-jobs]}
  stage6: {depends_on: [C-0011], size_proxy: 14}
```

Record ids: the first letter is the codebase (`R` Radarr, `S` Sonarr), the rest an area code (`RQUA-001`); entity ids are
`ENT-<area>-<n>`; concepts `C-0000`, drift `D-0000`, scenarios `S-0000`.

## 5. Evidence and the proxies

Stage 4 (the oracle) is skipped: only .NET 9 runtimes are installed against an SDK pinned at 10.0.402, and the live
instances hold personal data. Accuracy therefore rests on citation verification and refutation, which the process spec
calls weaker evidence. Every generated report says so.

`reports/proxies.md` states each proxy and labels it a proxy for "cheaper to implement":

- concept count, single spec vs the sum of the per-media-kind projections;
- tokens an implementer must read, single spec vs the sum of the projections;
- a projection check: each codebase's records are covered by concepts applicable to its media kind (nothing lost in the
  merge);
- citation pass rate (a re-run of the cite check by `arrtools proxies --source`; `verify-citations` stays the gate) and
  refutation sample rate (from concept `evidence`, self-reported);
- stack-term leakage in concept bodies.

None of these proves implementation time. Real proof would implement a slice, which is out of scope.

## 6. What stages 4-6 need from the spec

The generated `handoff/` documents list, per concept, what the next stage requires and whether the spec provides it:

- **Stage 4 (oracle):** acceptance scenarios (given/when/then) citing records; fixtures needed; external systems the
  behavior depends on (indexers, download clients, metadata providers) that would need recorded fixtures; the concepts
  with no scenario (a gap list).
- **Stage 5 (target definition):** every `decide` item (drift, abstractions, interfaces other tools use), the stack
  capabilities each concept needs (scheduled jobs, filesystem watching, an HTTP client, ...) as capability-matrix input.
- **Stage 6 (build):** the concept dependency order (a DAG, with cycles reported), a size proxy per concept, and the
  definition of done (scenarios plus data shapes).

## 7. Known limits of the approach

- Pairing by path catches renamed counterparts only where the rename is a product name. Counterparts such as
  Movies/Tv are left to the directory tier.
- Near files can differ in exactly the interesting lines; the delta extraction sees the diff and the base records, and
  cites are verified in both files.
- Headless runs carry the CLI's own context overhead. The Claude call is isolated (no hooks, MCP, skills or tools); the
  Codex call ignores user config and rules. The read-only Codex sandbox still permits reads, so it is not a security
  boundary.
- Refutation across vendors reduces shared blind spots; it does not remove them.

## 8. Not claimed

- No extraction, refutation or merge has been run. Pairing counts quoted in this design (944 identical after name
  normalisation, 894 near, 497 far over 2,335 raw shared paths) are from a one-off shell measurement, not from `arrtools`.
- The output shapes of `codex exec` and `claude -p` were observed once each on 2026-10-18 (codex-cli 0.163.0, Claude Code
  2.1.302) with a trivial prompt.
- The spec-kit mapping was checked against `specify` 1.2.1's `spec-template.md`, not against its slash-command workflow.
