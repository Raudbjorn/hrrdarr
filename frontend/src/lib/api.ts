import { isInterfaceLanguage } from './i18n.ts';
import type { ClientControlAction, ClientControlInput, ClientControlResult, ExternalRemoval, PendingRemoval, CommandStatus, ExtendedManualImportRequest, FileResource, ImportFileDate, ImportPolicy, ImportPolicyFullUpdate, SearchGrabInput, SeriesFileDeleteCommand, SeriesFileDeleteCommandInput } from './api.generated';
import type { UncertainAction, WaitingDownloads } from './api.generated';
import type { ProviderBatchResult, ProviderBulkResult, ProviderBulkUpdate, ProviderFilter, ProviderSelection } from './api.generated';
import type { TvSearchGroup, TvSearchGroupInput } from './api.generated';
import { HEADER_COLOR_VALUES, sortKeys, validDisplay } from './display.ts';
import { gatewayFailure, serverReturned } from './connection.ts';
import type { TvMetadataSource, TvMetadataUpdate } from './api.generated';
import type { MoveBatch, MovePreview, MoveConfirmation } from './api.generated';
import type { ConsumerCatalog, ConsumerUpdate, ConsumerSetting, ConsumerTarget, ConsumerPreview, ConsumerWrite, ConsumerOutcome, ConsumerRetry, ConsumerRetried } from './api.generated';
import type { Mapping, MappingInput, MappingUpdate, ResolveInput, Resolution } from './api.generated';
import type { AccountChange, AuthLogin, AuthSetup, AuthStatus, OidcStart } from './api.generated';
import type { ApplicationKeyList, ApplicationKeyChange, ApplicationKeyStatus, ApplicationKeyIssued, KeyApplication } from './api.generated';
import type { CalendarPage, MovieCalendarEntry, TvCalendarEntry } from './api.generated';
import type { LibraryFilterInput, LibraryFilterDelete, LibrarySavedFilter, LibraryTotals, LibraryTotalsQuery, SystemRoot, SystemStatus, UiSettings } from './api.generated';
import type { IndexerOptions, ProviderDraftInput, ProviderDraftResult } from './api.generated';
import type { FilesystemContents, FilesystemType, LibraryBulk, LibraryEditor, LibraryQuery, LibraryUpdate, SeriesLookupAdd, MovieLookupAdd } from './api.generated';
import type { WantedKind, WantedPage, TvWantedItem, MovieWantedItem, WantedSearchInput, WantedSearchReceipt } from './api.generated';
import type { ReleaseProfileTermProblem } from './api.generated';
import type { Tag, TagDetail, TagOwners, TagAssignment } from './api.generated';
import type { ManualImportBatchInput, ManualImportCommand, ManualImportReconciliation, FilesystemMediaFiles, MovieParseResult, TvParseResult } from './api.generated';
import type { ScanTracked, DownloadedScanInput, DownloadedScanCommand, DownloadedScanQuery, DownloadedScanChildQuery, ScanChild, ScanChildResumeInput, ScanCleanupResumeInput, ScanChildMember, ScanMemberQuery } from './api.generated';
import type { QualityProfile, QualityProfileInput, QualityDefinition } from './api.generated';
import type { SearchCommandInput, SearchCommand, SearchResult, MediaTarget, ProcessingPolicy, ProcessingPolicyInput, ProcessingInput, DownloadProcessing, RssTargetInput, RssInput, RssCommand, RssCandidate, RssScheduleInput, RssSchedule, ReleasePolicy, ReleaseSearchInput, ReleaseSearchPage, QualityProfilePage, BlocklistClearCommand, BlocklistClearInput, BlocklistEntry, BlocklistIdentity, BlocklistQuery, BlocklistRemoval, MetadataCommand, MetadataCommandInput, MetadataCommandQuery, MetadataRefreshSchedule, SceneRefreshSchedule, SceneRefreshUpdate, MetadataRefreshTarget, Command, CommandInput, CommandQuery, CommandPriority, RefreshTarget, RefreshSchedule, RefreshScheduleInput, RefreshScheduleDelete, QueueSnapshot, Provider, ProviderInput, ProviderUpdate, ProviderSchema, ProviderKind, ProviderTestResult, ApiPage, MovieCredit, Episode, LibraryItem, LibraryPage, LibraryPatch, LookupResult, ManualImportRequest, MediaDomain, ApiErrorEnvelope, ImportRequest, LegacyEpisode, LegacyError, LegacySeries, Operation, TvNamingConfig, TvNamingUpdate, TvNamingExamples, TvNamingExamplesQuery, MovieNamingConfig, MovieNamingUpdate, MovieNamingExamples, TitleFolder, MovieNamingExamplesQuery, RootFolder, RootUsage, RescanBatch, RescanCommand } from './api.generated';

/** The URL base this app is served under (`HRRDARR_URL_BASE`, announced by the served page), or ''. */
export const appBase = (): string =>
  typeof document === 'undefined' ? '' : document.querySelector<HTMLMetaElement>('meta[name="hrrdarr-base"]')?.content ?? '';

/** This app's own address, including its URL base: the callback URL an OAuth app returns to. */
export const appAddress = (): string => `${location.origin}${appBase()}/`;


export type SettingsWriteState = 'idle' | 'busy' | 'uncertain';
export type Result<T> = { ok: true; data: T } | { ok: false; error: string; code?: string; status?: number; term?: ReleaseProfileTermProblem };
/** Which submitted release-profile term an error is about. */
function termOf(error: unknown): { term?: ReleaseProfileTermProblem } {
  const term = error && typeof error === 'object' && 'term' in error ? error.term as Partial<ReleaseProfileTermProblem> | null : null;
  return term && (term.list === 'required' || term.list === 'ignored') && Number.isSafeInteger(term.index) && term.index! >= 0
    ? { term: { list: term.list, index: term.index! } } : {};
}
const MAX_RESPONSE_BYTES = 8 * 1024 * 1024;
const REQUEST_TIMEOUT_MS = 10_000;

function safeNumbers(value: unknown): boolean {
  const pending: unknown[] = [value];
  while (pending.length) {
    const current = pending.pop();
    if (typeof current === 'number' && (!Number.isFinite(current) ||
        (Number.isInteger(current) && !Number.isSafeInteger(current)))) return false;
    if (current && typeof current === 'object') {
      for (const child of Object.values(current)) pending.push(child);
    }
  }
  return true;
}

async function request<T>(path: string, body?: unknown, method?: 'POST' | 'PUT' | 'DELETE', native = false, timeout = REQUEST_TIMEOUT_MS): Promise<Result<T>> {
  if (body && !safeNumbers(body)) return { ok: false, error: 'Request contains an unsafe integer.' };
  return send<T>(path, body !== undefined ? { method: method ?? 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) } : method ? { method } : {}, method, native, timeout);
}

// Only the installed HTML enables this gate. An expired gate remains in place
// until the user signs in again. In-flight calls cannot expire a newer session.
type InstalledSession = { csrf: string | null; expired: () => void };
let installedSession: InstalledSession | undefined;
// Every tab of this address shares one session: the browser has one session cookie, and its proof
// is kept in origin-scoped storage. Another service on this host receives the cookie, because
// cookies ignore ports, but cannot read the proof. A base path has its own cookie and its own proof.
export const sessionProofKey = () => 'hrrdarr.session-proof' + appBase();
const PENDING_KEY = 'hrrdarr.oidc-proof';

export function sharedProof(): string | null {
  try { return localStorage.getItem(sessionProofKey()); } catch { return null; }
}
// Blocked storage keeps the session in this tab and requires a new login after reload.
export function shareSessionProof(proof: string) {
  try { localStorage.setItem(sessionProofKey(), proof); } catch { /* This tab still has it. */ }
}
// Another tab may have signed in since. Only the proof that failed or was signed out is removed.
export function forgetSessionProof(proof: string | null) {
  try { if (proof && localStorage.getItem(sessionProofKey()) === proof) localStorage.removeItem(sessionProofKey()); }
  catch { /* Nothing was stored. */ }
}

// The proof of an unfinished external sign-in belongs to the tab that started it.
export function rememberPendingProof(proof: string | null): boolean {
  try {
    if (proof) sessionStorage.setItem(PENDING_KEY, proof);
    else sessionStorage.removeItem(PENDING_KEY);
    return true;
  } catch { return false; }
}
export function pendingProof(): string | null {
  try { return sessionStorage.getItem(PENDING_KEY); } catch { return null; }
}

export function enableInstalledSession(csrf: string | null, expired: () => void) {
  installedSession = { csrf, expired };
}

export const authStatus = () => request<AuthStatus>('/api/v1/auth/status', undefined, undefined, true);
export const setupOwner = (input: AuthSetup) => request<AuthStatus>('/api/v1/auth/setup', input, 'POST', true);
export const resetOwner = (input: AuthSetup) => request<AuthStatus>('/api/v1/auth/reset', input, 'POST', true);
export const signIn = (input: AuthLogin) => request<AuthStatus>('/api/v1/auth/login', input, 'POST', true);
// Discovery and signing-key retrieval each have a ten-second server timeout.
export const startOidc = (keep: boolean) => request<OidcStart>('/api/v1/auth/oidc?keep=' + keep, {}, 'POST', true, 25_000);
export function signInBasic(input: AuthLogin) {
  const bytes = new TextEncoder().encode(input.username + ':' + input.password);
  const authorization = 'Basic ' + btoa(String.fromCharCode(...bytes));
  return send<AuthStatus>('/api/v1/auth/basic?keep=' + (input.keep === true), { method: 'POST', headers: { authorization } }, 'POST', true, REQUEST_TIMEOUT_MS);
}
export const signOut = (everywhere = false) => request<AuthStatus>('/api/v1/auth/logout' + (everywhere ? '-everywhere' : ''), {}, 'POST', true);

export const changeAccount = (input: AccountChange) => request<AuthStatus>('/api/v1/auth/account', input, 'POST', true);

export const listApplicationKeys = () => request<ApplicationKeyList>('/api/v1/auth/keys', undefined, undefined, true);
export const rotateApplicationKey = (app: KeyApplication, input: ApplicationKeyChange) =>
  request<ApplicationKeyIssued>(`/api/v1/auth/keys/${app}/rotate`, input, 'POST', true);
export const revokeApplicationKey = (app: KeyApplication, input: ApplicationKeyChange) =>
  request<ApplicationKeyStatus>(`/api/v1/auth/keys/${app}/revoke`, input, 'POST', true);

// Any answer proves that the server is there, so this carries no session.
const probe = (signal: AbortSignal) =>
  fetch(appBase() + '/api/v1/auth/status', { signal, cache: 'no-store', credentials: 'omit', redirect: 'manual' });

const isRead = (init: RequestInit) => !init.method || init.method === 'GET';

/** Raw browser errors differ by browser and mean nothing to the user. */
function failureText(error: unknown, read: boolean) {
  const name = error instanceof Error ? error.name : '';
  return name === 'TimeoutError' ? 'hrrdarr took too long to answer.' :
    name === 'AbortError' ? 'Request cancelled.' :
    read ? 'The connection to hrrdarr was interrupted. Try again.' : 'The connection to hrrdarr was lost before it answered.';
}

function cancelled(signal: AbortSignal | null | undefined) {
  return new Promise<never>((_, reject) => {
    if (signal?.aborted) reject(signal.reason);
    signal?.addEventListener('abort', () => reject(signal.reason), { once: true });
  });
}

/** Whether to run a failed request again. Waits while the server is away. */
async function retryRead(init: RequestInit, error: unknown) {
  if (init.signal?.aborted || (error instanceof Error && error.name === 'AbortError')) return false;
  const back = serverReturned(probe);
  return isRead(init) && await (init.signal ? Promise.race([back, cancelled(init.signal)]) : back);
}

/** `wait` false reports a lost connection at once, for an action the user expects to finish now. */
async function fetchApi(path: string, init: RequestInit, timeout: number, wait = true): Promise<Result<Response>> {
  while (true) {
    try {
      const result = await fetchOnce(path, init, timeout);
      if (!result.ok || !gatewayFailure(result.data)) return result;
      await result.data.body?.cancel();
      throw new Error('gateway');
    } catch (error) {
      if (!wait || !await retryRead(init, error)) throw error;
    }
  }
}

async function fetchOnce(path: string, init: RequestInit, timeout: number): Promise<Result<Response>> {
  const session = installedSession;
  // Another tab may have replaced the shared session before its storage event arrives here.
  const csrf = session?.csrf ? (path === '/api/v1/auth/status' ? session.csrf : sharedProof() ?? session.csrf) : null;
  const publicAuth = ['status', 'login', 'setup', 'reset', 'basic', 'oidc'].includes(path.replace('/api/v1/auth/', '').split('?')[0] ?? '');
  if (session) {
    if (!csrf && !publicAuth) return { ok: false, status: 401, error: 'Sign in to continue.' };
    const headers = new Headers(init.headers);
    if (csrf && (!publicAuth || path === '/api/v1/auth/status')) {
      headers.set('X-CSRF-Token', csrf);
    }
    init = { ...init, headers, mode: 'same-origin', credentials: 'same-origin', redirect: 'error', cache: 'no-store' };
  }
  const deadline = AbortSignal.timeout(timeout);
  const signal = init.signal ? AbortSignal.any([init.signal, deadline]) : deadline;
  const response = await fetch(appBase() + path, { ...init, signal });
  if (response.status === 401 && session && session === installedSession && !publicAuth) {
    const shared = sharedProof();
    if (shared && shared !== csrf) return { ok: false, status: 401, error: 'You signed in again in another tab. Try again.' };
    forgetSessionProof(csrf);
    installedSession = { ...session, csrf: null };
    session.expired();
    return { ok: false, status: 401, error: 'Your session ended. Sign in again.' };
  }
  return {ok:true, data:response};
}

// Native image and download links cannot send the session proof.
export function installedFiles() { return !!installedSession; }

export type SignalRApplication = 'sonarr' | 'radarr';
export type SignalRNegotiation = {
  connectionId: string;
  connectionToken?: string;
  negotiateVersion?: number;
};

/**
 * Negotiate a SignalR WebSocket connection ticket for `/sonarr` or `/radarr`.
 * Attaches same-origin admin session proof when installed, and fails closed without expiring
 * the session if SignalR is absent or returns a non-JSON response in dev/mock environments.
 */
export async function negotiateSignalR(
  app: SignalRApplication,
  signal?: AbortSignal,
): Promise<Result<SignalRNegotiation>> {
  const session = installedSession;
  const csrf = session?.csrf ? (sharedProof() ?? session.csrf) : null;
  if (session && !csrf) return { ok: false, status: 401, error: 'Sign in to continue.' };
  const headers = new Headers();
  if (csrf) headers.set('X-CSRF-Token', csrf);
  const deadline = AbortSignal.timeout(REQUEST_TIMEOUT_MS);
  const combined = signal ? AbortSignal.any([signal, deadline]) : deadline;
  try {
    const response = await fetch(`${appBase()}/${app}/signalr/messages/negotiate?negotiateVersion=1`, {
      method: 'POST',
      headers,
      mode: 'same-origin',
      credentials: 'same-origin',
      redirect: 'error',
      cache: 'no-store',
      signal: combined,
    });
    const contentType = response.headers.get('content-type') ?? '';
    if (!response.ok || !contentType.toLowerCase().includes('application/json')) {
      return { ok: false, status: response.status, error: `SignalR negotiate unavailable (${response.status}).` };
    }
    const data = await response.json() as Partial<SignalRNegotiation> | null;
    if (!data || typeof data.connectionId !== 'string' || !data.connectionId) {
      return { ok: false, status: response.status, error: 'Invalid SignalR negotiate payload.' };
    }
    return {
      ok: true,
      data: {
        connectionId: data.connectionId,
        ...(typeof data.connectionToken === 'string' && data.connectionToken ? { connectionToken: data.connectionToken } : {}),
        ...(typeof data.negotiateVersion === 'number' ? { negotiateVersion: data.negotiateVersion } : {}),
      },
    };
  } catch (error) {
    return { ok: false, error: failureText(error, true) };
  }
}

export function signalrWebSocketUrl(app: SignalRApplication, ticket: string): string {
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  return `${proto}//${location.host}${appBase()}/${app}/signalr/messages?id=${encodeURIComponent(ticket)}`;
}

export async function fileBlob(path: string, signal?: AbortSignal, wait = true): Promise<Blob | null> {
  if (!path.startsWith('/api/v1/') && !/^\/feed\/v1\/calendar\/(tv|movies)\.ics(?:\?|$)/.test(path)) return null;
  const session = installedSession;
  try {
    const result = await fetchApi(path, {signal}, 120_000, wait);
    if (!result.ok || !result.data.ok) return null;
    const file = await result.data.blob();
    return installedSession === session ? file : null;
  } catch { return null; }
}

export async function downloadFile(path: string, name: string) {
  const file = await fileBlob(path, undefined, false);
  if (!file) return false;
  const link = document.createElement('a');
  link.href = URL.createObjectURL(file);
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 0);
  return true;
}

async function send<T>(path: string, init: RequestInit, method: string | undefined, native: boolean, timeout: number, plainText=false): Promise<Result<T>> {
  let answered = false;
  try {
    const result = await fetchApi(path, init, timeout);
    answered = true;
    if (!result.ok) return result;
    const response = result.data;
    if (method === 'DELETE' && response.status === 204) return { ok: true, data: undefined as T };
    const reader = response.body?.getReader();
    if (!reader) return { ok: false, error: `Empty API response (${response.status}).` };
    const decoder = new TextDecoder();
    let text = '', bytes = 0;
    try {
      while (true) {
        const chunk = await reader.read();
        if (chunk.done) break;
        bytes += chunk.value.byteLength;
        if (bytes > MAX_RESPONSE_BYTES) {
          await reader.cancel();
          return { ok: false, error: 'API response exceeds 8 MiB.' };
        }
        text += decoder.decode(chunk.value, { stream: true });
      }
      text += decoder.decode();
    } finally {
      reader.releaseLock();
    }
    if (plainText && response.ok) {
      if (response.headers.get('content-type')?.split(';')[0] !== 'text/plain') return {ok:false,error:'Expected a plain text log.'};
      return {ok:true,data:text as T};
    }
    let data: unknown;
    try { data = JSON.parse(text); }
    catch { return { ok: false, error: `Invalid API response (${response.status}).` }; }
    if (!safeNumbers(data)) return { ok: false, error: 'API response contains an integer outside JavaScript’s safe range.' };
    if (!response.ok) {
      const error: unknown = data && typeof data === 'object' && 'error' in data
        ? (data as LegacyError | ApiErrorEnvelope).error : undefined;
      const message = typeof error === 'string' ? error :
        error && typeof error === 'object' && 'message' in error && typeof error.message === 'string' ? error.message :
        `API request failed (${response.status}).`;
      return { ok: false, error: message, ...(native ? { status: response.status, ...(error && typeof error === 'object' && 'code' in error && typeof error.code === 'string' ? { code: error.code } : {}), ...termOf(error) } : {}) };
    }
    return { ok: true, data: data as T };
  } catch (error) {
    // The connection can also drop while the body arrives.
    if (answered && await retryRead(init, error).catch(() => false)) return send<T>(path, init, method, native, timeout, plainText);
    return { ok: false, error: failureText(error, isRead(init)) };
  }
}

