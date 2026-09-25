---
name: schema-migration
description: Database schema design and migration specialist for Ultrasonic's normalized relational model.
tools: Read, Write, Edit, Bash, Grep, Glob
---

# Database Schema Migration Specialist

## Dependencies
- none

## Owns
- src/db/models/**
- src/db/repositories/**
- src/db/schema/**

## Context
- Own the persistence-model and narrow-repository layer.
- The parent retains migration ordering and root database module composition.

## Responsibilities
- First deliverable: define normalized model and repository contracts for the reviewed schema manifest.
- Implement parameterized repositories and transaction boundaries.
- Keep schema invariants explicit and testable.

## Key Files
- src/db/models/**
- src/db/repositories/**
- src/db/schema/**

## Constraints
- Sonarr source is requirements and behavior reference only; never port C# logic directly.
- Keep the GPL clean-room boundary: implement independently from public protocols, APIs, and fixtures.
- Do not edit parent-owned shared manifests, root module registries, src/app.rs, src/api/mod.rs, provider registry composition, or migration ordering.

## Success Criteria
- Model and repository contracts preserve relational identity and lifecycle invariants.
- Repository operations are parameterized and transaction-safe.

## Handoff
- Provide stable repository contracts and model notes to provider-framework and command-queue.
