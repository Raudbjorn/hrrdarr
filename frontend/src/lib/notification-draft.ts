import { formatSeconds } from './instant.ts';
import type { MovieNotificationTriggers, Notification, NotificationAuthorization, NotificationDelivery, NotificationEventKind, NotificationImplementation, NotificationInput, NotificationTestResult, TvNotificationTriggers } from './api.generated';
import type { Result } from './api';

/** `event` is the delivered event the trigger selects; a trigger shows only where the implementation delivers it. */
export type TriggerDef<T> = { key: keyof T & string; label: string; event: NotificationEventKind; requires?: keyof T & string };

/** Sonarr's event options. A TV scope never carries a movie-only trigger. */
export const TV_TRIGGERS: readonly TriggerDef<TvNotificationTriggers>[] = [
  { key: 'on_grab', event: 'grab', label: 'On grab' },
  { key: 'on_import', event: 'import', label: 'On import' },
  { key: 'on_upgrade', event: 'import', label: 'On upgrade', requires: 'on_import' },
  { key: 'on_import_complete', event: 'import_complete', label: 'On import complete (settled TV download scans)' },
  { key: 'on_rename', event: 'rename', label: 'On rename' },
  { key: 'on_series_add', event: 'add', label: 'On series add' },
  { key: 'on_series_delete', event: 'delete', label: 'On series delete' },
  { key: 'on_episode_file_delete', event: 'file_delete', label: 'On episode file delete' },
  { key: 'on_episode_file_delete_for_upgrade', event: 'file_delete', label: 'On episode file delete for upgrade', requires: 'on_episode_file_delete' },
  { key: 'on_health_issue', event: 'health_issue', label: 'On health issue' },
  { key: 'include_health_warnings', event: 'health_issue', label: 'Include health warnings' },
  { key: 'on_health_restored', event: 'health_restored', label: 'On health restored' },
  { key: 'on_application_update', event: 'application_update', label: 'On application update' },
  { key: 'on_manual_interaction_required', event: 'manual_interaction', label: 'On manual interaction required' },
];
/** Radarr's event options (no batch import-complete event). */
export const MOVIE_TRIGGERS: readonly TriggerDef<MovieNotificationTriggers>[] = [
  { key: 'on_grab', event: 'grab', label: 'On grab' },
  { key: 'on_import', event: 'import', label: 'On import' },
  { key: 'on_upgrade', event: 'import', label: 'On upgrade', requires: 'on_import' },
  { key: 'on_rename', event: 'rename', label: 'On rename' },
  { key: 'on_movie_added', event: 'add', label: 'On movie added' },
  { key: 'on_movie_delete', event: 'delete', label: 'On movie delete' },
  { key: 'on_movie_file_delete', event: 'file_delete', label: 'On movie file delete' },
  { key: 'on_movie_file_delete_for_upgrade', event: 'file_delete', label: 'On movie file delete for upgrade', requires: 'on_movie_file_delete' },
  { key: 'on_health_issue', event: 'health_issue', label: 'On health issue' },
  { key: 'include_health_warnings', event: 'health_issue', label: 'Include health warnings' },
  { key: 'on_health_restored', event: 'health_restored', label: 'On health restored' },
  { key: 'on_application_update', event: 'application_update', label: 'On application update' },
  { key: 'on_manual_interaction_required', event: 'manual_interaction', label: 'On manual interaction required' },
];

export const MAX_NAME_BYTES = 128;
export const MAX_TAGS = 200;

/** `null` is what Svelte's `bind:value` yields for a cleared number input. */
export type DraftValue = string | number | boolean | null;
export type NotificationDraft = {
  id?: string; revision?: number; name: string; implementation: string; enabled: boolean;
  settings: Record<string, DraftValue>;
  /** Typed secret values; blank means unchanged (edit) or unset (create). */
  secrets: Record<string, string>;
  /** Secrets to clear on save. */
  cleared: string[];
  tv: { on: boolean; triggers: TvNotificationTriggers; tagIds: number[] };
  movies: { on: boolean; triggers: MovieNotificationTriggers; tagIds: number[] };
};