const consumerPath = (domain: MediaDomain) => `/api/v1/${domain}/metadata-consumers`;
export const consumerName = (domain: MediaDomain) => domain === 'tv' ? 'plex' : 'mediabrowser';
const consumerItem = (domain: MediaDomain, writer: string) => `${consumerPath(domain)}/${encodeURIComponent(writer)}`;
export const listConsumers = (domain: MediaDomain) =>
  request<ConsumerCatalog>(consumerPath(domain), undefined, undefined, true);
export const saveConsumer = (domain: MediaDomain, input: ConsumerUpdate, writer: string = consumerName(domain)) =>
  request<ConsumerSetting>(consumerItem(domain, writer), input, 'PUT', true);
export const previewConsumer = (domain: MediaDomain, target: ConsumerTarget, writer: string = consumerName(domain)) =>
  request<ConsumerPreview>(`${consumerItem(domain, writer)}/preview`, target, 'POST', true);
export const writeConsumer = (domain: MediaDomain, input: ConsumerWrite, writer: string = consumerName(domain)) =>
  request<ConsumerOutcome>(`${consumerItem(domain, writer)}/write`, input, 'POST', true);
/** Returns failed automatic metadata writes (one title, or all in the domain) to the queue. */
export const retryConsumerJobs = (domain: MediaDomain, input: ConsumerRetry) =>
  request<ConsumerRetried>(`${consumerPath(domain)}/retry`, input, 'POST', true);

const mappingsPath = (domain: MediaDomain) => `/api/v1/${domain}/remote-path-mappings`;
export const fetchMappings = (domain: MediaDomain, offset: number) =>
  request<ApiPage<Mapping>>(`${mappingsPath(domain)}?limit=10&offset=${offset}`, undefined, undefined, true);
export const fetchMapping = (domain: MediaDomain, id: number) =>
  request<Mapping>(`${mappingsPath(domain)}/${id}`, undefined, undefined, true);
export const lookupMapping = (domain: MediaDomain, input: MappingInput) =>
  request<Mapping>(`${mappingsPath(domain)}/lookup`, input, 'POST', true);
export const createMapping = (domain: MediaDomain, input: MappingInput) =>
  request<Mapping>(mappingsPath(domain), input, 'POST', true);
export const updateMapping = (domain: MediaDomain, id: number, input: MappingUpdate) =>
  request<Mapping>(`${mappingsPath(domain)}/${id}`, input, 'PUT', true);
export const deleteMapping = (row: Mapping) =>
  request<void>(`${mappingsPath(row.media_type)}/${row.id}?revision=${row.revision}`, undefined, 'DELETE', true);
export const previewMapping = (domain: MediaDomain, input: ResolveInput) =>
  request<Resolution>(`${mappingsPath(domain)}/resolve`, input, 'POST', true);

export const loadSeries = () => request<LegacySeries[]>('/api/v1/series');
export const loadEpisodes = (seriesId: number): Promise<Result<LegacyEpisode[]>> =>
  Number.isSafeInteger(seriesId) && seriesId > 0
    ? request<LegacyEpisode[]>(`/api/v1/series/${seriesId}/episodes`)
    : Promise.resolve({ ok: false, error: 'Series ID must be a positive safe integer.' });
export const previewImport = (body: ImportRequest) =>
  Number.isSafeInteger(body.episode_id) && body.episode_id > 0
    ? request<Operation>('/api/v1/imports', body)
    : Promise.resolve<Result<Operation>>({ ok: false, error: 'Episode ID must be a positive safe integer.' });

const collection = (domain: MediaDomain) => domain === 'tv' ? '/api/v1/tv/series' : '/api/v1/movies';
const validId = (id: number) => Number.isSafeInteger(id) && id > 0;
const invalid = <T>(): Promise<Result<T>> => Promise.resolve({ ok: false, error: 'ID must be a positive safe integer.' });
export const certificationCountries = {
  au:'Australia',br:'Brazil',ca:'Canada',fr:'France',de:'Germany',in:'India',
  ie:'Ireland',it:'Italy',nz:'New Zealand',ro:'Romania',es:'Spain',gb:'United Kingdom',us:'United States'
} as const;
function uiSettingsResult(result: Result<UiSettings>): Result<UiSettings> {
  if (!result.ok) return result;
  // Older servers and test fixtures may answer unknown GET routes with a placeholder.
  const library = result.data?.library;
  const country = result.data?.certification_country;
  const domains = result.data?.color_impaired_domains;
  if (!library ||
      (country !== undefined && (typeof country !== 'string' || !Object.hasOwn(certificationCountries, country))) ||
      (domains !== undefined && (!Array.isArray(domains) || domains.length > 2 ||
        new Set(domains).size !== domains.length || !domains.every(d => d === 'tv' || d === 'movies'))) || !Number.isSafeInteger(result.data.revision) || result.data.revision < 0 ||
      !['tv','movies'].includes(library.default_domain) ||
      (library.theme !== undefined && !['light', 'dark', 'system'].includes(library.theme)) ||
      (library.language !== undefined && !isInterfaceLanguage(library.language)) ||
      (library.header_color !== undefined && !HEADER_COLOR_VALUES.includes(library.header_color)) ||
      !validDisplay(library.tv?.display,'tv') || !validDisplay(library.movies?.display,'movies') ||
      ![library.tv,library.movies].every(view => view && [10,25,50,100].includes(view.limit) &&
        ['table','posters','overview'].includes(view.layout) && sortKeys(view===library.tv?'tv':'movies').includes(view.sort) &&
        typeof view.descending === 'boolean' && Array.isArray(view.filters) && view.filters.length <= 32 &&
        view.filters.every(filter => typeof filter === 'string' && filter.length > 0 && filter.length <= 120))) {
    return {ok:false, error:'Invalid library preferences. Reload to try again.'};
  }
  return result;
}
export const getUiSettings = () =>
  request<UiSettings>('/api/v1/config/ui', undefined, undefined, true, 2500).then(uiSettingsResult);
export const saveUiSettings = (input: UiSettings) =>
  request<UiSettings>('/api/v1/config/ui', input, 'PUT', true).then(uiSettingsResult);
export const canManageProcess = () => !!installedSession?.csrf;
export const restartAvailable = () =>
  request<boolean>('/api/v1/system/restart/available', undefined, undefined, true);
export const manageProcess = (action: 'restart'|'shutdown') =>
  request<boolean>('/api/v1/system/' + action, undefined, 'POST', true);
export async function getSystemStatus(): Promise<Result<SystemStatus>> {
  const result = await send<SystemStatus>('/api/v1/system/status', { cache: 'no-store' }, undefined, true, REQUEST_TIMEOUT_MS);
  if (!result.ok) return result;
  const data = result.data;
  const root = (r: SystemRoot) => r && ['tv','movies'].includes(r.media_type) && validId(r.id)
    && typeof r.path === 'string' && r.path.length > 0;
  const bytes = (n: number | null) => n === null || (Number.isSafeInteger(n) && n >= 0);
  const route = (r: { method: string; path: string }) => r && ['GET','POST','PATCH','PUT','DELETE'].includes(r.method)
    && typeof r.path === 'string' && r.path.length <= 512 && /^\/[a-zA-Z0-9_./{}*:-]*$/.test(r.path);
  const routes = data?.routes;
  if (routes != null && (!Array.isArray(routes.items) || routes.items.length > 2048 || !routes.items.every(route)
    || !Array.isArray(routes.duplicates) || routes.duplicates.length > 2048
    || !routes.duplicates.every(r => route(r) && Number.isSafeInteger(r.count) && r.count >= 2))) {
    return {ok:false, error:'Invalid system route inventory.'};
  }
  const optStr = (v: unknown) => v === undefined || v === null || (typeof v === 'string' && v.length <= 4096);
  if (!data || ![data.version,data.os,data.architecture].every(v => typeof v === 'string' && v.length > 0)
      || !['local','remote'].includes(data.database) || !Number.isSafeInteger(data.uptime_seconds)
      || data.uptime_seconds < 0 || typeof data.truncated !== 'boolean'
      || !optStr(data.branch) || !optStr(data.runtime_name) || !optStr(data.runtime_version)
      || !optStr(data.database_version) || !optStr(data.app_data) || !optStr(data.startup_path)
      || (data.migration_version !== undefined && data.migration_version !== null && !Number.isSafeInteger(data.migration_version))
      || (data.is_docker !== undefined && data.is_docker !== null && typeof data.is_docker !== 'boolean')
      || !Array.isArray(data.unavailable) || !data.unavailable.every(root)
      || !Array.isArray(data.disks) || !data.disks.every(d => d && Array.isArray(d.roots)
        && d.roots.length && d.roots.every(root) && bytes(d.free_bytes) && bytes(d.total_bytes))) {
    return {ok:false, error:'Invalid system status response.'};
  }
  return result;
}

export const listSavedFilters = (domain:MediaDomain) =>
  request<LibrarySavedFilter[]>(`/api/v1/${domain}/custom-filters`,undefined,undefined,true);
export const saveListFilter = (domain:MediaDomain, id:number|null, input:LibraryFilterInput) =>
  request<LibrarySavedFilter>(`/api/v1/${domain}/custom-filters${id===null?'':'/'+id}`,input,id===null?'POST':'PUT',true);
export const deleteListFilter = (domain:MediaDomain,id:number,{revision}:LibraryFilterDelete) =>
  request<void>(`/api/v1/${domain}/custom-filters/${id}?${new URLSearchParams({revision})}`,undefined,'DELETE',true);
import type { DiscoveryQuery, DiscoveryBatch, DiscoveryResult, DiscoveryPage, DiscoveryRefreshCommand } from './api.generated';
import { discoveryParams } from './discovery-view.ts';
export const discoverMovies=(query:DiscoveryQuery)=>
  request<DiscoveryPage>(`/api/v1/movies/discover?${discoveryParams(query)}`,undefined,undefined,true);
// Adding 25 movies that only lists know takes three metadata requests of at most 30 seconds each.
const DISCOVERY_ADD_TIMEOUT_MS=100_000;
export const applyDiscovery=(input:DiscoveryBatch)=>
  request<DiscoveryResult>('/api/v1/movies/discover',input,'POST',true,DISCOVERY_ADD_TIMEOUT_MS);
const DISCOVERY_REFRESH='/api/v1/movies/discover/refresh-commands';
export const startDiscoveryRefresh=()=>request<DiscoveryRefreshCommand>(DISCOVERY_REFRESH,{},'POST',true);
export const getDiscoveryRefresh=(id:string)=>
  request<DiscoveryRefreshCommand>(`${DISCOVERY_REFRESH}/${encodeURIComponent(id)}`,undefined,undefined,true);
type LibraryFilter = Pick<LibraryQuery,'q'|'preset'|'saved_filter'|'filter_revision'|'sort'|'descending'|'path'|'limit'|'columns'>;
export const listLibrary = (domain: MediaDomain, offset = 0, filter: LibraryFilter = {}) =>
  libraryPage(collection(domain),offset,filter);
export const listSeriesStatistics = (offset = 0, filter: LibraryFilter = {}) =>
  libraryPage('/api/v1/tv/statistics/series',offset,filter);
function libraryPage(path:string, offset:number, filter:LibraryFilter) {
  const params = new URLSearchParams({limit:String(filter.limit ?? 25),offset:String(offset)});
  if (filter.q) params.set('q',filter.q);
  if (filter.preset && filter.preset !== 'all') params.set('preset',filter.preset);
  if (filter.saved_filter!==undefined) params.set('saved_filter',String(filter.saved_filter));
  if (filter.filter_revision!==undefined) params.set('filter_revision',filter.filter_revision);
  if (filter.sort) params.set('sort',filter.sort);
  if (filter.columns) params.set('columns',filter.columns);
  if (filter.descending) params.set('descending','true');
  if (filter.path) params.set('path',filter.path);
  return request<LibraryPage>(`${path}?${params}`, undefined, undefined, true);
}
export function libraryTotals(domain:MediaDomain, {q,preset,saved_filter,filter_revision}: LibraryTotalsQuery) {
  const params=new URLSearchParams();
  if(q)params.set('q',q);
  if(preset && preset !== 'all')params.set('preset',preset);
  if(saved_filter!==undefined)params.set('saved_filter',String(saved_filter));
  if(filter_revision!==undefined)params.set('filter_revision',filter_revision);
  return request<LibraryTotals>(`/api/v1/${domain}/statistics${params.size?'?'+params:''}`,undefined,undefined,true);
}
export const editLibrary = (domain:MediaDomain, input: LibraryEditor) =>
  request<LibraryItem[]>(`${collection(domain)}/editor`,input,'PUT',true);
const validSeasonSelection = (ids: number[]) => ids.length > 0 && ids.length <= 25 &&
  ids.every(validId) && new Set(ids).size === ids.length;
export const selectedSeriesSeasons = (ids: number[]) => validSeasonSelection(ids)
  ? request<LibraryPage>(`/api/v1/tv/series?${new URLSearchParams({ids:ids.join(','),include_seasons:'true'})}`, undefined, undefined, true)
  : invalid<LibraryPage>();
export const saveSelectedSeasons = (items: LibraryUpdate[]) =>
  validSeasonSelection(items.map(item=>item.id)) && items.every(item =>
    /^[0-9a-f]{64}$/.test(item.expected_season_revision ?? '') && item.patch.seasons?.length)
    ? request<LibraryItem[]>('/api/v1/tv/series/bulk', {items} satisfies LibraryBulk, 'PUT', true)
    : invalid<LibraryItem[]>();
export const listDirectories = (path: string, includeFiles=false) =>
  request<FilesystemContents>(`/api/v1/filesystem?${new URLSearchParams({path, allow_folders_without_trailing_slashes:'true',...(includeFiles?{include_files:'true'}:{})})}`, undefined, undefined, true);
export const libraryDirectoryType = (path:string) =>
  request<FilesystemType>(`/api/v1/filesystem/type?${new URLSearchParams({path, require_directory:'true'})}`, undefined, undefined, true);
export const getLibrary = (domain: MediaDomain, id: number) => validId(id) ? request<LibraryItem>(`${collection(domain)}/${id}`, undefined, undefined, true) : invalid<LibraryItem>();
export async function lookupLibrary(domain: MediaDomain, term: string, signal?: AbortSignal): Promise<Result<LookupResult[]>> {
  const result = await send<LookupResult[]>(`${collection(domain)}/lookup?${new URLSearchParams({term})}`, {signal}, undefined, true, 35_000);
  if (!result.ok) return result;
  const rows = result.data;
  if (!Array.isArray(rows) || rows.some(item => item?.media_type !== domain || !validId(item.external_id) ||
      typeof item.title !== 'string' || !item.title.trim() || (item.year != null && !Number.isInteger(item.year))) ||
      new Set(rows.map(item => item.external_id)).size !== rows.length)
    return {ok: false, error: 'Invalid catalogue response.'};
  return result;
}
export type SeriesLookupDetail = {
  tvdb_id: number;
  title: string;
  year: number | null;
  imdb_id: string | null;
  seasons: number[];
};
export const lookupSeriesDetail = (tvdbId: number, signal?: AbortSignal) =>
  validId(tvdbId)
    ? send<SeriesLookupDetail>(`/api/v1/tv/series/lookup/${tvdbId}`, { signal }, undefined, true, 35_000)
    : invalid<SeriesLookupDetail>();
export function addLibrary(domain: MediaDomain, id: number, path: string, settings: LibraryPatch = {}, destination: Pick<SeriesLookupAdd,'root_folder_id'|'create_folder'> = {}, member: Pick<MovieLookupAdd,'member_of'|'search_on_add'> = {}) {
  if (!validId(id)) return invalid<LibraryItem>();
  const body: SeriesLookupAdd | MovieLookupAdd = domain === 'tv'
    ? {tvdb_id:id,path,settings,...destination}
    : {tmdb_id:id,path,settings,...destination,...member};
  return request<LibraryItem>(`${collection(domain)}/lookup`, body, 'POST', true, 35_000);
}
export const findLibraryByExternalId = (domain: MediaDomain, externalId: number) => validId(externalId) ? request<LibraryPage>(`${collection(domain)}?limit=1&${domain === 'tv' ? 'tvdb_id' : 'tmdb_id'}=${externalId}`, undefined, undefined, true) : invalid<LibraryPage>();
export const updateLibrary = (domain: MediaDomain, id: number, patch: LibraryPatch) => validId(id) ? request<LibraryItem>(`${collection(domain)}/${id}`, patch, 'PUT', true) : invalid<LibraryItem>();
export const EPISODE_PAGE_SIZE = 25;
export const listEpisodes = (seriesId: number, offset = 0, descending = false, limit = EPISODE_PAGE_SIZE) =>
  validId(seriesId)
    ? request<ApiPage<Episode>>(
        `/api/v1/episodes?series_id=${seriesId}&limit=${Math.min(500, Math.max(1, Math.floor(limit)))}&offset=${Math.max(0, Math.floor(offset))}${descending ? '&descending=true' : ''}`,
        undefined,
        undefined,
        true,
      )
    : invalid<ApiPage<Episode>>();
export const listMovieAlternativeTitles = (movieId: number) => validId(movieId) ? request<string[]>(`/api/v1/movies/${movieId}/alternative-titles`, undefined, undefined, true) : invalid<string[]>();
/** Descriptive facts of a library movie: titles, overview, certification, ratings and artwork routes. Read-only. */
export const getMovieFacts = (movieId: number) => validId(movieId) ? request<import('./api.generated').MovieFacts>(`/api/v1/movies/${movieId}/facts`, undefined, undefined, true) : invalid<import('./api.generated').MovieFacts>();
export const listMovieCredits = (movieId: number) => validId(movieId) ? request<ApiPage<MovieCredit>>(`/api/v1/movies/credits?movie_id=${movieId}&limit=500`, undefined, undefined, true) : invalid<ApiPage<MovieCredit>>();
const SEASON_EPISODES = 500;
/** One page of episodes in a season (default limit 500), with optional pagination offset, order, and limit. */
export const listSeasonEpisodes = (
  seriesId: number,
  season: number,
  offset = 0,
  descending = false,
  limit = SEASON_EPISODES,
) =>
  validId(seriesId)
    ? request<ApiPage<Episode>>(
        `/api/v1/episodes?series_id=${seriesId}&season=${season}&limit=${Math.min(SEASON_EPISODES, Math.max(1, Math.floor(limit)))}${offset > 0 ? `&offset=${Math.max(0, Math.floor(offset))}` : ''}${descending ? '&descending=true' : ''}`,
        undefined,
        undefined,
        true,
      )
    : invalid<ApiPage<Episode>>();
