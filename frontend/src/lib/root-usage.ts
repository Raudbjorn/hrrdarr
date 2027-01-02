import { confirmAction } from './confirm-dialog.ts';
import type { MediaDomain, RootFolder, RootUsage } from './api.generated';
import { rootUsage } from './api.ts';
import { formatBytes } from './backup-view.ts';

const NAMED = 5;
const few = (names: string[]) => names.length > NAMED
  ? `${names.slice(0, NAMED).join(', ')} and ${names.length - NAMED} more` : names.join(', ');

/** "1.2 TB free", or nothing when the folder could not be measured. */
export const freeSpace = (root: RootFolder) => root.free_space === null ? '' : `${formatBytes(root.free_space)} free`;

/** Why registering this path is probably a mistake. Empty when nothing overlaps. */
export function overlapWarning(usage: RootUsage): string {
  const reasons = [
    ...(usage.title_folder ? [`${usage.path} is in the folder of “${usage.title_folder}”. A root folder holds one folder for each title.`] : []),
    ...(usage.overlapping_root ? [`${usage.path} overlaps the root folder ${usage.overlapping_root}. The same titles would appear under both.`] : []),
  ];
  return reasons.join('\n\n');
}

/** What stops working when this root is removed. */
export function removalEffects(usage: RootUsage): string[] {
  const titles = usage.media_type === 'tv' ? 'Series' : 'Movies';
  return [
    ...(usage.titles ? [`${titles} in this folder, which stay in the library: ${usage.titles}.`] : []),
    ...(usage.import_lists.length ? [`Import lists that will stop adding titles: ${few(usage.import_lists)}.`] : []),
    ...(usage.collections.length ? [`Collections that will no longer be monitored: ${few(usage.collections)}.`] : []),
  ];
}

/** Asks before registering a path that overlaps a title or another root. A failed check never blocks. */
export async function confirmNewRoot(domain: MediaDomain, path: string): Promise<boolean> {
  const usage = await rootUsage(domain, path.trim());
  const warning = usage.ok ? overlapWarning(usage.data) : '';
  return !warning || await confirmAction(`${warning}\n\nAdd it anyway?`);
}
