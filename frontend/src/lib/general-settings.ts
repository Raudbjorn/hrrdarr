import type { HostAuthMethod, HostAuthRequired, HostOidcStatus, HostPreferences, HostSettings, HostSettingSource, HostValues, HostWrite } from './api.generated';

export type HostListView = {
  entries: string[];
  source: string;
  envVar: string;
  summary: string;
};
export type GeneralSettingsView = {
  authentication: string;
  authMethod: HostAuthMethod;
  authRequired: HostAuthRequired;
  oidc: HostOidcStatus | null;
  external: boolean;
  supportsKeys: boolean;
  supportsPreferences: boolean;
  bind: { configured: string; bound: string; source: string; envVar: string; note: string };
  allowedHosts: HostListView;
  trustedNetworks: HostListView;
  runtime: string[];
  unavailable: string[];
  limits: string[];
};
export type GeneralSettingsState =
  | { kind: 'ready'; view: GeneralSettingsView }
  | { kind: 'error'; message: string };

export const ENV_BIND = 'HRRDARR_BIND';
export const ENV_ALLOWED_HOSTS = 'HRRDARR_ALLOWED_HOSTS';
export const ENV_TRUSTED_NETWORKS = 'HRRDARR_TRUSTED_NETWORKS';
const MAX_LIST_ENTRIES = 64;
const MAX_ERROR_CHARS = 300;

export const LIMITS_WORDING = [
  'Allowed hosts validate the HTTP authority (Host header); they do not restrict client IP addresses. Anyone who can reach the listener can send an allowed Host value.',
  'The deployment bind address, firewall and VPN control network reachability.',
  'This deployment reads host settings at startup. Change the environment and restart the process externally to apply them.',
] as const;

const SOURCES: readonly HostSettingSource[] = ['default', 'environment', 'stored'];

export function sourceLabel(source: HostSettingSource, envVar: string): string {
  if (source === 'stored') return 'Stored setting';
  return source === 'environment' ? `Environment variable ${envVar}` : 'Built-in default (no environment override)';
}

const stringList = (value: unknown): value is string[] =>
  Array.isArray(value) && value.length <= MAX_LIST_ENTRIES && value.every(item => typeof item === 'string');

function listView(entries: string[], source: HostSettingSource, envVar: string, enabled: boolean, off: string, on: string): HostListView {
  const summary = !enabled || entries.length === 0
    ? off
    : `${on} (${entries.length} ${entries.length === 1 ? 'entry' : 'entries'}).`;
  return { entries: [...entries], source: sourceLabel(source, envVar), envVar, summary };
}