export const getEpisode = (id: number) => validId(id) ? request<Episode>(`/api/v1/episodes/${id}`, undefined, undefined, true) : invalid<Episode>();
export const monitorEpisode = (id: number, monitored: boolean) => validId(id) ? request<Episode>(`/api/v1/episodes/${id}`, {monitored}, 'PUT', true) : invalid<Episode>();
export const listImportFolder = (media_type: MediaDomain, path: string) =>
  request<FilesystemMediaFiles>(`/api/v1/filesystem/media-files?${new URLSearchParams({path, media_type})}`, undefined, undefined, true);

export type ImportMatch = {target: MediaTarget; owner: {domain: MediaDomain; id: number}; label: string};
export async function matchImportFile(domain: MediaDomain, name: string): Promise<Result<ImportMatch>> {
  const title = name.replace(/\.[^.]+$/, '');
  const result = await queueFacts(domain, title);
  if (!result.ok) return result;
  const data = result.data;
  if (domain === 'movies' && 'movie' in data && data.movie) {
    const {id, title, year} = data.movie;
    return {ok:true, data:{target:{media_type:'movie', id}, owner:{domain,id}, label:year ? `${title} (${year})` : title}};
  }
  if (domain === 'tv' && 'series' in data && data.series) {
    if (data.episodes.length > 1) return {ok:false, error:'Multiple episodes matched. Choose one library target.'};
    const episode = data.episodes[0];
    if (episode) return {ok:true, data:{
      target:{media_type:'episode', id:episode.id}, owner:{domain,id:data.series.id},
      label:`${data.series.title} S${episode.season}E${episode.number}`
    }};
  }
  return {ok:false, error:'No unambiguous library match.'};
}
export type { ExtendedManualImportRequest };
export const previewManualImport = (body: ExtendedManualImportRequest) => validId(body.target.id) ? request<Operation>('/api/v1/imports', body, 'POST', true) : invalid<Operation>();
const validOperation = (id: string) => /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(id);
export const getImport = (id: string) => validOperation(id) ? request<Operation>(`/api/v1/imports/${id}`, undefined, undefined, true) : Promise.resolve<Result<Operation>>({ok:false,error:'Invalid operation ID.'});
export const executeImport = (id: string) => validOperation(id) ? request<Operation>(`/api/v1/imports/${id}/execute`, undefined, 'POST', true) : Promise.resolve<Result<Operation>>({ok:false,error:'Invalid operation ID.'});

const validManualImportIds = (ids: string[]) => Array.isArray(ids) && ids.length >= 1 && ids.length <= 100
  && ids.every(id => typeof id === 'string' && validOperation(id))
  && new Set(ids.map(id => id.toLowerCase())).size === ids.length;
export const createManualImportCommands = (input: ManualImportBatchInput) =>
  validManualImportIds(input.operation_ids) && ['normal', 'high'].includes(input.priority)
    ? request<ManualImportCommand[]>('/api/v1/manual-import/commands', input, 'POST', true)
    : Promise.resolve<Result<ManualImportCommand[]>>({ok: false, error: 'Choose 1–100 distinct operation IDs and a valid priority.'});
export const getManualImportCommand = (id: string) => validOperation(id)
  ? request<ManualImportCommand>(`/api/v1/manual-import/commands/${id}`, undefined, undefined, true)
  : Promise.resolve<Result<ManualImportCommand>>({ok: false, error: 'Invalid command ID.'});
export const cancelManualImportCommand = (id: string) => validOperation(id)
  ? request<ManualImportCommand>(`/api/v1/manual-import/commands/${id}/cancel`, undefined, 'POST', true)
  : Promise.resolve<Result<ManualImportCommand>>({ok: false, error: 'Invalid command ID.'});
export const reconcileManualImports = (operationIds: string[]) => validManualImportIds(operationIds)
  ? request<ManualImportReconciliation[]>('/api/v1/manual-import/commands/reconcile', {operation_ids: operationIds}, 'POST', true)
  : Promise.resolve<Result<ManualImportReconciliation[]>>({ok: false, error: 'Choose 1–100 distinct operation IDs.'});

export const listProviders = (offset = 0, target?:MediaTarget, kind?:ProviderKind) => target && !validId(target.id) ? invalid<ApiPage<Provider>>() : request<ApiPage<Provider>>(`/api/v1/providers?limit=25&offset=${offset}${target?`&media_type=${target.media_type==='episode'?'tv':'movies'}&search_target_id=${target.id}`:''}${kind?`&kind=${kind}`:''}`, undefined, undefined, true);
export const listQueueClients = (offset: number, media?:MediaDomain) =>
  request<ApiPage<Provider>>(`/api/v1/providers?enabled_clients=true&limit=4&offset=${offset}${media?'&media_type='+media:''}`, undefined, undefined, true);
export const getProviderSchema = (media: MediaDomain, kind: ProviderKind) => request<ProviderSchema>(`/api/v1/providers/schema?${new URLSearchParams({media_type: media, kind})}`, undefined, undefined, true);
async function indexerOptions(media: MediaDomain, input?: IndexerOptions): Promise<Result<IndexerOptions>> {
  const result = await request<IndexerOptions>(`/api/v1/${media}/config/indexer`, input, input ? 'PUT' : undefined, true);
  if (!result.ok) return result;
  const value = result.data;
  if (!value || !Number.isSafeInteger(value.revision) || value.revision < 0 || (input && value.revision !== input.revision + 1) ||
      ![value.minimum_age_minutes, value.retention_days, value.maximum_size_mib].every(n => Number.isInteger(n) && n >= 0 && n <= 2147483647) ||
      typeof value.prefer_indexer_flags !== 'boolean' || typeof value.allow_hardcoded_subs !== 'boolean' || typeof value.whitelisted_hardcoded_subs !== 'string' ||
      (media === 'tv' && (value.prefer_indexer_flags || value.allow_hardcoded_subs || value.whitelisted_hardcoded_subs))) {
    return {ok:false, error:'Invalid indexer options. Reload to try again.'};
  }
  return result;
}
export const getIndexerOptions = (media: MediaDomain) => indexerOptions(media);
export const saveIndexerOptions = (media: MediaDomain, input: IndexerOptions) => indexerOptions(media, input);
// Downloaded-folder scan (phase A discovery): one POST authorizes bounded discovery of exactly one
// named file or folder. Nothing here retries; a lost response is reconciled by GET with the SAME id.
const scanId = (id: unknown): id is string => typeof id === 'string' && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id);
const scanPath = (path: unknown): path is string => typeof path === 'string'
  && path.startsWith('/') && path !== '/' && !path.endsWith('/') && !path.includes('\0')
  && new TextEncoder().encode(path).length <= 4096
  && path.slice(1).split('/').every(part => part !== '' && part !== '.' && part !== '..');
const scanRemote = (remote: unknown): remote is string => typeof remote === 'string' && /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(remote);
const scanDomain = (domain: unknown): domain is MediaDomain => domain === 'tv' || domain === 'movies';
const scanRoot = (domain: MediaDomain) => `/api/v1/${domain}/downloaded-scan-commands`;
const scanError = <T>(error: string) => Promise.resolve<Result<T>>({ ok: false, error });
const scanPage = (query: { limit?: number; offset?: number } | undefined, extra: Record<string, string | undefined>) => {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(extra)) if (value !== undefined) params.set(key, value);
  if (query?.limit !== undefined) params.set('limit', String(query.limit));
  if (query?.offset !== undefined) params.set('offset', String(query.offset));
  const text = params.toString();
  return text ? `?${text}` : '';
};
const validScanPage = (query: { limit?: number; offset?: number } | undefined) => !query
  || ((query.limit === undefined || (Number.isInteger(query.limit) && query.limit >= 1 && query.limit <= 100))
    && (query.offset === undefined || (Number.isInteger(query.offset) && query.offset >= 0 && query.offset <= 100_000)));
export async function resolveScanTracking(provider_id:string, remote_id:string, implementation:string):Promise<Result<string>> {
  if (scanRemote(remote_id)) return {ok:true,data:remote_id};
  if (implementation==='sabnzbd') {
    if (!/^[!-~]{1,128}$/.test(remote_id)) return {ok:false,error:'Enter the SABnzbd job ID without spaces, for example SABnzbd_nzo_hhh1.'};
  } else if (implementation==='nzbget') {
    if (!/^[0-9]{1,10}$/.test(remote_id)||Number(remote_id)<1||Number(remote_id)>2147483647)
      return {ok:false,error:'Enter a positive NZBGet job number up to 2147483647.'};
  } else return {ok:false,error:'The download ID must be a lowercase 40- or 64-character hexadecimal hash.'};
  if (!scanId(provider_id)) return {ok:false,error:'Choose a listed download client.'};
  const result=await request<ScanTracked>('/api/v1/downloaded-scan-tracking',{provider_id,remote_id},'POST',true);
  if (!result.ok) return result;
  if (result.data?.provider_id!==provider_id||!scanRemote(result.data.remote_id))
    return {ok:false,error:'The server returned an invalid download identity. No scan was submitted.'};
  return {ok:true,data:result.data.remote_id};
}
export const createDownloadedScanCommand = (domain: MediaDomain, input: DownloadedScanInput) => {
  if (!scanDomain(domain)) return scanError<DownloadedScanCommand>('Choose TV or movies.');
  if (!scanId(input.id)) return scanError<DownloadedScanCommand>('Invalid command ID.');
  if (!scanPath(input.path)) return scanError<DownloadedScanCommand>('Enter an absolute, normalized file or folder path of at most 4096 bytes.');
  if (!['auto', 'move', 'copy'].includes(input.mode) || !['normal', 'high'].includes(input.priority)) return scanError<DownloadedScanCommand>('Choose a valid mode and priority.');
  if (input.tracked !== undefined && (!scanId(input.tracked.provider_id) || !scanRemote(input.tracked.remote_id))) return scanError<DownloadedScanCommand>('Tracked downloads need a provider ID and a lowercase 40- or 64-character hash.');
  return request<DownloadedScanCommand>(scanRoot(domain), input, 'POST', true);
};
export const listDownloadedScanCommands = (domain: MediaDomain, query?: DownloadedScanQuery) => scanDomain(domain) && validScanPage(query)
  ? request<ApiPage<DownloadedScanCommand>>(`${scanRoot(domain)}${scanPage(query, { status: query?.status })}`, undefined, undefined, true)
  : scanError<ApiPage<DownloadedScanCommand>>('Invalid scan list request.');
export const getDownloadedScanCommand = (domain: MediaDomain, id: string) => scanDomain(domain) && scanId(id)
  ? request<DownloadedScanCommand>(`${scanRoot(domain)}/${id}`, undefined, undefined, true)
  : scanError<DownloadedScanCommand>('Invalid command ID.');
export const listDownloadedScanChildren = (domain: MediaDomain, id: string, query?: DownloadedScanChildQuery) => scanDomain(domain) && scanId(id) && validScanPage(query)
  ? request<ApiPage<ScanChild>>(`${scanRoot(domain)}/${id}/children${scanPage(query, { disposition: query?.disposition })}`, undefined, undefined, true)
  : scanError<ApiPage<ScanChild>>('Invalid scan children request.');
export const cancelDownloadedScanCommand = (domain: MediaDomain, id: string) => scanDomain(domain) && scanId(id)
  ? request<DownloadedScanCommand>(`${scanRoot(domain)}/${id}/cancel`, undefined, 'POST', true)
  : scanError<DownloadedScanCommand>('Invalid command ID.');
// Explicit recovery of one failed child; the body names the exact operation and the generation
// last read. A lost response is reconciled by re-reading or repeating the identical body.
export const resumeDownloadedScanChild = (domain: MediaDomain, id: string, childId: string, input: ScanChildResumeInput) =>
  scanDomain(domain) && scanId(id) && scanId(childId) && scanId(input.operation_id)
    && (input.inventory_revision === 0 || input.inventory_revision === 1)
    && Number.isSafeInteger(input.expected_resume_generation) && input.expected_resume_generation >= 0
    ? request<ScanChild>(`${scanRoot(domain)}/${id}/children/${childId}/resume`, input, 'POST', true)
    : scanError<ScanChild>('Invalid scan child resume request.');
// Complete paginated TV membership of one child's physical file (movie children have none).
export const listDownloadedScanMembers = (domain: MediaDomain, id: string, childId: string, query?: ScanMemberQuery) =>
  scanDomain(domain) && scanId(id) && scanId(childId) && validScanPage(query)
    ? request<ApiPage<ScanChildMember>>(`${scanRoot(domain)}/${id}/children/${childId}/members${scanPage(query, {})}`, undefined, undefined, true)
    : scanError<ApiPage<ScanChildMember>>('Invalid scan membership request.');
// Explicit recovery of an uncertain source-folder cleanup; the body names the generation last
// read. A lost response is reconciled by re-reading or repeating the identical body.
export const resumeDownloadedScanCleanup = (domain: MediaDomain, id: string, input: ScanCleanupResumeInput) =>
  scanDomain(domain) && scanId(id) && (input.inventory_revision === 0 || input.inventory_revision === 1)
    && Number.isSafeInteger(input.expected_cleanup_resume_generation) && input.expected_cleanup_resume_generation >= 0
    ? request<DownloadedScanCommand>(`${scanRoot(domain)}/${id}/resume-cleanup`, input, 'POST', true)
    : scanError<DownloadedScanCommand>('Invalid scan cleanup resume request.');

const invalidProvider = <T>(): Promise<Result<T>> => Promise.resolve({ok:false,error:'Invalid provider ID or revision.'});
export const getProvider = (id: string) => validOperation(id) ? request<Provider>(`/api/v1/providers/${id}`, undefined, undefined, true) : invalidProvider<Provider>();
/** Downloads of a client that still hold an episode or movie. */
export const waitingDownloads = (id: string) => validOperation(id) ? request<WaitingDownloads>(`/api/v1/providers/${id}/waiting-downloads`, undefined, undefined, true) : invalidProvider<WaitingDownloads>();
export const createProvider = (input: ProviderInput) => request<Provider>('/api/v1/providers', input, 'POST', true);
export const updateProvider = (id: string, input: ProviderUpdate) => validOperation(id) && validId(input.revision) ? request<Provider>(`/api/v1/providers/${id}`, input, 'PUT', true) : invalidProvider<Provider>();
export const deleteProvider = (id: string, revision: number) => validOperation(id) && validId(revision) ? request<void>(`/api/v1/providers/${id}?revision=${revision}`, undefined, 'DELETE', true) : invalidProvider<void>();
export const testProviderDraft = (input: ProviderDraftInput) =>
  request<ProviderDraftResult>('/api/v1/providers/test-draft', input, 'POST', true, 40_000);
export const testProvider = (id: string) => validOperation(id) ? request<ProviderTestResult>(`/api/v1/providers/${id}/test`, undefined, 'POST', true, 35_000) : invalidProvider<ProviderTestResult>();
export const testAllProviders = (filter: ProviderFilter) =>
  request<ProviderBatchResult>('/api/v1/providers/testall', filter, 'POST', true, 130_000);
export const updateProviders = (input: ProviderBulkUpdate) =>
  request<ProviderBulkResult>('/api/v1/providers/bulk', input, 'PUT', true);
export const deleteProviders = (input: ProviderSelection) =>
  request<void>('/api/v1/providers/bulk', input, 'DELETE', true);

export const listCommands = (query: CommandQuery = {}) => {
  const params = new URLSearchParams({limit:String(query.limit ?? 25),offset:String(query.offset ?? 0)});
  if (query.media_type) params.set('media_type', query.media_type);
  if (query.status) params.set('status', query.status);
  return request<ApiPage<Command>>(`/api/v1/commands?${params}`, undefined, undefined, true);
};
export const getCommand = (id: string) => validOperation(id) ? request<Command>(`/api/v1/commands/${id}`, undefined, undefined, true) : invalidProvider<Command>();
export const createCommand = (input: CommandInput) => validOperation(input.target.provider_id) && validId(input.provider_revision) ? request<Command>('/api/v1/commands', input, 'POST', true) : invalidProvider<Command>();
export const cancelCommand = (id: string) => validOperation(id) ? request<Command>(`/api/v1/commands/${id}/cancel`, undefined, 'POST', true) : invalidProvider<Command>();
export const deleteCommand = (id: string) => validOperation(id) ? request<void>(`/api/v1/commands/${id}`, undefined, 'DELETE', true) : invalidProvider<void>();
export const listRefreshSchedules = () => request<RefreshSchedule[]>('/api/v1/download-refresh/schedules', undefined, undefined, true);
export const saveRefreshSchedule = (input: RefreshScheduleInput) => validOperation(input.target.provider_id) && validId(input.provider_revision) && (input.revision === null || validId(input.revision)) ? request<RefreshSchedule>('/api/v1/download-refresh/schedules', input, 'PUT', true) : invalidProvider<RefreshSchedule>();
export const deleteRefreshSchedule = (input: RefreshScheduleDelete) => validOperation(input.target.provider_id) && validId(input.revision) ? request<void>('/api/v1/download-refresh/schedules', input, 'DELETE', true) : invalidProvider<void>();
export const getWorkspaceCounts = () =>
  request<import('./api.generated').WorkspaceCounts>('/api/v1/workspace-counts', undefined, undefined, true);

export function getQueueSnapshot(target:RefreshTarget, offset=0, filter: Pick<import('./api.generated').QueueQuery, 'q'|'sort'|'descending'> & { limit?: 25 | 100 } = {}) {
  if(!validOperation(target.provider_id))return invalidProvider<QueueSnapshot>();
  const params=new URLSearchParams({provider_id:target.provider_id,media_type:target.media_type,limit:String(filter.limit ?? 25),offset:String(offset)});
  if(filter.q)params.set('q',filter.q);
  if(filter.sort)params.set('sort',filter.sort);
  if(filter.descending!==undefined)params.set('descending',String(filter.descending));
  return request<QueueSnapshot>(`/api/v1/queue?${params}`, undefined, undefined, true);
}

export const clientControlActions: readonly ClientControlAction[] = ['pause', 'resume', 'mark_imported', 'remove_keep', 'remove_delete'];
export function validControlSource(receipt: string | null, source: Pick<QueueSnapshot, 'target' | 'provider_revision' | 'command_id'>) {
  return !!receipt && validOperation(receipt) && !!source.command_id && validOperation(source.command_id)
    && validOperation(source.target.provider_id) && validId(source.provider_revision)
    && (source.target.media_type === 'tv' || source.target.media_type === 'movies');
}
export async function controlDownload(receipt: string, input: ClientControlInput): Promise<Result<ClientControlResult>> {
  if (!validControlSource(receipt, input) || !clientControlActions.includes(input.action))
    return { ok: false, error: 'Invalid client action or download observation.' };
  const result = await request<ClientControlResult>(`/api/v1/queue/${receipt}/control`, input, 'POST', true);
  if (result.ok && (result.data?.action !== input.action || !['pending', 'confirmed', 'unknown', 'rejected'].includes(result.data.status)))
    return { ok: false, error: 'Could not verify the client acknowledgement.' };
  return result;
}

