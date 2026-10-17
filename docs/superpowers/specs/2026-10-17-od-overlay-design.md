# Open Design overlay: AI layer for documents, letters and lettering

Date: 2026-10-17
Status: approved by author
Base: `2026-10-17-rr-reimplementation-process-design.md` (RR re-implementation process spec), including its section 15
(overlay mode). This document is an **instance of overlay mode** and does not repeat the generic rules in section 15.
Donor under study: `~/projects/open-design`, branch `integrate/impact-5`, commit
`d9b4262db295492843ea6a841cf86c4b2002b0ba` (OD v0.25.0, Apache-2.0)

## 1. Goal and intent statement

> Add Open Design's brief → compose → generate → critique → export AI layer behind Reactive-Resume's existing UX, for
> **documents, cover letters and lettering**. Control originality on four axes (layout, voice, grounding,
> genericness). The result must run against local models through llama.cpp, for a single user, on Linux.

This is a partial extraction. Most of Open Design is deliberately left out (section 4).

Constraints inherited from the base spec (section 2 there): Linux only; local-first single user; llama.cpp support; the
model calls its own MCP servers (the tool surface lives in the core and is exposed over stdio; the in-app agent is an
MCP client of it, a reading the author has not explicitly confirmed).

"Lettering" covers both readings, confirmed by the author: **typography systems** for documents and letters, and
**generated lettering art** (monogram, letterhead, logotype, signature) through image generation.

## 2. Relationship to the base

- The overlay attaches to the base **only through seams** (section 5). The base spec has not been executed, so base
  rule ids do not exist yet; `base_ref` stays null until it does.
- Pins: base spec revision and `target/seams.md` hash are recorded in `STACK.md` at the cut gate.
- The base's slices S1b (stylesheet), S1c (ATS), S2 (rendering), S3 (export), S4 (cover letters), S5 (AI) and S6 (UI) are
  the attach points. S1c matters most: the ATS analyzer is the deterministic ceiling for layout originality in résumés.

## 3. Donor pin and licensing

Pin: commit above; branch `integrate/impact-5`. Recorded and excluded:

| Item | Handling |
|---|---|
| Modified `package.json` | 4 added `onlyBuiltDependencies` entries (build allowlist). No behavior. Excluded. |
| Untracked `data/sessions/` | Session data. Not read. |
| Untracked `spoon-export-nexu-io-open-design-2026-10-15.json`, `...-16.json` | Session exports. Not read. |

Licensing: OD is Apache-2.0 (verified from `package.json`). Bundled skills can carry their own license, for example
`skills/writing-guidelines` ships a `LICENSE`. Every rule whose behavior is verbatim prompt or skill text carries
`verbatim_text: true` and an SPDX `license`. This flags review; it is not a compatibility assessment.

## 4. Scope

**In (candidate core areas, measured in tracked LOC):**

| Area | Path | LOC |
|---|---|---|
| Prompt composition | `apps/daemon/src/prompts` | 4,668 |
| Contracts, prompts | `packages/contracts/src/prompts` | 5,757 |
| Critique loop | `apps/daemon/src/critique` | 5,392 |
| Critique UI | `apps/web/src/components/Theater` | 2,227 |
| Plugins, atoms, pipeline | `apps/daemon/src/plugins` | 14,796 (to be trimmed) |
| Skill loading | `apps/daemon/src/skills.ts` | 1,190 |
| Plugin runtime | `packages/plugin-runtime/src` | 1,219 |
| GenUI forms | `apps/daemon/src/genui` | 612 |
| Anti-slop lint, craft | `lint-artifact.ts` 1,000; `craft.ts` 103; `craft/` 1,948 | 3,051 |
| Media generation | `apps/daemon/src/media` 7,457; `routes/media.ts` 1,353; `media-adapters` 588 | 9,398 |
| Document and lettering skills | `skills/{resume-modern,doc-kami-parchment,writing-guidelines,design-brief,taste-skill,brandkit}` | ~3k |

