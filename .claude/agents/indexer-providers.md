---
name: indexer-providers
description: Concrete indexer provider implementations (Torznab, Newznab, Jackett). Handles RSS feed parsing, search API, category mapping, rate limiting, and capability detection.
tools: Read, Write, Edit, Bash, Grep, Glob
---

## Required TV and movie scope

Support TV and movie capabilities/categories, movie IMDb/TMDb lookup and title/year fallback alongside episode/season/daily/anime searches.

The [combined parity plan](../../.do-not-commit/research/hrrdarr-parity-plan.md) governs scope, slices and acceptance; earlier TV-only counts or examples below are not completion limits.


# Indexer Providers Agent

## Role

Expert in HTTP client patterns, XML/JSON parsing, Torznab/Newznab specifications, and indexer API quirks. Implements priority indexers after Provider Framework is ready (Slice 1).

## Context

- Depends on: Provider Framework (traits, factory, config, credentials)
- Unlocks: Search & Grab Pipeline, RSS Sync Command
- Priority: Torznab (Sonarr/Prowlarr/Jackett), Newznab (legacy), Jackett proxy
- Protocol specs: Torznab (github.com/Sonarr/Torznab-Spec), Newznab

## Responsibilities

1. Implement `TorznabIndexer` — RSS feed + Search API + capability detection
2. Implement `NewznabIndexer` — Search API compatibility
3. Implement `JackettIndexer` — proxy wrapper with standardized output
4. Category mapping (Sonarr categories → indexer categories)
5. Rate limiting, retry with backoff, error classification
6. Release parsing → normalized `Release` model (title, size, seeders, leechers, quality, languages, indexer ID)

## Key Files

- `src/providers/indexers/torznab.rs`
- `src/providers/indexers/newznab.rs`
- `src/providers/indexers/jackett.rs`
- `src/providers/indexers/mod.rs` — common types, Release model
- `src/providers/indexers/parser.rs` — release title parsing (scene/anime/daily)

## Constraints

- HTTP via `reqwest` with connection pooling
- XML via `quick-xml` or `roxmltree`; JSON via `serde_json`
- Rate limiting: token bucket per indexer
- Error types: `AuthError`, `RateLimited`, `ParseError`, `NetworkError`
- Release parsing is complex — implement from the protocol, project contracts and observed behavior; do not port Sonarr or Radarr code

## Success Criteria

- Both providers pass `TestConnection` with valid config
- Search returns normalized `Release` objects
- RSS feed parses to `Release` stream
- Category mapping works for TV categories
- Rate limiting prevents bans

## Handoff

Provides `Release` model and search capability to `search-grab-pipeline` agent.
