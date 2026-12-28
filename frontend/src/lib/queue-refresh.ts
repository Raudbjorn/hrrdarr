import type { QueueSnapshot } from './api.generated';

const reasons: Record<string, string> = {
  interrupted: 'The refresh was interrupted. Try again.',
  provider_changed: 'The client settings changed. Check the client and its refresh schedule.',
  provider_unavailable: 'The client is unavailable. Check that it is enabled for this library.',
  refresh_timeout: 'The download client took too long to respond.',
  refresh_failed: 'Unable to retrieve items from the download client. Review its connection, authentication and protocol settings.',
  refresh_limit: 'The download queue exceeded the refresh limits.',
  storage_error: 'The refresh could not be saved. Check database storage.',
  command_history_full: 'The command queue is full. Wait for commands to finish.',
  command_conflict: 'Another command conflicts with this refresh. Try again later.',
};

export function refreshProblem(code: string): string {
  return reasons[code] ?? 'The refresh could not finish. Check System Health.';
}

export function staleWarning(snapshot: QueueSnapshot): string {
  if (snapshot.failed_at == null || !snapshot.refresh_error) return '';
  const date = (seconds: number) => new Date(seconds * 1000).toLocaleString();
  return `Refresh failed at ${date(snapshot.failed_at)}. ${refreshProblem(snapshot.refresh_error)} Showing the earlier observation from ${date(snapshot.observed_at)}.`;
}
