import type { RescanCommand } from './api.generated';

const SKIPPED: Record<string, string> = {
  root_missing: 'The library root folder is missing, so nothing was changed. Check that its drive is mounted.',
  root_empty: 'The library root folder is empty, so nothing was changed. Check that its drive is mounted.',
};
const FAILED: Record<string, string> = {
  storage_error: 'The folder or the database could not be read. Check permissions and try again.',
  target_changed: 'The title changed during the scan. Scan again.',
};
const count = (files: number | null) => `${files ?? 0} ${files === 1 ? 'file' : 'files'}`;

export const rescanSettled = (command: RescanCommand) => ['succeeded', 'skipped', 'failed', 'cancelled'].includes(command.status);

/** What a scan did, in words. Unknown codes stay visible so they can be reported. */
export function rescanText(command: RescanCommand): string {
  switch (command.status) {
    case 'queued': return 'Scan queued…';
    case 'running': return 'Scanning the folder…';
    case 'retry_wait': return 'The scan will be tried again shortly…';
    case 'succeeded': {
      if (command.attempts > 1) return 'Scan finished after a retry.';
      if (!command.files_adopted && !command.files_removed) return 'Scan finished. Nothing new was found.';
      const removed = command.files_removed ? ` ${count(command.files_removed)} no longer on disk.` : '';
      return `Scan finished. ${count(command.files_adopted)} added to the library.${removed}`;
    }
    case 'skipped': return SKIPPED[command.skip_reason ?? ''] ?? `The scan was skipped (${command.skip_reason ?? 'no reason given'}).`;
    case 'cancelled': return 'The scan was cancelled.';
    case 'failed': return FAILED[command.error_code ?? ''] ?? `The scan failed (${command.error_code ?? 'no reason given'}).`;
  }
}