export function describeHostSettings(raw: unknown): GeneralSettingsState {
  const bad: GeneralSettingsState = { kind: 'error', message: 'The server returned an unrecognised host settings response.' };
  if (!raw || typeof raw !== 'object') return bad;
  const s = raw as Partial<HostSettings>;
  const caps = s.capabilities;
  if ((s.authentication !== 'none' && s.authentication !== 'forms' && s.authentication !== 'external') || s.mutability !== 'deployment' || s.apply_mode !== 'process_restart'
    || typeof s.configured_bind !== 'string' || typeof s.bound_address !== 'string'
    || !SOURCES.includes(s.bind_source as HostSettingSource)
    || !SOURCES.includes(s.allowed_hosts_source as HostSettingSource)
    || !SOURCES.includes(s.trusted_networks_source as HostSettingSource)
    || !stringList(s.allowed_hosts) || !stringList(s.trusted_networks)
    || typeof s.filtering_enabled !== 'boolean' || typeof s.forwarding_enabled !== 'boolean'
    || !caps || typeof caps !== 'object' || typeof caps.tls !== 'boolean' || typeof caps.url_base !== 'boolean'
    || typeof caps.persisted_edits !== 'boolean' || typeof caps.trusted_forwarding !== 'boolean') return bad;

  const unavailable = ['Changing administrator sign-in settings here'];
  if (!caps.persisted_edits) unavailable.push('Log level', 'Update and branch settings');
  if (s.authentication === 'none') unavailable.push('API key');
  if (!caps.tls) unavailable.push(caps.persisted_edits ? 'Built-in TLS termination' : 'SSL / TLS');
  if (!caps.url_base) unavailable.push('URL base');
  if (!caps.persisted_edits) unavailable.push('Saving settings from the UI');

  const validMethods: readonly HostAuthMethod[] = ['none', 'forms', 'basic', 'oidc', 'external'];
  const validRequired: readonly HostAuthRequired[] = ['enabled', 'disabled_for_local_addresses'];
  if (s.auth_method !== undefined && !validMethods.includes(s.auth_method)) return bad;
  if (s.auth_required !== undefined && !validRequired.includes(s.auth_required)) return bad;
  const authMethod: HostAuthMethod = s.auth_method ?? s.authentication;
  const authRequired: HostAuthRequired = s.auth_required ?? 'enabled';
  const oidc: HostOidcStatus | null = s.oidc ?? null;
  if (oidc !== null && (
    typeof oidc !== 'object' ||
    typeof oidc.configured !== 'boolean' ||
    (oidc.issuer !== null && typeof oidc.issuer !== 'string') ||
    (oidc.origin !== null && typeof oidc.origin !== 'string') ||
    (oidc.client_id !== null && typeof oidc.client_id !== 'string') ||
    typeof oidc.subject_configured !== 'boolean' ||
    typeof oidc.secret_configured !== 'boolean'
  )) return bad;

  const authDescription = authMethod === 'oidc'
    ? 'OpenID Connect (OIDC). Administrator access uses the configured external identity provider.'
    : authMethod === 'basic'
      ? 'Basic authentication. Access uses HTTP Basic login and browser sessions.'
      : s.authentication === 'forms'
        ? 'Sign-in required. Access uses an administrator account and a browser session.'
        : s.authentication === 'external'
          ? 'External authentication. Access is delegated to a reverse proxy; V3 application API keys remain required.'
          : 'None. The process has no credential authentication.';

  return {
    kind: 'ready',
    view: {
      external: s.authentication === 'external',
      authMethod,
      authRequired,
      oidc,
      supportsKeys: s.authentication === 'forms' || s.authentication === 'external',
      supportsPreferences: caps.persisted_edits,
      authentication: authDescription,
      bind: {
        configured: s.configured_bind,
        bound: s.bound_address,
        source: sourceLabel(s.bind_source as HostSettingSource, ENV_BIND),
        envVar: ENV_BIND,
        note: 'The bound address comes from the listener that is actually open (it differs from the configured value when port 0 is used). It is not a claim of an externally reachable URL.',
      },
      allowedHosts: listView(s.allowed_hosts, s.allowed_hosts_source as HostSettingSource, ENV_ALLOWED_HOSTS, s.filtering_enabled,
        'Filtering disabled: no allowed hosts are configured, so no application Host validation is applied (unless trusted forwarding is enabled).',
        'Host filtering enabled; requests must present one of these hostnames'),
      trustedNetworks: listView(s.trusted_networks, s.trusted_networks_source as HostSettingSource, ENV_TRUSTED_NETWORKS, s.forwarding_enabled,
        'Forwarding disabled: no proxy networks are trusted, so X-Forwarded-* headers are ignored. No network is implicitly trusted.',
        'Trusted proxy sources may supply X-Forwarded-For, -Host and -Proto'),
      runtime: [
        caps.persisted_edits ? 'A restart applies saved settings. Environment variables override stored values.'
          : 'This deployment reads its environment at startup.',
        caps.trusted_forwarding ? 'Trusted reverse proxy forwarding is supported by this build.' : 'Trusted reverse proxy forwarding is not supported by this build.',
      ],
      unavailable,
      limits: caps.persisted_edits ? LIMITS_WORDING.slice(0, 2) : [...LIMITS_WORDING],
    },
  };
}

export function describeHostError(message: string): GeneralSettingsState {
  const text = typeof message === 'string' && message.trim() ? message.trim().slice(0, MAX_ERROR_CHARS) : 'Host settings request failed.';
  return { kind: 'error', message: text };
}

