import type { TvSearchGroup, TvSearchGroupInput } from './api.generated';

const uuid = (value: unknown): value is string => typeof value === 'string' &&
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(value);
const season = (value: unknown) => typeof value === 'number' && Number.isInteger(value) && value >= 0 && value <= 65535;
export type PendingSearch =
  | { action: 'start'; input: TvSearchGroupInput; saved: number }
  | { action: 'cancel'; seriesId: number; id: string; saved: number };

export function pendingSearch(raw: string | null, seriesId: number): PendingSearch | null {
  if (!raw) return null;
  let value;
  try { value = JSON.parse(raw); } catch { return null; }
  if (!Number.isSafeInteger(value?.saved) || value.saved <= 0) return null;
  if (value.action === 'cancel' && value.seriesId === seriesId && uuid(value.id)) {
    return {action:'cancel', seriesId, id:value.id, saved:value.saved};
  }
  if (value.action !== 'start' || value.input?.series_id !== seriesId || !uuid(value.input.request_id)) return null;
  const input:TvSearchGroupInput = {series_id:seriesId, request_id:value.input.request_id};
  if ('season' in value.input) {
    if (!season(value.input.season)) return null;
    input.season = value.input.season;
  }
  return {action:'start', input, saved:value.saved};
}

export function canRetry(pending: PendingSearch, now: number) {
  // Stay comfortably within the server's seven-day minimum key retention.
  return pending.action === 'cancel' || (now >= pending.saved && now - pending.saved < 6 * 86400000);
}
export const activeGroup = (group:TvSearchGroup) => ['queued','running','retry_wait'].includes(group.status);
export const searchScope = (number:number|null) => number === null ? 'Whole series' : number === 0 ? 'Specials' : `Season ${number}`;
export function visibleGroups(groups: TvSearchGroup[]) {
  return [...groups.filter(activeGroup), ...groups.filter(g => !activeGroup(g)).slice(0,5)];
}
export function validGroups(groups:TvSearchGroup[], seriesId:number) {
  return Array.isArray(groups) && groups.length <= 256 && groups.every(g =>
    !!g && g.series_id === seriesId && uuid(g.id) && (g.request_id === null || uuid(g.request_id)) &&
    (g.season === null || season(g.season)) && Number.isSafeInteger(g.created_at) &&
    ['queued','running','retry_wait','cancelled','succeeded','failed'].includes(g.status) &&
    g.total > 0 && g.total <= 256 &&
    [g.total,g.completed,g.cancelled,g.failed].every(n => Number.isInteger(n) && n >= 0) &&
    g.completed + g.cancelled + g.failed <= g.total
  ) && new Set(groups.map(g=>g.id)).size === groups.length;
}
export function resolved(pending:PendingSearch, groups:TvSearchGroup[]) {
  return groups.some(g=>pending.action === 'start'
    ? g.request_id === pending.input.request_id && g.series_id === pending.input.series_id && g.season === (pending.input.season ?? null)
    : g.series_id === pending.seriesId && g.id === pending.id && !activeGroup(g));
}
export function searchError(code:string|undefined) {
  switch(code) {
    case 'search_source_unavailable': return 'Check that an automatic TV indexer and a compatible download client are enabled for this series.';
    case 'no_eligible_episodes': return 'No episodes qualify. Check monitoring, air dates, profile cutoffs and searches already in progress.';
    case 'command_history_full':
    case 'search_group_capacity': return 'The search queue or recent history is full. Try again later.';
    case 'search_group_limit': return 'More than 256 episodes qualify. Search one season or select fewer episodes in Wanted.';
    case 'search_target_not_found': return 'No episodes were found for this selection. Reload the library details.';
    case 'command_conflict': return 'This search changed. Check search progress before trying again.';
    default: return 'The request was rejected. Check your settings and try again.';
  }
}
