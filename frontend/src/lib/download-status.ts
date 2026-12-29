import type { DownloadDiagnostic, DownloadItem, DownloadStatus } from './api.generated';
import { formatBytes } from './backup-view.ts';

const STATUS: Record<DownloadStatus, string> = {
  queued: 'Queued', downloading: 'Downloading', paused: 'Paused', stalled: 'Stalled',
  completed: 'Completed', warning: 'Warning', failed: 'Failed', unknown: 'Unknown state'
};
const DIAGNOSTIC: Record<DownloadDiagnostic, string> = {
  error: 'The client reports an error',
  missing_files: 'Files are missing in the client',
  stalled: 'No data is arriving',
  metadata: 'Fetching the torrent information',
  dht_disabled: 'Cannot fetch the torrent information, because DHT is off in the client',
  unknown_state: 'The client reports a state that hrrdarr does not know',
  verifying: 'Verifying', repairing: 'Repairing', extracting: 'Unpacking', moving: 'Moving files',
  post_processing: 'Post-processing',
  disk_full: 'Unpacking failed, because the disk is full or not writable'
};

type Job = Pick<DownloadItem, 'status' | 'diagnostic' | 'message' | 'progress' | 'size_bytes' | 'remaining_bytes' | 'eta_seconds' | 'completed'>;

export const statusLabel = ({ status, progress }: Job): string => `${STATUS[status] ?? status} · ${Math.round(progress * 100)}%`;

/** What is going on, in the client's own words when it gave any. */
export function reason({ status, diagnostic, message }: Job): string | null {
  const known = diagnostic ? DIAGNOSTIC[diagnostic] ?? diagnostic : null;
  if (!message) return known;
  // A failed job names its own cause. The diagnostic then only says how hrrdarr classed it.
  if (status === 'failed' && diagnostic !== 'disk_full') return message;
  return known && diagnostic !== 'error' ? `${known}: ${message}` : message;
}

export function timeLeft(seconds: number): string {
  const minutes = Math.ceil(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  return hours < 24 ? `${hours} h ${minutes % 60} min` : `${Math.floor(hours / 24)} d ${hours % 24} h`;
}

/** Size, and for a job that is still transferring what is left of it. */
export function transfer({ status, size_bytes, remaining_bytes, eta_seconds, completed }: Job): string {
  const size = size_bytes > 0 ? formatBytes(size_bytes) : 'Unknown size';
  if (completed || status === 'failed' || !remaining_bytes) return size;
  const time = eta_seconds === null || eta_seconds === undefined ? 'time left unknown' : `about ${timeLeft(eta_seconds)}`;
  return `${formatBytes(remaining_bytes)} of ${size} left · ${status === 'downloading' || (status === 'warning' && !!eta_seconds) ? time : status === 'warning' ? 'time left unknown' : 'not transferring'}`;
}
