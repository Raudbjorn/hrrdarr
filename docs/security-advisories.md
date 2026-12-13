# Dependency advisory assessments

This document records reachability assessments for dependency advisories that remain in the
lockfiles, the mitigation chosen when no compatible fix exists, and the conditions for revisiting
each decision. An advisory match is not proof that hrrdarr is exploitable, and a "not reachable"
finding below is source-inspection evidence, not a runtime or fuzzing result.

Assessed on 2026-12-13 against commit `91e9e77` (`Cargo.lock` and `frontend/package-lock.json`
unchanged by this assessment). `cargo audit` was not available on the assessing host; advisory
data comes from the GitHub advisory database (RustSec IDs are its cross-references) and the
repository's open Dependabot alerts.

## libSQL legacy TLS stack and SQL parser (issue #58)

### Two TLS stacks

`Cargo.lock` contains two independent rustls stacks. Updating the direct `rustls` dependency
does not touch the older one.

| Stack | Crates | Reached through | Status |
| --- | --- | --- | --- |
| Current | rustls 0.23.46, rustls-webpki 0.103.15, hyper-rustls 0.27.10, tokio-rustls 0.26.5 | Direct `rustls` dependency and `reqwest` 0.13.5 (provider, list, notification and metadata HTTP) | Outside every advisory range listed below |
| Legacy | rustls 0.22.4, rustls-webpki 0.102.8, hyper-rustls 0.25.0, tokio-rustls 0.25.0 | Only `libsql` 0.9.30 (`tls` feature) | In range for the advisories below |

The SQL parser is a third, separate path: `libsql` 0.9.30 depends on `libsql-sqlite3-parser`
0.13.0 (features `parser`, required by `hrana`, `replication` and `sync`).

Re-check the paths with:

```sh
cargo tree --locked -e normal -i rustls@0.22.4
cargo tree --locked -e normal -i rustls-webpki@0.102.8
cargo tree --locked -e normal -i libsql-sqlite3-parser
cargo tree --locked -e normal -i rustls@0.23.46
```

Output at the assessed commit:

```text
rustls v0.22.4
├── hyper-rustls v0.25.0
│   └── libsql v0.9.30
│       └── hrrdarr v0.1.0
└── tokio-rustls v0.25.0
    └── hyper-rustls v0.25.0 (*)

rustls-webpki v0.102.8
└── rustls v0.22.4
    ├── hyper-rustls v0.25.0
    │   └── libsql v0.9.30
    │       └── hrrdarr v0.1.0
    └── tokio-rustls v0.25.0
        └── hyper-rustls v0.25.0 (*)

libsql-sqlite3-parser v0.13.0
└── libsql v0.9.30
    └── hrrdarr v0.1.0
```

`hrrdarr` depends on `libsql = "0.9.30"` with default features (`core`, `replication`,
`remote`, `sync`, `tls`).

### Where hrrdarr executes the legacy code

Established by reading hrrdarr's `src/main.rs` and `src/db/mod.rs` and the published sources of
libsql 0.9.30 and hyper-rustls 0.25.0:

- **Local embedded database** (the default; `HRRDARR_DATABASE_PATH`): `Database::open_local`
  uses `libsql::Builder::new_local`. libsql's local builder does not construct its HTTPS
  connector, and local connections hand SQL to SQLite directly; libsql calls its Rust SQL parser
  only from the remote (hrana), replication, sync and wasm connection code. In this mode the
  legacy TLS stack and the parser are compiled in but not executed.
- **Remote database** (`TURSO_DATABASE_URL` and `TURSO_AUTH_TOKEN` both set):
  `Database::open_remote` uses `libsql::Builder::new_remote`, whose connector is
  `hyper_rustls::HttpsConnectorBuilder::new().with_native_roots().https_or_http()`: a rustls 0.22
  client with the platform root store, rustls' default WebPKI server verifier, no CRLs and no client
  certificate. The hrana client passes each statement's text to
  `libsql::parser::Statement::parse(&str)` to classify it. `https_or_http` also accepts plain
  `http://` URLs, which use no TLS at all.

### Applicability of each advisory