Candidate directories sum to **≈51k LOC** (the table rows added up). After trimming `plugins/` (marketplace and install
code) and moving the media provider adapters to frontier, I **estimate** a core of 25-30k LOC. For scale:
`apps/daemon/src` alone is 721 files and ~298k LOC; `apps/web/src` has 842 files; `design-systems/` has 4,015 tracked
files.

**Default excludes:** analytics and observability; desktop, packaged shells and updater; marketplace, registry and
community-plugin publishing; pets; deploy and Docker; i18n content; automations and routines; collab; connectors
(Composio); live artifacts; Figma and code-migration scenarios; deck, video and audio; AMR wallet and auth.

**Catalog rule (15.8) applies** to skills (455 tracked files), design systems (154), image prompt templates (49) and
image-template plugins (45). Extract schema, resolution behavior and author-chosen exemplars, not per-entry rules. Thin
wrapper skills (`doc`, `docx`, `minimax-docx`, `copywriting`, `color-expert`, `design-md`, `brand-guidelines`,
`imagegen`; 42-44 LOC each) get a one-line card.

## 5. Seams (all `proposed`)

| Seam | Base attach point | OD concern |
|---|---|---|
| `SEAM-AI-PROVIDER-PORT` | S5 provider port plus llama.cpp adapter | Agent runtime and BYOK (frontier) |
| `SEAM-ASSISTANT-PANEL` | S6 builder assistant UI | Chat, question forms, run-stream rendering |
| `SEAM-DOC-COMPOSE` | S4 cover letters, S1a resume content | Skill-driven document run |
| `SEAM-SKILL-REGISTRY` (new port) | S5 | Skills protocol, atoms, plugin-runtime |
| `SEAM-CRITIQUE` | S5, S6, S1c ATS as a deterministic signal | Design Jury |
| `SEAM-LINT-CHECKS` | S1a data, S2 render | Anti-slop lint and craft rules |
| `SEAM-TYPOGRAPHY` | S1b stylesheet, S2 fonts and templates, S6 settings | `craft/typography*`, DESIGN.md tokens |
| `SEAM-IMAGE-PORT` (new port) | S2 picture and asset slots, storage port | Media generation, image prompt templates |
| `SEAM-EXPORT` | S3 PDF and DOCX | docx skills (overlap with RR's DOCX export; likely `replaces` or `conflicts`) |
| `SEAM-ORIGINALITY` (new) | S1b/S2 (layout, capped by S1c), S5 (voice), S1a (grounding) | Dials plus a new genericness score |

## 6. Seed flows

Each flow must be backed by at least one donor test or e2e path, or it is flagged `untested` (15.11).

| Flow | Trace |
|---|---|
| F1 | Brief → skill → compose → run → critique → export (the spine) |
| F2 | Discovery question form and direction picker |
| F3 | Prompt composition, **both** paths (legacy daemon prompts and OD Next) |
| F4 | Skill resolution: triggers, modes, atoms, the `ensure-core-stages` floor |
| F5 | Critique loop: panel, composite, threshold, convergence, events |
| F6 | Lint → repair prompt loop (`lint-artifact.ts` builds the "fix these issues" message) |
| F7 | Design system and typography → tokens → prompt injection |
| F8 | Lettering media: request contract, prompt templates, adapters |
| F9 | Dial resolution: baseline, conversational override, per-skill semantics |
| F10 | BYOK compaction. **Frontier, flagged as a promote candidate**, because local models have small contexts. |

## 7. Slices

| Slice | Content | Route | Oracle comparator |
|---|---|---|---|
| **OA** (pilot) | Prompt composition, skill resolution, atoms | Spec | Composed-prompt snapshot (section order, text) from (skill, atoms, design system, dials, brief); resolution tables |
| OB | Brief form and direction picker | Spec | Form schema in and out; answers → prompt injection |
| OC | Critique loop and UI | Spec | Scripted panel scores → composite, ship/iterate/stop, event sequence |
| OD | Anti-slop lint and craft, ported to résumé and letter data | Spec | Fixture artifacts → issue lists. The input domain changes (HTML → resume data and PDF text), so this is a `change`, not a port. |
| OE | Dials and originality: dial inventory, `taste-skill` semantics, per-kind ceilings, new genericness score | Spec + new | Dial → resolved prompt fragment and ceiling; genericness deterministic given a corpus version |
| OF | Document skills and typography | Spec (catalog rule) | Skill load, frontmatter parse, trigger match; typography rules → tokens |
| OG | Lettering media: request contract, prompt-template schema | Spec | Request validation, template resolution; provider calls recorded through a stub |
| OH | Frontier cards: agent runtime, BYOK and compaction, export, design-system and brand code, media providers | Interface cards only | none |

**Oracle rule for non-determinism.** Model output is never gated. Only the deterministic scaffolding is gated: composed
prompts, resolution, scoring math, lint results and event order. Real-model quality, with llama.cpp or otherwise, is a
non-gating smoke evaluation.

**Instance additions to the rule record:** `kind` gains `composition`, `event`, `dial` and `check`; `axis` is
`layout|voice|grounding|genericness|none`; `applies_to` is any of `resume`, `cover-letter`, `lettering`; dial rules carry a
`ceiling` per document kind.

## 8. Originality

OD has **no single originality or "heat" dial.** What exists (from reading, not from running it):

| Mechanism | Where | Notes |
|---|---|---|
| `DESIGN_VARIANCE` 1-10, `MOTION_INTENSITY`, `VISUAL_DENSITY`; baseline 8/6/4, set conversationally | `skills/taste-skill` (also `-v1`, `image-to-code`, `imagegen-frontend-*`) | Prompt text inside specific UI-layout skills, not a daemon feature |
| Anti-slop linter | `apps/daemon/src/lint-artifact.ts`, `craft/anti-ai-slop.md` | HTML-only blacklist of known tropes, including invented metrics |
| Critique panel | `apps/daemon/src/prompts/panel.ts`, `critique/` | COPY panelist scores voice, verb specificity and slop; composite threshold and rounds |
| Variation | `direction-picker` atom, "variations-not-answers", design systems | Opt-in |
| **Absent** | | Sampling temperature has zero hits in `apps/daemon/src`, `packages/contracts/src`, `apps/web/src`. No genericness or similarity score. No cross-output dedup. |

The author's four axes, and how this overlay treats each. These are `new` rules and an unproven design.

| Axis | Control | Gate |
|---|---|---|
| Grounding | Port the "no invented metrics" lint to resume data. Add a **claim ledger**: every number or named entity in generated text must match a field in the resume, career data or the user's input. | **Hard** |
| Layout | `DESIGN_VARIANCE`-style dial 1-10, **clamped by the ATS analyzer (S1c)**. If a layout makes new ATS check codes fail, clamp and retry. | **Hard** for résumés (the ATS ceiling); soft for letters and lettering |
| Voice | Specificity checklist, the critique COPY panelist, and a new prose-slop check for boilerplate openers | Advisory |
| Genericness | New deterministic score: (i) n-gram overlap with a shipped boilerplate corpus, (ii) layout-fingerprint distance from RR's 19 templates and the user's own earlier documents | Advisory |
| Sampling heat | Per-field profiles in the new app: low for facts and bullets, higher for ideation and lettering; temperature, top_p and min_p per model through llama.cpp | n/a |

Where dials surface in the UI is a stage 5 and S6 decision.

## 9. Target deltas (O5)

Recorded in `overlays/od/target/overlay-od.md` at stage O5; summarized here.

- **New ports:** `SkillRegistry`, `ImageGenerator`.
- **New core services:** `PromptComposer` (pure), `Critic` (LLM through the provider port plus deterministic scorers),
  `Checks` (pure), `AgentLoop` (a tool-calling loop over the core's domain operations, replacing OD's
  spawn-a-coding-agent runtime).
- **New capabilities for the stage 5 matrix:** sampling-parameter control; structured or constrained output for forms
  and scores (llama.cpp grammars, **to verify**); an image backend, local or remote (stack-level); n-gram and
  fingerprint code for genericness (pure code, no model).
- **Base addenda:** `architecture.md` (ports), `capabilities.md`, `mapping.md`, `discard-ledger.md`.

**Spike S2: local-model loop viability.** Checks structured output, tool calls and context size with llama.cpp on the
author's hardware, before OB and OC are built. It is independent of the base rendering spike (S1).

## 10. Execution order

| Step | What |
|---|---|
| P0 / O0 | Base stage 0 and overlay O0 together. O0's seam proposals feed the base `seams.md`. |
| Base P1 | Pilots the pipeline first, so the author does not review two pilots at once |
| **OA pilot** | Prompt composition and skill resolution: pure and highly testable |
| then | OD (checks and grounding: highest user risk, pure) → OC → OB → OF → OE (genericness waits on the corpus decision) → OG. OH can happen any time. |
| Build (O6) | After the base slices it needs (S1a, S4, the S5 provider port). Order: OA + OD, then OC, OB, OF, OE, OG. |

**Overlay pilot exit criteria**, in addition to the base metrics: cut accuracy (spot-check 20 random excluded files, at
most 1 mislabelled); share of seed flows backed by a donor test; frontier-to-core ratio; seam bind rate.

**Done for the overlay:** all slices done, base-deltas resolved, seams bound, `STACK.md` updated, no untested flow
without a waiver.

## 11. Known decide items (queued for O3)

1. Which prompt-composition path is the behavior: legacy or OD Next. OD's own docs warn the two "share no composition
   floor".
2. Replace the spawn-a-coding-agent runtime with a tool loop over domain operations.
3. Promote BYOK compaction to core.
4. Verbatim-text licensing for prompts and skills.
5. `apps/daemon/src/brands` (14k LOC): in or out.

## 12. Not claimed

**Never run.** Nothing in this overlay pipeline has been executed. `cut.md`, the verifier additions and the dial inventory
do not exist yet.

**OD facts come from docs, `grep`, file heads and directory listings.** No OD code behavior has been verified. OD's own
docs note drift in places (for example `docs/architecture.md` carries a "historical note" about superseded designs).

**Seams bind to an unexecuted base.** Base slices and ports exist only as a plan, and the S1 split is already expected.

**Narrow claims, stated narrowly:**
- "OD has no temperature control" is a `grep` over `apps/daemon/src`, `packages/contracts/src` and `apps/web/src`,
  excluding i18n and design-systems. `plugins/` and `tools/` were not searched.
- `taste-skill` dial semantics come from reading one skill. Its siblings may define them differently.
- The ≈51k LOC total is a measured sum of directories (the `skills/` row is rounded to ~3k). The 25-30k core is an
  estimate.

**Genericness.** It has no donor, no corpus and no evidence yet that it helps. It measures similarity to a shipped
corpus, not originality, and a single-user local app has no population to compare against "other people". Optimizing
against it can push toward oddness rather than quality, which is why it is advisory.

**Oracle scope.** It gates scaffolding only. Nothing here claims that generated text is good with any model.

**Licensing.** Flags only; not an assessment.

**New state and dependencies:** a `git archive` snapshot of OD with its own `node_modules` (OD requires Node ~24 and
pnpm 10; a large install) for oracle generation; `overlays/od/` in the workspace; a held-out directory
`~/dev/rr-heldout/od/`; a genericness corpus, which is new data with no provenance yet.

## 13. Open decisions

1. Genericness corpus provenance.
2. Whether the hard/advisory split in section 8 holds.
3. The five decide items in section 11.
4. Dial surface in the UI.
5. Image backend, local or remote.
6. How OD's docx skills and RR's DOCX export are reconciled (`SEAM-EXPORT`).
7. Confirm the MCP interpretation (base spec section 2).
