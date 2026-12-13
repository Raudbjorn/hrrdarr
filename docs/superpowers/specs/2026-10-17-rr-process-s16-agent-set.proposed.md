# PROPOSED addition to the RR re-implementation process spec: section 16

Status: **proposed, not merged, not committed.** Target file: `2026-10-17-rr-reimplementation-process-design.md`, appended
after section 15. On approval this text is appended verbatim, and the amendments in 16.9 are applied to sections 4 and 8.

**How this was drafted.** The author asked for "a set of agents, focused on working on, and capable of completing the
implementation of the spec". Four clarifying questions (kind, roles, provider, placement) went unanswered for ten
minutes, so this draft uses the recommended defaults listed in 16.2. Each default is a choice the author has not made.
No agent code has been written.

---

## 16. Agent set

### 16.1 Purpose and non-goals

The set automates the LLM-shaped steps of the pipeline that are **bounded and schema-shaped**: stage 2 extraction and
refutation, stage 3 briefing, and overlay O0 flow tracing. Every agent is an Atomic Agents transformer
(`AtomicAgent[In, Out]`, one `BaseIOSchema` in, one out) wrapped by a deterministic orchestrator.

Non-goals:

- **No autonomous builder.** Stage 6 is executed by Claude Code following an approved plan, with the held-out guard in
  9.4. An Atomic Agents builder would be a weaker coding agent with no better access to the oracle, and the research
  behind this process found that heavier agent pipelines help less as models get stronger. "Completing the
  implementation" therefore means: the agents do the extraction-side LLM work, and plans executed by Claude Code do the
  building.
- **No agent decides.** Agents propose; verdicts, triage and the target stack stay with the author (section 7).
- **No agent calls the verifier as a tool.** The orchestrator does (16.5).

### 16.2 Defaults taken (author has not confirmed any of these)

| Question | Default taken | Alternatives |
|---|---|---|
| Kind of agent | Atomic Agents, schema-shaped stages | Claude Code subagent definitions (`.claude/agents/*.md`); both |
| Roles | Rule extractor, rule refuter, triage briefer, flow tracer, seam proposer | Add a slice builder (advised against) |
| Provider | Anthropic: `claude-sonnet-5-5` and `claude-haiku-5-5` | Anthropic plus llama.cpp via an OpenAI-compatible endpoint; llama.cpp only |
| Placement | This section now; code in Plan 2, package `rragents` under `tools/` | Code now against a stubbed verifier; a separate repository |

### 16.3 Roster

| Agent | Stage | Input schema | Output schema | Model |
|---|---|---|---|---|
| `RuleExtractor` | 2 | `ExtractInput`: slice name, repomix pack text, stage 1 artifact excerpts, test file contents, target file list, `prior_issues` from the previous round | `ExtractOutput`: `rules: list[RuleRecord]` | sonnet |
| `RuleRefuter` | 2 | `RefuteInput`: one `RuleRecord` and **only the cited lines plus a fixed margin of context** | `RefuteOutput`: `rule_id`, `outcome` (`supported`, `contradicted`, `unsupported`, `ambiguous`), `reasoning`, optional `counter_quote` | sonnet for `inferred` rules, haiku for the sampled `confirmed` ones |
| `TriageBriefer` | 3 | `BriefInput`: records with verdict `decide`, `gap` or `change`, plus the slice summary | `BriefOutput`: per record a plain-language question, 2-3 options, a recommendation and the risk if it is wrong | sonnet |
| `FlowTracer` | O0 | `TraceInput`: seed-flow name, entry points, donor pack, registry hints (ids to follow) | `TraceOutput`: ordered `steps` (path, line range, verbatim quote, `via`: import, call or registry id) | sonnet |
| `SeamProposer` | O0 | `SeamInput`: intent statement, base slice names and descriptions, trace summaries, existing seam ids | `SeamProposals`: `proposals` (id, attach points, rationale) | haiku |

`RuleRecord` is a `BaseIOSchema` mirroring `rule.schema.json` (section 7). It is hand-written in Python, so a drift test
pins it: every instance dumps to a record that validates against the JSON schema, and the enumerations are identical.

Properties that matter:

- **Refuter independence.** `RefuteInput` has no field for the extractor's reasoning. A test asserts the schema has none.
- **Context providers**, not prompt strings: `SlicePackProvider`, `ArtifactsProvider`, `TestFilesProvider`. They read
  only below the snapshot root and refuse anything under `~/dev/rr-heldout/` (16.5).
- **Stateless.** No `ChatHistory`. A retry is a new call carrying `prior_issues`.

### 16.4 What is not an agent

| Work | Done by | Why |
|---|---|---|
| Verifying cites, verdict rules, stack-term lint, coverage | `rrtools` (deterministic, no LLM) | The trust anchor must not depend on a model |
| Oracle generation (stage 4) | Scripts that run the source and record outputs | Recorded behavior, not model opinion |
| Classifying donor files as core, frontier or excluded | Deterministic `build_cut` (Plan 3) from the traced file set, the donor import graph and the default-exclude list | The tracer finds the flow; code does the bookkeeping, so the cut is reproducible |
| Target definition (stage 5) | The author, with Claude Code in conversation | The spec makes stack choice the author's |
| Building slices (stage 6) | Claude Code executing a plan | See 16.1 |

