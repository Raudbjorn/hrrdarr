// Bulk edit of import lists (api.014). The server applies one change to every selected list at the
// revision it was read, or to none; this module only builds that request and refuses selections a
// field cannot apply to, so the user gets a reason instead of a rejected batch.
import type { ImportList, ImportListBulkEdit, ImportListMonitor, ImportListRef, ImportListTagMode, MediaDomain, MinimumAvailability, SeriesType } from './api.generated';
import { monitorOptions } from './import-list-draft.ts';

export const BULK_MAX_INTERVAL_MINUTES = 43200;
export type Toggle = '' | 'on' | 'off';
export type BulkForm = {
  enabled: Toggle; automaticAdd: Toggle; searchOnAdd: Toggle; seasonFolder: Toggle;
  monitor: '' | ImportListMonitor; seriesType: '' | SeriesType; minimumAvailability: '' | MinimumAvailability;
  qualityProfileId: string; rootFolderId: string; intervalMinutes: string | number | null;
  tagMode: '' | ImportListTagMode; tagIds: number[];
};
export type BulkBuild = { ok: true; edit: ImportListBulkEdit } | { ok: false; error: string };

export const blankBulkForm = (): BulkForm => ({
  enabled: '', automaticAdd: '', searchOnAdd: '', seasonFolder: '', monitor: '', seriesType: '', minimumAvailability: '',
  qualityProfileId: '', rootFolderId: '', intervalMinutes: '', tagMode: '', tagIds: [],
});
export const refsOf = (lists: readonly ImportList[]): ImportListRef[] => lists.map(l => ({ id: l.id, revision: l.revision }));
export const selectionDomains = (lists: readonly ImportList[]): MediaDomain[] => [...new Set(lists.map(l => l.media_type))].sort();
const toggle = (t: Toggle) => (t === '' ? undefined : t === 'on');
const positiveId = (text: string) => /^[1-9][0-9]{0,15}$/.test(text) && Number.isSafeInteger(Number(text)) ? Number(text) : null;

/** `minimumFor` is each list's effective provider minimum in minutes (implementation and options). */
export function buildBulkEdit(lists: readonly ImportList[], f: BulkForm, minimumFor: (l: ImportList) => number, max = 64): BulkBuild {
  if (lists.length < 1 || lists.length > max) return { ok: false, error: `Select 1 to ${max} import lists.` };
  const domains = selectionDomains(lists);
  const single = domains.length === 1 ? domains[0] : null;
  const edit: ImportListBulkEdit = { lists: refsOf(lists) };
  const set = <K extends keyof ImportListBulkEdit>(key: K, value: ImportListBulkEdit[K] | undefined) => { if (value !== undefined) edit[key] = value; };
  set('enabled', toggle(f.enabled));
  set('enable_automatic_add', toggle(f.automaticAdd));
  set('search_on_add', toggle(f.searchOnAdd));
  if (f.minimumAvailability) {
    if (single !== 'movies') return { ok: false, error: 'Minimum availability applies only to movie lists. Select movie lists only.' };
    edit.minimum_availability = f.minimumAvailability;
  }
  if (f.monitor && !monitorOptions(single).some(o => o.value === f.monitor))
    return { ok: false, error: f.monitor === 'movie_and_collection' ? 'Select movie lists only.' : 'Select TV lists only.' };
  if (f.seriesType || f.seasonFolder) {
    if (single !== 'tv') return { ok: false, error: 'Series type, season folders and season monitoring apply only to TV lists. Select TV lists only.' };
  }
  if (f.monitor) edit.monitor = f.monitor;
  if (f.seriesType) edit.series_type = f.seriesType;
  set('season_folder', toggle(f.seasonFolder));
  for (const [text, key, label] of [[f.qualityProfileId, 'quality_profile_id', 'quality profile'], [f.rootFolderId, 'root_folder_id', 'root folder']] as const) {
    if (!text) continue;
    if (!single) return { ok: false, error: `A ${label} belongs to one media type. Select TV or movie lists only.` };
    const id = positiveId(text);
    if (id === null) return { ok: false, error: `Choose a ${label}.` };
    edit[key] = id;
  }
  // A number input bound elsewhere may hand over a number; treat both forms alike.
  const interval = String(f.intervalMinutes ?? '').trim();
  if (interval) {
    const minutes = Number(interval);
    const floor = Math.max(...lists.map(minimumFor));
    if (!Number.isSafeInteger(minutes) || minutes < floor || minutes > BULK_MAX_INTERVAL_MINUTES)
      return { ok: false, error: `Interval must be ${floor} to ${BULK_MAX_INTERVAL_MINUTES} minutes for every selected list.` };
    edit.interval_minutes = minutes;
  }
  if (f.tagMode) {
    if (!single) return { ok: false, error: 'Tags belong to one media type. Select TV or movie lists only.' };
    if (f.tagMode !== 'replace' && f.tagIds.length === 0) return { ok: false, error: 'Choose at least one tag to add or remove.' };
    if (!f.tagIds.every(id => Number.isSafeInteger(id) && id > 0)) return { ok: false, error: 'Choose valid tags.' };
    edit.tags = { mode: f.tagMode, ids: [...new Set(f.tagIds)] };
  }
  if (Object.keys(edit).length === 1) return { ok: false, error: 'Choose at least one setting to change.' };
  return { ok: true, edit };
}

