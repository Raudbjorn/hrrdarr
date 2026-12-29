# Dependency advisory assessments

This document records how dependency advisories were resolved, the reachability assessment for
those that remain in the lockfiles, the mitigation chosen when no compatible fix exists, and the
conditions for revisiting each decision. An advisory match is not proof that hrrdarr is
exploitable, and a "not reachable" finding below is source-inspection evidence, not a runtime or
fuzzing result.

Assessed on 2026-12-13. Advisory data comes from the GitHub advisory database (RustSec IDs are
its cross-references) and the repository's Dependabot alerts.

## libSQL legacy TLS stack and SQL parser (issue #58)

### Resolution: the legacy TLS stack is removed

Before this change, `Cargo.lock` carried two rustls stacks. The current stack (rustls 0.23.46 and
rustls-webpki, now 0.103.16) comes from the direct `rustls` dependency and `reqwest`, and is
outside every advisory listed below. The legacy stack (rustls 0.22.4, rustls-webpki 0.102.8, hyper-rustls
0.25.0, tokio-rustls 0.25.0) came only from `libsql` 0.9.30's default `tls` feature. No newer
release on those lines fixes it, and libsql 0.10.0 still requires `hyper-rustls ^0.25`.

hrrdarr now depends on `libsql = { version = "0.9.30", default-features = false, features =
["core", "remote"] }`:

- With `tls` off, hyper-rustls 0.25 and the whole legacy stack are absent from `Cargo.lock`.
- With `replication` and `sync` off (embedded replicas and offline sync, which hrrdarr never
  used), tonic 0.11, `libsql_replication` and their dependencies are also gone. No package was
  added or upgraded by that change; it only removes packages (313 to 265 entries). The
  rustls-webpki patch update listed under "Other advisory matches" is a separate change.
- libsql's default features had also enabled tokio's `process` feature for the whole build. Only
  `tests/commands_api.rs` uses it, so it is now a dev-dependency feature and production builds no
  longer compile it. Features that only libsql had enabled and no hrrdarr code uses (for example
  tokio `signal` and `parking_lot`, hyper 0.14 `server`) are no longer compiled.
- Remote databases dial through `hrrdarr::db::RemoteConnector` ([src/db/remote.rs](../src/db/remote.rs)),
  passed to `libsql::Builder::new_remote(..).connector(..)`. It reproduces what the `tls` feature
  did, on the current stack:
  - `http://` URLs use plain TCP.
  - `https://` URLs use TLS. libsql maps `libsql://` and scheme-less URLs to `https://`.
  - Other schemes are refused.
  - TLS uses tokio-rustls 0.26.5 and rustls 0.23.46 with the aws-lc-rs provider, without CRLs or
    a client certificate.
  - Certificates are checked by `rustls-platform-verifier` 0.7.1, the verifier reqwest already
    uses. On Linux it loads the system trust store and verifies with rustls-webpki 0.103.
  - New: TCP connection and TLS handshake are each bounded to 30 seconds.
- Local embedded databases are unaffected.

Evidence:

- `cargo tree --locked -i rustls@0.22.4` and the same command for `rustls-webpki@0.102.8`,
  `hyper-rustls@0.25.0` and `tokio-rustls@0.25.0` now report that the specification matches no
  package. `Cargo.lock` contains exactly one `rustls` and one `rustls-webpki`, and CI fails if a
  second copy of either returns.
- An OSV.dev batch query over every crates.io package in `Cargo.lock` matched all seven GHSA IDs
  of alerts #2 to #5 and #18 to #20 before the change and none of them after.
- `tests/storage_engine.rs::remote_transport_verifies_tls_for_https_and_libsql_urls_and_keeps_plain_http`
  puts a TLS front with a private test CA ([tests/fixtures/remote-tls](../tests/fixtures/remote-tls/README.md))
  before the owned Hrana fixture. With that CA trusted, it shows:
  - `https://127.0.0.1:<port>` and `libsql://localhost:<port>` complete TLS handshakes and run the
    real remote open path, including the engine preflight and migrations.
  - `http://` through the same connector works without TLS.
  - The production configuration (`Database::open_remote`, platform verifier) rejects the
    untrusted certificate before any SQL reaches the fixture.
- The existing remote tests over `http://` now run through the new connector:
  `tests/storage_engine.rs::engine_preflight_local_and_remote_rejection_before_migration` and
  `tests/startup_logging.rs::remote_failure_after_engine_preflight_never_logs_upstream_secrets`.
- Unit tests in `src/db/remote.rs` cover scheme refusal, IPv6 server names and building the
  production configuration.

