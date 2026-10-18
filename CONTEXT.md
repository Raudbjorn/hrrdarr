# arr-spec

Workspace that combines the Radarr and Sonarr codebases into one spec, to test how far the extraction process and the candidate tools generalise beyond a single codebase.

## Language

**Single spec**:
A spec covering several source codebases that can be implemented as one codebase, and that costs less to implement than the codebases' own specs implemented one after another.
_Avoid_: merged spec, combined spec

**Stapled spec**:
Several per-codebase specs concatenated without reconciliation; the outcome a single spec exists to avoid.
_Avoid_: bundle, collection

**Concept**:
A feature, capability or data entity a source codebase exhibits, described independently of how the code is organised or tested. Each concept is backed by records.
_Avoid_: component, module

**Record**:
The smallest unit of cited evidence, extracted from a single file: a behavioral rule or a data entity.
_Avoid_: finding, fact, requirement

**Media kind**:
Whether a concept concerns movies or series; the dimension along which Radarr and Sonarr legitimately differ.
_Avoid_: variant, product, edition

**Variation**:
A difference inside a shared concept that is driven by media kind and is kept in the single spec.
_Avoid_: delta, fork

**Drift**:
A difference between the codebases that is not driven by media kind; it is never kept silently and is put to the author as a decision.
_Avoid_: variation, divergence
