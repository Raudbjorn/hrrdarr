// Pure decisions behind the setup wizard: sane defaults in, API payloads out. No DOM or network.
import type { MediaDomain, ProviderCredentials, ProviderInput, ProviderSettings, ProviderTestOutcome, QualityProfileSummary, UiSettings } from './api.generated';

export const DOMAINS = ['tv', 'movies'] as const satisfies readonly MediaDomain[];
export const domainLabel = (domain: MediaDomain) => domain === 'tv' ? 'TV' : 'Movies';

export type Draft = { input: ProviderInput } | { problem: string };
export type ClientKind = 'qbittorrent' | 'transmission' | 'sabnzbd' | 'nzbget';
export type ClientSpec = {
  readonly kind: ClientKind; readonly label: string; readonly transfer: 'torrent' | 'usenet';
  readonly endpoint: string; readonly login: 'account' | 'api-key'; readonly optionalLogin: boolean;
  readonly categories: Readonly<Record<MediaDomain, string>>; readonly note: string;
};

export const CLIENTS: readonly ClientSpec[] = [
  { kind: 'qbittorrent', label: 'qBittorrent', transfer: 'torrent', endpoint: 'http://127.0.0.1:8080', login: 'account', optionalLogin: true,
    categories: { tv: 'hrrdarr-tv', movies: 'hrrdarr-movies' },
    note: 'Use the Web UI address and login. Leave the login blank if localhost bypasses authentication. Categories are created on the first download.' },
  { kind: 'transmission', label: 'Transmission', transfer: 'torrent', endpoint: 'http://127.0.0.1:9091/transmission', login: 'account', optionalLogin: true,
    categories: { tv: 'hrrdarr-tv', movies: 'hrrdarr-movies' },
    note: 'Leave the login blank if remote access has no password.' },
  { kind: 'sabnzbd', label: 'SABnzbd', transfer: 'usenet', endpoint: 'http://127.0.0.1:8080/sabnzbd', login: 'api-key', optionalLogin: false,
    categories: { tv: 'tv', movies: 'movies' },
    note: 'Find the API key under Config → General. The categories “tv” and “movies” must exist in SABnzbd; they do by default.' },
  { kind: 'nzbget', label: 'NZBGet', transfer: 'usenet', endpoint: 'http://127.0.0.1:6789', login: 'account', optionalLogin: true,
    categories: { tv: 'Series', movies: 'Movies' },
    note: 'Use the ControlUsername and ControlPassword. The categories “Series” and “Movies” must exist in NZBGet; they do by default.' },
];
export const clientSpec = (kind: ClientKind): ClientSpec => CLIENTS.find(c => c.kind === kind)!;

/** Normalizes what people paste: missing scheme, surrounding space, trailing slashes. */
export function cleanEndpoint(value: string): string | null {
  const text = value.trim();
  if (!text) return null;
  const full = /^[a-z][a-z\d+.-]*:\/\//i.test(text) ? text : `http://${text}`;
  if (!URL.canParse(full)) return null;
  const url = new URL(full);
  if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.search || url.hash) return null;
  return url.origin + url.pathname.replace(/\/+$/, '');
}

export type Login = { username: string; password: string; apiKey: string };

export function clientDraft(kind: ClientKind, address: string, login: Login, domains: readonly MediaDomain[], name = clientSpec(kind).label): Draft {
  const spec = clientSpec(kind);
  const endpoint = cleanEndpoint(address);
  if (!endpoint) return { problem: `Enter the address you open ${spec.label} with, such as ${spec.endpoint}.` };
  let credentials: ProviderCredentials | null = null;
  if (spec.login === 'api-key') {
    if (!login.apiKey.trim()) return { problem: `Enter the ${spec.label} API key.` };
    credentials = { kind: 'api_key', api_key: login.apiKey.trim() };
  } else if (login.username || login.password) {
    if (!login.username.trim() || !login.password) return { problem: 'Enter both a username and a password, or leave both blank.' };
    credentials = { kind: 'username_password', username: login.username.trim(), password: login.password };
  }
  const category = (domain: MediaDomain) => spec.categories[domain];
  const scopes = <T>(make: (domain: MediaDomain) => T) =>
    ({ tv: domains.includes('tv') ? make('tv') : null, movies: domains.includes('movies') ? make('movies') : null });
  const settings: ProviderSettings =
    kind === 'qbittorrent' ? { implementation: kind, endpoint, ...scopes(d => ({ category: category(d), imported_category: null, recent_priority: 0, older_priority: 0 })) }
    : kind === 'transmission' ? { implementation: kind, endpoint, ...scopes(d => ({ placement: { strategy: 'category' as const, category: category(d) } })) }
    : kind === 'sabnzbd' ? { implementation: kind, endpoint, ...scopes(d => ({ category: category(d) })) }
    : { implementation: kind, endpoint, ...scopes(d => ({ category: category(d) })) };
  return { input: { name, enabled: true, priority: 1, settings, credentials } };
}

export type IndexerKind = 'torznab' | 'newznab';
/** Standard Newznab IDs: SD, HD and UHD shows; anime separately; every movie subcategory. */
export const TV_CATEGORIES = [5030, 5040, 5045];
export const ANIME_CATEGORIES = [5070];
export const MOVIE_CATEGORIES = [2000, 2010, 2020, 2030, 2040, 2045, 2050, 2060];
export const RSS_INTERVAL_SECONDS = 15 * 60;

