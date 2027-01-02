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

The [December parity ledger](docs/parity-ledger.md#december-scope-override) tracks all native TV
and movie workflows and the separate `/sonarr/api/v3` and `/radarr/api/v3` client contracts.
See [What is and is not claimed](#what-is-and-is-not-claimed) for verification boundaries.

## What exists

Summary of the current implementation; each linked contract under `docs/` states its own
verification evidence and boundaries.

- Separate TV (series, season, episode, episode file) and movie (movie, metadata,
  movie file, collection, credits) schemas with typed media targets, so a movie and an
  episode with the same numeric ID never collide. Ordered, checksummed migrations
  (236 registered in `MIGRATIONS` in [src/db/migrations.rs](src/db/migrations.rs), out of
  237 top-level `.sql` files under `migrations/` including legacy-only
  `0083_pr31_main_alignment.sql`).
- Sonarr and Radarr snapshot importers (separate readers, namespaced source IDs,
  dry-run reconciliation, idempotent replay, including provider configs, movie credits
  and auto-tagging rules); see [docs/snapshot-import.md](docs/snapshot-import.md).
- Indexers (12 implementations): Newznab, Torznab, generic torrent RSS feed and nine
  tracker indexers (BroadcasTheNet, Fanzub, FileList, HDBits, IPTorrents, Nyaa,
  PassThePopcorn, TorrentLeech, TorrentPotato). Download clients (20 implementations):
  qBittorrent, Transmission, Deluge, rTorrent, uTorrent, Aria2, Flood, Synology Download
  Station (torrent & Usenet), SABnzbd, NZBGet, Torrent/Usenet Blackhole, Freebox,
  Hadouken, NzbVortex, Pneumatic, RQBit, Tribler and Vuze. Provider credentials are
  encrypted with `HRRDARR_PROVIDER_KEY`. Every provider protocol is verified against
  in-process fake servers; see [docs/provider-config.md](docs/provider-config.md) and
  [docs/indexer-breadth.md](docs/indexer-breadth.md).
- Notifications (26 provider types, including SMTP email, Synology Indexer, Trakt,
  Twitter/X, Plex PIN OAuth, Emby/Jellyfin, Kodi, custom scripts and webhooks;
  [docs/notifications.md](docs/notifications.md)), import lists with exclusions and
  opt-in cleanup (22 active list types covering all 15 TV and 20 movie upstream list
  classes, plus a read-only slot for discontinued IMDb `ls` lists;
  [docs/import-lists.md](docs/import-lists.md)), and metadata consumers (Plex `.plexmatch`,
  MediaBrowser `movie.xml`, Kodi/XBMC, WDTV and Roksbox NFO/XML and artwork writers;
  [docs/metadata-consumers.md](docs/metadata-consumers.md)).
- Persistent command queue and scheduler: RSS sync, download polling, health checks,
  backups, recycle-bin cleanup, housekeeping, command/cache cleanup, import-list sync,
  library metadata refresh, scene-mapping/alias refresh, collection refresh and update
  checks, with single-worker ownership and restart recovery.
- Search, decision engine and grab for both domains: cross-indexer grouped search,
  TV season/series search with season-pack acquisition, interactive match/quality/language
  overrides, release push, parse diagnostics with TV scene aliases and custom-format
  scoring, user-invoked-search availability exception, wanted (missing/cutoff-unmet) lists,
  calendar with iCal feeds, quality/release/delay profiles, custom formats, tags and
  geographic/rule auto-tagging.
- Import and file management pipeline: manual import (including multi-episode selection,
  general replacement and missing-folder creation), downloaded-folder scans, completed-
  download handling with failed-download blocklisting and automatic replacement,
  copy/move/hardlink, extra-file/subtitle companion import, POSIX permissions and file-date
  rewriting, HDR/media probing, naming and rename, series-wide file deletion, folder moves,
  same-path replacement with recovery and per-domain recycle bins.
- Authentication and operations: installed single-origin UI, local administrator
  enrollment and offline recovery, HTTP Basic and OpenID Connect (OIDC) sign-in, scoped
  application API keys, health checks and live event stream, redacted application/updater
  logs, signed local and HTTPS update checks and rollback, backup/restore, movie discovery,
  collections and credits, library statistics, and the full Svelte 5 UI
  ([docs/frontend-routes.md](docs/frontend-routes.md)).
- Mounted Sonarr V3 (`/sonarr/api/v3`, 226 pinned OpenAPI operations plus id-less
  `PUT /api/v3/series` = 227 mounted) and Radarr V3 (`/radarr/api/v3`, 228 pinned OpenAPI
  operations plus id-less `PUT /api/v3/movie` = 229 mounted) compatibility adapters
  (`src/compat_v3/`) with separate per-application API keys, discovery, ping and calendar
  feeds, contract-tested against both pinned OpenAPI inventories.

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
  capability at startup; probe-dependent import, HDR and scan behavior is described in
  [docs/downloaded-scan.md](docs/downloaded-scan.md). Opt-in `ffprobe` integration tests
  require an installed `ffprobe`.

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
shell (`200 text/html`) instead of JSON, and the UI cannot load data. For end-to-end verification
of the built binary, bundled UI and both V3 mounts, see [Verify](#verify) and
[docs/release-verification.md](docs/release-verification.md).

### Installed UI

[`install.py`](#install) automates this section. To do it by hand, build with `npm --prefix frontend run build` and `cargo build --locked --release --bin hrrdarr`.
Install `target/release/hrrdarr` and place the **contents** of `frontend/dist/` in a `web/`
directory beside the executable. Keep this bundle owner-controlled and immutable while the
server runs. Store the database and credentials separately. On loopback, open the printed
listener URL with any configured [URL base](docs/host-api.md#general-settings) appended.
No Vite process is needed. An absent `web/` gives API-only mode; a partial
bundle or symlink in the asset tree stops startup.

After local setup, you can bind a private LAN address or publish a container port.
For example, set `HRRDARR_BIND=0.0.0.0:8760` and `HRRDARR_ALLOWED_HOSTS=library.example`
and use the hostname and published port in your browser. The list replaces the default
bound address and localhost on the listener port. A wildcard bind does not allow arbitrary
Host headers. Keep the listener private, use a trusted HTTPS proxy for remote sign-in,
and keep browser writes same-origin. See [host configuration](docs/host-api.md).

Run `hrrdarr --help` for server options and offline commands. `--version`
prints the package version. For example, `hrrdarr --supervise --data /srv/hrrdarr/data --host 127.0.0.1 --port 8760 --nobrowser`
uses the local file `/srv/hrrdarr/data/hrrdarr.db`. Create the data directory
first. Host and port override their respective parts of `HRRDARR_BIND`.
The server never opens a browser. Local data and remote database configuration
are mutually exclusive.

#### Linux container and portable bundle

The [tag workflow](.github/workflows/release.yml) targets GNU/Linux amd64 and
arm64, with Debian Bookworm as the runtime baseline. Windows and macOS are
unsupported. macOS AppTranslocation remains unverified. For each protected numeric
`vMAJOR.MINOR.PATCH` tag matching the tip of main and Cargo.toml, the workflow tests both native
images, creates `hrrdarr-linux-{amd64,arm64}.tar.gz`, SHA256SUMS and
[signed update assets](docs/system-diagnostics.md#https-release-feed), then
publishes a multi-platform `ghcr.io/raudbjorn/hrrdarr:<tag>` and the GitHub
release. Restrict `v*` tags to trusted publishers, prohibit tag moves, and require
review for the `release` environment. Store `RELEASE_SIGNING_KEY` only in that
environment with an Ed25519 private key in unencrypted PEM format before tagging.
Keep that key out of installations. Failed jobs can leave a draft and
candidate images. A retry extracts both bundles from tested image digests and
replaces the draft assets. Published releases are never retried. Replace
containers with a new image to upgrade.

Build the image with `docker build -t hrrdarr:local .`. On Linux, run the initial
setup on the host loopback interface so the service can verify the local peer.

```sh
docker volume create hrrdarr-data
docker run --name hrrdarr --network host --mount source=hrrdarr-data,target=/data hrrdarr:local
```

The container runs as UID/GID 10001. Provide media mounts with appropriate
permissions, and supply the provider key through a protected environment file
when configuring providers. Save the key separately from database backups.
For a portable Linux build without a running container, use
`docker build --target bundle --output type=local,dest=./target/bundle .`.
Keep the executable and its adjacent `web/` together. Install ffprobe and CA
certificates on the target host.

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
| `HRRDARR_ALLOWED_SCRIPT_PATHS` | Exact executables for Custom Script notifications and [import decisions](docs/import-policy.md#import-scripts). Absent means none ([details](docs/host-api.md#custom-script-executable-allowlist)). |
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
so cross-device recycle and move tests exercise two distinct filesystems (CI mounts a private
2 GiB tmpfs for this step). Directory creation time, inode generation where available and
content witnesses guard same-path replacements; path-derived inode pools lacking atomic
no-replace rename remain unsupported.

Some test suites are timing-sensitive; run them serially (`-- --test-threads=1`) on a
loaded machine. Browser workflows use the Playwright version locked in
`frontend/package-lock.json` against a fixture server; `npm --prefix frontend run browser:install`
downloads its matching Chromium and `npm --prefix frontend run browser:smoke` runs a self-contained
browser regression (see [browser toolchain](docs/library-ui.md#browser-toolchain)).

To exercise the [installed UI](#installed-ui) after building the release binary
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
| Rust format, locked build and whitespace | `cargo fmt --check`, `tools/check_migrations.py`, `tools/agent-specs/sync.py --check`, `python3 -B -m unittest discover -s tests -p test_verify_release.py`, `dump-schema` snapshot check, `tools/check_file_sizes.py`, `cargo check --locked --all-targets`, `cargo clippy --locked --all-targets -- -D clippy::correctness`, single `rustls`/`rustls-webpki` lockfile check, `git diff --check` | 30 min |
| Rust tests | Parallel groups with `npm ci` and `ffprobe`. One runs library, binary and doc tests. The others run integration tests | 120 min per group, 5 min for the final check |
| Frontend check, test and build | `npm ci`, `npm run check` (generated API contract drift and `svelte-check`), `npm test`, `npm run build` | 30 min |
| Release browser journeys | [Installed sessions, automation, smoke and four UI fixtures](docs/release-verification.md#browser-checks-in-ci) with locked Playwright and managed Chromium | 90 min |

CI discovers integration targets with `cargo metadata`. It distributes sorted test names
round-robin across six runners for commands, three for providers and two for system tests.
Four small targets share a runner. Each remaining target gets its own runner, including
new targets. Require the single **Rust tests** check, which waits for the test plan and
every group. A failure in one group does not cancel the others.

CI checks whitespace against the PR merge's first parent, the previous `main` tip on a push,
or the last commit's parent on manual dispatch. If a push's previous tip is unavailable
(for example, after a force push) or a manual run has no parent, CI checks the entire tree.

All four should be required before merge. Configuring branch protection is a separate
repository-administration step; GitHub Actions is enabled on `Raudbjorn/hrrdarr` and runs
[`.github/workflows/ci.yml`](.github/workflows/ci.yml) on pushes to `main` and pull requests
(e.g., [run 52706046701](https://github.com/Raudbjorn/hrrdarr/actions/runs/52706046701) at
`adce3e20`, 7/7 jobs green; local verification runs the full clean-archive suite via
[tests/verify_release.py](tests/verify_release.py)).

The browser job starts the ignored UI fixture. Dedicated Rust steps run real
media probes, a separately built signed upgrade and casefold renames on
supported mounts. The [live smoke workflow](.github/workflows/live-smoke.yml)
runs weekly or on manual dispatch from main. In the protected `live-smoke`
environment configure secrets `HRRDARR_LIVE_QBITTORRENT` (HTTPS URL),
`HRRDARR_LIVE_QBITTORRENT_PASSWORD` (account `user`), `SEERR_URL` and
`SEERR_KEY`, plus variables `SEERR_SONARR_ID` and `SEERR_RADARR_ID` for Seerr
servers pointed at the test hrrdarr V3 mounts. Use disposable instances with
nonempty profiles and roots. The qBittorrent test adds and removes torrents.
The [Seerr service queries](https://github.com/seerr-team/seerr/blob/develop/server/routes/service.ts)
read profiles and root folders through both configured services. Missing
configuration fails the smoke workflow.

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
pull requests; do not assume any of them is mergeable.

## What is and is not claimed

Verified in automated suites against synthetic fixtures, loopback/mock HTTP servers,
temporary libSQL databases and local Chromium browser journeys: native TV and movie
workflows, all concrete indexers/download clients/import lists/notifications/metadata
consumers, and the mounted `/sonarr/api/v3` (226 pinned OpenAPI operations + id-less
`PUT /api/v3/series` = 227 mounted) and `/radarr/api/v3` (228 pinned OpenAPI operations +
id-less `PUT /api/v3/movie` = 229 mounted) compatibility adapters against the pinned
December OpenAPI inventories.

Not claimed / known scope boundaries:

- **Live third-party services and real external clients:** no live Sonarr/Radarr instance,
  live tracker/indexer, live download daemon, live OAuth/import-list/notification/OIDC
  provider, or third-party dashboard/arr client (e.g., Prowlarr, autobrr, Overseerr) has
  been validated against hrrdarr in automated CI.
- **Platform boundaries:** POSIX/Linux paths only (no Windows drive/share support); the
  macOS App Translocation health check (`hc.005`) is verified on Linux via injected paths
  only (no macOS runtime test); optional case-insensitive rename tests require Linux 6.13+
  casefold tmpfs.
- **Operations & durability:** no power-loss filesystem durability guarantee and no
  multi-node / HA concurrent-writer support (see
  [Continuous integration](#continuous-integration) for CI coverage).
- **Clean-room provenance:** upstream projects are requirements references only; no
  upstream code, assets or schema documents are copied or translated.

Open dependency advisories without an upstream fix, with their reachability assessments,
mitigations and review conditions, are recorded in
[docs/security-advisories.md](docs/security-advisories.md).

## License

MIT. See `LICENSE`.