const validMetadataTarget = (target: MetadataRefreshTarget) => validId(target.media_type === 'tv' ? target.series_id : target.movie_id);
export const getSceneRefresh = (id: number) => validId(id)
  ? request<SceneRefreshSchedule>(`/api/v1/tv/scene-refresh/${id}`,undefined,undefined,true)
  : invalid<SceneRefreshSchedule>();
export const updateSceneRefresh = (id: number, input: SceneRefreshUpdate) =>
  validId(id) && validId(input.tvdb_id) && validOperation(input.revision)
  ? request<SceneRefreshSchedule>(`/api/v1/tv/scene-refresh/${id}`,input,'PUT',true)
  : invalid<SceneRefreshSchedule>();
export const listMetadataSchedules = () => request<MetadataRefreshSchedule[]>('/api/v1/metadata-refresh/schedules',undefined,undefined,true);
export const cancelMetadataPass = (id: string) => validOperation(id) ? request<string>(`/api/v1/metadata-refresh/schedules/${id}/cancel`,undefined,'POST',true) : invalidProvider<string>();
export const listMetadataCommands = (query: MetadataCommandQuery = {}) => {
  const params = new URLSearchParams({limit:String(query.limit ?? 25),offset:String(query.offset ?? 0)});
  if (query.media_type) params.set('media_type',query.media_type);
  if (query.series_id !== undefined) {if (!validId(query.series_id)) return invalidProvider<ApiPage<MetadataCommand>>(); params.set('series_id',String(query.series_id));}
  if (query.movie_id !== undefined) {if (!validId(query.movie_id)) return invalidProvider<ApiPage<MetadataCommand>>(); params.set('movie_id',String(query.movie_id));}
  if (query.status) params.set('status',query.status);
  return request<ApiPage<MetadataCommand>>(`/api/v1/metadata-refresh/commands?${params}`,undefined,undefined,true);
};
export const createMetadataCommand = (input: MetadataCommandInput) => validMetadataTarget(input.target) ? request<MetadataCommand>('/api/v1/metadata-refresh/commands',input,'POST',true) : invalidProvider<MetadataCommand>();
export const getMetadataCommand = (id: string) => validOperation(id) ? request<MetadataCommand>(`/api/v1/metadata-refresh/commands/${id}`,undefined,undefined,true) : invalidProvider<MetadataCommand>();
export const cancelMetadataCommand = (id: string) => validOperation(id) ? request<MetadataCommand>(`/api/v1/metadata-refresh/commands/${id}/cancel`,undefined,'POST',true) : invalidProvider<MetadataCommand>();
export const deleteMetadataCommand = (id: string) => validOperation(id) ? request<void>(`/api/v1/metadata-refresh/commands/${id}`,undefined,'DELETE',true) : invalidProvider<void>();

export const blocklistKey = (id:BlocklistIdentity) => 'receipt_id' in id ? id.receipt_id : `${id.application}:${id.fingerprint}:${id.source_id}`;
const validBlocklistIdentity = (id:BlocklistIdentity) => 'receipt_id' in id ? validOperation(id.receipt_id) : ['sonarr','radarr'].includes(id.application) && /^[a-f0-9]{64}$/.test(id.fingerprint) && validId(id.source_id);
const invalidBlocklist = <T>(): Promise<Result<T>> => Promise.resolve({ok:false,error:'Invalid blocklist identity or selection.'});
export const listBlocklist = (query:BlocklistQuery = {}) => {
  const params=new URLSearchParams({limit:String(query.limit??25),offset:String(query.offset??0)});
  for(const field of ['media_type','series_ids','movie_ids','protocols','q','sort','sort_direction'] as const) if(query[field]!==undefined) params.set(field,String(query[field]));
  return request<ApiPage<BlocklistEntry>>(`/api/v1/blocklist?${params}`,undefined,undefined,true);
};
export const deleteBlocklistEntry = (id:BlocklistIdentity) => validBlocklistIdentity(id) ? request<void>(`/api/v1/blocklist/${'receipt_id' in id ? `failures/${id.receipt_id}` : `${id.application}/${id.fingerprint}/${id.source_id}`}`,undefined,'DELETE',true) : invalidBlocklist<void>();
export const deleteBlocklistEntries = (input:BlocklistRemoval) => input.ids.length>0 && input.ids.length<=100 && input.ids.every(validBlocklistIdentity) && new Set(input.ids.map(blocklistKey)).size===input.ids.length ? request<void>('/api/v1/blocklist/bulk',input,'DELETE',true) : invalidBlocklist<void>();

export const listBlocklistClearCommands = (query:CommandQuery = {}) => {
  const params=new URLSearchParams({limit:String(query.limit??25),offset:String(query.offset??0)});
  if(query.media_type)params.set('media_type',query.media_type);
  if(query.status)params.set('status',query.status);
  return request<ApiPage<BlocklistClearCommand>>(`/api/v1/blocklist/clear-commands?${params}`,undefined,undefined,true);
};
export const createBlocklistClearCommand = (input:BlocklistClearInput) => request<BlocklistClearCommand>('/api/v1/blocklist/clear-commands',input,'POST',true);
export const getBlocklistClearCommand = (id:string) => validOperation(id)?request<BlocklistClearCommand>(`/api/v1/blocklist/clear-commands/${id}`,undefined,undefined,true):invalidBlocklist<BlocklistClearCommand>();
export const cancelBlocklistClearCommand = (id:string) => validOperation(id)?request<BlocklistClearCommand>(`/api/v1/blocklist/clear-commands/${id}/cancel`,undefined,'POST',true):invalidBlocklist<BlocklistClearCommand>();
export const deleteBlocklistClearCommand = (id:string) => validOperation(id)?request<void>(`/api/v1/blocklist/clear-commands/${id}`,undefined,'DELETE',true):invalidBlocklist<void>();

export const listQualityProfiles = (domain: MediaDomain, offset = 0) => request<QualityProfilePage>(`/api/v1/${domain}/quality-profiles?limit=50&offset=${offset}`, undefined, undefined, true);

export const getReleasePolicy = (domain: MediaDomain) => request<ReleasePolicy | null>(`/api/v1/release-policies/${domain}`, undefined, undefined, true);
export const saveReleasePolicy = (domain: MediaDomain, input: ReleasePolicy) => request<ReleasePolicy>(`/api/v1/release-policies/${domain}`, input, 'PUT', true);
export const searchReleases = (input: ReleaseSearchInput) => validId(input.target.id) && validOperation(input.provider_id) && validId(input.provider_revision) ? request<ReleaseSearchPage>('/api/v1/release-search', input, 'POST', true, 45_000) : invalidProvider<ReleaseSearchPage>();

function validClientSelection(input:Pick<RssTargetInput,'client_selection'|'client_id'|'client_revision'>):boolean {
  const selection=input.client_selection;
  if(selection===undefined)return validOperation(input.client_id??'')&&validId(input.client_revision??0);
  if(!selection||input.client_id!==undefined||input.client_revision!==undefined)return false;
  return selection.kind==='default'||(selection.kind==='explicit'&&validOperation(selection.provider_id)&&validId(selection.provider_revision));
}
const validRssTarget = (target:RssTargetInput) => validOperation(target.indexer_id) && validId(target.indexer_revision) && validClientSelection(target);
export const listRssCommands = (domain:MediaDomain, offset=0) => request<ApiPage<RssCommand>>(`/api/v1/rss/commands?media_type=${domain}&limit=25&offset=${offset}`,undefined,undefined,true);
export const createRssCommand = (input:RssInput) => validRssTarget(input.target)?request<RssCommand>('/api/v1/rss/commands',input,'POST',true):invalidProvider<RssCommand>();
export const cancelRssCommand = (id:string) => validOperation(id)?request<RssCommand>(`/api/v1/rss/commands/${id}/cancel`,undefined,'POST',true):invalidProvider<RssCommand>();
export const listRssCandidates = (domain:MediaDomain,offset=0) => request<ApiPage<RssCandidate>>(`/api/v1/rss/candidates?media_type=${domain}&limit=25&offset=${offset}`,undefined,undefined,true);
export const pendingQueue = (domain: MediaDomain, offset: number) =>
  request<ApiPage<RssCandidate>>(`/api/v1/rss/candidates?media_type=${domain}&status=pending&limit=25&offset=${offset}`, undefined, undefined, true);
export const queueFacts = (domain: MediaDomain, title: string) =>
  request<MovieParseResult | TvParseResult>(`/api/v1/${domain}/parse?${new URLSearchParams({title})}`, undefined, undefined, true);
export const removePending = (domain: MediaDomain, ids: string[], blocklist: boolean) =>
  request<number>(`/api/v1/${domain}/queue/remove-pending`, {ids, blocklist} satisfies PendingRemoval, 'POST', true);
export const removeExternal = (input: ExternalRemoval) =>
  request<ClientControlResult>('/api/v1/queue/remove', input, 'POST', true);
export function grabPending(domain: MediaDomain, ids: string[]): Promise<Result<number>> {
  if (!ids.length || ids.length > 100 || new Set(ids).size !== ids.length || !ids.every(validOperation)) {
    return Promise.resolve({ok:false, error:'Choose distinct pending releases.'});
  }
  const base = `/api/v1/${domain}/queue/grab`;
  return ids.length === 1 ? request<number>(`${base}/${ids[0]}`, undefined, 'POST', true)
    : request<number>(`${base}/bulk`, {ids}, 'POST', true);
}
/** Settle a submission that hrrdarr could not confirm. */
export const resolveUncertain = (id:string, action:UncertainAction) => validOperation(id) ? request<RssCandidate>(`/api/v1/rss/candidates/${id}/resolve`,{action},'POST',true) : invalidProvider<RssCandidate>();
export const getRssCandidate = (id:string) => validOperation(id) ? request<RssCandidate>(`/api/v1/rss/candidates/${id}`,undefined,undefined,true) : invalidProvider<RssCandidate>();
export const getDownloadProcessing = (id:string) => validOperation(id) ? request<DownloadProcessing>(`/api/v1/download-processing/${id}`,undefined,undefined,true) : invalidProvider<DownloadProcessing>();
export const listRssSchedules = () => request<RssSchedule[]>('/api/v1/rss/schedules',undefined,undefined,true);
export const saveRssSchedule = (input:RssScheduleInput) => validRssTarget(input.target)?request<RssSchedule>('/api/v1/rss/schedules',input,'POST',true):invalidProvider<RssSchedule>();

export const getProcessingPolicy = (provider:string,domain:MediaDomain) => validOperation(provider)?request<ProcessingPolicy>(`/api/v1/download-processing/policies/${provider}/${domain}`,undefined,undefined,true):invalidProvider<ProcessingPolicy>();
export const saveProcessingPolicy = (provider:string,domain:MediaDomain,input:ProcessingPolicyInput) => validOperation(provider)&&validId(input.provider_revision)?request<ProcessingPolicy>(`/api/v1/download-processing/policies/${provider}/${domain}`,input,'PUT',true):invalidProvider<ProcessingPolicy>();
export const listDownloadProcessing = (provider:string,domain:MediaDomain,offset=0) => validOperation(provider)?request<ApiPage<DownloadProcessing>>(`/api/v1/download-processing?provider_id=${provider}&media_type=${domain}&limit=25&offset=${offset}`,undefined,undefined,true):invalidProvider<ApiPage<DownloadProcessing>>();
export const processDownloads = (input:ProcessingInput) => validOperation(input.provider_id)&&validId(input.provider_revision)&&input.receipt_ids.length>0&&input.receipt_ids.length<=100&&input.receipt_ids.every(validOperation)?request<DownloadProcessing[]>('/api/v1/download-processing',input,'POST',true):invalidProvider<DownloadProcessing[]>();
export const cancelDownloadProcessing = (receipt:string) => validOperation(receipt)?request<DownloadProcessing>(`/api/v1/download-processing/${receipt}/cancel`,undefined,'POST',true):invalidProvider<DownloadProcessing>();

export const getTvNaming = () => request<TvNamingConfig>('/api/v1/tv/config/naming', undefined, undefined, true);
export const updateTvNaming = (input: TvNamingUpdate) => validId(input.revision) ? request<TvNamingConfig>('/api/v1/tv/config/naming', input, 'PUT', true) : invalidProvider<TvNamingConfig>();
export const getTvNamingExamples = (query: TvNamingExamplesQuery = {}) => {
  const params = new URLSearchParams();
  for (const field of ['rename_enabled','replace_illegal_characters','colon_replacement','custom_colon_replacement','standard_episode_format','daily_episode_format','anime_episode_format','series_folder_format','season_folder_format','specials_folder_format','multi_episode_style','multi_episode_draft'] as const) {
    if (query[field] != null) params.set(field, String(query[field]));
  }
  const qs = params.toString();
  return request<TvNamingExamples>(`/api/v1/tv/config/naming/examples${qs ? `?${qs}` : ''}`, undefined, undefined, true);
};
export const getMovieNaming = () => request<MovieNamingConfig>('/api/v1/movies/config/naming', undefined, undefined, true);
export const updateMovieNaming = (input: MovieNamingUpdate) => validId(input.revision) ? request<MovieNamingConfig>('/api/v1/movies/config/naming', input, 'PUT', true) : invalidProvider<MovieNamingConfig>();
export const getMovieNamingExamples = (query: MovieNamingExamplesQuery = {}) => {
  const params = new URLSearchParams();
  for (const field of ['rename_enabled','replace_illegal_characters','colon_replacement','custom_colon_replacement','standard_movie_format','movie_folder_format'] as const) {
    if (query[field] != null) params.set(field, String(query[field]));
  }
  const qs = params.toString();
  return request<MovieNamingExamples>(`/api/v1/movies/config/naming/examples${qs ? `?${qs}` : ''}`, undefined, undefined, true);
};

/** The folder the saved format gives a title; `folder` is null when there is no usable format. */
export const getTitleFolder = (domain: MediaDomain, title: string, year: number | null, externalId?: number) =>
  request<TitleFolder>(`/api/v1/${domain}/config/naming/title-folder?${new URLSearchParams({ title, ...(year === null ? {} : { year: String(year) }),
    ...(externalId ? { [domain === 'tv' ? 'tvdb_id' : 'tmdb_id']: String(externalId) } : {}) })}`, undefined, undefined, true);

export const listSearchCommands = (target:MediaTarget,offset=0) => validId(target.id) ? request<ApiPage<SearchCommand>>(`/api/v1/search/commands?target_type=${target.media_type}&target_id=${target.id}&limit=25&offset=${offset}`,undefined,undefined,true) : invalid<ApiPage<SearchCommand>>();
/** All search commands, newest first; `query` comes from `searchActivityQuery`. */
export const listAllSearchCommands = (query:string) => query.length <= 256 ? request<ApiPage<SearchCommand>>(`/api/v1/search/commands?${query}`,undefined,undefined,true) : Promise.resolve<Result<ApiPage<SearchCommand>>>({ok:false,error:'Invalid search command query.'});
export const getSearchCommand = (id:string) => validOperation(id) ? request<SearchCommand>(`/api/v1/search/commands/${id}`,undefined,undefined,true) : invalidProvider<SearchCommand>();
const validSearchIndexers = (input: SearchCommandInput) => {
  if (input.indexer_id !== undefined || input.indexer_revision !== undefined) {
    return input.indexers === undefined && validOperation(input.indexer_id ?? '') && validId(input.indexer_revision ?? 0);
  }
  if (input.indexers === undefined) return true;
  return Array.isArray(input.indexers) && input.indexers.length >= 1 && input.indexers.length <= 128
    && input.indexers.every(item => validOperation(item.indexer_id) && validId(item.indexer_revision));
};
export const createSearchCommand = (input:SearchCommandInput) => validOperation(input.request_id)&&validId(input.target.id)&&validSearchIndexers(input)&&validClientSelection(input) ? request<SearchCommand>('/api/v1/search/commands',input,'POST',true) : invalidProvider<SearchCommand>();
const tvGroups = '/api/v1/tv/search/groups';
export const listTvSearchGroups = (seriesId:number) => validId(seriesId)
  ? request<TvSearchGroup[]>(`${tvGroups}?series_id=${seriesId}`,undefined,undefined,true) : invalid<TvSearchGroup[]>();
export const startTvSearchGroup = (input:TvSearchGroupInput) => validOperation(input.request_id) && validId(input.series_id)
  && (input.season === undefined || Number.isInteger(input.season) && input.season >= 0 && input.season <= 65535)
  ? request<TvSearchGroup>(tvGroups,input,'POST',true) : invalid<TvSearchGroup>();
export const cancelTvSearchGroup = (id:string) => validOperation(id)
  ? request<TvSearchGroup>(`${tvGroups}/${id}/cancel`,{},'POST',true) : invalid<TvSearchGroup>();
export const cancelSearchCommand = (id:string) => validOperation(id) ? request<SearchCommand>(`/api/v1/search/commands/${id}/cancel`,{},'POST',true) : invalidProvider<SearchCommand>();
export const listSearchResults = (id:string,offset=0,limit=25) => validOperation(id) ? request<ApiPage<SearchResult>>(`/api/v1/search/commands/${id}/results?limit=${Math.max(1,Math.min(100,Math.trunc(limit)))}&offset=${offset}`,undefined,undefined,true) : invalidProvider<ApiPage<SearchResult>>();
export type { SearchGrabInput };
export const grabSearchResult = (id:string, input: SearchGrabInput = {}) => validOperation(id) ? request<RssCandidate>(`/api/v1/search/results/${id}/grab`,input,'POST',true) : invalidProvider<RssCandidate>();
export const deleteSearchCommand = (id:string) => validOperation(id) ? request<void>(`/api/v1/search/commands/${id}`,undefined,'DELETE',true) : invalidProvider<void>();

// Existing-library import wizard: point at a root folder, list its unmapped subfolders, match
// each to a metadata lookup result and create it (there is no bulk-create endpoint; each folder
// is one addLibrary call), then adopt on-disk files via a rescan command.
/** Root-folder page size; the backend accepts 1-100 and lists roots by ascending id. */
export const ROOT_FOLDER_PAGE_SIZE = 50;
export function listRootFolders(domain: MediaDomain, offset = 0, path?: string) {
  const query = new URLSearchParams({limit:String(ROOT_FOLDER_PAGE_SIZE),offset:String(offset)});
  if (path !== undefined) query.set('path',path);
  return request<ApiPage<RootFolder>>(`/api/v1/${domain}/root-folders?${query}`, undefined, undefined, true);
}
export const rootUsage = (domain: MediaDomain, path: string) =>
  request<RootUsage>(`/api/v1/${domain}/root-folders/usage?${new URLSearchParams({ path })}`, undefined, undefined, true);
