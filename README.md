# hrrdarr

hrrdarr is a from-scratch, clean-room implementation of the combined feature sets of
**Sonarr** (TV) and **Radarr** (movies) in a single service: library management,
search/grab/import automation, providers, settings and system operations, with TV and
movies modelled as separate domains rather than movies-as-episodes.

Stack: Rust (Axum, tokio), libSQL (embedded or Turso), Svelte 5 + Vite frontend.

> **Status: work in progress, not usable as a Sonarr/Radarr replacement.**
> The [December ledger](docs/parity-ledger.md#december-scope-override) tracks native TV and movie
> workflows and the separate Sonarr and Radarr V3 client contracts. See
> [tracker #101](https://github.com/Raudbjorn/hrrdarr/issues/101) for open work and release checks.

## What exists

Summary of the current source; each linked contract under `docs/` states its own evidence
and what it does not claim.

- Separate TV (series, season, episode, episode file) and movie (movie, metadata,
  movie file, collection, credits) schemas with typed media targets, so a movie and an
  episode with the same numeric ID never collide. Ordered, checksummed migrations are
  registered in `MIGRATIONS` in [src/db/mod.rs](src/db/mod.rs) (SQL under `migrations/`).
- Sonarr and Radarr snapshot importers (separate readers, namespaced source IDs,
  dry-run reconciliation, idempotent replay); see [docs/snapshot-import.md](docs/snapshot-import.md).
- Indexers: Newznab, Torznab, a generic torrent RSS feed and nine tracker indexers
  (BroadcasTheNet, Fanzub, FileList, HDBits, IPTorrents, Nyaa, PassThePopcorn,
  TorrentLeech, TorrentPotato). Download clients: qBittorrent, Transmission, Deluge,
  rTorrent, uTorrent, Aria2, Flood, Synology Download Station, SABnzbd and NZBGet.
  Provider credentials are encrypted with `HRRDARR_PROVIDER_KEY`. Every provider
  protocol is tested only against in-process fake servers; see
  [docs/provider-config.md](docs/provider-config.md) and [docs/indexer-breadth.md](docs/indexer-breadth.md).
- Notifications (22 provider types, [docs/notifications.md](docs/notifications.md)) and
  import lists with exclusions (12 list types, [docs/import-lists.md](docs/import-lists.md)).
- Persistent command queue and scheduler: RSS sync, download polling, health checks,
  backups, recycle-bin cleanup, housekeeping, import-list sync and collection refresh,
  with restart recovery.
- Search, decision engine and grab for both domains, including the user-invoked-search
  availability exception; wanted (missing/cutoff-unmet) lists and a calendar with an iCal
  feed; quality/release/delay profiles, custom formats, tags and auto-tagging.
- Import pipeline: manual import, downloaded-folder scans, completed-download handling,
  copy/move/hardlink, naming and rename, same-path replacement with recovery, recycle bin.
- Health checks, backup/restore, movie collections and credits, and a Svelte UI whose
  views are listed in [docs/frontend-routes.md](docs/frontend-routes.md).

Many areas are partial or missing: for example metadata consumers (NFO/artwork files),
external sign-in compatibility, logs, updates and system status, several download-client and
notification providers, movie discovery, advanced TV numbering and season packs, and
deeper failed-download handling. Each gap is a row in the
[ledger](docs/parity-ledger.md), linked to an issue where one exists.

## Install

On Linux with systemd, Python 3.10+, [Rust](https://rustup.rs) and Node.js 20.19+:

```sh
./install.py
```

It asks for a username, a password and your media folder, each with a default. It then builds
hrrdarr, starts it as a service for your user and opens <http://127.0.0.1:8760>. Sign in and the
setup wizard covers the rest: library folders, quality, download client and indexer. It tests every
connection before saving it, and any step can wait. Open it again at any time from **Settings**.

| Command | Effect |
| --- | --- |
| `./install.py --yes` | Accept every default and print a generated password once. |
| `./install.py` again | Upgrade in place. The library, settings and encryption key stay. |
| `./install.py --uninstall` | Remove the service and program. The library, key and media stay. |
| `./install.py --help` | Other options: port, media folder, install location, start at login only. |
| `journalctl --user -u hrrdarr -f` | Follow the log. |

| Path | Contents |
| --- | --- |
| `~/.local/share/hrrdarr/app` | Program and web interface |
| `~/.local/share/hrrdarr/data` | Database, backups and artwork cache |
| `~/.config/hrrdarr/hrrdarr.env` | Address and encryption key. **Back this file up:** without the key, saved provider logins cannot be read. |

The service listens on this machine only and never needs root. The installer turns on systemd
lingering so that it starts at boot; pass `--no-linger` to start it at login instead.

## Development quickstart

Prerequisites, all reproducible from checked-in files:

- Rust: the toolchain pinned in [rust-toolchain.toml](rust-toolchain.toml) (Rust 1.98.1 with
  rustfmt); `rustup` installs it on first use. Builds use the checked-in `Cargo.lock` (`--locked`).
- Node.js: the major version in [.nvmrc](.nvmrc) (26, LTS). The pinned Vite/Svelte tooling
  accepts `^20.19 || ^22.12 || >=24`; CI and the observation below used Node 26. Frontend
  dependencies install from `frontend/package-lock.json` with `npm ci`.
- `ffprobe` on `PATH` is not needed to start the backend, which logs the media-probe
  capability at startup; probe-dependent import and scan behavior is described in
  [docs/downloaded-scan.md](docs/downloaded-scan.md). Two library tests require a working
  installed `ffprobe` (issue #39).

The development setup runs two loopback listeners:

| Process | Default address | Change with |
| --- | --- | --- |
| Backend API (`cargo run`) | `http://127.0.0.1:8760` | `HRRDARR_BIND` |
| Vite dev server (`npm run dev`) | `http://127.0.0.1:5173` | `npm --prefix frontend run dev -- --port <port>` |

Terminal 1, the backend on a scratch database (any writable path works):

```sh
scratch=$(mktemp -d) && env -u TURSO_DATABASE_URL -u TURSO_AUTH_TOKEN \
  HRRDARR_DATABASE_PATH="$scratch/hrrdarr.db" cargo run --locked
```

Wait for `hrrdarr listening on http://127.0.0.1:8760`.

Terminal 2, the frontend with its development API proxy:

```sh
npm --prefix frontend ci
HRRDARR_API_ORIGIN=http://127.0.0.1:8760 npm --prefix frontend run dev
```

Open `http://127.0.0.1:5173/`. Vite proxies `/api` and `/feed` to `HRRDARR_API_ORIGIN`, which
must be the backend's HTTP(S) origin without credentials, path, query or fragment; if you
changed `HRRDARR_BIND`, use the same address here. Check that API requests reach the backend
through the frontend origin:

```sh
curl -s http://127.0.0.1:5173/api/v1/tv/series   # {"items":[],"total":0,"limit":100,"offset":0}
curl -s http://127.0.0.1:5173/api/v1/movies      # same shape, movie domain
```

Without `HRRDARR_API_ORIGIN`, Vite configures no proxy: the same requests return the HTML app
shell (`200 text/html`) instead of JSON, and the UI cannot load data.

Observed on 2026-12-13 at commit `91e9e77` (Linux, Rust 1.98.1, Node 26.12): these exact steps
served the UI (rendered in headless Chromium, showing the empty TV library) and returned JSON for
both requests through the Vite origin; without the variable both returned `text/html`. The
quickstart leaves `HRRDARR_ALLOWED_HOSTS` unset; the proxy was not checked with host filtering
enabled.

### Installed loopback UI

[`install.py`](#install) automates this section. To do it by hand, build with `npm --prefix frontend run build` and `cargo build --locked --release --bin hrrdarr`.
Install `target/release/hrrdarr` and place the **contents** of `frontend/dist/` in a `web/`
directory beside the executable. Keep this bundle owner-controlled and immutable while the
server runs. Store the database and credentials separately. On loopback, open the printed
listener URL with any configured [URL base](docs/host-api.md#general-settings) appended.
No Vite process is needed. An absent `web/` gives API-only mode; a partial
bundle or symlink in the asset tree stops startup. Other bind addresses never serve the UI.

The installed UI defaults to the bound address and localhost on the actual port. An explicit
host list overrides these defaults. Browser writes must be same-origin. Keep the listener
private. See [host configuration](docs/host-api.md).

#### Create the local administrator

1. Start the installed application with an embedded database in a private, writable
   directory. Open the printed loopback URL directly on the server. First-time setup
   requires a local connection without a proxy. Enroll the administrator before
   enabling proxy-only HTTPS.
2. Open the owner-only file next to the database as the service user. For the default
   `hrrdarr.db`, the file is `hrrdarr.db.setup`. Paste its contents into **Setup token**.
   Keep this token out of logs, screenshots and shared terminals.
3. Choose a username (1 to 64 UTF-8 bytes) and password (12 to 256 UTF-8 bytes).
   Save the password in a password manager. Select **Create administrator**.
   The service consumes the token, removes the setup file and signs you in.
4. Use **Sign out** before leaving a shared browser. Sign back in with the same username
   and password. A session ends after eight hours without
   use or when the process restarts, unless you select **Keep me signed in**. If a
   session ends during a save, sign in and check the saved state before trying again.
   The tabs of one browser share the session: signing in or out in one tab applies to
   all of them. With site storage blocked, each tab and each reload needs its own sign-in.

[HTTP Basic](docs/host-api.md#http-basic-sign-in) and
[OpenID Connect](docs/host-api.md#openid-connect-sign-in) are optional ways to
sign in to this same account. Both are off by default. If you use OpenID Connect,
review the configured external identity separately when you reset the account.

The account and library preferences persist in the database. Removing the web bundle
does not clear the account. A fresh API-only development database has no administrator
by default. Use a separate database for the Vite quickstart. The provider encryption
key is separate from both the password and the one-time setup token.

Keep the empty `<database>.identity-required` marker with the local installation.
It keeps sign-in required if an older backup has no account. After a restart, a
missing pending setup file is reissued. A mismatched or non-private file stops
startup. With the service stopped, verify its origin and move it aside before
restarting. The database backup includes administrator password hashes and pending setup
token digests. Protect backups as private data and review credentials after restore.

While signed in, change the username or password under
[**Settings > General > Authentication**](docs/host-api.md#changing-the-administrator-account).
The recovery below is for a lost password.

#### Recover the local administrator

Resolve any staged restore first. A pending restore blocks both issuing and
using a reset token. If a restore starts after issuance, recovery leaves the
token file and staged archive intact. Review the pending restore before
restarting. If you cancel the restore, retry with the same unexpired token.
Stop the service and run `hrrdarr issue-admin-reset /absolute/path/to/library.db` as
the database owner. Use the path to the existing local installation. This creates
a private `library.db.reset` file and leaves the current login and API keys active.
Restart on loopback with [direct local access](docs/host-api.md#general-settings).
If you use proxy TLS, disconnect the proxy first. Temporarily set `HRRDARR_TLS=off`
and allow the loopback host for this restart. Include the configured URL base.
Within 15 minutes, open **Use a recovery token** on the sign-in
page, paste the file contents, and enter a new username and password. Completing
the reset signs out all sessions and revokes all three application keys. Generate
new keys for clients in General settings. The consumed token cannot be used again.
Restore the original host and proxy TLS settings and restart the service before
reconnecting the proxy.

Recovery requires write access to the data directory. It removes the token file
before replacing the account. If interrupted, try signing in before requesting
another token. An expired or interrupted request can leave a file behind.
Stop the service, check the file belongs to this installation, move it into
private storage, then issue a new request. The command refuses to overwrite an
existing file. Never send recovery tokens in a URL or include them in support logs.

#### Deployment variables

| Variable | Purpose |
| --- | --- |
| `HRRDARR_DATABASE_PATH` | Embedded database file (default `hrrdarr.db` in the working directory). |
| `TURSO_DATABASE_URL`, `TURSO_AUTH_TOKEN` | Use a Turso/libSQL endpoint instead (both required). |
| `HRRDARR_BIND` | Listen address (default `127.0.0.1:8760`). |
| `HRRDARR_ALLOWED_HOSTS`, `HRRDARR_TRUSTED_NETWORKS` | Host allowlist (installed UI defaults above) and trusted proxies (off by default). |
| `HRRDARR_URL_BASE`, `HRRDARR_TLS`, `HRRDARR_PROXY`, `HRRDARR_LOG_LEVEL`, `HRRDARR_UPDATE_CHANNEL` | Override [General settings](docs/host-api.md#general-settings) at startup. |
| `HRRDARR_PROVIDER_KEY` | 64 hex characters (AES-256 key) used to encrypt provider, notification and list credentials. |
| `HRRDARR_ALLOWED_SCRIPT_PATHS` | Exact executables Custom Script notifications may run; absent means none ([details](docs/host-api.md#custom-script-executable-allowlist)). |
| `HRRDARR_API_ORIGIN` | Frontend development only: backend origin for the Vite proxy. |

## Verify

```sh
npm --prefix frontend ci
cargo fmt --check
cargo check --locked
cargo test --locked
npm --prefix frontend run check
npm --prefix frontend test
npm --prefix frontend run build
git diff --check
```

On Linux, run the Rust suite with `TMPDIR` on an executable tmpfs separate from `/dev/shm`
(used as the second device in recycle tests). CI mounts a private 2 GiB tmpfs for this step.
The scan-cleanup and rename replacement tests assume that recreating a path immediately
gives it a different inode. Both failed on the [runner's default filesystem](https://github.com/Raudbjorn/hrrdarr/actions/runs/49112201628/job/151074448258).
Passing on tmpfs does not establish that replacements are safe when an inode is reused.

Some test suites are timing-sensitive; run them serially (`-- --test-threads=1`) on a
loaded machine. Browser workflows use the Playwright version locked in
`frontend/package-lock.json` against a fixture server; `npm --prefix frontend run browser:install`
downloads its matching Chromium and `npm --prefix frontend run browser:smoke` runs a self-contained
browser regression (see [browser toolchain](docs/library-ui.md#browser-toolchain)).

To exercise the [installed UI](#installed-loopback-ui) after building the release binary
and frontend and installing Chromium, run `npm --prefix frontend run browser:installed`.
It copies `target/release/hrrdarr` and `frontend/dist/` into a temporary directory, uses
a fresh database and loopback port, and tests setup, login, settings, logout and restart.
It then issues an offline reset on the stopped test database and verifies recovery,
removal of the private reset file and revocation of all three application keys.
Set `HRRDARR_TEST_BINARY` to an absolute executable path for a different build.

Use the [release verification matrix](docs/release-verification.md) to run the installed TV, movie and client journeys from one committed tree and retain a private report of checks, ignored tests and coverage gaps.

## Continuous integration

[.github/workflows/ci.yml](.github/workflows/ci.yml) runs the commands above on every pull
request (including dependency-only updates), on pushes to `main`, and on manual dispatch. It
installs Rust from `rust-toolchain.toml`, Node from `.nvmrc`, and dependencies from
`Cargo.lock` and `frontend/package-lock.json`; it uses no private services, credentials or
ignored research files.

| Check (job name) | Commands | Time bound |
| --- | --- | --- |
| Rust format, locked build and whitespace | `cargo fmt --check`, `cargo check --locked --all-targets`, `git diff --check` over the changed commits | 30 min |
| Rust tests | Four parallel groups with `npm ci` and `ffprobe`: `cargo test --locked` for library, binaries and doctests on one runner, integration targets on three others | 120 min per group, 5 min for the final check |
| Frontend check, test and build | `npm ci`, `npm run check` (generated API contract drift and `svelte-check`), `npm test`, `npm run build` | 30 min |

CI sorts the integration test names from `cargo metadata` and assigns every third target to
each integration runner. The groups run independently so one failure does not cancel the
others. Require the single **Rust tests** check, which waits for all four groups to pass.

CI checks whitespace against the PR merge's first parent, the previous `main` tip on a push,
or the last commit's parent on manual dispatch. If a push's previous tip is unavailable
(for example, after a force push) or a manual run has no parent, CI checks the entire tree.

All three should be required before merge. Configuring branch protection is a separate
repository-administration step; the workflow does not do it.

Not run in CI: the `#[ignore]`d Rust tests (two real case-insensitive filesystem rename tests
need `tests/support/with-casefold-dir.sh`, which requires tmpfs casefold on Linux 6.13 or later
in an unprivileged user namespace; one manual browser fixture) and the opt-in Playwright scripts
`frontend/tests/*-browser.mjs`. Each Rust group reports ignored tests from its test output.
Known failing or timing-sensitive tests (for example #39, #40, #41) are not skipped, so
their failures stay visible in the checks. Aria2's lost-response timeout remains tracked in
[#60](https://github.com/Raudbjorn/hrrdarr/issues/60); the serialized fixture and watchdog
diagnostics explain future failures but do not by themselves establish that historical stalls
are impossible.

## Repository layout

- `src/` Rust service (API, commands, providers, search, import, health, snapshots)
- `migrations/` ordered SQL migrations
- `frontend/` Svelte UI and its tests
- `tests/` integration tests; `docs/` per-feature contracts and gate reports
- [`ARCHITECTURE.md`](ARCHITECTURE.md) bounded-context map and request lifecycles
- [`docs/README.md`](docs/README.md) documentation taxonomy and migration policy
- `AGENTS.md` development guide; generated `.claude/` and `.codex/` specialist agent outputs
- `tools/agent-specs/` canonical agent definitions and deterministic sync check

## Branches

`main` is the accepted line of work. Other branches are short-lived working branches for
pull requests; do not assume any of them is mergeable. Earlier per-iteration `parity/*`
branches mentioned in older documents are no longer published.

## What is and is not claimed

Behaviour is verified against synthetic fixtures, mock HTTP servers and temporary
databases only. Not claimed: compatibility with real Sonarr/Radarr instances, real
indexers, download clients or metadata services, power-loss durability, multi-node
operation, or wire compatibility with the Sonarr/Radarr V3 APIs. Upstream projects are
requirements references only; no upstream code is copied or translated.

Open dependency advisories that cannot yet be fixed, with their reachability assessment,
mitigation and review conditions, are recorded in
[docs/security-advisories.md](docs/security-advisories.md).

## License

MIT. See `LICENSE`.