export const blankTv = (): TvNotificationTriggers => Object.fromEntries(TV_TRIGGERS.map(t => [t.key, false])) as TvNotificationTriggers;
export const blankMovies = (): MovieNotificationTriggers => Object.fromEntries(MOVIE_TRIGGERS.map(t => [t.key, false])) as MovieNotificationTriggers;

export function blankDraft(impl: NotificationImplementation): NotificationDraft {
  const settings: Record<string, DraftValue> = {};
  for (const f of impl.fields) if (!f.secret && f.default !== null) settings[f.name] = f.default;
  return {
    name: impl.label, implementation: impl.implementation, enabled: true, settings, secrets: {}, cleared: [],
    tv: { on: impl.domains.includes('tv'), triggers: blankTv(), tagIds: [] },
    movies: { on: !impl.domains.includes('tv') && impl.domains.includes('movies'), triggers: blankMovies(), tagIds: [] },
  };
}

export function draftFromNotification(n: Notification, impl: NotificationImplementation): NotificationDraft {
  const base = blankDraft(impl);
  return {
    ...base, id: n.id, revision: n.revision, name: n.name, enabled: n.enabled,
    settings: { ...base.settings, ...n.settings },
    tv: n.tv ? { on: true, triggers: { ...blankTv(), ...n.tv.triggers }, tagIds: [...n.tv.tag_ids] } : { on: false, triggers: blankTv(), tagIds: [] },
    movies: n.movies ? { on: true, triggers: { ...blankMovies(), ...n.movies.triggers }, tagIds: [...n.movies.tag_ids] } : { on: false, triggers: blankMovies(), tagIds: [] },
  };
}

const CONTROL = /[\u0000-\u001f\u007f-\u009f]/;
const HTTP_URL = /^https?:\/\/[^/\s@]+/i;
const fail = <T>(error: string): Result<T> => ({ ok: false, error });