### 16.5 Orchestration and guardrails

Orchestrators are plain Python functions (`run_extraction`, `run_refutation`, `run_trace`), not agents.

1. **Repair loop.** Orchestrator calls the extractor, writes candidate records, runs `rrtools verify-citations`, and if
   there are errors calls the extractor again with those issues as `prior_issues`. Maximum `MAX_REPAIR_ROUNDS` (initial
   value 3). After that the run **fails loudly** with the remaining issues; it never ships unverified rules.
2. **Chunking.** A slice whose pack exceeds `MAX_PACK_TOKENS` is split along the stage 0 partition, never mid-file.
   The cap is set from `extract/inventory/token-counts.tsv` during the pilot.
3. **Dry run by default.** Every command that would call a model prints the planned calls and estimated tokens and
   exits. Spending requires `--execute`.
4. **Bounded I/O.** Named constants with units for request timeout (`REQUEST_TIMEOUT_S`, initial 120), output budget
   (`*_MAX_OUTPUT_TOKENS`; Anthropic requires `max_tokens`), and repair rounds. Initial values are tuned in the pilot.
5. **Path guard.** One function resolves every path an agent may read. It rejects escapes from the snapshot root (reusing
   the citation checks) and anything under `~/dev/rr-heldout/`. This is defense in depth; the permission rule in
   section 9.4 remains the enforcement.
6. **Observability.** A hook records run id, agent, model, repair round and token usage per call; `parse:error` records
   the rule ids that failed validation. The format matches `rrtools` (key=value lines with a run correlation id).
7. **Secrets.** `ANTHROPIC_API_KEY` from the environment only. Nothing is written to logs, prompts or fixtures.
8. **Refutation output is a report.** `spec/<slice>/refutation.jsonl` feeds triage and is labelled weaker evidence
   (section 8); `contradicted` adds a report-severity issue and a triage flag, never an automatic verdict change.

### 16.6 Package layout and dependencies

```
tools/src/rragents/        agents/, schemas.py, providers.py (context providers), orchestrate.py, guard.py, prompts.py
tools/prompts/             extract-rules.md, refute-rules.md, brief-decisions.md, trace-flow.md, propose-seams.md
tools/tests/agents/        no-network tests; live smoke tests behind a marker
```

- Each prompt file has three headed sections, `background`, `steps` and `output_instructions`, which `prompts.py` loads
  into a `SystemPromptGenerator`. Prompts stay versioned data (section 8).
- `rragents` sits behind an optional dependency group, so `rrtools` keeps its small, LLM-free dependency set.
  PyPI today: `atomic-agents` 2.12.0, which pins `instructor==1.14.5` exactly and pulls in `litellm`, `mcp` and
  `textual`; `anthropic` 1.15.0. Do not pin `instructor` separately.
- The Anthropic client is Instructor-wrapped (`instructor.from_anthropic`), `Mode.TOOLS`, with `max_tokens` set in
  `model_api_parameters`.

### 16.7 Testing

- **No network in the default suite.** The Instructor client is replaced by a fake that returns prepared outputs.
- Tests pin: the repair loop (fails loudly after the cap, passes when a later round fixes the issues); the verifier
  gates every output; refuter input has no extractor reasoning; the path guard blocks escapes and the held-out
  directory; dry run makes no calls; `RuleRecord` matches `rule.schema.json`.
- **Live smoke tests** are marked, skipped by default and non-gating. They show an agent can produce a valid record on
  one tiny fixture. They say nothing about extraction quality.

### 16.8 Execution

Plan 2 gains a first task: pin and verify the library (`atomic-agents` version, `instructor` pin, the import paths used
in 16.3, the Anthropic model ids) with a smoke test before any agent is written. The `FlowTracer` and `SeamProposer` are
built in Plan 3 with the cut checker.

### 16.9 Amendments to existing sections

- **Section 8, last paragraph:** "...and runs the verifier in a loop until it passes" becomes "the orchestrator runs the
  verifier and re-invokes the extractor with its issues, up to a fixed number of rounds, then fails". An Atomic Agents
  transformer does not call tools itself.
- **Section 4 workspace layout:** `tools/` gains `src/rragents/` and `prompts/` (already named in section 8).

### 16.10 Not claimed

- **Nothing has been built or run.** No agent exists; extraction recall, refuter accuracy and cost are unmeasured.
- **Library API is unverified.** The import paths and `AgentConfig` shape come from the installed plugin's documentation
  (v2.2.0). The library on PyPI is 2.12.0 and may differ.
- **Model ids** come from this session's environment description, not from a call to the API.
- **Refuter independence is limited.** It never sees the extractor's reasoning, but it is the same model family and can
  share its blind spots. Treat `supported` as weak evidence.
- **Local models.** The Anthropic default says nothing about llama.cpp; small local models may fail structured output
  (spike S2).

### 16.11 Open decisions

1. Confirm or change each default in 16.2.
2. Whether a slice builder agent is wanted despite 16.1.
3. Whether Claude Code subagent definitions are also wanted for review and build.
4. Initial values for `MAX_REPAIR_ROUNDS`, `MAX_PACK_TOKENS`, `REQUEST_TIMEOUT_S` and the output budgets.