export function describeHostResult(result: { ok: true; data: unknown } | { ok: false; error: string }): GeneralSettingsState {
  return result.ok ? describeHostSettings(result.data) : describeHostError(result.error);
}

export type HostField = keyof HostValues;
export type HostFieldGroup = 'host' | 'security' | 'proxy' | 'logging';
type FieldOption = { value: string; label: string };
type Field = {
  label: string;
  hint: string;
  max: number;
  envVar: string;
  group: HostFieldGroup;
  options?: string[];
  optionLabels?: Record<string, string>;
};
export const HOST_FIELD_GROUPS: ReadonlyArray<{ id: HostFieldGroup; title: string }> = [
  { id: 'host', title: 'Host and instance' },
  { id: 'security', title: 'Security and authentication' },
  { id: 'proxy', title: 'Outbound proxy and certificates' },
  { id: 'logging', title: 'Logging, updates and analytics' },
];
export const HOST_FIELDS: Record<HostField, Field> = {
  instance_name: {
    label: 'Instance name', max: 100, envVar: 'HRRDARR_INSTANCE_NAME', group: 'host',
    hint: 'Display name for this instance in page titles, headers, and V3 companion apps (default: hrrdarr).',
  },
  bind: {
    label: 'Bind address', max: 64, envVar: 'HRRDARR_BIND', group: 'host',
    hint: 'Loopback address and port, such as 127.0.0.1:8760 or [::1]:8760.',
  },
  allowed_hosts: {
    label: 'Allowed hosts', max: 16384, envVar: 'HRRDARR_ALLOWED_HOSTS', group: 'host',
    hint: 'Comma-separated hostnames or IP addresses, without ports. Include the hostname you use to sign in.',
  },
  trusted_networks: {
    label: 'Trusted networks', max: 16384, envVar: 'HRRDARR_TRUSTED_NETWORKS', group: 'host',
    hint: 'Comma-separated proxy IPs or CIDR ranges. Only trust proxies that set the forwarded headers.',
  },
  url_base: {
    label: 'URL base', max: 128, envVar: 'HRRDARR_URL_BASE', group: 'host',
    hint: 'A path such as /media. After restart, open the app at that path and update client URLs.',
  },
  tls: {
    label: 'TLS', max: 16, envVar: 'HRRDARR_TLS', group: 'host',
    options: ['off', 'proxy'],
    optionLabels: { off: 'Off', proxy: 'Reverse proxy (HTTPS required)' },
    hint: 'Proxy mode requires HTTPS from a trusted reverse proxy. Native TLS is configured via HRRDARR_TLS=native with certificate and key paths.',
  },
  launch_browser: {
    label: 'Open browser on start', max: 8, envVar: 'HRRDARR_LAUNCH_BROWSER', group: 'host',
    options: ['false', 'true'],
    optionLabels: { false: 'Disabled', true: 'Enabled' },
    hint: 'Stored operator preference for opening the web UI automatically on desktop startup.',
  },
  authentication_method: {
    label: 'Authentication method', max: 16, envVar: 'HRRDARR_AUTH_METHOD', group: 'security',
    options: ['forms', 'basic', 'oidc', 'external'],
    optionLabels: {
      forms: 'Forms (Login page)',
      basic: 'Basic (Browser popup)',
      oidc: 'OpenID Connect (OIDC)',
      external: 'External (Reverse proxy)',
    },
    hint: 'Authentication method applied on restart. Environment HRRDARR_AUTH_METHOD overrides this stored preference.',
  },
  authentication_required: {
    label: 'Authentication required', max: 32, envVar: 'HRRDARR_AUTH_REQUIRED', group: 'security',
    options: ['enabled', 'disabled_for_local_addresses'],
    optionLabels: {
      enabled: 'Enabled for all addresses',
      disabled_for_local_addresses: 'Disabled for local addresses',
    },
    hint: 'Choose whether loopback and RFC1918 private LAN requests bypass interactive sign-in.',
  },
  oidc_issuer: {
    label: 'OIDC issuer URL', max: 2048, envVar: 'HRRDARR_OIDC_ISSUER', group: 'security',
    hint: 'HTTPS OpenID Connect provider issuer URL without query parameters or credentials (for example https://idp.example).',
  },
  oidc_origin: {
    label: 'OIDC application origin', max: 512, envVar: 'HRRDARR_OIDC_ORIGIN', group: 'security',
    hint: 'External HTTPS origin of this hrrdarr instance used for the OIDC callback (for example https://media.example).',
  },
  oidc_client_id: {
    label: 'OIDC client ID', max: 512, envVar: 'HRRDARR_OIDC_CLIENT_ID', group: 'security',
    hint: 'Client identifier registered with your OpenID Connect provider. Save all four OIDC fields, then set HRRDARR_OIDC_CLIENT_SECRET before restarting. Change a provisioned registration through deployment overrides.',
  },
  oidc_subject: {
    label: 'OIDC administrator subject', max: 512, envVar: 'HRRDARR_OIDC_SUBJECT', group: 'security',
    hint: 'Exact subject (sub) claim bound to the local administrator account.',
  },
  proxy: {
    label: 'Outbound proxy', max: 2048, envVar: 'HRRDARR_PROXY', group: 'proxy',
    hint: 'HTTP, HTTPS or SOCKS (4, 4a, 5, 5h) origin without credentials. Requires HRRDARR_HEALTH_URL.',
  },
  proxy_username: {
    label: 'Proxy username', max: 255, envVar: 'HRRDARR_PROXY_USERNAME', group: 'proxy',
    hint: 'Optional username for authenticated outbound proxies (no colons). Set HRRDARR_PROXY first, then supply HRRDARR_PROXY_PASSWORD before restarting.',
  },
  proxy_bypass_filter: {
    label: 'Proxy bypass filter', max: 4096, envVar: 'HRRDARR_PROXY_BYPASS', group: 'proxy',
    hint: 'Comma-separated domain suffixes (e.g. .internal), IP literals, or CIDR ranges that bypass the outbound proxy.',
  },
  proxy_bypass_local_addresses: {
    label: 'Bypass proxy for local addresses', max: 8, envVar: 'HRRDARR_PROXY_BYPASS_LOCAL_ADDRESSES', group: 'proxy',
    options: ['false', 'true'],
    optionLabels: { false: 'No (proxy local addresses unless listed above)', true: 'Yes (bypass localhost and private RFC1918/ULA ranges)' },
    hint: 'Append localhost and private loopback/LAN CIDR rules to the installed outbound proxy bypass list on restart.',
  },
  certificate_validation: {
    label: 'Provider certificate validation', max: 24, envVar: 'HRRDARR_CERTIFICATE_VALIDATION', group: 'proxy',
    options: ['enabled', 'disabled-local', 'disabled-everywhere'],
    optionLabels: {
      enabled: 'Enabled',
      'disabled-local': 'Disabled for local addresses',
      'disabled-everywhere': 'Disabled everywhere',
    },
    hint: 'Keep enabled unless a download client or indexer uses a self-signed certificate. Disabled-local skips checks for localhost and private, loopback or link-local IP addresses. Disabled-everywhere skips checks for all provider requests.',
  },
  log_level: {
    label: 'Request log level', max: 16, envVar: 'HRRDARR_LOG_LEVEL', group: 'logging',
    options: ['off', 'error', 'warn', 'info', 'debug', 'trace'],
    hint: 'Controls redacted HTTP request logs.',
  },
  update_channel: {
    label: 'Update channel', max: 16, envVar: 'HRRDARR_UPDATE_CHANNEL', group: 'logging',
    options: ['stable', 'preview'],
    hint: 'Selects the release channel for update checks. Saving does not install an update.',
  },
  analytics_enabled: {
    label: 'Send anonymous usage data', max: 8, envVar: 'HRRDARR_ANALYTICS_ENABLED', group: 'logging',
    options: ['false', 'true'],
    optionLabels: { false: 'Disabled', true: 'Enabled' },
    hint: 'Controls anonymous telemetry opt-in preference (disabled by default; hrrdarr sends no telemetry).',
  },
};
export const hostFields = Object.keys(HOST_FIELDS) as HostField[];
export function hostFieldOptions(key: HostField): FieldOption[] {
  const field = HOST_FIELDS[key];
  if (!field.options) return [];
  return field.options.map((value) => ({ value, label: field.optionLabels?.[value] ?? value }));
}
export const sameHostValues = (a: HostValues, b: HostValues) => hostFields.every(key => a[key] === b[key]);