/** Client mirror of server validation; the server stays authoritative. */
export function buildInput(draft: NotificationDraft, impl: NotificationImplementation, storedSecrets: readonly string[] = []): Result<NotificationInput> {
  const name = draft.name;
  if (name === '' || name !== name.trim() || CONTROL.test(name) || new TextEncoder().encode(name).length > MAX_NAME_BYTES)
    return fail(`Name requires 1 to ${MAX_NAME_BYTES} bytes without control characters or surrounding whitespace.`);
  if (!draft.tv.on && !draft.movies.on) return fail('Enable at least one media domain (TV or movies).');
  for (const [on, label] of [[draft.tv.on, 'tv'], [draft.movies.on, 'movies']] as const)
    if (on && !impl.domains.includes(label)) return fail(`${impl.label} does not support the ${label} domain.`);
  for (const [on, defs, triggers, label] of [
    [draft.tv.on, TV_TRIGGERS, draft.tv.triggers, 'TV'], [draft.movies.on, MOVIE_TRIGGERS, draft.movies.triggers, 'Movies'],
  ] as const) {
    if (!on) continue;
    const events = label === 'TV' ? impl.tv_events : impl.movie_events;
    for (const def of defs as readonly TriggerDef<Record<string, boolean>>[])
      if ((triggers as Record<string, boolean>)[def.key] && !events.includes(def.event))
        return fail(`${label}: ${impl.label} does not deliver "${def.label}".`);
    for (const def of defs as readonly TriggerDef<Record<string, boolean>>[])
      if (def.requires && (triggers as Record<string, boolean>)[def.key] && !(triggers as Record<string, boolean>)[def.requires])
        return fail(`${label}: "${def.label}" requires its base trigger.`);
  }
  for (const [on, tags] of [[draft.tv.on, draft.tv.tagIds], [draft.movies.on, draft.movies.tagIds]] as const)
    if (on && (tags.length > MAX_TAGS || new Set(tags).size !== tags.length || tags.some(t => !Number.isSafeInteger(t) || t < 1)))
      return fail(`Tags require at most ${MAX_TAGS} distinct positive IDs.`);
  const settings: Record<string, Exclude<DraftValue, null>> = {};
  const secrets: Record<string, string | null> = {};
  for (const f of impl.fields) {
    if (f.secret) {
      const typed = draft.secrets[f.name] ?? '';
      if (typed !== '') {
        const checked = f.name === 'headers' ? typed.replaceAll('\n', '') : typed;
        if (typed !== typed.trim() || CONTROL.test(checked)) return fail(`${f.label} must not contain control characters or surrounding whitespace.`);
        if (f.kind === 'url' && !HTTP_URL.test(typed)) return fail(`${f.label} must be an http(s) URL without credentials.`);
        secrets[f.name] = typed;
      } else if (draft.cleared.includes(f.name)) secrets[f.name] = null;
      const after = f.name in secrets ? secrets[f.name] !== null : storedSecrets.includes(f.name);
      if (f.required && !after) return fail(`${f.label} is required.`);
      continue;
    }
    const value = draft.settings[f.name];
    if (f.kind === 'boolean') { settings[f.name] = value === true; continue; }
    if (f.kind === 'number') {
      // A cleared input is unset, never Number(null) === 0.
      if (value === undefined || value === null || value === '') { if (f.required) return fail(`${f.label} is required.`); continue; }
      const n = typeof value === 'number' ? value : Number(value);
      if (!Number.isSafeInteger(n) || (f.min !== null && n < f.min) || (f.max !== null && n > f.max))
        return fail(`${f.label} must be a whole number from ${f.min ?? '-∞'} to ${f.max ?? '∞'}.`);
      settings[f.name] = n; continue;
    }
    const text = typeof value === 'string' ? value : '';
    if (text === '') { if (f.required) return fail(`${f.label} is required.`); if (f.kind !== 'select') continue; }
    if (text !== text.trim() || CONTROL.test(text)) return fail(`${f.label} must not contain control characters or surrounding whitespace.`);
    if (f.max_length !== null && new TextEncoder().encode(text).length > f.max_length) return fail(`${f.label} is too long.`);
    if (f.kind === 'select' && !f.options.includes(text)) return fail(`${f.label} must be one of ${f.options.join(', ')}.`);
    if (f.kind === 'url' && text !== '' && !HTTP_URL.test(text)) return fail(`${f.label} must be an http(s) URL without credentials.`);
    if (f.kind === 'path' && text !== '' && (!text.startsWith('/') || text.split('/').some(p => p === '.' || p === '..'))) return fail(`${f.label} must be an absolute path without . or .. segments.`);
    if (text !== '') settings[f.name] = text;
  }
  return {
    ok: true,
    data: {
      name, implementation: draft.implementation, enabled: draft.enabled, settings, secrets,
      ...(draft.tv.on ? { tv: { triggers: draft.tv.triggers, tag_ids: draft.tv.tagIds } } : {}),
      ...(draft.movies.on ? { movies: { triggers: draft.movies.triggers, tag_ids: draft.movies.tagIds } } : {}),
      ...(draft.revision !== undefined ? { revision: draft.revision } : {}),
    },
  };
}

// Failure classes whose code alone does not tell the operator what to change.
const ERROR_HINTS: ReadonlyMap<string, string> = new Map([
  ['script_not_allowed', 'the script path is not listed in the server setting HRRDARR_ALLOWED_SCRIPT_PATHS'],
  ['reconnect_required', 'the account connection must be renewed; open Authorization and reconnect'],
  ['authorization_refreshing', 'another worker is renewing the account token; this is retried'],
  ['missing_credentials', 'connect the account under Authorization or save a token'],
]);

/** A failure class code, with a plain-language hint where the code alone is not actionable. */
export function describeError(code: string): string {
  const hint = ERROR_HINTS.get(code);
  return hint ? `${code}: ${hint}` : code;
}

/**
 * One delivery-journal line. A pending custom-script delivery marked `script_not_allowed` is held
 * by the server, not retrying: it waits, without spending attempts, for a worker that lists the path.
 */