export const describeBulkDone = (count: number) => `Updated ${count} import ${count === 1 ? 'list' : 'lists'}.`;
export const describeBulkFailure = (error: string) =>
  /revision|changed since/i.test(error)
    ? 'Another change saved first, so nothing was applied. Reload the lists and try again.'
    : `Nothing was applied: ${error}`;

/**
 * A bulk write whose outcome is unknown (lost response or a 5xx that can follow the commit). The
 * server applies a batch to every target or to none, so the saved targets decide it.
 */
export type BulkPending =
  | { kind: 'bulk_update'; targets: readonly ImportListRef[]; count: number }
  | { kind: 'bulk_delete'; ids: readonly string[]; count: number };
/** `applied` and `not_applied` are proven by the saved lists; `unconfirmed` means another writer may be involved. */
export type BulkReadback = 'applied' | 'not_applied' | 'unconfirmed';

export const bulkUpdatePending = (lists: readonly ImportList[]): BulkPending =>
  ({ kind: 'bulk_update', targets: refsOf(lists), count: lists.length });
export const bulkDeletePending = (lists: readonly ImportList[]): BulkPending =>
  ({ kind: 'bulk_delete', ids: lists.map(l => l.id), count: lists.length });

export function bulkReadback(pending: BulkPending, saved: readonly { id: string; revision: number }[]): BulkReadback {
  if (pending.kind === 'bulk_update') {
    // Every committed edit bumps the revision. None changed: not applied. Any change, or a
    // missing target, can't be attributed to this batch alone.
    const unchanged = pending.targets.every(t => saved.some(s => s.id === t.id && s.revision === t.revision));
    return unchanged ? 'not_applied' : 'unconfirmed';
  }
  const present = pending.ids.filter(id => saved.some(s => s.id === id)).length;
  if (present === 0) return 'applied';
  return present === pending.ids.length ? 'not_applied' : 'unconfirmed';
}

export function describeBulkReadback(pending: BulkPending, outcome: BulkReadback): string {
  const n = `${pending.count} selected import ${pending.count === 1 ? 'list' : 'lists'}`;
  if (pending.kind === 'bulk_update') {
    return outcome === 'not_applied'
      ? `The ${n} are unchanged, so nothing was applied. Review the change and try again.`
      : `The ${n} have changed since they were read. We can’t confirm the bulk change was saved; check them before another change.`;
  }
  if (outcome === 'applied') return `The ${n} were deleted. Series and movies they added stay in the library.`;
  return outcome === 'not_applied'
    ? `The ${n} still exist; nothing was deleted.`
    : `Some of the ${n} are gone and some remain, so another change may have deleted them. Review the saved lists.`;
}

/** Values that only make sense for one media type are cleared when the selection's type changes. */
export const forDomain = (f: BulkForm, single: MediaDomain | null): BulkForm => ({
  ...f,
  seriesType: single === 'tv' ? f.seriesType : '',
  seasonFolder: single === 'tv' ? f.seasonFolder : '',
  minimumAvailability: single === 'movies' ? f.minimumAvailability : '',
  monitor: monitorOptions(single).some(o => o.value === f.monitor) ? f.monitor : '',
  qualityProfileId: '', rootFolderId: '', tagMode: '', tagIds: [],
});