export const deleteRootFolder = (domain: MediaDomain, id: number) => validId(id) ? request<void>(`/api/v1/${domain}/root-folders/${id}`, undefined, 'DELETE', true) : invalid<void>();
export const getRootFolder = (domain: MediaDomain, id: number) => validId(id) ? request<RootFolder>(`/api/v1/${domain}/root-folders/${id}`, undefined, undefined, true) : invalid<RootFolder>();
export const createRootFolder = (domain: MediaDomain, path: string) => path.trim().length > 0 && path.length <= 4096 ? request<RootFolder>(`/api/v1/${domain}/root-folders`, { path }, 'POST', true) : Promise.resolve<Result<RootFolder>>({ ok: false, error: 'Root folder path is required.' });
export const createRescanCommand = (domain: MediaDomain, targetId: number, priority: CommandPriority = 'normal') => validId(targetId) ? request<RescanBatch>(`/api/v1/${domain}/rescan-commands`, { target_id: targetId, priority }, 'POST', true) : invalid<RescanBatch>();
export const getRescanCommand = (domain: MediaDomain, id: string) => validOperation(id) ? request<RescanCommand>(`/api/v1/${domain}/rescan-commands/${id}`, undefined, undefined, true) : invalidProvider<RescanCommand>();

// Custom formats remain scoped to the selected library domain.
export const listCustomFormats = (domain: MediaDomain) => request<import('./api.generated').CustomFormat[]>(`/api/v1/${domain}/custom-formats`, undefined, undefined, true);
export const listLanguages = (domain: MediaDomain) => request<import('./api.generated').CustomFormatChoice[]>(`/api/v1/${domain}/languages`, undefined, undefined, true);
export const getCustomFormatSchema = (domain: MediaDomain) => request<import('./api.generated').CustomFormatSchema>(`/api/v1/${domain}/custom-formats/schema`, undefined, undefined, true);
export const createCustomFormat = (domain: MediaDomain, input: import('./api.generated').CustomFormatInput) => request<import('./api.generated').CustomFormat>(`/api/v1/${domain}/custom-formats`, input, 'POST', true);
export const updateCustomFormat = (domain: MediaDomain, id: number, input: import('./api.generated').CustomFormatUpdate) => validId(id) ? request<import('./api.generated').CustomFormat>(`/api/v1/${domain}/custom-formats/${id}`, input, 'PUT', true) : invalid<import('./api.generated').CustomFormat>();
export const deleteCustomFormat = (domain: MediaDomain, id: number) => validId(id) ? request<void>(`/api/v1/${domain}/custom-formats/${id}`, undefined, 'DELETE', true) : invalid<void>();
const validCustomFormatIds = (ids: number[]) =>
  Array.isArray(ids) && ids.length > 0 && ids.length <= 1024 && ids.every(validId) && new Set(ids).size === ids.length;
export const bulkUpdateCustomFormats = (domain: MediaDomain, input: import('./api.generated').CustomFormatBulkInput) =>
  validCustomFormatIds(input.ids) && typeof input.include_when_renaming === 'boolean'
    ? request<import('./api.generated').CustomFormat[]>(
        `/api/v1/${domain}/custom-formats/bulk`,
        { ids: [...input.ids], include_when_renaming: input.include_when_renaming },
        'PUT',
        true,
      )
    : invalid<import('./api.generated').CustomFormat[]>();
export const bulkDeleteCustomFormats = (domain: MediaDomain, ids: number[]) =>
  validCustomFormatIds(ids)
    ? request<void>(
        `/api/v1/${domain}/custom-formats/bulk`,
        { ids: [...ids] } satisfies import('./api.generated').CustomFormatBulkInput,
        'DELETE',
        true,
      )
    : invalid<void>();
export const getQualityProfile = (domain: MediaDomain, id: number) => validId(id) ? request<QualityProfile>(`/api/v1/${domain}/quality-profiles/${id}`, undefined, undefined, true) : invalid<QualityProfile>();
export const getQualityProfileSchema = (domain: MediaDomain) => request<QualityProfileInput>(`/api/v1/${domain}/quality-profiles/schema`, undefined, undefined, true);
export const listQualityDefinitions = (domain: MediaDomain) => request<QualityDefinition[]>(`/api/v1/${domain}/quality-definitions`, undefined, undefined, true);
export const createQualityProfile = (domain: MediaDomain, input: QualityProfileInput) => request<QualityProfile>(`/api/v1/${domain}/quality-profiles`, input, 'POST', true);
export const updateQualityProfile = (domain: MediaDomain, id: number, input: QualityProfileInput) => validId(id) ? request<QualityProfile>(`/api/v1/${domain}/quality-profiles/${id}`, input, 'PUT', true) : invalid<QualityProfile>();
export const deleteQualityProfile = (domain: MediaDomain, id: number, revision: string) => validId(id) && revision ? request<void>(`/api/v1/${domain}/quality-profiles/${id}?revision=${encodeURIComponent(revision)}`, undefined, 'DELETE', true) : invalid<void>();

export const getQualityDefinitionLimits = (domain: MediaDomain) => request<import('./api.generated').QualityDefinitionLimits>(`/api/v1/${domain}/quality-definitions/limits`, undefined, undefined, true);
export const getQualityDefinitionDefaults = (domain: MediaDomain) => request<QualityDefinition[]>(`/api/v1/${domain}/quality-definitions/defaults`, undefined, undefined, true);
export const updateQualityDefinitions = (domain: MediaDomain, input: import('./api.generated').QualityDefinitionUpdate[]) => request<QualityDefinition[]>(`/api/v1/${domain}/quality-definitions/bulk`, input, 'PUT', true);
export const resetQualityDefinitions = (domain: MediaDomain, resetTitles: boolean) => request<QualityDefinition[]>(`/api/v1/${domain}/quality-definitions/reset`, { reset_titles: resetTitles }, 'POST', true);

const tagPath = (domain: MediaDomain) => `/api/v1/${domain}/tags`;
export const listTags = (domain: MediaDomain) => request<Tag[]>(tagPath(domain), undefined, undefined, true);
export const listTagDetails = (domain: MediaDomain) => request<TagDetail[]>(`${tagPath(domain)}/detail`, undefined, undefined, true);
export const createTag = (domain: MediaDomain, label: string) => request<Tag>(tagPath(domain), {label}, 'POST', true);
export const renameTag = (domain: MediaDomain, id: number, label: string) => validId(id) ? request<Tag>(`${tagPath(domain)}/${id}`, {label}, 'PUT', true) : invalid<Tag>();
export const deleteTag = (domain: MediaDomain, id: number) => validId(id) ? request<void>(`${tagPath(domain)}/${id}`, undefined, 'DELETE', true) : invalid<void>();
export const getTagOwners = (domain: MediaDomain, id: number, offset = 0) => validId(id) && Number.isSafeInteger(offset) && offset >= 0 ? request<TagOwners>(`${tagPath(domain)}/${id}/owners?limit=25&offset=${offset}`, undefined, undefined, true) : invalid<TagOwners>();
export const assignLibraryTags = (domain: MediaDomain, ids: number[], tags: TagAssignment) => ids.length > 0 && ids.length <= 100 && ids.every(validId) && tags.ids.length <= 200 && tags.ids.every(validId) ? request<LibraryItem[]>(`${collection(domain)}/editor`, {ids,patch:{tags}}, 'PUT', true) : invalid<LibraryItem[]>();

const delayPath = (domain: MediaDomain) => `/api/v1/${domain}/delay-profiles`;
export const listDelayProfiles = (domain: MediaDomain) => request<import('./api.generated').DelayProfileCatalog>(delayPath(domain), undefined, undefined, true);
export const getDelayProfileSchema = (domain: MediaDomain) => request<import('./api.generated').DelayProfileInput>(`${delayPath(domain)}/schema`, undefined, undefined, true);
export const createDelayProfile = (domain: MediaDomain, input: import('./api.generated').DelayProfileWrite) => request<import('./api.generated').DelayProfileCatalog>(delayPath(domain), input, 'POST', true);
export const updateDelayProfile = (domain: MediaDomain, id: number, input: import('./api.generated').DelayProfileWrite) => validId(id) ? request<import('./api.generated').DelayProfileCatalog>(`${delayPath(domain)}/${id}`, input, 'PUT', true) : invalid<import('./api.generated').DelayProfileCatalog>();
export const deleteDelayProfile = (domain: MediaDomain, id: number, revision: number) => validId(id)&&validId(revision) ? request<import('./api.generated').DelayProfileCatalog>(`${delayPath(domain)}/${id}?revision=${revision}`, undefined, 'DELETE', true) : invalid<import('./api.generated').DelayProfileCatalog>();
export const reorderDelayProfiles = (domain: MediaDomain, input: import('./api.generated').DelayProfileReorder) => request<import('./api.generated').DelayProfileCatalog>(`${delayPath(domain)}/reorder`, input, 'PUT', true);
export type FileDateMode = ImportFileDate;
export type ExtendedImportPolicy = ImportPolicy;
export type ExtendedImportPolicyUpdate = ImportPolicyFullUpdate;
export const getImportPolicy = (domain: MediaDomain) => request<ExtendedImportPolicy>(`/api/v1/${domain}/import-policy`, undefined, undefined, true);
export const updateImportPolicy = (domain: MediaDomain, input: ExtendedImportPolicyUpdate) => request<ExtendedImportPolicy>(`/api/v1/${domain}/import-policy`, input, 'PUT', true);

export const getRevisionPolicy = (domain: MediaDomain) => request<import('./api.generated').RevisionPolicy>(`/api/v1/${domain}/revision-policy`, undefined, undefined, true);
export const updateRevisionPolicy = (domain: MediaDomain, input: import('./api.generated').RevisionPolicyUpdate) => request<import('./api.generated').RevisionPolicy>(`/api/v1/${domain}/revision-policy`, input, 'PUT', true);

const releaseProfilePath=(domain:MediaDomain)=>`/api/v1/${domain}/release-profiles`;
export const listReleaseProfiles=(domain:MediaDomain)=>request<import('./api.generated').ReleaseProfileCatalog>(releaseProfilePath(domain),undefined,undefined,true);
export const getReleaseProfileSchema=(domain:MediaDomain)=>request<import('./release-profile-draft').Input>(`${releaseProfilePath(domain)}/schema`,undefined,undefined,true);
export const createReleaseProfile=(domain:MediaDomain,input:import('./api.generated').ReleaseProfileWrite<import('./release-profile-draft').Input>)=>validId(input.revision)&&input.profile.indexers.every(r=>r.kind==='provider')?request<import('./api.generated').ReleaseProfileCatalog>(releaseProfilePath(domain),input,'POST',true):invalid<import('./api.generated').ReleaseProfileCatalog>();
export const updateReleaseProfile=(domain:MediaDomain,id:number,input:import('./api.generated').ReleaseProfileWrite<import('./release-profile-draft').Input>)=>validId(id)&&validId(input.revision)?request<import('./api.generated').ReleaseProfileCatalog>(`${releaseProfilePath(domain)}/${id}`,input,'PUT',true):invalid<import('./api.generated').ReleaseProfileCatalog>();
export const deleteReleaseProfile=(domain:MediaDomain,id:number,revision:number)=>validId(id)&&validId(revision)?request<import('./api.generated').ReleaseProfileCatalog>(`${releaseProfilePath(domain)}/${id}?revision=${revision}`,undefined,'DELETE',true):invalid<import('./api.generated').ReleaseProfileCatalog>();

import { isClientImplementation } from './provider-draft.ts';
// One readback boundary for settings which reconcile policies and schedules together.
export const getCompletedDownloadHandling = (media: MediaDomain) => request<import('./api.generated').CompletedDownloadHandling>(`/api/v1/${media}/completed-download-handling`,undefined,undefined,true);
export const saveCompletedDownloadHandling = (media: MediaDomain, input: import('./api.generated').CompletedDownloadHandlingUpdate) => validId(input.revision) ? request<import('./api.generated').CompletedDownloadHandling>(`/api/v1/${media}/completed-download-handling`,input,'PUT',true) : invalidProvider<import('./api.generated').CompletedDownloadHandling>();
export const inheritProcessingPolicy = (provider: string, media: MediaDomain, input: import('./api.generated').ProcessingPolicyReset) => validOperation(provider)&&validId(input.provider_revision)&&(input.revision===null||validId(input.revision)) ? request<ProcessingPolicy>(`/api/v1/download-processing/policies/${provider}/${media}/inherit`,input,'PUT',true) : invalidProvider<ProcessingPolicy>();
export const inheritRefreshSchedule = (input: import('./api.generated').RefreshScheduleReset) => validOperation(input.target.provider_id)&&validId(input.provider_revision)&&(input.revision===null||validId(input.revision)) ? request<RefreshSchedule>('/api/v1/download-refresh/schedules/inherit',input,'PUT',true) : invalidProvider<RefreshSchedule>();
export async function readDownloadHandling(providerId?: string): Promise<Result<{settings:Record<MediaDomain,import('./api.generated').CompletedDownloadHandling>;schedules:RefreshSchedule[];provider:Provider|null;policies:Partial<Record<MediaDomain,ProcessingPolicy>>}>> {
  const [tv,movies,schedules] = await Promise.all([getCompletedDownloadHandling('tv'),getCompletedDownloadHandling('movies'),listRefreshSchedules()]);
  if(!tv.ok)return tv;if(!movies.ok)return movies;if(!schedules.ok)return schedules;
  let provider:Provider|null=null;
  const policies:Partial<Record<MediaDomain,ProcessingPolicy>>={};
  if(providerId){
    const saved=await getProvider(providerId);
    if(!saved.ok && saved.status!==404)return saved;
    if(saved.ok){
      provider=saved.data;
      if(isClientImplementation(provider.settings.implementation))for(const media of ['tv','movies'] as const){
        if(!provider.settings[media])continue;
        const policy=await getProcessingPolicy(providerId,media);
        if(!policy.ok)return policy;
        policies[media]=policy.data;
      }
    }
  }
  return {ok:true,data:{settings:{tv:tv.data,movies:movies.data},schedules:schedules.data,provider,policies}};
}

// Native health is scoped by registry identity, never by a synthetic media ID.
import type { HealthScope, HealthSnapshot, HealthAdmission, HealthSelectionToken, HealthCommand, HealthTransitions } from './api.generated';
const healthScope = (scope:HealthScope) => ['all','tv','movies','system'].includes(scope);
const healthOffset = (value:number,max:number) => Number.isSafeInteger(value)&&value>=0&&value<=max;
const invalidHealth = <T>():Promise<Result<T>> => Promise.resolve({ok:false,error:'Invalid health scope, identifier or pagination.'});
export const getHealth = (scope:HealthScope='all',offset=0) => healthScope(scope)&&healthOffset(offset,127)?request<HealthSnapshot>(`/api/v1/health?${new URLSearchParams({scope,limit:'16',offset:String(offset)})}`,undefined,undefined,true):invalidHealth<HealthSnapshot>();
export type HealthRequestObservation = {epoch:string;checks:HealthSnapshot['checks']};
const healthIdentity = (value:HealthSnapshot['coverage']['identities'][number]) => `${value.scope}:${value.check_key}`;
async function readHealthPages(scope:HealthScope, first?:HealthSnapshot):Promise<Result<HealthSnapshot[]>> {
  const initial=first?{ok:true as const,data:first}:await getHealth(scope);
  if(!initial.ok)return initial;
  const start=initial.data;
  const incomplete=()=>({ok:false as const,error:'Requested check observations are incomplete or changed while reading; refresh again.'});
  if(!start || !Number.isInteger(start.total)||start.total<0||start.total>128||start.offset!==0||start.limit!==16||!Array.isArray(start.checks)||!Array.isArray(start.coverage?.identities)||typeof start.lifecycle?.epoch!=='string')return incomplete();
  const validIdentity=(key:HealthSnapshot['coverage']['identities'][number])=>
    !!key && healthScope(key.scope) && key.scope!=='all' && (scope==='all'||key.scope===scope) && typeof key.check_key==='string' && key.check_key.length>0;
  if(!start.coverage.identities.every(validIdentity))return incomplete();
  const registry=start.coverage.identities.map(healthIdentity);
  if(registry.length!==start.total||new Set(registry).size!==registry.length)return incomplete();
  const pages=await Promise.all(Array.from({length:Math.max(0,Math.ceil(start.total/16)-1)},(_,n)=>getHealth(scope,(n+1)*16)));
  const snapshots=[start];
  for(const [index,page] of pages.entries()){
    if(!page.ok)return page;
    const value=page.data;
    if(!value || !Array.isArray(value.checks)||!Array.isArray(value.coverage?.identities)||!value.coverage.identities.every(validIdentity)||value.lifecycle?.epoch!==start.lifecycle.epoch||value.total!==start.total||value.offset!==(index+1)*16||value.limit!==16||JSON.stringify(value.coverage.identities.map(healthIdentity))!==JSON.stringify(registry))return incomplete();
    snapshots.push(value);
  }
  for(const page of snapshots) {
    if(page.checks.length!==Math.min(page.limit,page.total-page.offset) ||
       page.checks.some((check,index)=>!validIdentity(check?.identity) ||
         healthIdentity(check.identity)!==registry[page.offset+index]))return incomplete();
  }
  return {ok:true,data:snapshots};
}
export async function getHealthRequestObservation(first?:HealthSnapshot):Promise<Result<HealthRequestObservation>> {
  const pages=await readHealthPages('all',first);
  if(!pages.ok)return pages;
  return {ok:true,data:{epoch:pages.data[0].lifecycle.epoch,checks:pages.data.flatMap(page=>page.checks)}};
}