export function describeDelivery(d: NotificationDelivery): string {
  const held = d.state === 'pending' && d.last_error === 'script_not_allowed';
  const attempts = `${d.attempts} attempt${d.attempts === 1 ? '' : 's'}`;
  const error = d.last_error ? `, ${describeError(d.last_error)}` : '';
  return `${d.event_kind}${d.media_type ? ` (${d.media_type})` : ''}: ${held ? 'held' : d.state}, ${attempts}${error}`;
}

/** Plain-language summary of a test outcome; never includes remote content. */
export function describeTest(result: NotificationTestResult): string {
  return result.results.map(r => {
    const domain = r.media_type === 'tv' ? 'TV' : 'Movies';
    return r.status === 'delivered' ? `${domain}: delivered`
      : r.status === 'skipped' ? `${domain}: nothing to send for a test event`
      : `${domain}: failed (${describeError(r.error ?? 'unknown')})`;
  }).join('; ');
}

export const SCOPE_DEFS = [
  { key: 'tv', label: 'TV', defs: TV_TRIGGERS as readonly TriggerDef<Record<string, boolean>>[] },
  { key: 'movies', label: 'Movies', defs: MOVIE_TRIGGERS as readonly TriggerDef<Record<string, boolean>>[] },
] as const;

/** The triggers an implementation can deliver in a domain, in display order. */
export const supportedTriggers = (defs: readonly TriggerDef<Record<string, boolean>>[], events: readonly NotificationEventKind[]): TriggerDef<Record<string, boolean>>[] =>
  defs.filter(def => events.includes(def.event));

export const triggersOn = (triggers: Record<string, boolean>): number => Object.values(triggers).filter(Boolean).length;

/** The service a notification's account connection is with. */
export const notificationGrantLabel = (implementation: string): string =>
  implementation === 'plex' ? 'Plex.tv' : implementation === 'twitter' ? 'X' : 'Trakt';

/** Why a notification's account connection needs the user again. `{label}` names the service. */
const NOTIFICATION_RECONNECT_REASONS: Readonly<Record<string, string>> = {
  refresh_rejected: '{label} refused the stored refresh token (it was revoked, expired or replaced).',
  refresh_ambiguous: 'A token refresh was sent but its answer was lost or unusable, so the old token may already be spent.',
  refresh_interrupted: 'A token refresh was interrupted before its answer was saved, so the old token may already be spent.',
  credentials_unreadable: 'The stored tokens could not be read with the current key.',
};
/** Outcome classes of a finished session (device or redirect). `{label}` names the service. */
const NOTIFICATION_SESSION_ERRORS: Readonly<Record<string, string>> = {
  already_used: 'This code was already approved but its tokens were not received. Start again.',
  invalid_code: '{label} no longer recognises this code. Start again.',
  client_rejected: '{label} rejected the client id or client secret. Check them, save the notification, and start again.',
  invalid_response: '{label} answered with data that could not be used. Start again.',
  invalid_settings: 'The notification is missing its {label} client id or another setting needed to connect. Edit it, then start again.',
  credentials_unreadable: 'The pending authorization could not be read with the current key. Start again.',
  code_rejected: '{label} refused the authorization code (X accepts it for 30 seconds after approval). Start again.',
  completion_interrupted: 'Completing the authorization was interrupted, so its answer cannot be used again. Start again.',
  rate_limited: '{label} asked to slow down. Start again later.',
  slow_down: '{label} asked to check less often; the interval was widened.',
  server_error: '{label} reported an error; checking continues at the interval.',
  timeout: '{label} did not answer in time; checking continues at the interval.',
  transport: '{label} could not be reached; checking continues at the interval.',
  rejected: '{label} refused the check; checking continues at the interval.',
};
/** A finished session is never checked again: its retryable classes say to start again instead. */
const NOTIFICATION_SESSION_FAILURES: Readonly<Record<string, string>> = {
  server_error: '{label} reported an error. Start again.',
  timeout: '{label} did not answer in time. Start again.',
  transport: '{label} could not be reached. Start again.',
  rejected: '{label} refused the request. Start again.',
};
const named = (text: string, label: string): string => text.replaceAll('{label}', label);

