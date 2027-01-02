import type { ApplicationKeyStatus, KeyApplication } from './api.generated';

export const applicationKeyLabels: Record<KeyApplication, string> = {
  native: 'Native',
  sonarr: 'Sonarr',
  radarr: 'Radarr',
};

export const applicationKeyApps = Object.keys(applicationKeyLabels) as KeyApplication[];

export function parseApplicationKeyList(items: unknown): ApplicationKeyStatus[] | null {
  if (!Array.isArray(items) || items.length !== applicationKeyApps.length) return null;
  const rows: ApplicationKeyStatus[] = [];
  for (const application of applicationKeyApps) {
    const row = items.find(
      (item): item is Record<string, unknown> =>
        item !== null && typeof item === 'object' && 'application' in item && item.application === application,
    );
    if (!row) return null;
    const { revision, configured, managed_by_environment } = row;
    if (
      typeof revision !== 'number' ||
      !Number.isSafeInteger(revision) ||
      revision < 0 ||
      typeof configured !== 'boolean' ||
      typeof managed_by_environment !== 'boolean' ||
      (managed_by_environment && !configured) ||
      (configured && !managed_by_environment && revision <= 0)
    ) {
      return null;
    }
    rows.push({ application, revision, configured, managed_by_environment });
  }
  return rows;
}