// A summary spans the full scope, but issue rows belong to individual pages.
// Refuse a partial list if a worker changes the counts between reads.
export async function getHealthOverview(scope:HealthScope):Promise<Result<HealthSnapshot>> {
  const pages=await readHealthPages(scope);
  if(!pages.ok)return pages;
  const first=pages.data[0];
  const incomplete=()=>({ok:false as const,error:'Health issues changed or were incomplete. Refresh health to try again.'});
  const issues:HealthSnapshot['issues']=[];
  for(const page of pages.data) {
    if(!Array.isArray(page.issues) || page.summary?.total!==first.total ||
       page.summary.non_ok!==first.summary.non_ok || page.summary.failed!==first.summary.failed) return incomplete();
    const available=new Set(page.checks.map(check=>healthIdentity(check.identity)));
    for(const issue of page.issues) {
      if(!issue?.identity || !available.delete(healthIdentity(issue.identity))) return incomplete();
      issues.push(issue);
    }
  }
  const checks=pages.data.flatMap(page=>page.checks);
  if(issues.length!==first.summary.non_ok || checks.filter(check=>check.last_error!==null).length!==first.summary.failed) return incomplete();
  return {ok:true,data:{...first,issues,checks}};
}
export function healthRequestObserved(admission:HealthAdmission,observation:HealthRequestObservation|null,epoch:string):boolean {
  return !!observation&&observation.epoch===epoch&&admission.selection.every(token=>observation.checks.some(check=>healthIdentity(check.identity)===healthIdentity(token.identity)&&check.observed_generation!==null&&check.observed_generation>=token.generation&&check.observed_epoch===epoch&&check.evaluation==='current'&&!check.last_error));
}
/** Counts the checks of a request that still wait and those that never ran, and lists those that ended without a result. */
export function healthRequestProgress(admission:HealthAdmission,observation:HealthRequestObservation|null,epoch:string):{waiting:number;skipped:number;failed:HealthSelectionToken[]} {
  let waiting=0,skipped=0;
  const failed:HealthSelectionToken[]=[];
  for(const token of admission.selection) {
    if(healthRequestObserved({...admission,selection:[token]},observation,epoch))continue;
    const check=observation?.epoch===epoch?observation.checks.find(item=>healthIdentity(item.identity)===healthIdentity(token.identity)):undefined;
    // A retry keeps the pending bits, so an error without them is final for this request.
    if(check?.last_error&&check.pending_reasons===0)failed.push(token);
    // Nothing is pending and nothing went wrong: its run was cancelled, or gave up before this check.
    else if(check&&check.pending_reasons===0&&(check.observed_generation??-1)<token.generation)skipped++;
    else waiting++;
  }
  return {waiting,skipped,failed};
}
export const createHealthCommand = (scope:HealthScope) => healthScope(scope)?request<HealthAdmission>('/api/v1/health/commands',{scope,priority:'normal'},'POST',true):invalidHealth<HealthAdmission>();
export const listHealthCommands = (scope:HealthScope='all',offset=0,status:CommandStatus|''='') => {
  if(!healthScope(scope)||!healthOffset(offset,128)||!['','queued','running','retry_wait','succeeded','failed','cancelled'].includes(status))return invalidHealth<ApiPage<HealthCommand>>();
  const params=new URLSearchParams({scope,limit:'20',offset:String(offset)});if(status)params.set('status',status);
  return request<ApiPage<HealthCommand>>(`/api/v1/health/commands?${params}`,undefined,undefined,true);
};
export const getHealthCommand = (id:string) => validOperation(id)?request<HealthCommand>(`/api/v1/health/commands/${id}`,undefined,undefined,true):invalidHealth<HealthCommand>();
export const cancelHealthCommand = (id:string) => validOperation(id)?request<HealthCommand>(`/api/v1/health/commands/${id}/cancel`,undefined,'POST',true):invalidHealth<HealthCommand>();
// Native EventSource cannot send the installed session's proof. Use the
// same authenticated GET as the snapshot and keep credentials out of the URL.
export async function openHealthEvents(after:number,signal:AbortSignal):Promise<Result<Response>> {
  if(!healthOffset(after,Number.MAX_SAFE_INTEGER))return invalidHealth<Response>();
  const path='/api/v1/health/events?'+new URLSearchParams({after_sequence:String(after)});
  try {
    // The server closes each stream after 30s to recheck the session.
    return await fetchApi(path,{signal,headers:{Accept:'text/event-stream'},cache:'no-store',mode:'same-origin',redirect:'error'},45_000);
  } catch {
    return {ok:false,error:'Health event connection interrupted.'};
  }
}
export const getHealthTransitions = (after=0) => healthOffset(after,Number.MAX_SAFE_INTEGER)?request<HealthTransitions>(`/api/v1/health/transitions?${new URLSearchParams({after_sequence:String(after),limit:'16'})}`,undefined,undefined,true):invalidHealth<HealthTransitions>();

export const getMovieRenamePreview = (movieIds: number[]): Promise<Result<import('./api.generated').MovieRenamePreview>> => {
  if (!Array.isArray(movieIds) || movieIds.length === 0 || movieIds.length > 200 || new Set(movieIds).size !== movieIds.length || movieIds.some(id => !Number.isSafeInteger(id) || id <= 0)) {
    return Promise.resolve({ ok: false, error: 'Select up to 200 distinct movies with positive safe IDs.' });
  }
  const query = new URLSearchParams({ movie_ids: [...movieIds].sort((a, b) => a - b).join(',') });
  return request<import('./api.generated').MovieRenamePreview>(`/api/v1/movies/rename-preview?${query}`, undefined, undefined, true);
};

export const getHistory = (query: import('./api.generated').HistoryQuery = {}): Promise<Result<ApiPage<import('./api.generated').NamedHistoryEvent>>> => {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(query)) if (value !== undefined) params.set(key, String(value));
  const suffix = params.size ? `?${params}` : '';
  return request<ApiPage<import('./api.generated').NamedHistoryEvent>>(`/api/v1/history${suffix}`, undefined, undefined, true);
};
export const getHostSettings =(): Promise<Result<import('./api.generated').HostSettings>> =>
  request<import('./api.generated').HostSettings>('/api/v1/config/host', undefined, undefined, true);

import type { HostPreferences, HostWrite } from './api.generated';
import { hostWriteError, sameHostValues, validHostPreferences } from './general-settings.ts';
const preferencesPath = '/api/v1/config/host/preferences';

export async function getHostPreferences(): Promise<Result<HostPreferences>> {
  if (!canManageProcess()) return { ok: false, error: 'Administrator sign-in required.' };
  const result = await request<HostPreferences>(preferencesPath, undefined, undefined, true);
  return !result.ok || validHostPreferences(result.data)
    ? result : { ok: false, error: 'Could not verify the saved host settings.' };
}

export async function saveHostPreferences(input: HostWrite): Promise<Result<HostPreferences>> {
  if (!canManageProcess()) return { ok: false, error: 'Administrator sign-in required.' };
  const error = hostWriteError(input);
  if (error) return { ok: false, error };
  const result = await request<HostPreferences>(preferencesPath, input, 'PUT', true);
  return !result.ok || (validHostPreferences(result.data) && result.data.revision === input.revision + 1
    && sameHostValues(result.data.stored, input.stored))
    ? result : { ok: false, error: 'Could not verify the host settings change.' };
}

// File IDs are scoped by domain; owner-qualified readback is required after uncertain writes.
import type { ExtraFileList, FilePatch } from './api.generated';
export type FileScenePatch = FilePatch;
export type MediaFileResource = FileResource;
import { FILE_PAGE_SIZE, validFileIds, validFileResource, validateFileReadback } from './file-metadata-draft.ts';
const fileDomain = (domain: MediaDomain) => domain === 'tv' || domain === 'movies';
const invalidFiles = <T>(error = 'Invalid file request.'): Result<T> => ({ ok: false, error });
const filePageValid = (value: unknown): value is ApiPage<MediaFileResource> => {
  if (!value || typeof value !== 'object') return false;
  const page = value as ApiPage<MediaFileResource>;
  return Array.isArray(page.items) && page.items.length <= FILE_PAGE_SIZE && Number.isSafeInteger(page.total) && page.total >= 0 && page.limit === FILE_PAGE_SIZE && Number.isSafeInteger(page.offset) && page.offset >= 0 && page.offset <= 4294967295 && page.items.length === Math.min(FILE_PAGE_SIZE, Math.max(0, page.total - page.offset));
};
export async function listMediaFiles(domain: MediaDomain, ownerId: number, offset = 0): Promise<Result<ApiPage<MediaFileResource>>> {
  if (!fileDomain(domain) || !validId(ownerId) || !Number.isInteger(offset) || offset < 0 || offset > 4294967295) return invalidFiles();
  const query = new URLSearchParams({ [domain === 'tv' ? 'series_id' : 'movie_ids']: String(ownerId), limit: String(FILE_PAGE_SIZE), offset: String(offset) });
  const result = await request<ApiPage<MediaFileResource>>(`/api/v1/${domain}/files?${query}`, undefined, undefined, true);
  if (!result.ok) return result;
  if (!filePageValid(result.data) || result.data.offset !== offset) return invalidFiles('Invalid file page response.');
  if (result.data.items.length) {
    const checked = validateFileReadback(domain, ownerId, result.data.items.map(file => file?.id), result.data.items);
    if (!checked.ok) return checked;
  }
  return result;
}
export async function listExtraFiles(domain: MediaDomain, ownerId: number, fileId: number): Promise<Result<ExtraFileList>> {
  if (!fileDomain(domain) || !validId(ownerId) || !validId(fileId)) return invalidFiles();
  const result = await request<ExtraFileList>(`/api/v1/${domain}/files/${fileId}/extras`, undefined, undefined, true);
  if (!result.ok) return result;
  const list = result.data;
  if (!list || list.media_type !== domain || list.owner_id !== ownerId || list.file_id !== fileId ||
      !Array.isArray(list.items) || list.items.length > 10000 ||
      !list.items.every(item => item && ['subtitle','metadata','other'].includes(item.kind)
        && typeof item.relative_path === 'string' && item.relative_path.split('/').every(part => part && part !== '.' && part !== '..')
        && typeof item.extension === 'string' && /^\.[a-z0-9]+$/i.test(item.extension) && item.relative_path.endsWith(item.extension)
        && (item.size === null || (Number.isSafeInteger(item.size) && item.size >= 0))
        && Array.isArray(item.language_tags) && item.language_tags.every(tag => typeof tag === 'string' && /^(?:[a-z]{2,3}|zhtw)(?:-[a-z]{2})?$/.test(tag))) ||
      new Set(list.items.map(item => item.relative_path)).size !== list.items.length) {
    return invalidFiles('The extra files did not match this library item. Reload file metadata.');
  }
  return result;
}
export async function getMediaFile(domain: MediaDomain, fileId: number): Promise<Result<MediaFileResource>> {
  if (!fileDomain(domain) || !validId(fileId)) return invalidFiles();
  const result = await request<MediaFileResource>(`/api/v1/${domain}/files/${fileId}`, undefined, undefined, true);
  return !result.ok || (validFileResource(domain, result.data) && result.data.id === fileId) ? result : invalidFiles('Invalid file detail response.');
}
export async function updateMediaFile(domain: MediaDomain, fileId: number, patch: FileScenePatch): Promise<Result<MediaFileResource>> {
  if (!fileDomain(domain) || !validId(fileId) || !patch || !Object.keys(patch).length) return invalidFiles();
  const result = await request<MediaFileResource>(`/api/v1/${domain}/files/${fileId}`, patch, 'PUT', true);
  return !result.ok || (validFileResource(domain, result.data) && result.data.id === fileId) ? result : invalidFiles('Invalid file update response; read back before another write.');
}
export async function editMediaFiles(domain: MediaDomain, fileIds: number[], patch: FileScenePatch): Promise<Result<MediaFileResource[]>> {
  if (!fileDomain(domain) || !validFileIds(fileIds) || !patch || !Object.keys(patch).length) return invalidFiles();
  const ids = [...fileIds];
  const result = await request<MediaFileResource[]>(`/api/v1/${domain}/files/editor`, { ...patch, file_ids: ids }, 'PUT', true);
  if (!result.ok) return result;
  if (!Array.isArray(result.data) || result.data.length !== ids.length || new Set(result.data.map(file => file?.id)).size !== ids.length || result.data.some(file => !validFileResource(domain, file) || !ids.includes(file.id))) return invalidFiles('Invalid file editor response; read back every attempted file before another write.');
  return result;
}
export async function readMediaFiles(domain: MediaDomain, ownerId: number, fileIds: number[]): Promise<Result<MediaFileResource[]>> {
  if (!fileDomain(domain) || !validId(ownerId) || !validFileIds(fileIds)) return invalidFiles();
  // Snapshot the selection before awaiting; callers may change their local selection.
  const ids = [...fileIds];
  const query = new URLSearchParams({ file_ids: ids.join(','), limit: String(FILE_PAGE_SIZE), offset: '0' });
  const result = await request<ApiPage<MediaFileResource>>(`/api/v1/${domain}/files?${query}`, undefined, undefined, true);
  if (!result.ok) return result;
  if (!filePageValid(result.data) || result.data.offset !== 0 || result.data.total !== ids.length) return invalidFiles('Readback did not return the complete attempted selection.');
  return validateFileReadback(domain, ownerId, ids, result.data.items);
}

export type { SeriesFileDeleteCommandInput, SeriesFileDeleteCommand };
import type { SeriesFileDeleteBatchInput } from './api.generated';
export const queueSeriesFileDeletion = (input: SeriesFileDeleteBatchInput) => {
  const ids = input.series_ids;
  return ids.length > 0 && ids.length <= 200 && ids.every(validId) && new Set(ids).size === ids.length
    ? request<SeriesFileDeleteCommand[]>('/api/v1/tv/series-file-delete-commands', input, 'POST', true)
    : Promise.resolve(invalidFiles<SeriesFileDeleteCommand[]>('Select 1 to 200 distinct series.'));
};
export const createSeriesFileDeleteCommand = (input: SeriesFileDeleteCommandInput) =>
  validId(input.series_id)
    ? request<SeriesFileDeleteCommand>('/api/v1/tv/series-file-delete-commands', input, 'POST', true)
    : Promise.resolve(invalidFiles<SeriesFileDeleteCommand>('Invalid series ID.'));
export const getSeriesFileDeleteCommand = (id: string) =>
  validOperation(id)
    ? request<SeriesFileDeleteCommand>(`/api/v1/tv/series-file-delete-commands/${id}`, undefined, undefined, true)
    : Promise.resolve(invalidFiles<SeriesFileDeleteCommand>('Invalid command ID.'));

// Recycle bin settings, explicit file deletion and CleanUpRecycleBin. Deletion always carries the
// mode the user confirmed; the server refuses it when current settings disagree.
import type { RecycleBinSettings, RecycleBinSettingsUpdate, FileDeletion, FileDeletionBatch, FileDeletionMode, RecycleBinCleanupCommand } from './api.generated';
import { MAX_DELETE_FILES } from './recycle-bin-draft.ts';
/** Same-device recycling is one rename; a cross-device copy is bounded server-side at 30 minutes. */
const FILE_DELETE_TIMEOUT_MS = 31 * 60 * 1000;
export const getRecycleBin = (domain: MediaDomain) => fileDomain(domain) ? request<RecycleBinSettings>(`/api/v1/${domain}/recycle-bin`, undefined, undefined, true) : Promise.resolve(invalidFiles<RecycleBinSettings>());
export const updateRecycleBin = (domain: MediaDomain, input: RecycleBinSettingsUpdate) => fileDomain(domain) ? request<RecycleBinSettings>(`/api/v1/${domain}/recycle-bin`, input, 'PUT', true) : Promise.resolve(invalidFiles<RecycleBinSettings>());
export async function deleteMediaFile(domain: MediaDomain, fileId: number, mode: FileDeletionMode): Promise<Result<FileDeletion>> {
  if (!fileDomain(domain) || !validId(fileId) || (mode !== 'recycle' && mode !== 'permanent')) return invalidFiles();
  const result = await request<FileDeletion>(`/api/v1/${domain}/files/${fileId}`, { mode }, 'DELETE', true, FILE_DELETE_TIMEOUT_MS);
  return !result.ok || (result.data?.file_id === fileId && result.data.media_type === domain) ? result : invalidFiles('Invalid deletion response; reload the file list.');
}
export async function deleteMediaFiles(domain: MediaDomain, fileIds: number[], mode: FileDeletionMode): Promise<Result<FileDeletionBatch>> {
  if (!fileDomain(domain) || !validFileIds(fileIds, MAX_DELETE_FILES) || (mode !== 'recycle' && mode !== 'permanent')) return invalidFiles();
  const ids = [...fileIds];
  // The server recycles the batch one file at a time, each copy bounded separately.
  const result = await request<FileDeletionBatch>(`/api/v1/${domain}/files/bulk`, { file_ids: ids, mode }, 'DELETE', true, FILE_DELETE_TIMEOUT_MS * ids.length);
  if (!result.ok) return result;
  const deleted = result.data?.deletions;
  return Array.isArray(deleted) && deleted.length === ids.length && deleted.every((d, i) => d?.file_id === ids[i] && d.media_type === domain) ? result : invalidFiles('Invalid bulk deletion response; reload the file list.');
}
export const listRecycleBinCleanups = (domain: MediaDomain, limit = 5) => fileDomain(domain) && Number.isInteger(limit) && limit >= 1 && limit <= 100
  ? request<ApiPage<RecycleBinCleanupCommand>>(`/api/v1/recycle-bin/cleanup-commands?${new URLSearchParams({ media_type: domain, limit: String(limit) })}`, undefined, undefined, true)
  : Promise.resolve(invalidFiles<ApiPage<RecycleBinCleanupCommand>>());
export const createRecycleBinCleanup = (domain: MediaDomain) => fileDomain(domain) ? request<RecycleBinCleanupCommand>('/api/v1/recycle-bin/cleanup-commands', { target: { media_type: domain }, priority: 'high' }, 'POST', true) : Promise.resolve(invalidFiles<RecycleBinCleanupCommand>());
export const getRecycleBinCleanup = (id: string) => validOperation(id) ? request<RecycleBinCleanupCommand>(`/api/v1/recycle-bin/cleanup-commands/${id}`, undefined, undefined, true) : Promise.resolve(invalidFiles<RecycleBinCleanupCommand>());

// Wanted lists are read-only GETs; searches admit durable commands and are never retried
// automatically. A lost response is reconciled by resending the SAME request (exact replay).
export const listWanted = <T extends TvWantedItem | MovieWantedItem>(domain: MediaDomain, kind: WantedKind, query: string) =>
  (domain === 'tv' || domain === 'movies') && (kind === 'missing' || kind === 'cutoff')
    ? request<WantedPage<T>>(`/api/v1/${domain}/wanted/${kind}${query ? `?${query}` : ''}`, undefined, undefined, true)
    : Promise.resolve<Result<WantedPage<T>>>({ ok: false, error: 'Unknown Wanted list.' });