export function indexerDraft(kind: IndexerKind, name: string, address: string, apiKey: string, domains: readonly MediaDomain[]): Draft {
  const endpoint = cleanEndpoint(address);
  if (!endpoint) return { problem: 'Enter the feed address from your indexer or from Prowlarr/Jackett, without the API key in it.' };
  if (!name.trim()) return { problem: 'Give this indexer a name.' };
  return { input: {
    name: name.trim(), enabled: true, priority: 1,
    settings: { implementation: kind, endpoint,
      tv: domains.includes('tv') ? { categories: [...TV_CATEGORIES], anime_categories: [...ANIME_CATEGORIES] } : null,
      movies: domains.includes('movies') ? { categories: [...MOVIE_CATEGORIES] } : null },
    credentials: apiKey.trim() ? { kind: 'api_key', api_key: apiKey.trim() } : null,
  } };
}

/** Appends a number when a provider with this name already exists. */
export function freeName(wanted: string, taken: readonly string[]): string {
  const used = new Set(taken.map(name => name.toLowerCase()));
  let name = wanted;
  for (let n = 2; used.has(name.toLowerCase()); n++) name = `${wanted} ${n}`;
  return name;
}

export type ProfileChoice = Pick<QualityProfileSummary, 'id' | 'name'>;
const RECOMMENDED = 'HD - 720p/1080p';
export const isRecommended = (profile: ProfileChoice) => profile.name === RECOMMENDED;
/** A still-valid earlier choice, else the recommended built-in, else any profile. */
export function chooseProfile(profiles: readonly ProfileChoice[], saved?: number): number | null {
  return (profiles.find(p => p.id === saved) ?? profiles.find(isRecommended) ?? profiles[0])?.id ?? null;
}

/**
 * Only the wizard's own fields change; every other shared preference is carried over.
 * With `replace`, a missing choice clears the saved default; otherwise it leaves it alone.
 */
export function withDefaults(settings: UiSettings, choices: Record<MediaDomain, { root: number | null; profile: number | null }>, replace = false): UiSettings {
  const next = structuredClone(settings);
  for (const domain of DOMAINS) {
    const { root, profile } = choices[domain];
    if (root !== null) next.library[domain].root_folder_id = root;
    else if (replace) delete next.library[domain].root_folder_id;
    if (profile !== null) next.library[domain].quality_profile_id = profile;
    else if (replace) delete next.library[domain].quality_profile_id;
  }
  // Somebody who only keeps movies should not land on an empty TV library.
  if (choices.tv.root === null && choices.movies.root !== null) next.library.default_domain = 'movies';
  return next;
}

/** A folder name every common filesystem accepts, or '' if nothing usable is left. */
export function folderName(title: string, year: number | null): string {
  const clean = title.replace(/\s*[:/\\]\s*/g, ' - ').replace(/[<>"|?*\u0000-\u001f\u007f]/g, '').replace(/\s+/g, ' ').replace(/^[\s.-]+|[\s.-]+$/g, '');
  if (!clean) return '';
  return year && !clean.endsWith(`(${year})`) ? `${clean} (${year})` : clean;
}

/** One plain sentence per successful connection test, plus anything that would break imports later. */
export function testSummary(result: ProviderTestOutcome): string {
  const version = Object.entries(result).find(([key, value]) =>
    ['application_version', 'sabnzbd_version', 'nzbget_version', 'transmission_version'].includes(key) && typeof value === 'string')?.[1];
  const warnings = 'warnings' in result ? result.warnings as readonly string[] : [];
  return (version ? `Connected to version ${String(version).replace(/^v/i, '')}.` : 'Connection works.')
    + (warnings.includes('removes_completed_downloads') ? ' It is set to remove finished downloads from its history, so imports can be missed. Turn that off in the client.' : '')
    + (warnings.includes('short_history_retention') ? ' It forgets finished downloads after a short time, so imports can be missed. Raise KeepHistory in its settings.' : '');
}

type Failure = { readonly error: string; readonly code?: string };
const sentence = (text: string) => /[.!?]$/.test(text.trim()) ? text.trim() : `${text.trim()}.`;

/** What to try next after a failed connection test. Unlisted codes keep the server's own message. */
export function connectionProblem({ error, code }: Failure, name: string, endpoint: string): string {
  switch (code) {
    case 'transport_error': case 'timeout':
      return `No answer from ${name} at ${endpoint}. Check that it is running and that the address and port are right.`;
    case 'authentication': return `${name} refused that login. Check it and try again.`;
    case 'cloudflare_challenge':
      return `${name} at ${endpoint} returned a Cloudflare challenge. Check Cloudflare protection or a proxy/solver before trying again.`;
    case 'invalid_response': case 'redirect_rejected':
      return `Something answered at ${endpoint}, but not as ${name}. Check the port and anything after it, such as /sabnzbd.`;
    default: return sentence(error);
  }
}

/** Root-folder errors are told apart by code. Some servers repeat the code as the message. */
export function folderProblem({ error, code }: Failure): string {
  switch (code) {
    case 'root_unavailable_or_not_writable': return 'hrrdarr can’t use this folder. It must already exist, be writable by hrrdarr, and not be a symlink.';
    case 'invalid_root_request': return 'Enter a full path that starts with /.';
    default: return /^[a-z_]+$/.test(error) ? `This folder could not be added (${error}).` : sentence(error);
  }
}
