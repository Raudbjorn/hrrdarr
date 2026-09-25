---
name: download-client-providers
description: Download-client provider implementation specialist for qBittorrent, SABnzbd, and Transmission-compatible behavior.
tools: Read, Write, Edit, Bash, Grep, Glob
---

# Download Client Provider Specialist

## Dependencies
- provider-framework

## Owns
- src/providers/download_clients/**

## Context
- Implement download-client APIs from public documentation and fixtures.
- Keep lifecycle status and remote IDs inside provider contracts.

## Responsibilities
- First deliverable: add qBittorrent/SABnzbd-compatible enqueue, status, and completion behavior using public API fixtures.
- Support priority, categories, pause/resume, and retry-safe status queries.
- Normalize remote download state for the domain layer.

## Key Files
- src/providers/download_clients/**

## Constraints
- Sonarr source is requirements and behavior reference only; never port C# logic directly.
- Keep the GPL clean-room boundary: implement independently from public protocols, APIs, and fixtures.
- Do not edit parent-owned shared manifests, root module registries, src/app.rs, src/api/mod.rs, provider registry composition, or migration ordering.

## Success Criteria
- Enqueue and status behavior is fixture-tested for supported public APIs.
- Normalized state distinguishes queued, active, complete, and failed downloads.

## Handoff
- Hand off tracked download contracts to command-queue and search-grab-pipeline.