function validWantedSelection(domain: MediaDomain, { selection }: WantedSearchInput) {
  switch (selection.kind) {
    case 'all': return true;
    case 'ids': return selection.ids.length >= 1 && selection.ids.length <= 1024 && selection.ids.every(validId);
    case 'series': return domain === 'tv' && validId(selection.series_id);
    case 'season': return domain === 'tv' && validId(selection.series_id) && Number.isInteger(selection.season) && selection.season >= 0 && selection.season <= 65535;
    default: return false;
  }
}
export function getWantedProgress(domain: MediaDomain, id: string) {
  return validOperation(id) && (domain === 'tv' || domain === 'movies')
    ? request<import('./api.generated').WantedProgress>(`/api/v1/${domain}/wanted/search/${id}`, undefined, undefined, true)
    : Promise.resolve<Result<import('./api.generated').WantedProgress>>({ ok: false, error: 'Invalid Wanted request ID.' });
}
export const createWantedSearch = (domain: MediaDomain, input: WantedSearchInput) =>
  (domain === 'tv' || domain === 'movies') && validOperation(input.request_id)
    && ((input.indexer_id === undefined && input.indexer_revision === undefined)
      || (input.indexer_id !== undefined && input.indexer_revision !== undefined && validOperation(input.indexer_id) && validId(input.indexer_revision)))
    && (input.client_selection === undefined || validClientSelection({ client_selection: input.client_selection }))
    && validWantedSelection(domain, input)
    ? request<WantedSearchReceipt>(`/api/v1/${domain}/wanted/search`, input, 'POST', true)
    : Promise.resolve<Result<WantedSearchReceipt>>({ ok: false, error: 'Invalid Wanted search request.' });
export const EPISODE_MONITOR_BATCH_SIZE = 100;
const validMonitorIds = (ids: number[]) =>
  ids.length >= 1 && ids.length <= EPISODE_MONITOR_BATCH_SIZE && ids.every(validId) && new Set(ids).size === ids.length;
export const monitorEpisodes = (ids: number[], monitored: boolean) => validMonitorIds(ids)
  ? request<Episode[]>('/api/v1/episodes/monitor', { episode_ids: ids, monitored }, 'PUT', true) : invalid<Episode[]>();
export const monitorMovies = (ids: number[], monitored: boolean) => validMonitorIds(ids)
  ? request<LibraryItem[]>('/api/v1/movies/editor', { ids, patch: { monitored } }, 'PUT', true) : invalid<LibraryItem[]>();

// Calendar reads are bounded GETs; the query string is built by calendar-view helpers.
export const listCalendar = <T extends TvCalendarEntry | MovieCalendarEntry>(domain: MediaDomain, query: string) =>
  (domain === 'tv' || domain === 'movies') && query.length > 0 && query.length <= 4096
    ? request<CalendarPage<T>>(`/api/v1/${domain}/calendar?${query}`, undefined, undefined, true)
    : Promise.resolve<Result<CalendarPage<T>>>({ ok: false, error: 'Invalid calendar request.' });

// AutoTagging rules (per media domain) and movie collections; native errors carry status/code.
const autoTagPath = (domain: MediaDomain) => `/api/v1/${domain}/autotagging`;
export const previewAutoTagReapply = (domain: MediaDomain) =>
  send<import('./api.generated').AutoTagPreview>(`${autoTagPath(domain)}/reapply`, {cache:'no-store'}, undefined, true, REQUEST_TIMEOUT_MS);
export const reapplyAutoTags = (domain: MediaDomain, batch: import('./api.generated').AutoTagReapply) =>
  request<import('./api.generated').AutoTagProgress>(`${autoTagPath(domain)}/reapply`, batch, 'POST', true);
export const listAutoTags = (domain: MediaDomain) => request<import('./api.generated').AutoTag[]>(autoTagPath(domain), undefined, undefined, true);
export const getAutoTagSchema = (domain: MediaDomain) => request<import('./api.generated').AutoTagSchemaEntry[]>(`${autoTagPath(domain)}/schema`, undefined, undefined, true);
export const createAutoTag = (domain: MediaDomain, input: import('./api.generated').AutoTagInput) => request<import('./api.generated').AutoTag>(autoTagPath(domain), input, 'POST', true);
export const updateAutoTag = (domain: MediaDomain, id: number, input: import('./api.generated').AutoTagUpdate) => validId(id) ? request<import('./api.generated').AutoTag>(`${autoTagPath(domain)}/${id}`, input, 'PUT', true) : invalid<import('./api.generated').AutoTag>();
export const deleteAutoTag = (domain: MediaDomain, id: number) => validId(id) ? request<void>(`${autoTagPath(domain)}/${id}`, undefined, 'DELETE', true) : invalid<void>();

const COLLECTIONS = '/api/v1/movies/collections';
export const listCollections = (query: import('./api.generated').CollectionQuery = {}) => {
  const params = new URLSearchParams();
  if (query.limit !== undefined) params.set('limit', String(query.limit));
  if (query.offset !== undefined) params.set('offset', String(query.offset));
  if (query.monitored !== undefined) params.set('monitored', String(query.monitored));
  if (query.filter && query.filter !== 'all') params.set('filter', query.filter);
  if (query.sort && query.sort !== 'title') params.set('sort', query.sort);
  if (query.descending) params.set('descending', 'true');
  if (query.q) params.set('q', query.q);
  const text = params.toString();
  return request<ApiPage<import('./api.generated').MovieCollection>>(text ? `${COLLECTIONS}?${text}` : COLLECTIONS, undefined, undefined, true);
};
export const getCollection = (id: number) => validId(id) ? request<import('./api.generated').MovieCollection>(`${COLLECTIONS}/${id}`, undefined, undefined, true) : invalid<import('./api.generated').MovieCollection>();
export const updateCollection = (id: number, patch: import('./api.generated').CollectionPatch) => validId(id) ? request<import('./api.generated').MovieCollection>(`${COLLECTIONS}/${id}`, patch, 'PUT', true) : invalid<import('./api.generated').MovieCollection>();
export const bulkUpdateCollections = (ids: number[], patch: import('./api.generated').CollectionPatch) => ids.length > 0 && ids.length <= 200 && ids.every(validId) ? request<import('./api.generated').MovieCollection[]>(COLLECTIONS, { ids, patch }, 'PUT', true) : invalid<import('./api.generated').MovieCollection[]>();
export const startCollectionRefresh = (collection_id?: number) => request<import('./api.generated').CollectionRefreshCommand>(`${COLLECTIONS}/refresh-commands`, {collection_id} satisfies import('./api.generated').CollectionRefreshInput, 'POST', true);
export const getCollectionRefresh = (id: string) => request<import('./api.generated').CollectionRefreshCommand>(`${COLLECTIONS}/refresh-commands/${encodeURIComponent(id)}`, undefined, undefined, true);
export const listCollectionRefreshes = (limit = 5) => request<ApiPage<import('./api.generated').CollectionRefreshCommand>>(`${COLLECTIONS}/refresh-commands?limit=${limit}`, undefined, undefined, true);
// ---- rename (cmd.011/cmd.012, api.044) ------------------------------------------------------
import type { TvRenamePreview, FolderRenamePreview, RenameInput, RenameCommand, RenameCommandDetail } from './api.generated';
const posId = (id: number) => Number.isSafeInteger(id) && id > 0;
const idList = (ids: number[], max: number) => Array.isArray(ids) && ids.length > 0 && ids.length <= max && new Set(ids).size === ids.length && ids.every(posId);
const invalidRename = <T>(error = 'Invalid rename request.'): Result<T> => ({ ok: false, error });
export const getTvRenamePreview = (seriesId: number, season?: number): Promise<Result<TvRenamePreview>> => {
  if (!posId(seriesId) || (season !== undefined && !(Number.isSafeInteger(season) && season >= 0))) return Promise.resolve(invalidRename('Select one series with a positive safe ID.'));
  const query = new URLSearchParams({ series_id: String(seriesId), ...(season === undefined ? {} : { season: String(season) }) });
  return request<TvRenamePreview>(`/api/v1/tv/rename-preview?${query}`, undefined, undefined, true);
};
export const getFolderRenamePreview = (media: MediaDomain, ids: number[]): Promise<Result<FolderRenamePreview>> => {
  if (!idList(ids, 50)) return Promise.resolve(invalidRename('Select up to 50 distinct positive IDs.'));
  const key = media === 'tv' ? 'series_ids' : 'movie_ids';
  const query = new URLSearchParams({ [key]: [...ids].sort((a, b) => a - b).join(',') });
  return request<FolderRenamePreview>(`/api/v1/${media}/rename-folder-preview?${query}`, undefined, undefined, true);
};
export const createRenameCommand = (input: RenameInput): Promise<Result<RenameCommand>> => {
  const t = input?.target;
  const tv = t?.media_type === 'tv';
  const owners = tv ? t.series_ids : t?.movie_ids;
  const files = input?.name === 'rename_files';
  if (!t || !['tv', 'movies'].includes(t.media_type) || !idList(owners ?? [], files ? 1 : 50) || (files ? !idList(t.file_ids, 200) : t.file_ids.length !== 0) || (tv ? t.movie_ids.length : t.series_ids.length) !== 0)
    return Promise.resolve(invalidRename());
  return request<RenameCommand>('/api/v1/rename/commands', input, 'POST', true);
};
export const getRenameCommand = (id: string): Promise<Result<RenameCommandDetail>> => validOperation(id) ? request<RenameCommandDetail>(`/api/v1/rename/commands/${id}`, undefined, undefined, true) : Promise.resolve(invalidRename('Invalid command ID.'));
export const cancelRenameCommand = (id: string): Promise<Result<RenameCommand>> => validOperation(id) ? request<RenameCommand>(`/api/v1/rename/commands/${id}/cancel`, undefined, 'POST', true) : Promise.resolve(invalidRename('Invalid command ID.'));
// Notifications (Connect): registry, schema-driven forms, test and delivery journal.
import type { NotificationList, NotificationImplementationList, Notification, NotificationInput, NotificationTestInput, NotificationTestResult, NotificationTestAllResult, NotificationDeliveryList } from './api.generated';
export const validUuid = (id: string) => /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(id);
const badUuid = <T>(): Promise<Result<T>> => Promise.resolve({ ok: false, error: 'Notification ID must be a UUID.' });
export const listNotifications = () => request<NotificationList>('/api/v1/notifications', undefined, undefined, true);
export const getNotificationSchema = () => request<NotificationImplementationList>('/api/v1/notifications/schema', undefined, undefined, true);
export const createNotification = (input: NotificationInput) => request<Notification>('/api/v1/notifications', input, 'POST', true);
export const updateNotification = (id: string, input: NotificationInput) => validUuid(id) ? request<Notification>(`/api/v1/notifications/${id}`, input, 'PUT', true) : badUuid<Notification>();
export const deleteNotification = (id: string) => validUuid(id) ? request<void>(`/api/v1/notifications/${id}`, undefined, 'DELETE', true) : badUuid<void>();
export const testNotificationDraft = (input: NotificationTestInput) => request<NotificationTestResult>('/api/v1/notifications/test', input, 'POST', true, 60_000);
export const testSavedNotification = (id: string) => validUuid(id) ? request<NotificationTestResult>(`/api/v1/notifications/${id}/test`, undefined, 'POST', true, 60_000) : badUuid<NotificationTestResult>();
export const testAllNotifications = () => request<NotificationTestAllResult>('/api/v1/notifications/testall', {}, 'POST', true, 120_000);
export const listNotificationDeliveries = (limit = 20) => Number.isInteger(limit) && limit >= 1 && limit <= 200
  ? request<NotificationDeliveryList>(`/api/v1/notifications/deliveries?limit=${limit}`, undefined, undefined, true)
  : Promise.resolve<Result<NotificationDeliveryList>>({ ok: false, error: 'Limit must be 1 to 200.' });

// Import lists: schema-driven forms, test, sync runs, per-list items and exclusions.
import type { ImportList, ImportListInput, ImportListCollection, ImportListImplementationCollection, ImportListTestInput, ImportListTestResult, ImportListRun, ImportListRunCollection, ImportListSyncAll, ImportListItemPage, ImportListExclusion, ImportListExclusionInput, ImportListExclusionPage, ImportListBulkEdit, ImportListRef } from './api.generated';
export const IMPORT_LIST_ITEM_STATES = ['pending', 'added', 'existing', 'excluded', 'unresolved', 'failed'] as const;
export const IMPORT_LIST_MAX_BULK_DELETE = 500;
const IL = '/api/v1/importlist';
const badListId = <T>(): Promise<Result<T>> => Promise.resolve({ ok: false, error: 'Import list ID must be a UUID.' });
const badIlArg = <T>(error: string): Promise<Result<T>> => Promise.resolve({ ok: false, error });
const ilPage = (limit: number, offset: number, max: number) => Number.isInteger(limit) && limit >= 1 && limit <= max && Number.isInteger(offset) && offset >= 0 && offset <= 1_000_000;
import type { CleanupPolicyInput, CleanupPreview, CleanupRequest, CleanupStatus } from './api.generated';
const cleanupPath = (list: ImportList) =>
  `/api/v1/${list.media_type}/import-lists/${encodeURIComponent(list.id)}/cleanup`;
export const readListCleanup = (list: ImportList) => validUuid(list.id)
  ? request<CleanupStatus>(cleanupPath(list), undefined, undefined, true) : badListId<CleanupStatus>();
export const previewListCleanup = (list: ImportList, policy: CleanupRequest) => validUuid(list.id)
  ? request<CleanupPreview>(cleanupPath(list) + '/preview', policy, 'POST', true) : badListId<CleanupPreview>();
export const setListCleanup = (list: ImportList, input: CleanupPolicyInput) => validUuid(list.id)
  ? request<CleanupStatus>(cleanupPath(list), input, 'PUT', true) : badListId<CleanupStatus>();
export const listImportLists = () => request<ImportListCollection>(IL, undefined, undefined, true);
export const getImportListSchema = () => request<ImportListImplementationCollection>(`${IL}/schema`, undefined, undefined, true);
export const createImportList = (input: ImportListInput) => request<ImportList>(IL, input, 'POST', true);
export const updateImportList = (id: string, input: ImportListInput) => validUuid(id) ? request<ImportList>(`${IL}/${id}`, input, 'PUT', true) : badListId<ImportList>();
export const deleteImportList = (id: string) => validUuid(id) ? request<void>(`${IL}/${id}`, undefined, 'DELETE', true) : badListId<void>();
export const testImportListDraft = (input: ImportListTestInput) => input.existing_id !== undefined && !validUuid(input.existing_id) ? badListId<ImportListTestResult>() : request<ImportListTestResult>(`${IL}/test`, input, 'POST', true, 60_000);
export type PeerChoices = Record<string, {name: string; value: string | number}[]>;
export const loadPeerChoices = (input: ImportListTestInput) => request<PeerChoices>(`${IL}/peer-choices`, input, 'POST', true, 35_000);
export const testSavedImportList = (id: string) => validUuid(id) ? request<ImportListTestResult>(`${IL}/${id}/test`, undefined, 'POST', true, 60_000) : badListId<ImportListTestResult>();
export const syncImportList = (id: string) => validUuid(id) ? request<ImportListRun>(`${IL}/${id}/sync`, undefined, 'POST', true, 60_000) : badListId<ImportListRun>();
export const syncAllImportLists = () => request<ImportListSyncAll>(`${IL}/sync`, undefined, 'POST', true, 60_000);
/** Re-queues a run that stopped after repeated interruptions, from its retained snapshot. */
export const resumeImportListRun = (id: string, runId: string) => validUuid(id) && validUuid(runId) ? request<ImportListRun>(`${IL}/${id}/runs/${runId}/resume`, undefined, 'POST', true, 60_000) : badListId<ImportListRun>();
export const listImportListRuns = (id: string, limit = 10) => !validUuid(id) ? badListId<ImportListRunCollection>()
  : Number.isInteger(limit) && limit >= 1 && limit <= 32 ? request<ImportListRunCollection>(`${IL}/${id}/runs?limit=${limit}`, undefined, undefined, true)
  : badIlArg<ImportListRunCollection>('Limit must be 1 to 32.');
export const listImportListItems = (id: string, query: { state?: string; limit?: number; offset?: number } = {}) => {
  const { state, limit = 50, offset = 0 } = query;
  if (!validUuid(id)) return badListId<ImportListItemPage>();
  if (state !== undefined && !(IMPORT_LIST_ITEM_STATES as readonly string[]).includes(state)) return badIlArg<ImportListItemPage>('Unknown item state.');
  if (!ilPage(limit, offset, 500)) return badIlArg<ImportListItemPage>('Limit must be 1 to 500 and offset a non-negative integer.');
  const params = new URLSearchParams();
  if (state !== undefined) params.set('state', state);
  params.set('limit', String(limit)); params.set('offset', String(offset));
  return request<ImportListItemPage>(`${IL}/${id}/items?${params}`, undefined, undefined, true);
};
export const listImportListExclusions = (query: { media_type?: MediaDomain; limit?: number; offset?: number } = {}) => {
  const { media_type, limit = 50, offset = 0 } = query;
  if (media_type !== undefined && media_type !== 'tv' && media_type !== 'movies') return badIlArg<ImportListExclusionPage>('Unknown media type.');
  if (!ilPage(limit, offset, 500)) return badIlArg<ImportListExclusionPage>('Limit must be 1 to 500 and offset a non-negative integer.');
  const params = new URLSearchParams();
  if (media_type !== undefined) params.set('media_type', media_type);
  params.set('limit', String(limit)); params.set('offset', String(offset));
  return request<ImportListExclusionPage>(`${IL}/exclusions?${params}`, undefined, undefined, true);
};
export const addImportListExclusion = (input: ImportListExclusionInput) => request<ImportListExclusion>(`${IL}/exclusions`, input, 'POST', true);
export const deleteImportListExclusion = (id: number) => validId(id) ? request<void>(`${IL}/exclusions/${id}`, undefined, 'DELETE', true) : invalid<void>();
// Bulk edit/delete (api.014): every named list changes at the revision it was read, or none does.
export const IMPORT_LIST_MAX_BULK = 64;
const validRefs = (lists: ImportListRef[]) => Array.isArray(lists) && lists.length >= 1 && lists.length <= IMPORT_LIST_MAX_BULK
  && lists.every(l => typeof l?.id === 'string' && validUuid(l.id) && Number.isSafeInteger(l.revision) && l.revision >= 1)
  && new Set(lists.map(l => l.id.toLowerCase())).size === lists.length;
const badRefs = <T>() => badIlArg<T>(`Choose 1 to ${IMPORT_LIST_MAX_BULK} distinct import lists.`);
export const bulkEditImportLists = (edit: ImportListBulkEdit) => validRefs(edit?.lists)
  ? request<ImportListCollection>(`${IL}/bulk`, edit, 'PUT', true) : badRefs<ImportListCollection>();
export const bulkDeleteImportLists = (lists: ImportListRef[]) => validRefs(lists)
  ? request<void>(`${IL}/bulk`, { lists }, 'DELETE', true) : badRefs<void>();
export const bulkDeleteImportListExclusions = (ids: number[]) => Array.isArray(ids) && ids.length >= 1 && ids.length <= IMPORT_LIST_MAX_BULK_DELETE && ids.every(validId) && new Set(ids).size === ids.length
  ? request<void>(`${IL}/exclusions/bulk`, { ids }, 'DELETE', true)
  : badIlArg<void>(`Choose 1 to ${IMPORT_LIST_MAX_BULK_DELETE} distinct exclusions.`);
