import { listTags, validUuid } from './api.ts';
import type { ImportList, MediaDomain, Notification, NotificationDeliveryList, Tag } from './api.generated';
import { MOVIE_TRIGGERS, TV_TRIGGERS } from './notification-draft.ts';
import { AVAILABILITIES, SERIES_TYPES, monitorOptions } from './import-list-draft.ts';

const nonNegative = (n: number) => Number.isSafeInteger(n) && n >= 0;
const nonEmpty = (s: string) => typeof s === 'string' && s.trim() !== '';
const positive = (n: number) => Number.isSafeInteger(n) && n > 0;
const validIds = (ids: number[]) => Array.isArray(ids) && ids.every(positive) && new Set(ids).size === ids.length;

// Validate the whole snapshot before publishing any row or using it to unlock a draft.
function validSettings<T extends Notification | ImportList>(rows: T[], valid: (row: T) => boolean) {
  if (!Array.isArray(rows)) return false;
  const ids = new Set<string>();
  for (const row of rows) {
    if (!row || typeof row.id !== 'string' || !validUuid(row.id) || ids.has(row.id) ||
        !nonEmpty(row.name) || !positive(row.revision) || !nonEmpty(row.implementation) ||
        typeof row.enabled !== 'boolean' || !nonNegative(row.created_at) || !nonNegative(row.updated_at) ||
        !Array.isArray(row.secrets_configured) || !row.secrets_configured.every(nonEmpty) ||
        !row.settings || typeof row.settings !== 'object' || Array.isArray(row.settings) ||
        !Object.values(row.settings).every(v => typeof v === 'string' || typeof v === 'boolean' || typeof v === 'number') ||
        !valid(row)) return false;
    ids.add(row.id);
  }
  return true;
}

export function validNotifications(rows: Notification[]) {
  return validSettings(rows, n =>
    (n.tv === null || (validIds(n.tv?.tag_ids) && TV_TRIGGERS.every(t => typeof n.tv!.triggers?.[t.key] === 'boolean'))) &&
    (n.movies === null || (validIds(n.movies?.tag_ids) && MOVIE_TRIGGERS.every(t => typeof n.movies!.triggers?.[t.key] === 'boolean'))));
}

export function validImportLists(rows: ImportList[]) {
  return validSettings(rows, l => (l.media_type === 'tv' || l.media_type === 'movies') &&
    typeof l.enable_automatic_add === 'boolean' && typeof l.search_on_add === 'boolean' &&
    monitorOptions(l.media_type).some(o => o.value === l.monitor) && validIds(l.tag_ids) && positive(l.interval_minutes) &&
    (l.quality_profile_id === null || positive(l.quality_profile_id)) && (l.root_folder_id === null || positive(l.root_folder_id)) &&
    (l.minimum_availability === null || AVAILABILITIES.some(o => o.value === l.minimum_availability)) &&
    (l.series_type === null || SERIES_TYPES.some(o => o.value === l.series_type)) &&
    (l.season_folder === null || typeof l.season_folder === 'boolean') &&
    (l.last_sync_at === null || nonNegative(l.last_sync_at)) && (l.last_success_at === null || nonNegative(l.last_success_at)) &&
    (l.last_error === null || typeof l.last_error === 'string'));
}

// These arrays are rendered as keyed lists; a repeated ID is a malformed response too.
function validRows<T extends { id: number }>(rows: T[], valid: (row: T) => boolean): boolean {
  if (!Array.isArray(rows)) return false;
  const seen = new Set<number>();
  for (const row of rows) {
    if (!row || !nonNegative(row.id) || row.id === 0 || seen.has(row.id) || !valid(row)) return false;
    seen.add(row.id);
  }
  return true;
}

export function validDeliveries(value: NotificationDeliveryList): boolean {
  return validRows(value?.items, d => nonNegative(d.event_sequence) && d.event_sequence > 0 &&
    nonEmpty(d.notification_id) && nonEmpty(d.event_kind) &&
    (d.media_type === null || d.media_type === 'tv' || d.media_type === 'movies') &&
    (d.state === 'pending' || d.state === 'delivered' || d.state === 'failed') &&
    nonNegative(d.attempts) && nonNegative(d.next_attempt_at) && nonNegative(d.created_at) &&
    (d.completed_at === null || nonNegative(d.completed_at)) && (d.last_error === null || nonEmpty(d.last_error)));
}

// Each panel owns its catalogs. Refreshes never discard the last good choices or edit the draft.
export function createTagSections(alive: () => boolean) {
  function section(domain: MediaDomain) {
    let epoch = 0;
    return {
      items: [] as Tag[], loaded: false, loading: false, error: '',
      async load() {
        const token = ++epoch;
        this.loading = true;
        const result = await listTags(domain);
        if (!alive() || token !== epoch) return;
        this.loading = false;
        if (result.ok && validRows(result.data, t => t.media_type === domain && nonEmpty(t.label))) {
          this.items = result.data;
          this.loaded = true;
          this.error = '';
        } else {
          this.error = `${domain === 'tv' ? 'TV' : 'Movie'} tags could not be loaded: ${result.ok ? 'invalid API response.' : result.error}`;
        }
      },
      missingIds(selected: number[]): number[] {
        if (!selected.length || !this.items.length) return selected;
        const known = new Set(this.items.map(t => t.id));
        return selected.filter(id => !known.has(id));
      },
    };
  }
  return { tv: section('tv'), movies: section('movies') };
}