Not established: a connection to a real Turso endpoint; the macOS, Windows and Android platform
verifiers; HTTP/2 (libsql's client uses HTTP/1.1 only, as before).

Upstream context: libsql still pins hyper-rustls 0.25
([tursodatabase/libsql#2266](https://github.com/tursodatabase/libsql/issues/2266)). If libsql moves
to hyper 1 and rustls 0.23 or accepts a caller-supplied transport
([#2328](https://github.com/tursodatabase/libsql/issues/2328),
[#2349](https://github.com/tursodatabase/libsql/issues/2349)), reconsider whether the custom
connector is still needed.

### Dependabot alert mapping

| Alert | Advisory | Affected range | Before | After |
| --- | --- | --- | --- | --- |
| #1 | [GHSA-8m95-fffc-h4c5](https://github.com/advisories/GHSA-8m95-fffc-h4c5) (CVE-2025-47736), parser crash on invalid UTF-8 | libsql-sqlite3-parser <= 0.13.0, no patched release | 0.13.0 via libsql | Unchanged: still required by remote mode. Assessed below; dismissal recommended |
| #2 | [GHSA-pwjx-qhcg-rvj4](https://github.com/advisories/GHSA-pwjx-qhcg-rvj4) (RUSTSEC-2026-0049), CRL distribution-point matching | rustls-webpki >= 0.102.0-alpha.0, < 0.103.10 | 0.102.8, legacy stack | Package removed; the remaining 0.103.16 is outside the range |
| #3 | [GHSA-965h-392x-2mh5](https://github.com/advisories/GHSA-965h-392x-2mh5) (RUSTSEC-2026-0098), URI name constraints | rustls-webpki >= 0.101.0, < 0.103.12 | 0.102.8 | Package removed. The old verifier ignored URI constraints after signature verification. Exposure required certificate misissuance, not a wildcard certificate. |
| #4 | [GHSA-xgp8-3hg3-c2mh](https://github.com/advisories/GHSA-xgp8-3hg3-c2mh) (RUSTSEC-2026-0099), wildcard name constraints | rustls-webpki >= 0.101.0, < 0.103.12 | 0.102.8 | Package removed |
| #5 | [GHSA-82j2-j2ch-gfr8](https://github.com/advisories/GHSA-82j2-j2ch-gfr8) (RUSTSEC-2026-0104), CRL BIT STRING panic | rustls-webpki < 0.103.13 | 0.102.8 | Package removed |
| #18 | [GHSA-h2v8-394m-p7vv](https://github.com/advisories/GHSA-h2v8-394m-p7vv) (RUSTSEC-2026-0348), Brotli certificate decompression | rustls < 0.23.46 | 0.22.4, legacy stack | Package removed; the remaining 0.23.46 is the patched release |
| #19 | [GHSA-c8m5-c952-6cm4](https://github.com/advisories/GHSA-c8m5-c952-6cm4) (RUSTSEC-2026-0346), session `Debug` output | rustls < 0.23.46 | 0.22.4 | Package removed |
| #20 | [GHSA-w44r-93j7-qv28](https://github.com/advisories/GHSA-w44r-93j7-qv28) (RUSTSEC-2026-0349), key-exchange record poisoning | rustls < 0.23.46 | 0.22.4 | Package removed |

Dependabot evaluates `Cargo.lock` on the default branch, so alerts #2 to #5 and #18 to #20 are
expected to close after merge; that has not been observed yet. Before removal, the legacy stack
was executed only in remote mode. Its CRL advisories needed CRLs, which were never configured,
and its Brotli advisory concerned a feature rustls 0.22 does not have. This file's history has
the full per-advisory assessment.

### libsql-sqlite3-parser (alert #1): remains, invalid input not reachable

Path: `libsql` 0.9.30, feature `remote` → `hrana` → `parser` → `libsql-sqlite3-parser` 0.13.0.
There is no patched release: 0.13.0 (2024-08-07) is the latest, and libsql 0.10.0 still requires
`^0.13`. Removing the parser would mean removing remote-database support, which is a product
decision and is not made here.

Reachability, from the source of libsql 0.9.30 and the parser:

- Local embedded mode, the default, never calls the parser: local connections hand SQL to SQLite
  directly.
- In remote mode, the Hrana client calls `libsql::parser::Statement::parse(&str)` on each statement
  to classify it.
- The advisory's trigger is invalid UTF-8 reaching an unchecked UTF-8 conversion of token bytes
  (`dialect/mod.rs`). The parser's only entry from libsql takes a Rust `&str`, which is valid
  UTF-8 by construction.
- The lexer splits tokens at ASCII delimiters and treats every byte at or above 0x80 as an
  identifier byte, so token slices stay on character boundaries.
- hrrdarr writes the statement text; request values are bound parameters in the statements
  inspected. The UTF-8 argument holds regardless of who authors the text.

This was not fuzzed, and no runtime reproduction was attempted.

Recommended Dependabot dismissal, for a maintainer to apply after review:

- Reason: `tolerable_risk` ("Risk is tolerable to this project"). `not_used` would overstate the
  case, because remote mode does execute the parser.
- Comment (under GitHub's 280-character limit):

  ```text
  No fixed release exists. hrrdarr reaches this parser only in remote (Turso) mode via libsql Statement::parse(&str); a Rust &str is always valid UTF-8, so the invalid-UTF-8 trigger is unreachable. See docs/security-advisories.md.
  ```

Upstream tracking: [tursodatabase/libsql#2052](https://github.com/tursodatabase/libsql/issues/2052)
and the upstream parser fix [gwenn/lemon-rs#86](https://github.com/gwenn/lemon-rs/issues/86).
Revisit when any of the following happens:

- libsql ships a patched parser or stops depending on it;
- a new advisory matches libsql-sqlite3-parser;
- hrrdarr passes the parser bytes rather than `&str`, or enables embedded replicas or sync;
- `Cargo.lock` changes the libsql version.

### Other advisory matches in Cargo.lock (outside issue #58)

The OSV.dev query above also reports advisories that were not open Dependabot alerts when this
was assessed. One is fixed here; the rest are recorded, not assessed:

- Removed with the legacy stack: `bincode` 1.3.3 (RUSTSEC-2025-0141), `rustls-pemfile` 2.2.0
  (RUSTSEC-2025-0134) and `webpki-roots` 1.0.9 (RUSTSEC-2026-0381).
- Fixed: `rustls-webpki` 0.103.15 was affected by
  [RUSTSEC-2026-0382](https://osv.dev/vulnerability/RUSTSEC-2026-0382) (distrusted emSign
  intermediates). It is the verifier both reqwest and the remote-database connector use, so
  `Cargo.lock` now pins the patch release 0.103.16
  (`cargo update -p rustls-webpki --precise 0.103.16`). Re-resolution also pointed four
  Windows-only dependency edges from `windows-sys` 0.52.0 to the already-locked 0.61.2; Linux
  builds are unaffected.
- Still present, not compiled for Linux targets: `webpki-root-certs` 1.0.9 (RUSTSEC-2026-0383,
  fixed in 1.0.10).
- Still present, unrelated to TLS: `chrono` 0.4.45, `h2` 0.3.27, `quinn-proto` 0.11.18,
  `quinn-udp` 0.5.15, `serde_json` 1.0.151, `tokio` 1.53.1 and `url` 2.5.8 (one to three RustSec
  IDs each).

### Re-checking

```sh
cargo tree --locked -e normal -i rustls          # one copy: 0.23.x
cargo tree --locked -e normal -i rustls-webpki   # one copy: 0.103.16 or later
cargo tree --locked -e normal -i libsql-sqlite3-parser
grep -c '^name = "rustls"$' Cargo.lock           # 1
```

## deepmerge in Svelte build tooling (issue #59)

`deepmerge` 4.3.1 is a development-only dependency of `@sveltejs/vite-plugin-svelte` 7.3.1
(`"dev": true` in `frontend/package-lock.json`). The advisory
[GHSA-gcqx-w48m-w2h4](https://github.com/advisories/GHSA-gcqx-w48m-w2h4) (CVE-2026-93753, low;
deepmerge >= 4.2.0, <= 4.3.1, no patched release) described prototype poisoning of objects
returned by `mergeObject()`. GitHub withdrew it on 2026-11-16 as not describing a security
vulnerability. At the assessed commit, `npm --prefix frontend audit --package-lock-only --json`
reports no vulnerabilities; it previously reported two entries for this one advisory (deepmerge
and its parent plugin).

Reachability, from the lockfile-resolved plugin source:

- **Caller.** The plugin imports deepmerge only in
  `@sveltejs/vite-plugin-svelte/src/utils/options.js`, inside `mergeConfigs`.
  `preResolveOptions` merges the plugin's defaults, the loaded Svelte config file, the inline
  `svelte()` options, and the root path, command and `DEBUG` presence derived from the Vite
  environment. `resolveOptions` merges compiler flags derived from the resolved Vite config, the
  pre-resolved options, the root path and `isProduction`.
- **Inputs in this project.** `frontend/` has no `svelte.config.*` file (the plugin logs "no
  Svelte config found ... using default configuration") and `frontend/vite.config.ts` calls
  `svelte()` with no options. Every merge input is repository-controlled configuration, a plugin
  constant or a value derived from the local build environment. No request, network or user
  data reaches the merge, which runs in Node only during `vite dev` and `vite build`.
- **Browser bundle.** `frontend/src` does not import deepmerge, and the production bundle built at
  the assessed commit (`npm --prefix frontend run build`) contains none of deepmerge's
  distinctive literals (`react.element`, `0xeac7`/`60103`).

Conclusion: the merge is not reachable by attacker-controlled input, so no regression test for
unsafe keys was added. No dependency, override or `npm audit fix --force` change was made.

Upstream: [TehShrike/deepmerge#273](https://github.com/TehShrike/deepmerge/issues/273).
Revisit when the advisory is reinstated or a new deepmerge advisory appears, when a plugin
upgrade changes how deepmerge is used, or when the project adds a Svelte config file or plugin
options derived from input it does not control.

## `rsa` Marvin Attack via `openidconnect` (Dependabot alert #24)

Assessed on 2026-12-29 against `Cargo.lock` (`rsa` 0.9.10 via `openidconnect` 4.1.0).

- **Advisory:** [GHSA-c38w-74pg-36hr](https://github.com/advisories/GHSA-c38w-74pg-36hr)
  ([CVE-2023-49092](https://nvd.nist.gov/vuln/detail/CVE-2023-49092),
  [RUSTSEC-2023-0071](https://rustsec.org/advisories/RUSTSEC-2023-0071)), medium severity:
  potential Bleichenbacher-style timing side-channel ("Marvin Attack") during RSA PKCS#1 v1.5
  **decryption** using an RSA private key (`rsa <= 0.9.10`, patched in `rsa 0.10.0`).
- **Dependency path:** `Cargo.toml` pins `openidconnect = { version = "=4.1.0", default-features = false }`,
  which is the sole dependent on `rsa 0.9.10` (`cargo tree --locked -i rsa`). `openidconnect` 4.1.0
  has not migrated to `rsa 0.10.0`.
- **Reachability (from source inspection of `src/host/auth/oidc.rs` and `openidconnect-4.1.0/src/`):**
  - `openidconnect 4.1.0` does **not** perform RSA decryption anywhere in its source tree: there
    are no `Pkcs1v15Encrypt` or `.decrypt()` calls in `openidconnect-4.1.0/src/` (only JWE
    metadata enum variants in `core/mod.rs` and an RFC comment in `verification/mod.rs`). Its `rsa`
    usage (`core/jwk/mod.rs`, `core/crypto.rs`) is limited to `RsaPublicKey` JWS signature
    verification (`Pkcs1v15Sign`, `Pss`) and `CoreRsaPrivateSigningKey` JWS signing.
  - `hrrdarr` uses `openidconnect` exclusively in [src/host/auth/oidc.rs](../src/host/auth/oidc.rs)
    as an OIDC Relying Party (Authorization Code + S256 PKCE): it discovers provider metadata over
    HTTPS from an operator-configured issuer (`HRRDARR_OIDC_ISSUER`) and calls
    `token.claims(&client.id_token_verifier(), nonce)` to verify signed ID tokens against the
    issuer's public JWKS. `hrrdarr` never loads an RSA private key (`CoreRsaPrivateSigningKey` is
    never constructed), never signs JWTs, and never decrypts JWEs.
  - Therefore, the vulnerable RSA PKCS#1 v1.5 private-key decryption path is **not reachable** in
    `hrrdarr`.

Recommended Dependabot dismissal, for a maintainer to apply after review:

- Reason: `tolerable_risk` ("Risk is tolerable to this project"; `not_used` is imprecise because
  `rsa::RsaPublicKey` signature verification is reachable if an OIDC issuer signs ID tokens with
  RS256/PS256, though the vulnerable PKCS#1 v1.5 decryption oracle is not).
- Comment (under GitHub's 280-character limit):

  ```text
  hrrdarr pulls rsa 0.9.10 solely via openidconnect 4.1.0 for HTTPS OIDC ID-token public-key signature verification. Neither openidconnect 4.1.0 nor hrrdarr performs RSA PKCS#1 v1.5 decryption or holds an RSA private key, so CVE-2023-49092 is unreachable. See docs/security-advisories.md.
  ```

Revisit when `openidconnect` releases a version using `rsa >= 0.10.0`, when a new `rsa` advisory
affects signature verification, or if `hrrdarr` ever adds JWE decryption or RSA private-key
operations.

### Re-checking

```sh
cargo tree --locked -i rsa   # only openidconnect v4.1.0 -> hrrdarr
```