// Account grants (Trakt, Plex, Simkl, MyAnimeList): status and cancel/disconnect are local; start,
// poll and complete may contact the service, and the server paces polls to the interval it asked for.
import type { ImportListAuthorization } from './api.generated';
const AUTHORIZATION_TIMEOUT_MS = 30_000;
export type TmdbListChoice = { id: number; name: string; item_count: number };
export const loadTmdbLists = (account_id: string, access_token: string) =>
  request<TmdbListChoice[]>(`${IL}/tmdb/lists`, { account_id, access_token }, 'POST', true, 100_000);
export const startTmdbGrant = (app_token?: string) =>
  request<string>(`${IL}/tmdb/request`, app_token ? { app_token } : {}, 'POST', true, AUTHORIZATION_TIMEOUT_MS);
export const createTmdbList = (app_token: string | undefined, request_token: string, draft: ImportListInput) =>
  request<ImportList>(`${IL}/tmdb/complete`, { ...(app_token ? { app_token } : {}), request_token, draft }, 'POST', true, AUTHORIZATION_TIMEOUT_MS);
const ilAuth = (id: string, suffix = '') => `${IL}/${id}/authorization${suffix}`;
export const getImportListAuthorization = (id: string) => validUuid(id) ? request<ImportListAuthorization>(ilAuth(id), undefined, undefined, true) : badListId<ImportListAuthorization>();
export const startImportListAuthorization = (id: string) => validUuid(id) ? request<ImportListAuthorization>(ilAuth(id), undefined, 'POST', true, AUTHORIZATION_TIMEOUT_MS) : badListId<ImportListAuthorization>();
export const pollImportListAuthorization = (id: string) => validUuid(id) ? request<ImportListAuthorization>(ilAuth(id, '/poll'), undefined, 'POST', true, AUTHORIZATION_TIMEOUT_MS) : badListId<ImportListAuthorization>();
export const cancelImportListAuthorization = (id: string) => validUuid(id) ? request<ImportListAuthorization>(ilAuth(id, '/session'), undefined, 'DELETE', true) : badListId<ImportListAuthorization>();
export const disconnectImportListAuthorization = (id: string) => validUuid(id) ? request<ImportListAuthorization>(ilAuth(id), undefined, 'DELETE', true) : badListId<ImportListAuthorization>();
/** Relays a MyAnimeList redirect's `state` and `code`; the state alone names the list. */
// Trakt account connection of a saved notification; the server paces polls.
import type { NotificationAuthorization } from './api.generated';
const ntfAuth = (id: string, suffix = '') => `/api/v1/notifications/${id}/authorization${suffix}`;
export const getNotificationAuthorization = (id: string) => validUuid(id) ? request<NotificationAuthorization>(ntfAuth(id), undefined, undefined, true) : badUuid<NotificationAuthorization>();
export const startNotificationAuthorization = (id: string) => validUuid(id) ? request<NotificationAuthorization>(ntfAuth(id), undefined, 'POST', true, AUTHORIZATION_TIMEOUT_MS) : badUuid<NotificationAuthorization>();
export const pollNotificationAuthorization = (id: string) => validUuid(id) ? request<NotificationAuthorization>(ntfAuth(id, '/poll'), undefined, 'POST', true, AUTHORIZATION_TIMEOUT_MS) : badUuid<NotificationAuthorization>();
export const cancelNotificationAuthorization = (id: string) => validUuid(id) ? request<NotificationAuthorization>(ntfAuth(id, '/session'), undefined, 'DELETE', true) : badUuid<NotificationAuthorization>();
export const disconnectNotificationAuthorization = (id: string) => validUuid(id) ? request<NotificationAuthorization>(ntfAuth(id), undefined, 'DELETE', true) : badUuid<NotificationAuthorization>();
/** Relays an X redirect's `state` and `code`; the state alone names the notification. */
export const completeNotificationAuthorization = (state: string, code: string) =>
  request<NotificationAuthorization>('/api/v1/notifications/authorization/complete', { state, code }, 'POST', true, AUTHORIZATION_TIMEOUT_MS);
export const completeImportListAuthorization = (state: string, code: string) =>
  request<ImportListAuthorization>(`${IL}/authorization/complete`, { state, code }, 'POST', true, AUTHORIZATION_TIMEOUT_MS);

// System → Backup. Archives are addressed by opaque id only; uploads stream the raw archive body.
import type { BackupFile, BackupDetail, BackupSettings, BackupSettingsUpdate, BackupCommand, PendingRestore, RestoreStatus } from './api.generated';
import { validBackupId, BACKUP_PAGE_SIZE, MAX_UPLOAD_BYTES } from './backup-view.ts';
const UPLOAD_TIMEOUT_MS = 10 * 60_000;
import type { SnapshotApplication, SnapshotReport } from './api.generated';
export function previewSnapshot(application: SnapshotApplication, file: Blob, providers: boolean): Promise<Result<SnapshotReport>> {
  if (!file.size || file.size > 256 * 1024 * 1024) {
    return Promise.resolve({ ok: false, error: 'Choose a non-empty SQLite backup of at most 256 MiB.' });
  }
  const query = new URLSearchParams({ application, dry_run: 'true', import_providers: String(providers) });
  return send<SnapshotReport>(`/api/v1/migrations?${query}`, {
    method: 'POST', headers: { 'content-type': 'application/octet-stream' }, body: file,
  }, 'POST', true, UPLOAD_TIMEOUT_MS);
}
const invalidBackup = <T>(): Result<T> => ({ ok: false, error: 'Backup id must be 32 lowercase hexadecimal characters.' });
export const listBackups = (offset = 0, limit = BACKUP_PAGE_SIZE) => Number.isSafeInteger(offset) && offset >= 0 && Number.isInteger(limit) && limit >= 1 && limit <= 100
  ? request<ApiPage<BackupFile>>(`/api/v1/system/backups?${new URLSearchParams({ limit: String(limit), offset: String(offset) })}`, undefined, undefined, true)
  : Promise.resolve<Result<ApiPage<BackupFile>>>({ ok: false, error: 'Invalid backup page.' });
export const getBackup = (id: string) => validBackupId(id) ? request<BackupDetail>(`/api/v1/system/backups/${id}`, undefined, undefined, true) : Promise.resolve(invalidBackup<BackupDetail>());
export const deleteBackup = (id: string) => validBackupId(id) ? request<void>(`/api/v1/system/backups/${id}`, undefined, 'DELETE', true) : Promise.resolve(invalidBackup<void>());
export const restoreBackup = (id: string) => validBackupId(id) ? request<PendingRestore>(`/api/v1/system/backups/${id}/restore`, undefined, 'POST', true, 5 * 60_000) : Promise.resolve(invalidBackup<PendingRestore>());
export const getPendingRestore = () => request<RestoreStatus>('/api/v1/system/restore', undefined, undefined, true);
export const cancelPendingRestore = () => request<void>('/api/v1/system/restore', undefined, 'DELETE', true);
export const getBackupSettings = () => request<BackupSettings>('/api/v1/system/backup-settings', undefined, undefined, true);
export const updateBackupSettings = (input: BackupSettingsUpdate) => request<BackupSettings>('/api/v1/system/backup-settings', input, 'PUT', true);
export const createBackupCommand = () => request<BackupCommand>('/api/v1/system/backup-commands', {}, 'POST', true);
export const listBackupCommands = (limit = 1) => Number.isInteger(limit) && limit >= 1 && limit <= 100
  ? request<ApiPage<BackupCommand>>(`/api/v1/system/backup-commands?${new URLSearchParams({ limit: String(limit) })}`, undefined, undefined, true)
  : Promise.resolve<Result<ApiPage<BackupCommand>>>({ ok: false, error: 'Invalid command page.' });
export const getBackupCommand = (id: string) => validOperation(id) ? request<BackupCommand>(`/api/v1/system/backup-commands/${id}`, undefined, undefined, true) : Promise.resolve<Result<BackupCommand>>({ ok: false, error: 'Invalid command id.' });
export const uploadRestore = (file: Blob) => file.size > 0 && file.size <= MAX_UPLOAD_BYTES
  ? send<PendingRestore>('/api/v1/system/restore/upload', { method: 'POST', headers: { 'content-type': 'application/zip' }, body: file }, 'POST', true, UPLOAD_TIMEOUT_MS)
  : Promise.resolve<Result<PendingRestore>>({ ok: false, error: 'Choose a non-empty backup archive of at most 4 GiB.' });

import type { DownloadFailure, DownloadFailurePolicy } from './api.generated';
export function failurePolicy(provider: string, media: MediaDomain, input?: DownloadFailurePolicy) {
  if (!validOperation(provider) || input && !validId(input.provider_revision)) return invalidProvider<DownloadFailurePolicy>();
  return request<DownloadFailurePolicy>(`/api/v1/download-processing/failure-policies/${provider}/${media}`, input, input ? 'PUT' : undefined, true);
}
export function downloadFailures(provider: string, media: MediaDomain, offset: number) {
  if (!validOperation(provider) || !Number.isSafeInteger(offset) || offset < 0 || offset > 10000) return invalidProvider<ApiPage<DownloadFailure>>();
  return request<ApiPage<DownloadFailure>>(`/api/v1/download-processing/failures/${provider}/${media}?offset=${offset}`, undefined, undefined, true);
}

export function markQueueFailed(input: import('./api.generated').MarkFailedInput) {
  if (!validOperation(input.receipt_id) || !validOperation(input.provider_id) || !validOperation(input.command_id) || !validId(input.provider_revision) || !validId(input.target.id) || !input.confirm) return invalidProvider<string>();
  return request<string>('/api/v1/queue/mark-failed', input, 'POST', true);
}

export function recoverDownloadFailure(input: import('./api.generated').FailureRecoveryInput) {
  const { receipt } = input;
  if (!validOperation(receipt.receipt_id) || !validOperation(receipt.provider_id) || !validOperation(receipt.command_id) || !validId(receipt.provider_revision) || !validId(receipt.target.id) || !receipt.confirm) return invalidProvider<string>();
  return request<string>('/api/v1/queue/recover-failure', input, 'POST', true);
}

import type {EventPage,EventQuery,LogCatalog,LogClear,UpdateStatus,ReleaseChecks} from './api.generated';
export type DiagnosticLog='application'|'update';
export function systemEvents({search,level,scope,ascending,limit=50,offset=0}:EventQuery) {
  const query=new URLSearchParams({offset:String(offset),limit:String(limit)});
  if(search)query.set('search',search);
  if(level)query.set('level',level);
  if(scope)query.set('scope',scope);
  if(ascending)query.set('ascending','true');
  return request<EventPage>(`/api/v1/system/events?${query}`,undefined,undefined,true);
}
export const updateStatus=()=>request<UpdateStatus>('/api/v1/system/updates',undefined,undefined,true);
export const releaseChecks=(manual=false)=>request<ReleaseChecks>(
  '/api/v1/system/updates/check',manual?{}:undefined,manual?'POST':undefined,true);
export const installRelease=(version:string)=>request<boolean>(
  '/api/v1/system/updates/install',{version},'POST',true);
export const diagnosticLog=(stream:DiagnosticLog)=>request<LogCatalog>(`/api/v1/system/logs/${stream}`,undefined,undefined,true);
export const logPath=(stream:DiagnosticLog,filename?:string)=>`/api/v1/system/logs/${stream}/${encodeURIComponent(filename??`${stream}.txt`)}`;
export const readLog=(stream:DiagnosticLog,filename?:string)=>send<string>(logPath(stream,filename),{cache:'no-store'},undefined,true,REQUEST_TIMEOUT_MS,true);
export const clearDiagnostics=(stream:DiagnosticLog|'events',body:LogClear)=>
  request<void>(stream==='events'?'/api/v1/system/events':`/api/v1/system/logs/${stream}`,body,'DELETE',true);

export function tvFolderPreview(id: number, input: TvMetadataUpdate) {
  const q = new URLSearchParams({revision:String(input.revision), language:input.language});
  return validId(id) ? request<import('./api.generated').TvFolderPreview>('/api/v1/tv/metadata-source/'+id+'/folder?'+q, undefined, undefined, true) : invalid<import('./api.generated').TvFolderPreview>();
}

export function tvMetadataSource(id: number | null, update?: TvMetadataUpdate) {
  const path = '/api/v1/tv/metadata-source' + (id === null ? '' : '/' + id);
  return request<TvMetadataSource>(path, update, update ? 'PUT' : undefined, true);
}

const movePath=(domain:MediaDomain)=>`/api/v1/${domain}/library-moves`;
export const listMoves=(domain:MediaDomain)=>request<string[]>(movePath(domain),undefined,undefined,true);
export const previewMove=(domain:MediaDomain,input:MovePreview)=>
  request<MoveBatch>(movePath(domain)+'/preview',input,'POST',true,60_000);
export const submitMove=(domain:MediaDomain,input:MoveConfirmation)=>
  request<MoveBatch>(movePath(domain),input,'POST',true,60_000);
export const readMove=(domain:MediaDomain,id:string,action?:'cancel'|'retry')=>
  validUuid(id) ? request<MoveBatch>(movePath(domain)+'/'+id+(action?'/'+action:''),undefined,action?'POST':undefined,true)
    : Promise.resolve<Result<MoveBatch>>({ok:false,error:'Invalid move receipt ID.'});

// System tasks. A schedule key identifies a task, never the outcome of a particular run.
import type { SystemTask, SystemTaskRequest, SystemTaskRun } from './api.generated';
const tasksPath = '/api/v1/system/tasks';
const tasksPerPage = 50;
export const validTaskKey = (key: unknown): key is string =>
  typeof key === 'string' && /^[a-zA-Z0-9_-]{1,128}$/.test(key);
const validTaskTime = (time: number | null) => time === null || Number.isSafeInteger(time);
const validTaskRun = (run: SystemTaskRun) => run && typeof run.id === 'string' && validUuid(run.id)
  && ['queued', 'running', 'retry_wait', 'succeeded', 'failed', 'cancelled'].includes(run.status)
  && (run.priority === 'normal' || run.priority === 'high')
  && (run.progress === null || (Number.isInteger(run.progress) && run.progress >= 0 && run.progress <= 100))
  && typeof run.detail === 'string' && typeof run.cancellable === 'boolean'
  && validTaskTime(run.started_at) && validTaskTime(run.completed_at);
const validTask = (task: SystemTask) => task && validTaskKey(task.key) && typeof task.name === 'string'
  && (task.media_type === null || task.media_type === 'tv' || task.media_type === 'movies')
  && Number.isSafeInteger(task.interval_seconds) && task.interval_seconds >= 0
  && validTaskTime(task.next_run_at) && validTaskTime(task.last_run_at)
  && (task.result === null || typeof task.result === 'string') && (task.command === null || validTaskRun(task.command))
  && typeof task.can_run === 'boolean' && typeof task.revision === 'string' && /^[a-f0-9]{64}$/.test(task.revision);

export async function listSystemTasks(offset = 0): Promise<Result<ApiPage<SystemTask>>> {
  if (!Number.isSafeInteger(offset) || offset < 0 || offset > 1_000_000) return { ok: false, error: 'Invalid task offset.' };
  const result = await request<ApiPage<SystemTask>>(`${tasksPath}?limit=${tasksPerPage}&offset=${offset}`, undefined, undefined, true);
  if (!result.ok) return result;
  const page = result.data;
  return page && page.limit === tasksPerPage && page.offset === offset && Number.isSafeInteger(page.total)
    && page.total >= 0 && Array.isArray(page.items) && page.items.length <= tasksPerPage && page.items.every(validTask)
    ? result : { ok: false, error: 'Invalid task list.' };
}

export async function getSystemTask(key: string): Promise<Result<SystemTask>> {
  if (!validTaskKey(key)) return { ok: false, error: 'Invalid task key.' };
  const result = await request<SystemTask>(tasksPath + '/' + key, undefined, undefined, true);
  return !result.ok || (validTask(result.data) && result.data.key === key)
    ? result : { ok: false, error: 'Invalid task detail.' };
}

async function taskCommand(path: string, body?: SystemTaskRequest | Record<string, never>, id?: string): Promise<Result<SystemTaskRun>> {
  const result = await request<SystemTaskRun>(tasksPath + '/' + path, body, body ? 'POST' : undefined, true);
  return !result.ok || (validTaskRun(result.data) && (!id || id === result.data.id))
    ? result : { ok: false, error: 'Invalid task command.' };
}

export async function runSystemTask(task: SystemTask): Promise<Result<SystemTaskRun>> {
  if (!canManageProcess() || !validTask(task) || !task.can_run) return { ok: false, error: 'Task unavailable.' };
  return taskCommand(task.key + '/run', { revision: task.revision });
}

export async function getSystemTaskRun(key: string, id: string): Promise<Result<SystemTaskRun>> {
  if (!validTaskKey(key) || typeof id !== 'string' || !validUuid(id)) return { ok: false, error: 'Invalid task command.' };
  return taskCommand(key + '/runs/' + id, undefined, id);
}

export async function cancelSystemTask(key: string, run: SystemTaskRun): Promise<Result<SystemTaskRun>> {
  if (!canManageProcess() || !validTaskKey(key) || !validTaskRun(run) || !run.cancellable || run.completed_at !== null) {
    return { ok: false, error: 'Cancellation unavailable.' };
  }
  return taskCommand(key + '/runs/' + run.id + '/cancel', {}, run.id);
}

export function removeLibrary(domain: MediaDomain, items: LibraryItem[], mode: FileDeletionMode | 'keep', exclude: boolean) {
  const ids = items.map(item => item.id);
  if (!fileDomain(domain) || !items.length || items.length > 200 || !ids.every(validId) ||
      new Set(ids).size !== ids.length || items.some(item => item.media_type !== domain) ||
      !['keep','recycle','permanent'].includes(mode)) return invalid<void>();
  const owners = items.map(item => ({
    id: item.id, path: item.path, external_id: domain === 'tv' ? item.tvdb_id : item.tmdb_id,
    file_count: item.statistics.file_count,
  }));
  const files = owners.reduce((sum, item) => sum + item.file_count, 0);
  if (mode !== 'keep' && (files < 1 || files > MAX_DELETE_FILES)) return invalidFiles<void>('Invalid file count.');
  const body: import('./api.generated').MembershipRemoval = {
    owners, exclude, delete_files: mode !== 'keep',
    ...(mode === 'keep' ? {} : {mode}), ...(ids.length === 1 ? {} : {ids}),
  };
  return request<void>(`${collection(domain)}/${ids.length === 1 ? ids[0] : 'bulk'}`, body, 'DELETE', true,
    mode === 'keep' ? REQUEST_TIMEOUT_MS : FILE_DELETE_TIMEOUT_MS * files);
}
