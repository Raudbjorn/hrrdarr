import type { MediaDomain, RssSchedule, RssScheduleInput, RssTarget, RssTargetInput } from './api.generated';

/** Backend `MIN_INTERVAL_SECONDS = 600` (10 min) and upper bound `86400` (1440 min). */
export const RSS_MIN_INTERVAL_MINUTES = 10;
export const RSS_MAX_INTERVAL_MINUTES = 1440;

/** Matches `src/commands/rss.rs::default_interval_seconds` (TV 15m, Movies 30m). */
export function defaultRssIntervalMinutes(domain: MediaDomain): number {
  return domain === 'tv' ? 15 : 30;
}

export function validateRssIntervalMinutes(minutes: number): string {
  if (!Number.isInteger(minutes) || minutes < RSS_MIN_INTERVAL_MINUTES || minutes > RSS_MAX_INTERVAL_MINUTES) {
    return `Enter a whole RSS sync interval between ${RSS_MIN_INTERVAL_MINUTES} and ${RSS_MAX_INTERVAL_MINUTES} minutes.`;
  }
  return '';
}

export function rssTargetToInput(target: RssTarget): RssTargetInput {
  if (target.selection_kind === 'default') {
    return {
      media_type: target.media_type,
      indexer_id: target.indexer_id,
      indexer_revision: target.indexer_revision,
      client_selection: { kind: 'default' },
    };
  }
  if (target.selection_kind === 'explicit' && target.client_id && target.client_revision !== null) {
    return {
      media_type: target.media_type,
      indexer_id: target.indexer_id,
      indexer_revision: target.indexer_revision,
      client_selection: {
        kind: 'explicit',
        provider_id: target.client_id,
        provider_revision: target.client_revision,
      },
    };
  }
  return {
    media_type: target.media_type,
    indexer_id: target.indexer_id,
    indexer_revision: target.indexer_revision,
    ...(target.client_id ? { client_id: target.client_id } : {}),
    ...(target.client_revision !== null ? { client_revision: target.client_revision } : {}),
  };
}

export type DomainRssSummary = {
  schedules: RssSchedule[];
  enabledCount: number;
  disabledCount: number;
  intervalMinutes: number;
  minMinutes: number | null;
  maxMinutes: number | null;
  mixed: boolean;
};

export function summarizeDomainRssSchedules(
  domain: MediaDomain,
  allSchedules: readonly RssSchedule[],
): DomainRssSummary {
  const schedules = allSchedules.filter((s) => s.target.media_type === domain);
  const enabledSchedules = schedules.filter((s) => s.enabled);
  const enabledCount = enabledSchedules.length;
  const disabledCount = schedules.length - enabledCount;
  if (schedules.length === 0) {
    return {
      schedules,
      enabledCount: 0,
      disabledCount: 0,
      intervalMinutes: defaultRssIntervalMinutes(domain),
      minMinutes: null,
      maxMinutes: null,
      mixed: false,
    };
  }
  const reference = enabledSchedules.length > 0 ? enabledSchedules : schedules;
  const allMinutes = schedules.map((s) =>
    Math.max(RSS_MIN_INTERVAL_MINUTES, Math.round(s.interval_seconds / 60)),
  );
  const refMinutes = reference.map((s) =>
    Math.max(RSS_MIN_INTERVAL_MINUTES, Math.round(s.interval_seconds / 60)),
  );
  const minMinutes = Math.min(...allMinutes);
  const maxMinutes = Math.max(...allMinutes);
  return {
    schedules,
    enabledCount,
    disabledCount,
    intervalMinutes: Math.min(...refMinutes),
    minMinutes,
    maxMinutes,
    mixed: minMinutes !== maxMinutes,
  };
}

/**
 * Builds the `RssScheduleInput` updates required to apply `intervalMinutes` to every
 * saved schedule in `domain`, preserving each schedule's `enabled` state and target.
 */
export function planRssIntervalUpdates(
  domain: MediaDomain,
  allSchedules: readonly RssSchedule[],
  intervalMinutes: number,
): RssScheduleInput[] {
  const interval_seconds = intervalMinutes * 60;
  return allSchedules
    .filter((s) => s.target.media_type === domain)
    .map((s) => ({
      target: rssTargetToInput(s.target),
      revision: s.revision,
      interval_seconds,
      enabled: s.enabled,
    }));
}