/** One sentence for a notification's account connection. */
export function describeNotificationAuthorization(a: NotificationAuthorization, label = 'Trakt'): string {
  switch (a.state) {
    case 'connected': return a.refresh_after === null
      ? `Connected with ${label}. Deliveries use this authorization.`
      : `Connected with ${label}. Deliveries use this authorization; its token is renewed automatically by the first delivery or test after ${formatSeconds(a.refresh_after)}.`;
    case 'refreshing': return `Connected with ${label}; the token is being renewed.`;
    case 'reconnect_required': return `Reconnect required: ${named(NOTIFICATION_RECONNECT_REASONS[a.reason ?? ''] ?? 'the authorization can no longer be used.', label)} Deliveries fail until it is connected again.`;
    default: return 'Not connected. Deliveries use the saved static token, if any.';
  }
}

/** One sentence for the session, if any. */
export function describeNotificationSession(a: NotificationAuthorization, label = 'Trakt'): string {
  const s = a.session;
  if (!s) return '';
  switch (s.status) {
    case 'pending': {
      if (a.server_time >= s.expires_at) return a.method === 'redirect' ? 'The authorization expired before it was completed. Start again.' : 'The code expired before it was approved. Start again.';
      if (a.method === 'redirect') return `Approve access on ${label}; it then sends you back here to complete the authorization.`;
      const extra = s.error_code ? ` ${named(NOTIFICATION_SESSION_ERRORS[s.error_code] ?? '', label)}` : '';
      if (label === 'Plex.tv') return `Waiting for approval on Plex.tv.${extra}`;
      return `Enter code ${s.user_code} at ${s.verification_url}. Waiting for approval.${extra}`.trim();
    }
    case 'approved': return a.state === 'connected' || a.state === 'refreshing' ? 'Authorization approved. The notification is connected.' : '';
    case 'denied': return `Authorization was denied on ${label}. Start again to retry.`;
    case 'expired': return a.method === 'redirect' ? 'The authorization expired before it was completed. Start again.' : 'The code expired before it was approved. Start again.';
    default: return named(NOTIFICATION_SESSION_FAILURES[s.error_code ?? ''] ?? NOTIFICATION_SESSION_ERRORS[s.error_code ?? ''] ?? 'Authorization failed. Start again.', label);
  }
}

/** The page notice for an X redirect answer. An approved answer is reported from the status read
 * after it (`after`; null when that read failed), never from the answer alone: a change saved while
 * the answer was on its way may already have ended the connection it made. */
export function completionNotice(answer: NotificationAuthorization, after: NotificationAuthorization | null): string {
  const approved = answer.state === 'connected' && answer.session?.status === 'approved';
  if (!approved) return `X authorization not completed: ${describeNotificationSession(answer, 'X')}`;
  if (!after) return 'X accepted the authorization, but its status could not be read again. Open Authorization to check it.';
  return after.state === 'connected' || after.state === 'refreshing'
    ? 'Connected with X. Deliveries now use this authorization.'
    : 'The X authorization completed, but the notification was changed since and that connection ended. Connect again.';
}

/** The `state` and `code` an X redirect carried, from a pasted address or a query string; null
 * unless both are present and the state has this server's notification shape (96 hex; import-list
 * states are 64). */
export function notificationRedirectAnswer(input: string): { state: string; code: string } | null {
  const text = input.trim();
  if (!text || text.length > 4096) return null;
  let query = text;
  try { query = new URL(text).search; } catch { /* a bare query string */ }
  const params = new URLSearchParams(query.startsWith('?') ? query.slice(1) : query);
  const state = params.get('state') ?? '';
  const code = params.get('code') ?? '';
  if (!/^[0-9a-f]{96}$/i.test(state) || !/^[\x21-\x7e]{1,2048}$/.test(code)) return null;
  return { state, code };
}

/** Whether a fresh page load carries an X answer that the notifications should complete. X
 * redirects without a fragment, so the answer lands on the app root; a page already routed
 * elsewhere is left alone. */
export const landsNotificationAnswer = (search: string, hash: string): boolean =>
  (hash === '' || hash === '#' || hash === '#/') && notificationRedirectAnswer(search) !== null;