function validProxy(value: string) {
  return !value || (/^(?:https?|socks4a?|socks5h?):\/\/[^/?#@%\\\s]+\/?$/i.test(value) && URL.canParse(value) && new URL(value).port !== '0');
}

function validHttpsUrl(value: string, originOnly: boolean) {
  if (!value) return true;
  if (!URL.canParse(value)) return false;
  const parsed = new URL(value);
  if (parsed.protocol !== 'https:' || parsed.username || parsed.password || parsed.search || parsed.hash) return false;
  if (originOnly && parsed.origin !== value) return false;
  return true;
}

function validBypassList(value: string) {
  if (!value) return true;
  if (value.length > 4096) return false;
  return value.split(',').every(raw => {
    const entry = raw.trim();
    if (!entry) return false;
    if (networkProblem(entry) === '') return true;
    const host = entry.startsWith('.') ? entry.slice(1) : entry;
    const labels = host.split('.');
    return labels.every(label => label.length > 0 && /^[a-z0-9_-]+$/i.test(label));
  });
}

function completeValues(value: HostValues): boolean {
  return !!value && Object.keys(value).length === hostFields.length && hostFields.every(key => {
    const text = value[key], field = HOST_FIELDS[key];
    return typeof text === 'string' && text.length <= field.max && !/[\x00-\x1f\x7f]/.test(text)
      && (!text || !field.options || field.options.includes(text));
  }) && validProxy(value.proxy) && !value.proxy_username.includes(':') && validBypassList(value.proxy_bypass_filter)
    && validHttpsUrl(value.oidc_issuer, false) && validHttpsUrl(value.oidc_origin, true)
    && (!value.oidc_client_id || value.oidc_client_id.trim().length > 0)
    && (!value.oidc_subject || value.oidc_subject.trim().length > 0);
}

export function validHostPreferences(value: HostPreferences): boolean {
  return !!value && Number.isSafeInteger(value.revision) && value.revision > 0
    && typeof value.restart_required === 'boolean' && completeValues(value.stored)
    && completeValues(value.active) && completeValues(value.effective)
    && value.restart_required === !sameHostValues(value.active, value.effective)
    && !!value.sources && hostFields.every(key => SOURCES.includes(value.sources[key])
      && (value.sources[key] === 'environment' || (value.sources[key] === 'stored'
        ? !!value.stored[key] && value.stored[key] === value.effective[key] : !value.stored[key])));
}

function ipv4(ip: string) {
  const parts = ip.split('.');
  return parts.length === 4 && parts.every(octet => /^(0|[1-9]\d{0,2})$/.test(octet) && Number(octet) <= 255);
}
const ipv6 = (ip: string) => ip.includes(':') && /^[0-9a-f:.]+$/i.test(ip) && URL.canParse('http://[' + ip + ']');

function validBind(value: string) {
  const match = /^(\[[0-9a-f:]+\]|[\d.]+):(\d{1,5})$/i.exec(value);
  if (!match || !Number(match[2]) || Number(match[2]) > 65535) return false;
  const host = match[1];
  return host.startsWith('[')
    ? ipv6(host.slice(1, -1)) && new URL('http://' + host).hostname === '[::1]'
    : host.startsWith('127.') && ipv4(host);
}

/** Why one allowed-host entry is refused, or an empty string when it is valid. */
function hostProblem(host: string): string {
  if (host.includes('://')) return 'remove the scheme; enter only the hostname';
  if (host.includes('/')) return 'remove the path; enter only the hostname';
  if (host.includes('*')) return "wildcards aren't supported; list each hostname";
  if (ipv6(host)) return 'put the IPv6 address in square brackets';
  if (/^(\[.*\]|[^:]*):\d*$/.test(host)) return 'remove the port';
  if (host.startsWith('[') && host.endsWith(']')) return ipv6(host.slice(1, -1)) ? '' : 'not a valid IPv6 address';
  if (/^[\d.]+$/.test(host)) return ipv4(host) ? '' : 'not a valid IPv4 address';
  if (host.length > 253) return 'a hostname can have at most 253 characters';
  const labels = host.replace(/\.$/, '').split('.');
  if (labels.some(label => label.length > 63)) return 'each part between dots can have at most 63 characters';
  return labels.every(label => /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/i.test(label))
    ? '' : 'use letters, digits and inner hyphens, with single dots between the parts';
}

/** Why one trusted-network entry is refused, or an empty string when it is valid. */
function networkProblem(network: string): string {
  const [ip, prefix, extra] = network.split('/');
  const v4 = ipv4(ip);
  if (!v4 && !ipv6(ip)) return 'enter an IPv4 or IPv6 address or CIDR range, not a hostname or port';
  const max = v4 ? 32 : 128;
  return extra === undefined && (prefix === undefined || (/^\d{1,3}$/.test(prefix) && Number(prefix) <= max))
    ? '' : `the ${v4 ? 'IPv4' : 'IPv6'} prefix must be a number from 0 to ${max}`;
}

export function hostWriteError(input: HostWrite, current?: HostPreferences): string {
  if (!input || !Number.isSafeInteger(input.revision) || input.revision < 1 || input.revision === Number.MAX_SAFE_INTEGER
      || Object.keys(input).length !== 2) {
    return 'Reload host settings to get the current revision.';
  }
  const v = input.stored;
  if (v && typeof v.proxy === 'string' && !validProxy(v.proxy)) return 'Use a proxy origin without credentials, a path, query or fragment.';
  if (v && typeof v.proxy_username === 'string' && v.proxy_username.includes(':')) return 'Proxy username cannot contain colons.';
  if (v && typeof v.proxy_bypass_filter === 'string' && !validBypassList(v.proxy_bypass_filter)) return 'Proxy bypass filter must be comma-separated domain suffixes, IP addresses, or CIDR ranges (wildcards like * are not supported).';
  if (v && typeof v.oidc_issuer === 'string' && !validHttpsUrl(v.oidc_issuer, false)) return 'OIDC issuer URL must be an HTTPS URL without credentials, query parameters, or fragments.';
  if (v && typeof v.oidc_origin === 'string' && !validHttpsUrl(v.oidc_origin, true)) return 'OIDC application origin must be an HTTPS origin such as https://media.example without a path.';
  if (!completeValues(v)) return 'Use valid values for all host settings.';
  if (v.bind && !validBind(v.bind)) return 'Use a loopback IP address and a port from 1 to 65535.';
  if (v.url_base && !/^(\/[a-zA-Z0-9_-]+)+$/.test(v.url_base)) return 'Use a URL base such as /media, without a trailing slash.';
  for (const key of ['allowed_hosts', 'trusted_networks'] as const) {
    if (/^ *$/.test(v[key])) continue;
    const items = v[key].split(',').map(item => item.trim());
    const label = HOST_FIELDS[key].label;
    if (items.length > MAX_LIST_ENTRIES) return `${label} has ${items.length} entries; the limit is ${MAX_LIST_ENTRIES}.`;
    const problem = key === 'allowed_hosts' ? hostProblem : networkProblem;
    for (const [index, item] of items.entries()) {
      if (!item) return `${label}: entry ${index + 1} is empty; remove the extra comma.`;
      const reason = problem(item);
      if (reason) return `${label}: "${item.length > 60 ? item.slice(0, 60) + '…' : item}" (entry ${index + 1}): ${reason}.`;
    }
  }
  const effective = (key: HostField) => current?.sources[key] === 'environment' ? current.effective[key] : v[key];
  if (current && effective('tls') === 'proxy' && (!effective('allowed_hosts').trim() || !effective('trusted_networks').trim())) {
    return 'Proxy TLS requires both allowed hosts and trusted networks after environment overrides.';
  }
  return '';
}