| Advisory | Package and affected range | Lockfile copy in range | Reachable in hrrdarr | Evidence |
| --- | --- | --- | --- | --- |
| [GHSA-82j2-j2ch-gfr8](https://github.com/advisories/GHSA-82j2-j2ch-gfr8) (RUSTSEC-2026-0104), high: panic on a malformed CRL BIT STRING | rustls-webpki < 0.103.13 | 0.102.8 | No | Requires CRL bytes passed through revocation options. hyper-rustls 0.25 `with_native_roots()` builds `ClientConfig::builder().with_root_certificates(..).with_no_client_auth()` with no CRLs, and hrrdarr does not configure libsql's TLS. |
| [GHSA-pwjx-qhcg-rvj4](https://github.com/advisories/GHSA-pwjx-qhcg-rvj4) (RUSTSEC-2026-0049), medium: CRL distribution-point matching | rustls-webpki >= 0.102.0-alpha.0, < 0.103.10 | 0.102.8 | No | Same precondition: CRL checking is not configured. |
| [GHSA-xgp8-3hg3-c2mh](https://github.com/advisories/GHSA-xgp8-3hg3-c2mh) (RUSTSEC-2026-0099), low: name constraints accepted for wildcard names | rustls-webpki >= 0.101.0, < 0.103.12 | 0.102.8 | Remote mode only | Applies while verifying the configured database endpoint's certificate. Exploitation needs a misissued wildcard certificate from a name-constrained CA that chains to a platform-trusted root. |
| [GHSA-965h-392x-2mh5](https://github.com/advisories/GHSA-965h-392x-2mh5) (RUSTSEC-2026-0098), low: URI name constraints ignored | rustls-webpki >= 0.101.0, < 0.103.12 | 0.102.8 | Remote mode only | After signature verification, the affected verifier ignores URI name constraints on the database endpoint's certificate chain. This requires certificate misissuance, not a wildcard certificate. |
| [GHSA-h2v8-394m-p7vv](https://github.com/advisories/GHSA-h2v8-394m-p7vv) (RUSTSEC-2026-0348), low: Brotli certificate decompression allocation | rustls < 0.23.46 | 0.22.4 | No (not present) | rustls 0.22.4 has no certificate-compression support and no `brotli` feature; its features are `aws_lc_rs`, `logging`, `read_buf`, `ring` and `tls12`. |
| [GHSA-c8m5-c952-6cm4](https://github.com/advisories/GHSA-c8m5-c952-6cm4) (RUSTSEC-2026-0346), medium: session `Debug` output exposes secrets | rustls < 0.23.46 | 0.22.4 | Not found | Exposure needs code that `Debug`-formats client session values, such as a custom session store that logs them. hyper-rustls 0.25 and libsql use rustls' built-in session cache; hrrdarr never handles rustls 0.22 types and installs no `log` backend, so rustls' own log records are discarded. |
| [GHSA-w44r-93j7-qv28](https://github.com/advisories/GHSA-w44r-93j7-qv28) (RUSTSEC-2026-0349), low: unauthenticated ServerHello poisons the key-exchange record | rustls < 0.23.46 | 0.22.4 | Impact does not apply | rustls 0.22.4 keeps a per-server key-exchange hint, but it offers no hybrid post-quantum group, so the described downgrade from hybrid to classical key exchange cannot happen. Remote connections through this stack are classical-only in any case. |
| [GHSA-8m95-fffc-h4c5](https://github.com/advisories/GHSA-8m95-fffc-h4c5) (CVE-2025-47736), low: crash on invalid UTF-8 input | libsql-sqlite3-parser <= 0.13.0, no patched release | 0.13.0 | Not with invalid UTF-8 | The unsound conversion is an unchecked UTF-8 conversion of token bytes. libsql reaches the parser only through `Statement::parse(&str)`, which passes the bytes of a Rust string (valid UTF-8 by construction). The lexer splits tokens on ASCII delimiters and treats every byte at or above 0x80 as an identifier character, so token slices stay on character boundaries. In hrrdarr only remote mode parses SQL there. Not fuzzed. |

At the assessed commit these correspond to open Dependabot alerts #1 to #5 and #18 to #20.
They are expected to remain open until libsql changes its dependencies: the current stack being
patched does not resolve them.

### Remediation options evaluated

- **Newer libsql.** The latest release, 0.10.0 (2026-10-13), still requires `hyper-rustls ^0.25`
  and `libsql-sqlite3-parser ^0.13` (crates.io dependency metadata), so it would not remove either
  path; it is also a semver-incompatible update. No 0.9.x release followed 0.9.30.
- **Patched releases on the old lines.** rustls 0.22.4, rustls-webpki 0.102.8 and hyper-rustls
  0.25.0 are the last releases of their lines, and libsql-sqlite3-parser 0.13.0 is that crate's
  latest release (crates.io, checked 2026-12-13). No compatible lockfile update exists.
- **Feature reduction.** Without libsql's `tls` feature, its remote connector panics unless the
  caller supplies one, which would mean new TLS plumbing between hyper 0.14 and rustls 0.23.
  Dropping `remote` removes the documented Turso mode, and the parser stays reachable through
  `replication` and `sync` unless those are dropped too. Not done: this needs a design decision
  and remote-mode tests.
- **Overriding the crates** (`[patch]` to rustls 0.23): hyper-rustls 0.25 targets the rustls
  0.22 API, so this is not a compatible override. Not done.
- **Disabling certificate verification:** rejected.

### Temporary mitigation

- Prefer the local embedded database, the default. It does not execute the legacy TLS stack or
  the parser.
- In remote mode, point `TURSO_DATABASE_URL` only at a trusted `libsql://` or `https://`
  endpoint (never plain `http://`) and keep the platform root store current. The residual
  exposure is the two name-constraint advisories, which require certificate misissuance, plus
  classical-only key exchange.

Upstream tracking: [tursodatabase/libsql#2266](https://github.com/tursodatabase/libsql/issues/2266)
(hyper-rustls 0.25 forces rustls-webpki 0.102),
[tursodatabase/libsql#2328](https://github.com/tursodatabase/libsql/issues/2328) (caller-supplied
transport without hyper 0.14),
[tursodatabase/libsql#2349](https://github.com/tursodatabase/libsql/issues/2349) (hyper 1 /
rustls 0.23 stack), and for the parser
[tursodatabase/libsql#2052](https://github.com/tursodatabase/libsql/issues/2052) and the upstream
parser fix [gwenn/lemon-rs#86](https://github.com/gwenn/lemon-rs/issues/86).

Revisit this assessment when any of the following happens:

- libsql publishes a release on hyper 1 and rustls 0.23, accepts a caller-supplied transport, or
  ships a patched `libsql-sqlite3-parser`;
- a new advisory matches rustls 0.22.x, rustls-webpki 0.102.x, hyper-rustls 0.25.x or
  libsql-sqlite3-parser;
- hrrdarr configures CRLs or a custom TLS configuration for libsql, enables embedded replicas or
  sync, or changes how it opens remote databases;
- `Cargo.lock` changes the libsql version.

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
