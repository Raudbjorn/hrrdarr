import type { HostPreferences, HostSettings, HostSettingSource, HostValues, HostWrite } from './api.generated';

export type HostListView = {
  entries: string[];
  source: string;
  envVar: string;
  summary: string;
};
export type GeneralSettingsView = {
  authentication: string;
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

  return {
    kind: 'ready',
    view: {
      external: s.authentication === 'external',
      supportsKeys: s.authentication === 'forms' || s.authentication === 'external',
      supportsPreferences: caps.persisted_edits,
      authentication: s.authentication === 'forms'
        ? 'Sign-in required. Access uses an administrator account and a browser session.'
        : s.authentication === 'external'
          ? 'External authentication. Access is delegated to a reverse proxy; V3 application API keys remain required.'
          : 'None. The process has no credential authentication.',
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
type Field = { label: string; hint: string; max: number; options?: string[] };
export const HOST_FIELDS: Record<HostField, Field> = {
  bind: { label: 'Bind address', max: 64, hint: 'Loopback address and port, such as 127.0.0.1:8760 or [::1]:8760.' },
  allowed_hosts: { label: 'Allowed hosts', max: 16384, hint: 'Comma-separated hostnames or IP addresses, without ports. Include the hostname you use to sign in.' },
  trusted_networks: { label: 'Trusted networks', max: 16384, hint: 'Comma-separated proxy IPs or CIDR ranges. Only trust proxies that set the forwarded headers.' },
  proxy: { label: 'Outbound proxy', max: 2048, hint: 'HTTP, HTTPS or SOCKS (4, 4a, 5, 5h) origin without credentials. Requires HRRDARR_HEALTH_URL. Set login and bypass rules on the server.' },
  url_base: { label: 'URL base', max: 128, hint: 'A path such as /media. After restart, open the app at that path and update client URLs.' },
  tls: { label: 'TLS', max: 16, options: ['off', 'proxy'], hint: 'Proxy mode requires HTTPS from a trusted reverse proxy. The application does not serve TLS itself.' },
  certificate_validation: { label: 'Provider certificate validation', max: 24, options: ['enabled', 'disabled-local', 'disabled-everywhere'], hint: 'Keep enabled unless a download client or indexer uses a self-signed certificate. Disabled-local skips checks for localhost and private, loopback or link-local IP addresses. Use an IP address for local indexer downloads. Disabled-everywhere skips checks for all provider requests. Disabling checks lets attackers impersonate providers and steal credentials.' },
  log_level: { label: 'Request log level', max: 16, options: ['off', 'error', 'warn', 'info', 'debug', 'trace'], hint: 'Controls redacted HTTP request logs.' },
  update_channel: { label: 'Update channel', max: 16, options: ['stable', 'preview'], hint: 'Selects the release channel for update checks. Saving does not install an update.' },
};
export const hostFields = Object.keys(HOST_FIELDS) as HostField[];
export const sameHostValues = (a: HostValues, b: HostValues) => hostFields.every(key => a[key] === b[key]);

function validProxy(value: string) {
  return !value || (/^(?:https?|socks4a?|socks5h?):\/\/[^/?#@%\\\s]+\/?$/i.test(value) && URL.canParse(value) && new URL(value).port !== '0');
}

function completeValues(value: HostValues): boolean {
  return !!value && Object.keys(value).length === hostFields.length && hostFields.every(key => {
    const text = value[key], field = HOST_FIELDS[key];
    return typeof text === 'string' && text.length <= field.max && !/[\x00-\x1f\x7f]/.test(text)
      && (!text || !field.options || field.options.includes(text));
  }) && validProxy(value.proxy);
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
  if (!completeValues(v)) return 'Use valid values for all eight host settings.';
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
