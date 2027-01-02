# Host startup and authority settings

The [installed UI](../README.md#create-the-local-administrator) uses a local
administrator (`HostAuthentication::Forms`). A fresh API-only database defaults
to `HostAuthentication::None`, mounts `/sonarr/*` and `/radarr/*` (including
`/api/v3/*`, `/MediaCover/*`, `/signalr/messages`, and `/feed/v3/calendar/*`)
alongside `/api/v1/*`, and keeps scoped V3 API-key authorization active via
either `HRRDARR_SONARR_API_KEY` / `HRRDARR_RADARR_API_KEY` or stored
`application_credentials` digests. Once initialized, identity persists in the
database even if the next start is API-only.

## Authentication method and local address bypass

| Environment variable | Supported values |
| --- | --- |
| `HRRDARR_AUTH_METHOD` | `forms` (default), `basic`, `oidc`, `external` |
| `HRRDARR_AUTH_REQUIRED` | `enabled` (default), `disabled_for_local_addresses` (alias `disabledForLocalAddresses`) |
| `HRRDARR_SONARR_API_KEY` | Optional 32-character ASCII hex Sonarr V3 API key for headless/API-only mounts (SHA-256 digest retained only in memory) |
| `HRRDARR_RADARR_API_KEY` | Optional 32-character ASCII hex Radarr V3 API key for headless/API-only mounts (SHA-256 digest retained only in memory) |

- `HRRDARR_AUTH_METHOD=external` advertises `HostAuthentication::External`, skips
  local administrator enrollment, disables local password login/setup/account
  routes, and authenticates native UI/API traffic as `"external"` for deployments
  fronted by an external reverse-proxy SSO gateway. Scoped V3 API keys remain
  mandatory on `/sonarr/*` and `/radarr/*`, and cross-origin V3 writes cannot
  inherit external operator confirmation.
- `HRRDARR_AUTH_REQUIRED=disabled_for_local_addresses` keeps initial local
  administrator enrollment reachable on fresh installations; once enrolled, it
  bypasses browser login for requests whose verified effective client IP is
  loopback, RFC 1918 private, RFC 4193 IPv6 ULA (`fc00::/7`), or link-local
  (`169.254.0.0/16`, `fe80::/10`). CGNAT (`100.64.0.0/10`) and public addresses
  continue to require sign-in. If an untrusted proxy forwards `Forwarded` or
  `X-Forwarded-*` headers without matching `HRRDARR_TRUSTED_NETWORKS`, local
  bypass fails closed so remote traffic behind an unconfigured loopback proxy
  cannot spoof a local address; likewise, a connection from a configured
  `HRRDARR_TRUSTED_NETWORKS` peer without a consumed forwarding hop fails
  closed so a proxy omitting forwarding headers cannot grant local bypass to
  remote callers. Scoped V3 API keys remain mandatory regardless of client
  address. When `HRRDARR_SONARR_API_KEY` or `HRRDARR_RADARR_API_KEY` is set in
  the deployment environment, `/api/v1/auth/keys` reports that application with
  `configured: true` and `managed_by_environment: true`, and API rotation,
  revocation, and V3 `ResetApiKey` refuse writes with 409
  `application_key_managed_by_environment`.

Host allowlists and script executable allowlists do not provide user
authentication. Its default bind address remains `127.0.0.1:8760`; port 8760
avoids the Readarr 8787 collision. Deployment bind, firewall and VPN
configuration control network reachability. **Allowed hosts validate the HTTP
authority; they do not restrict client IP addresses.** Anyone who can reach the
listener can send an allowed Host value.

## HTTP Basic sign-in

HTTP Basic is off by default. Set `HRRDARR_BASIC_LOGIN=true` in the server's
environment and restart to enable it. Set it to `false` or remove it to disable it.
On the installed sign-in screen, select **Use HTTP Basic for sign-in** to exchange
credentials for the usual administrator session. Clients can also send
`POST /api/v1/auth/basic` with a matching `Origin` and one HTTP Basic
`Authorization` header using UTF-8. A username containing a colon requires the form.
Use direct loopback or a trusted HTTPS proxy. A direct HTTP connection outside
loopback is refused. A missing header returns a Basic challenge. Sign-in shares
the form's attempt budget and password verification. Subsequent native requests
require both the cookie and the returned `X-CSRF-Token` proof. Writes also require
a matching `Origin`.
Both V3 applications still require their own API keys. Enabling either optional
sign-in method also requires administrator enrollment on a fresh API-only installation.
The identity requirement persists after removing the optional settings.

### Sessions and sign-in limits

| Session | Ends without requests after | Ends at the latest | On restart |
| --- | --- | --- | --- |
| Default | 8 hours | 7 days after sign-in | Ends |
| **Keep me signed in** | 30 days | 180 days after sign-in | Continues |

Every authenticated request extends a session, including those an open page makes by itself.
Signing out ends the current session. **Sign out everywhere** under **Settings > General >
Authentication** (`POST /api/v1/auth/logout-everywhere`) ends all of them. Changing the account ends
every other session. An administrator reset and a restored backup end all sessions.

*Keep me signed in* is off by default. Password sign-in sends it as `keep` in the JSON body; Basic
and OpenID Connect take `?keep=true`. For a kept session the database stores digests of the token
and its proof, never the values. Its last use is stored about once an hour, so after a restart it can end up
to an hour early. A session from OpenID Connect also ends at a restart after the issuer, client or
subject is changed or removed.

At most 32 sessions exist; signing in past
that ends the oldest. The session cookie is `HttpOnly`, `SameSite=Strict`, and `Secure` when the
effective scheme is HTTPS. At the root it is `hrrdarr_session` with `Path=/`. Under a URL base it
is limited to that path and named after it, so instances sharing a host never replace each
other's sessions.

Each client may start 12 sign-in attempts a minute across setup, the form, Basic and external
sign-in; IPv6 clients share a budget per /64. Behind a trusted proxy the client is the forwarded
address. Past the budget, sign-in returns 429 `login_limited` until the minute passes, even with
the right password. At most two passwords are checked at once, which bounds the total work. A
client spending its budget does not affect other clients; if the operator is still locked out,
use the local reset described in the README.

The proof (`csrf_token` in the sign-in response) is kept in the browser's `localStorage`, under a
key that includes the URL base. Every tab of the same address uses it, so a link opened in a new
tab is signed in, and signing in or out in one tab applies to the others. Cookies ignore ports, so
another service on the same host can receive the session cookie; it cannot read this storage, and
the cookie alone is refused.

### Changing the administrator account

**Settings > General > Authentication** changes the username, the password or both while signed
in. It asks for the current password and signs out every other session; the current one stays.
An administrator who signs in with OpenID Connect also needs the local password for this.
Application keys keep working.

The form sends `POST /api/v1/auth/account` with `current_password` and a new `username`, a
`new_password` or both; what is left out stays. The request needs the session cookie, the `X-CSRF-Token` proof and a
matching `Origin`; an application key is refused. A wrong current password is 403
`wrong_password` and spends one of the client's sign-in attempts. While a restore is being uploaded the change
is refused with 503 `account_busy` and nothing changes. A backup from before the change
brings back the previous account when it is restored. For a lost password, use the local reset
described in the README.

## OpenID Connect sign-in

First complete administrator setup locally. To add a second way to sign in to that account,
register a confidential authorization-code client using `client_secret_basic`, the
`openid` scope, a query response and a single HTTPS callback at
`/api/v1/auth/oidc/callback` under the configured URL base on the public origin.
For a base of `/media/tools`, register `/media/tools/api/v1/auth/oidc/callback`.
Keep the origin variable free of paths. Set all five variables in the server's
private deployment environment and restart. Leave all five unset to disable external sign-in.

| Environment variable | Value |
| --- | --- |
| `HRRDARR_OIDC_ISSUER` | Exact HTTPS issuer from the provider's discovery document |
| `HRRDARR_OIDC_ORIGIN` | Public HTTPS origin without a path or trailing slash |
| `HRRDARR_OIDC_CLIENT_ID` | Registered application identifier |
| `HRRDARR_OIDC_CLIENT_SECRET` | Client secret supplied at runtime |
| `HRRDARR_OIDC_SUBJECT` | Exact subject identifier assigned to the administrator by this issuer for this client |

Add the public hostname and the direct loopback hostname used for recovery to
`HRRDARR_ALLOWED_HOSTS`. Set `HRRDARR_TRUSTED_NETWORKS` to the proxy source addresses.
Use a trusted reverse proxy that forwards the configured authority and HTTPS scheme. Keep the
local sign-in available for recovery. On the public sign-in page choose **Sign in with OpenID
Connect**. The server starts discovery on demand and uses the authorization code flow with PKCE.
Only the configured issuer and subject can sign in through this method. Each attempt
expires in five minutes. The browser stores a separate proof in this tab's
`sessionStorage` before navigating away. Return to the same tab to finish signing in.
If tab storage is blocked, use the local account instead. Cancelling at the provider or
returning with an expired attempt brings you back to local sign-in. The page shows a
generic failure message and discards the status marker. You can also go back in the
browser and use the local account or recovery form.
A successful login creates the same local session as password sign-in. Signing out ends the
local session only. Resetting the administrator cancels pending attempts and leaves the operator's
configured external subject in place. To revoke that identity, remove the five variables and restart.

The variables and the provider's keys are outside the database backup. Keep callback queries
out of proxy logs. Discovery and token requests use HTTPS, reject redirects, and limit each
response to 512 KiB and ten seconds. Incomplete local settings stop startup. Discovery failures
leave local password sign-in available.

When OIDC is configured (and `HRRDARR_AUTH_METHOD` is not `external`), `POST /logout/backchannel`
accepts OpenID Connect Back-Channel Logout 1.0 requests (`application/x-www-form-urlencoded` with
a single `logout_token` JWS). The server verifies the asymmetric signature against the discovered
provider JWKS, validates `iss`, `aud`, `iat`/`exp` (bounded to 24 hours), persistent SQLite `jti`
replay protection (`oidc_logout_jti`, surviving restarts through `exp + 60s` without evicting live
markers), absence of `nonce`, the `http://schemas.openid.net/event/backchannel-logout` event claim,
and `sub`/`sid`, then atomically commits the replay marker and revokes matching OIDC sessions
(including persisted kept sessions) without affecting local password sessions. Back-channel logout
uses its own bounded concurrency queue and per-client budget separate from password sign-in
attempts and hashing. All responses send `Cache-Control: no-store`.

Protocol references are [OpenID Connect Core](https://openid.net/specs/openid-connect-core-1_0.html#CodeFlowAuth)
and [RFC 9700](https://www.rfc-editor.org/rfc/rfc9700.html#section-2.1.1).

## Deployment configuration

The service validates environment inputs before opening the database. It reads
stored preferences after migration and validates the combined policy before
starting the listener or workers. An invalid policy stops startup with a
sanitized `host_configuration` error. For each field an explicit environment
value takes precedence over a stored choice, then the built-in default.

| Variable | Default | Supported values |
| --- | --- | --- |
| `HRRDARR_BIND` | `127.0.0.1:8760` | IPv4 or bracketed IPv6 socket address with a u16 port; maximum 64 bytes. No hostname resolution. Port zero is supported for owned test listeners. |
| `HRRDARR_ALLOWED_HOSTS` | API only: filtering disabled. Installed UI: bound address and localhost on the listener port. | Comma-separated exact hostnames/IP literals. An empty list uses the mode's default. |
| `HRRDARR_TRUSTED_NETWORKS` | Absent: forwarding disabled | Comma-separated proxy-source IP addresses or CIDRs. Empty string or ordinary spaces disables forwarding; no implicit trusted ranges. |

For wildcard binds such as `0.0.0.0:8760`, explicitly list the LAN addresses or
hostnames browsers use, without ports. A wildcard listener is not a wildcard host allowlist.
For an installed UI, an absent or empty host list accepts only the
bound address and `localhost` on the actual listener port. A mutation with an
`Origin` header must match the effective scheme and authority. Requests with
multiple origins are refused. These restrictions apply to the API as well as
the static bundle and do not authenticate a client.

In API-only mode an absent or empty list preserves the existing permissive behavior: **when forwarding is also disabled, no
application authority validation is applied**, including on otherwise malformed
headers accepted by the HTTP server. The server's HTTP parser may still reject
invalid wire syntax. Binding a public interface does not enable filtering.
There are no automatically appended hostnames or loopback exceptions when a list
is configured; include every authority your client or proxy uses.

Configured lists have these bounds and rules:

- At most 16,384 raw bytes and 64 comma-separated entries, counting duplicates.
- Ordinary ASCII spaces around entries are stripped. ASCII control bytes,
  including tab, CR, LF, NUL and DEL, are rejected before stripping.
- Nonempty hostnames have at most 253 bytes, with ASCII alphanumeric/hyphen labels
  of 1–63 bytes and no leading/trailing hyphen. Case and one trailing DNS dot are
  normalized. ASCII punycode is accepted; raw Unicode/IDNA conversion is unsupported.
- IPv4 uses canonical dotted-decimal parsing. Ambiguous numeric spellings such as
  `127.1` are rejected. IPv6 must be bracketed and is normalized using the standard
  IP parser; zone identifiers are unsupported.
- Empty interior/trailing entries, wildcard/suffix expressions, schemes, paths,
  credentials and list-entry ports are rejected. Duplicate canonical hosts are
  removed and results sorted.
- Explicit non-Unicode values for any of these variables are errors, not absent values.

The configuration is immutable for the life of the process. Restart the full
deployment after changing its environment. A supervised worker inherits the
running supervisor's environment.

## General settings

Under **Settings > General**, an administrator can save all eight host fields
together. The editor shows the stored draft, running and next-start values,
source and restart requirement. Saving leaves the running listener unchanged.
When a host or network list has an invalid entry, the editor names the first one and
what to change.
The address and port must still be available when the service restarts. Verify
the new public address, callback registration and proxy routes before restarting.

Complete [administrator setup](../README.md#create-the-local-administrator)
on direct loopback before enabling proxy-only HTTPS. Setup and
[account recovery](../README.md#recover-the-local-administrator) reject forwarded
requests. For recovery in proxy mode, isolate the listener from the proxy,
temporarily set `HRRDARR_TLS=off`, bind to loopback and allow the local host.
Append the URL base to the printed listener URL. Restore the deployment settings
and restart before reconnecting the proxy.

| Stored field | Override | Default and allowed values |
| --- | --- | --- |
| `bind` | `HRRDARR_BIND` | The default above. Stored addresses must be loopback with a nonzero port. A non-loopback listener requires an explicit deployment override and serves the same installed UI when present. |
| `allowed_hosts` | `HRRDARR_ALLOWED_HOSTS` | The host list above, shared by all applications. |
| `trusted_networks` | `HRRDARR_TRUSTED_NETWORKS` | The trusted proxy sources above. |
| `url_base` | `HRRDARR_URL_BASE` | Empty for the root. Otherwise up to 128 bytes, with slash-prefixed segments of ASCII letters, digits, hyphens and underscores. |
| `proxy` | `HRRDARR_PROXY` | Empty to disable. Set an `http`, `https`, `socks4`, `socks4a`, `socks5` or `socks5h` origin without embedded credentials, path, query or fragment. The [proxy health check](health.md#deployment-checks) tests TCP reachability by default. Set `HRRDARR_HEALTH_URL` to test a request through the proxy. SOCKS defaults to port 1080. |
| `tls` | `HRRDARR_TLS`, `HRRDARR_TLS_CERT_PATH`, `HRRDARR_TLS_KEY_PATH` | `off` by default. `proxy` requires both a host list and trusted proxy sources; only an effective HTTPS request from the trusted forwarding chain is accepted while the listener speaks HTTP. Native TLS termination uses `rustls` when `HRRDARR_TLS_CERT_PATH` and `HRRDARR_TLS_KEY_PATH` are both configured (optionally with `HRRDARR_TLS=native`), sets `HostCapabilities.tls = true`, marks session cookies `Secure`, and rejects conflicting `tls = "proxy"` configuration. |
| `log_level` | `HRRDARR_LOG_LEVEL` | Structured logging defaults to `off`. Choose `error`, `warn`, `info`, `debug`, or `trace` to enable redacted HTTP request logs and `hrrdarr::*` subsystem diagnostics (`http`, `providers::indexer`, `providers::download`, `rss`, `search`, `import`, `notifications`, `worker`). `debug` adds scope and elapsed microseconds on HTTP events plus debug log files; `trace` adds a generated request ID and trace log files. No query, path, header, cookie, or body is logged. |
| `update_channel` | `HRRDARR_UPDATE_CHANNEL` | `stable` by default, or `preview`. The operator configures the [signed source and public key](system-diagnostics.md#signed-local-release-checks) separately. |

For multi-generation rotated disk logs, set `HRRDARR_LOG_DIR` to an existing
absolute directory owned by the service user with mode `0700` (symlinks refused),
or enable `log_level` on a local database to use a private `logs/` directory
beside the database file (relative database paths are resolved against the
working directory). The writer maintains `hrrdarr.txt` (info/warn/error),
`hrrdarr.debug.txt` (when `debug` or `trace` is active), `hrrdarr.trace.txt`
(when `trace` is active), and `update/update.txt`, each with `0600` permissions
and strict symlink/hard-link refusal. Size and archive retention default to
1 MiB (`HRRDARR_LOG_MAX_BYTES`, range 4 KiB to 100 MiB) and 5 rotated
generations (`HRRDARR_LOG_MAX_FILES`, range 1 to 50). Disk writes are bounded
and non-blocking: if `HRRDARR_LOG_DIR` is set while `log_level` remains `off`,
the service runs in disk-only `info` mode with stderr quiet; when `log_level` is
set above `off`, stderr also receives redacted events independently of disk-queue
drops or disk I/O errors.

After restart, indexers, download clients, metadata, lists, artwork, notifications
and OIDC use this proxy. Failed connections do not retry directly. Trust the proxy
with plaintext HTTP traffic and destination names. HTTP proxies, SOCKS4a and
SOCKS5h resolve destinations remotely: enforce destination restrictions there,
including blocking private addresses for untrusted signed download URLs. Use
SOCKS5 for local target resolution. Keep certificate validation enabled.

For HTTP Basic or SOCKS5 login, set `HRRDARR_PROXY_USERNAME` and
`HRRDARR_PROXY_PASSWORD` together (1–255 bytes each, no control characters
or colon in the username) **and pin the origin with `HRRDARR_PROXY`**. This
prevents a stored address change from redirecting login credentials. Use an
HTTPS proxy or a protected network. Login fields are never returned by the API.
`HRRDARR_PROXY_BYPASS` accepts comma-separated domain suffixes (including
subdomains), IP literals and CIDR networks, for example `localhost,127.0.0.0/8,::1`.
IP rules match literal targets, not DNS results. The health ping ignores bypass rules.

`GET /api/v1/config/host/preferences` returns `revision`, `stored`, `active`,
`effective`, `sources` and `restart_required`. PUT to the same path accepts
exactly `revision` and a complete `stored` object with eight string fields.
An empty stored string clears that choice. Environment overrides for TLS,
log level and update channel require an explicit value from the table.
An empty `HRRDARR_PROXY` disables a stored proxy even when the deployment
also removes `HRRDARR_HEALTH_URL`. Use the signed-in administrator
session and CSRF proof for both requests, plus an approved Origin on PUT.
A native API key alone receives 403. The routes require administrator identity.
The server rejects partial or invalid objects with 400. The update compares the
revision and replaces the entire object atomically. A stale revision returns 409.
Reload and compare after a conflict or a lost acknowledgement before retrying.

For example, `/media/tools` moves the installed UI, its assets, native API,
OIDC callback and both V3 mounts together. The TV base becomes
`/media/tools/sonarr`. Update the corresponding redirect registration and
client URLs. Forward the full prefix to this process. Requests whose path does
not begin with the configured `UrlBase` receive `307 Temporary Redirect` with
`Location: <url_base><path_and_query>` and `Cache-Control: no-store`, preserving
method, path and query string anchored beneath the configured base. To regain
access after an incorrect choice, set the relevant environment override and
restart the service, correct the stored value, then remove the override and
restart again.

## Installed service controls

Use **System > Status** on an installation with administrator sign-in enabled.
Both actions affect TV and movies together. The page asks for confirmation.
A shutdown stops the service. To also allow restart, launch `hrrdarr --supervise`
instead of the bare executable. This starts a local supervisor and one worker.
The supervisor waits for the worker to exit successfully before it launches a
replacement. A plain shutdown or a failed worker ends the supervisor.

| Installed native request | Response |
| --- | --- |
| `GET /api/v1/system/restart/available` | Boolean indicating whether a supervisor is available |
| `POST /api/v1/system/restart` | HTTP 200 and `true` once the supervisor acknowledges a restart, or 503 and `false` if it cannot |
| `POST /api/v1/system/shutdown` | HTTP 200 and `true` once shutdown is accepted |

These routes require the installed session or a Native key. Browser mutations
also require the session's CSRF token. The two POST operations are available
under `/sonarr/api/v3/system/` and `/radarr/api/v3/system/` with the corresponding
application key **and** a same-origin administrator session with its CSRF token.
An application key alone receives 403 because both libraries share one process.
Supply no query parameters. A competing action can receive 409.

Acceptance starts a graceful stop. Open requests and the active command
iteration can take time to finish. An acknowledgment does not guarantee that
the next worker will start. Check the process before retrying after a lost
response. Reload the site and sign in again after a restart.

## Custom script executable allowlist

| Variable | Default | Supported values |
| --- | --- | --- |
| `HRRDARR_ALLOWED_SCRIPT_PATHS` | Absent: no custom script may execute | Comma-separated exact absolute paths of executables that `custom_script` notifications may run. Empty or only spaces: none. |

The list is **fail-closed**: absent, empty or only spaces means no custom script
runs. It is read once at startup, right after the host configuration and before
the database is opened, and it is validated as strictly as the host lists. A
refused value stops startup with one `process_failed` record, phase
`script_configuration`, whose `error_class` names the reason without echoing the
value:

| `error_class` | Cause |
| --- | --- |
| `script_allowlist_non_unicode` | The value is not valid Unicode. |
| `script_allowlist_too_large` | More than 16,384 bytes or 64 entries. |
| `script_allowlist_control_byte` | A control byte (tab, CR, LF, NUL, DEL, ...) anywhere. |
| `script_allowlist_empty_entry` | An empty interior or trailing entry, such as `/opt/a.sh,,/opt/b.sh` or `/opt/a.sh,` (entries are checked in order, so an earlier invalid entry such as a relative path is reported first). |
| `script_allowlist_separator_in_entry` | Whitespace or `:` inside an entry: usually a space- or colon-separated list. |
| `script_allowlist_invalid_path` | An entry that is not an absolute normalized path, including the tail of a path that contained a comma. |

A partially applied list is never used, because it could allow a different file:
a comma inside a path would split off a shorter path, and a colon- or
space-separated list would otherwise become one entry that matches nothing.
**Listed paths therefore cannot contain commas, colons or whitespace.** Only ASCII
spaces around entries are stripped; duplicates are removed.

A requested path runs only when it equals an entry byte for byte. There is no
canonicalization, so a symlink or a `//` spelling must be listed as the
notification spells it. When startup succeeds, the server prints one INFO record,
`{"event":"notification_script_allowlist","configured":<variable set>,"allowed_entries":<count>}`,
with no paths. There is no effective-configuration API field; restart to apply a
change.

**Upgrade note:** this allowlist is new. Existing Custom Script notifications stop
running until their paths are listed and the server is restarted. Their deliveries
are held meanwhile, not failed, and run once after that restart; see
[notifications](notifications.md#custom-script-contract) for the hold and its
2048-event bound. Give every process that shares a database the same value.

List only purpose-built hook executables in directories the hrrdarr user cannot
write. An interpreter such as `/bin/sh`, `bash` or `python` would let the
notification's arguments, which a user with write access can edit, run
arbitrary commands.

## Effective configuration API

`GET /api/v1/config/host` returns the generated Rust `HostSettings` contract:

```json
{
  "authentication": "none",
  "configured_bind": "127.0.0.1:0",
  "bound_address": "127.0.0.1:41235",
  "bind_source": "environment",
  "allowed_hosts": ["example.test"],
  "allowed_hosts_source": "environment",
  "filtering_enabled": true,
  "trusted_networks": ["127.0.0.1/32"],
  "trusted_networks_source": "environment",
  "forwarding_enabled": true,
  "mutability": "deployment",
  "apply_mode": "process_restart",
  "capabilities": {
    "persisted_edits": false,
    "tls": false,
    "url_base": false,
    "trusted_forwarding": true
  }
}
```

`bound_address` comes from the actual bound listener, including the assigned port
when configuration uses zero. It is not a claim of an externally reachable URL.
Sources are `default`, `stored` or `environment`. An explicitly empty
environment list overrides a saved list. The installed UI still applies its
local default host policy. An instance with administrator identity advertises
`persisted_edits` and `url_base`. The `tls` flag denotes built-in termination. This endpoint contains only host settings, not database URLs, provider
keys, inbound API keys or the full environment.

The API has one process-wide policy shared by TV, movies, filesystem, migrations,
providers and all other merged routes. Filtering also applies to this GET,
method-not-allowed responses and the unknown-route fallback.

## Authority enforcement when enabled

When host filtering or forwarding is enabled, the middleware first validates
one original Host header and/or URI authority (including HTTP/2
`:authority`) before allowing the handler to execute. Duplicate Host fields are
rejected, even with identical values. Missing authority, invalid syntax and
conflicting URI/Host authorities are rejected. Every authority is bounded to 260
bytes, with a canonical host as above and an optional decimal u16 port. A trailing
colon, invalid port, user information, whitespace or comma list is invalid.

When URI authority and Host are both present, their canonical hostnames and ports
must agree; absent ports use the URI scheme's default (HTTP 80, HTTPS 443). The
matched allowed-host list excludes ports, so a request's port does not change
which hostname is allowed. Matching is exact, never a suffix or substring match.

| Status | Shared API error code | Meaning |
| --- | --- | --- |
| 400 | `invalid_host_authority` | Missing, duplicate, malformed, oversized or conflicting authority. |
| 403 | `host_not_allowed` | Well-formed canonical host absent from configured list. |

Errors use `ApiErrorEnvelope` and static messages without reflecting request
headers. The HTTP server itself may reject malformed wire requests before this
middleware and therefore return a parser-level 400 without an API envelope.

## Trusted reverse proxies

Trusted networks describe proxy sources, not allowed clients. Configuration is
bounded to 16,384 bytes and 64 entries (including duplicates), with only ordinary
ASCII spaces trimmed and all ASCII control bytes rejected. Use standard bare IP
or CIDR syntax: IPv6 configuration is unbracketed; endpoints, zone identifiers,
DNS names, empty entries and invalid prefixes are rejected. IP literals become
`/32` or `/128`, CIDR host bits are truncated, and canonical duplicates are removed.
The reported list is sorted by address family/address/prefix using `ipnet`.

IPv4-mapped IPv6 addresses are normalized to IPv4 for trust comparison and effective
client identity. Mapped CIDRs require prefix >=96 and become IPv4 CIDRs with 96
subtracted; smaller mapped prefixes are rejected. An IPv4/mapped client matches
only IPv4 rules, never a broad native IPv6 rule such as `::/0`. The actual transport
socket address is preserved separately, including its original family and port.

`forwarding_enabled` means a nonempty trusted list is configured.
`capabilities.trusted_forwarding` means the feature is supported, even when it is
not enabled. The runtime uses `ConnectInfo<SocketAddr>` from the accepted TCP
connection. If forwarding is enabled but peer information is missing, requests
fail with 503 `transport_peer_unavailable`; header values cannot supply that peer.
No network is implicitly trusted, including loopback, private ranges or CGNAT.

Only a trusted transport peer can supply either RFC 7239 `Forwarded` or
`X-Forwarded-For`, `X-Forwarded-Host` and `X-Forwarded-Proto`. Untrusted peers'
forwarding headers are ignored, including malformed values, and cannot alter the
effective authority or client. A trusted peer sending no forwarding fields uses
the ordinary request attributes. Mixing `Forwarded` with `X-Forwarded-For`,
`X-Forwarded-Host`, or `X-Forwarded-Proto` from a trusted peer fails with 400
`invalid_forwarded_headers`.

The native forwarded-header contract is deliberately strict:

1. For `X-Forwarded-*`, each supported header has at most one field occurrence.
   For RFC 7239 `Forwarded`, multiple `Forwarded` header fields are joined in
   order; comma-separated hops have at most 16 entries and combined forwarding
   values have at most 8,192 bytes. Duplicate parameters within a hop, controls,
   empty entries, obfuscated/unknown `for` tokens, unbracketed IPv6, and malformed
   values fail.
2. `X-Forwarded-For` is required if either host or proto is supplied. Each optional
   host or proto header can contain one value set by the trusted proxy for the
   whole request or one value per address. Proxies using a single value must
   overwrite any incoming value. Partial lists are rejected.
3. For entries accept plain IPv4/IPv6, bracketed IPv6, or socket endpoints; ports
   are discarded for effective client identity. Each entry is at most 64 bytes,
   and zone identifiers are unsupported. Host entries use the existing bounded
   authority parser. Proto entries are exactly lowercase `http` or `https` (case-
   insensitive parameter names and `proto` in RFC 7239 `Forwarded`).
4. All list syntax is validated within the limits. Evaluation starts at the
   rightmost entry with the actual socket peer. An entry is consumed only if the
   current peer is trusted; its for/host/proto attributes are consumed together.
   The new client IP is checked before consuming the next entry to the left.
   Evaluation stops at the first untrusted hop. Unconsumed prefixes never choose
   the client, scheme or authority, even if they contain allowed hostnames.
5. The original Host/URI authority must be valid and unambiguous before any
   forwarding replacement. Its syntax validation compares original URI/Host ports
   using the original URI scheme. The selected forwarded authority is independent
   of that original authority and paired only with the same consumed proto entry;
   its explicit port is preserved, never compared to an original-scheme default.
   The allowed-host list matches the selected effective canonical hostname without
   its port. Cookies, Authorization and API keys cannot bypass this check.

`X-Original-*` is never trusted. Other `X-Forwarded-*` extensions, such as prefix,
are unsupported and ignored. When forwarding is enabled, all `Forwarded`,
`X-Forwarded-*` and `X-Original-*` fields are removed before the handler runs,
including unconsumed prefixes. With forwarding disabled, they remain ignored by
this policy and are left unchanged, preserving existing behavior.

Malformed trusted forwarding returns a sanitized shared envelope with status 400
and code `invalid_forwarded_headers`. No request-provided value is reflected.
The HTTP server may reject malformed wire syntax earlier without an API envelope.

### Effective request context

Handlers consume the `hrrdarr::host::EffectiveRequestContext` request extension:

```text
transport_peer: Option<SocketAddr> // actual accepted socket endpoint
client_ip: Option<IpAddr>          // normalized effective client
scheme: String                    // http, or trusted reported http/https
authority: Option<String>          // canonical effective host[:explicit-port]
forwarded_hops: usize              // consumed trusted suffix length
```

This is actual middleware state, not a diagnostic endpoint. The global host
allowlist consumes its effective authority. Consumers must use this context for
effective attributes: the request URI and original Host header are not rewritten.
The direct scheme is `https` when native TLS is active and `http` otherwise, even
when a client sends an absolute-form `https` URI to a plaintext listener. Trusted
`proto` describes TLS terminated upstream separately from built-in TLS. The authority
may be absent only in the legacy permissive path where both features are disabled.
A router served without ConnectInfo and with forwarding disabled reports no peer
or client rather than fabricating an address.

### Reference requirements and deliberate native differences

Both pinned `NzbDrone.Host/ForwardedHeadersConfigurator.cs` sources enable the
three X headers, remove the hop limit and append configured networks to framework
known-source collections. Their `Startup.cs` applies forwarding before host
filtering (Sonarr lines329–330; Radarr260–261). They do not clear inherited trusted
sources. Their host projects target .NET10 (Sonarr) and .NET8 (Radarr).

Official framework defaults include IPv6 loopback `::1` and IPv4 loopback
`127.0.0.0/8`, and do not require header symmetry: [ASP.NET Core8 options](https://github.com/dotnet/aspnetcore/blob/v8.0.0/src/Middleware/HttpOverrides/src/ForwardedHeadersOptions.cs)
and [ASP.NET Core10 options](https://github.com/dotnet/aspnetcore/blob/v10.0.0/src/Middleware/HttpOverrides/src/ForwardedHeadersOptions.cs)
with its [default network list](https://github.com/dotnet/aspnetcore/blob/v10.0.0/src/Middleware/HttpOverrides/src/DualIPNetworkList.cs).
The native implementation instead has explicit-only trust, a 16-entry bound,
aligned optional lists or a single proxy-wide value and typed effective attributes. These are deliberate
native restrictions, not a claim of complete upstream runtime equivalence. Source
was used to establish requirements only; no upstream implementation was ported.

## Verification scope and remaining work

Unit checks in `src/host.rs` cover startup parsing and request authority handling.
The `host_api`, `host_forwarding` and `host_auth` modules of `tests/system_suite` cover the
real HTTP/startup, effective-context and authentication contracts. Report actual
check results separately; existence of tests is not evidence they passed.

This backend prerequisite does not complete `sys.001`, `api.006` or `ui.011`.
The plan retains “System parity includes authentication/API keys and host settings”.
The installed browser sends an HttpOnly cookie and the separate `X-CSRF-Token`
returned by setup or login. Every session request requires both, including status,
artwork and downloads. A cookie alone yields public status. Mutations also require
the approved Origin. The browser stores the proof in localStorage for its origin
and URL base, clears it on sign-out or expiry, and sends it only to the same origin.
If storage is disabled the proof lives in memory until reload.

Installed setup, login, logout and preference persistence are covered by
`frontend/tests/installed-session-browser.mjs`.
`frontend/tests/general-settings-browser.mjs` exercises revision conflicts,
lost replies and restarts under a saved prefix. The backend host preference
tests cover trusted proxy HTTPS and isolation of all three key scopes.
The acceptance criterion remains “All workflows are usable through real
APIs, with accessible loading/error/empty states”.

## Application API keys

On installations protected by administrator sign-in, open **Settings > General > Application API keys**.
Choose the application and confirm generation. Copy the new key to the corresponding client's
protected settings. The page displays it once and hides it after a minute, when you leave
General, or when you select **Hide key**. Keep it out of URLs, shell history and request logs.

| Application | Accepted routes |
| --- | --- |
| Native | `/api/v1/` excluding the `auth` subtree |
| Sonarr | `/sonarr/api`, `/sonarr/api/v3` and its descendants |
| Radarr | `/radarr/api`, `/radarr/api/v3` and its descendants |

`GET` and `HEAD` on `/ping`, `/sonarr/ping` and `/radarr/ping` need no key. They answer
`{"status":"OK"}`, or 503 when the database cannot be read, and nothing else. Use them for
container health checks and uptime monitors.

Browser dashboards on another origin can call both V3 APIs with a key. Preflight requests need no
key, and every V3 reply, refusals included, sends `Access-Control-Allow-Origin: *` without
`Allow-Credentials`. The session cookie is dropped from cross-origin V3 writes, so operator-only
actions stay on hrrdarr's own origin. The native API has no CORS headers.

V3 replies carry `X-Application-Version`. It and `version` in `system/status` name the application
release whose contract is offered (Sonarr 4.0.16.0, Radarr 6.0.4.0), because clients refuse or
downgrade below their minimum. `packageVersion` is hrrdarr's own version. `urlBase` is the mount
including any configured base, for example `/media/sonarr`.

Every reply sends `X-Content-Type-Options: nosniff` and `Referrer-Policy: same-origin`. Pages also
send a `Content-Security-Policy` limited to hrrdarr's own files, and cannot be framed. Bundle files
are gzip-compressed on request; API replies are not.

Prefer a single `X-Api-Key` header. Sonarr and Radarr also accept the `apikey` query
parameter and raw or Bearer `Authorization`. The first carrier present wins in query,
API header, authorization order. Repeated credentials in that carrier are rejected.
Avoid query keys because intermediaries may retain URLs. Native requests reject query keys.
Coverage depends on the routes
implemented by the installation. A browser session cannot replace a Sonarr or Radarr key.
A native key grants broad access to native operations. Use TLS and restrict network access.
A backup holds the administrator's password hash, so a native key alone cannot download one or
create, restore, upload, delete or reconfigure backups; it receives 403. Those need the signed-in
session, as described in [Backups](backup.md#shared-backups-over-v3).

[V3 backup writes](backup.md#shared-backups-over-v3) require both the matching
application key and operator confirmation because they affect the entire
instance. Include the signed-in administrator session, its `X-CSRF-Token`
and a same-origin `Origin` header. By-ID writes also require the selected
archive’s quoted `"type/name"` as `If-Match`. A key-only client can list the archives
but cannot delete or restore one.

Both V3 mounts also accept Sonarr's and Radarr's `ResetApiKey` command on
`POST /{sonarr|radarr}/api/v3/command` with body `{"name":"ResetApiKey"}`. It replaces that
application's key whatever its revision and needs the same operator confirmation as V3 backup
writes: the application key, the signed-in session, its `X-CSRF-Token` and `Origin`. A key alone
receives 403. The pinned servers show the new key again in their host settings; hrrdarr stores
only a digest, so the reply (201, `no-store`) is a completed command whose `body.apiKey` carries
the new key once. The command is not kept, and the old key stops working immediately.

Key administration requires an authenticated administrator session. Mutations also require
same-origin JSON and the session CSRF token.

| Method and route | Contract |
| --- | --- |
| `GET /api/v1/auth/keys` | Three status entries with application, revision, configured, and `managed_by_environment` flags |
| `POST /api/v1/auth/keys/{application}/rotate` | Generate or replace one key, returning its new revision and plaintext once |
| `POST /api/v1/auth/keys/{application}/revoke` | Invalidate one key and return its new status |

Use lowercase application names and send `expected_revision` from the status entry.
A stale revision returns 409. Rotation and revocation invalidate the old key for subsequent
requests without cancelling work already accepted. After a lost response, reload key status.
If the revision advanced and you lost the new key, explicitly rotate again.

Migration 0118 adds three empty credential slots. Only application-bound SHA-256 digests
and revisions are persisted. After restoring an older database, rotate restored keys before
reopening client access because the restored digests can make older credentials valid again.
Provider credentials are independent of these keys.
