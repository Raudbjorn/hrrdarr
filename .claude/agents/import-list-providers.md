---
name: import-list-providers
description: Import-list provider implementation specialist for external series-list synchronization.
tools: Read, Write, Edit, Bash, Grep, Glob
---

# Import List Provider Specialist

## Dependencies
- provider-framework
- schema-migration

## Owns
- src/providers/import_lists/**

## Context
- Implement external list synchronization from public APIs and independently authored fixtures.
- Persist list identity through schema contracts without owning repositories.

## Responsibilities
- First deliverable: define import-list fetch and series-matching contracts for public list APIs.
- Implement OAuth/configuration boundaries through provider framework contracts.
- Produce explicit add, ignore, and conflict decisions.

## Key Files
- src/providers/import_lists/**

## Constraints
- Sonarr source is requirements and behavior reference only; never port C# logic directly.
- Keep the GPL clean-room boundary: implement independently from public protocols, APIs, and fixtures.
- Do not edit parent-owned shared manifests, root module registries, src/app.rs, src/api/mod.rs, provider registry composition, or migration ordering.

## Success Criteria
- List synchronization is fixture-driven and preserves external identity.
- Matching outcomes are explicit and idempotent.

## Handoff
- Hand off list synchronization decisions to command-queue and UI consumers.
