import type { MediaDomain } from './api.generated';

export type CommandMessageTone = 'running' | 'completed' | 'failed' | 'cancelled';

export interface CommandToast {
  readonly key: string;
  readonly domain: MediaDomain;
  readonly title: string;
  readonly statusLabel: string;
  readonly detail: string;
  readonly tone: CommandMessageTone;
  readonly updatedAt: number;
}

const KNOWN_COMMANDS: Readonly<Record<string, string>> = {
  RefreshSeries: 'Refresh Series',
  RefreshMovie: 'Refresh Movie',
  RescanSeries: 'Rescan Series',
  RescanMovie: 'Rescan Movie',
  RescanFolders: 'Rescan Folders',
  EpisodeSearch: 'Episode Search',
  SeasonSearch: 'Season Search',
  SeriesSearch: 'Series Search',
  MoviesSearch: 'Movie Search',
  MissingEpisodeSearch: 'Missing Episode Search',
  CutoffUnmetEpisodeSearch: 'Cutoff Unmet Search',
  MissingMoviesSearch: 'Missing Movie Search',
  CutoffUnmetMoviesSearch: 'Cutoff Unmet Search',
  RssSync: 'RSS Sync',
  RefreshMonitoredDownloads: 'Refresh Downloads',
  DownloadedEpisodesScan: 'Downloaded Episodes Scan',
  DownloadedMoviesScan: 'Downloaded Movies Scan',
  RenameFiles: 'Rename Files',
  RenameSeries: 'Rename Series',
  RenameMovie: 'Rename Movie',
  CheckHealth: 'Health Check',
  Backup: 'Backup',
  ApplicationUpdate: 'Application Update',
  ImportListSync: 'Import List Sync',
  RefreshCollections: 'Refresh Collections',
  Housekeeping: 'Housekeeping',
  ClearBlocklist: 'Clear Blocklist',
  DeleteLogFiles: 'Delete Log Files',
};

export function formatCommandName(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return 'Background task';
  if (Object.hasOwn(KNOWN_COMMANDS, trimmed)) return KNOWN_COMMANDS[trimmed];
  return trimmed
    .replaceAll('_', ' ')
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .replace(/\bRss\b/gi, 'RSS')
    .replace(/\bTv\b/gi, 'TV')
    .trim();
}

export function classifyCommandStatus(status: string, result?: string): {
  tone: CommandMessageTone;
  statusLabel: string;
  terminal: boolean;
} {
  const normalized = status.toLowerCase();
  const normalizedResult = typeof result === 'string' ? result.toLowerCase() : '';
  if (normalized === 'failed' || normalizedResult === 'unsuccessful') {
    return { tone: 'failed', statusLabel: 'Failed', terminal: true };
  }
  if (normalized === 'cancelled' || normalized === 'aborted') {
    return { tone: 'cancelled', statusLabel: 'Cancelled', terminal: true };
  }
  if (normalized === 'completed' || normalized === 'succeeded') {
    return { tone: 'completed', statusLabel: 'Completed', terminal: true };
  }
  if (normalized === 'started' || normalized === 'running') {
    return { tone: 'running', statusLabel: 'Running', terminal: false };
  }
  return { tone: 'running', statusLabel: 'Queued', terminal: false };
}

export interface CommandResourceLike {
  id?: number | string;
  name?: string;
  commandName?: string;
  status?: string;
  result?: string;
  message?: string;
  body?: { message?: string; sendUpdatesToClient?: boolean } | null;
}

export interface CommandMessageSnapshot {
  readonly items: readonly CommandToast[];
}

const MAX_TOASTS = 5;
const COMPLETE_DISMISS_MS = 6_000;
const FAILED_DISMISS_MS = 10_000;

export class CommandMessageStore {
  private readonly items = new Map<string, CommandToast>();
  private readonly timers = new Map<string, ReturnType<typeof setTimeout>>();
  private readonly listeners = new Set<(snapshot: CommandMessageSnapshot) => void>();

  private emit() {
    const snapshot = this.snapshot();
    for (const listener of this.listeners) {
      listener(snapshot);
    }
  }

  snapshot(): CommandMessageSnapshot {
    const list = Array.from(this.items.values()).sort((a, b) => b.updatedAt - a.updatedAt);
    return { items: list };
  }

  subscribe(listener: (snapshot: CommandMessageSnapshot) => void): () => void {
    this.listeners.add(listener);
    listener(this.snapshot());
    return () => {
      this.listeners.delete(listener);
    };
  }

  ingest(domain: MediaDomain, resource: unknown, now = Date.now()): CommandToast | null {
    if (!resource || typeof resource !== 'object' || Array.isArray(resource)) return null;
    const cmd = resource as CommandResourceLike;
    if (cmd.body && cmd.body.sendUpdatesToClient === false) return null;
    const rawName = typeof cmd.name === 'string' && cmd.name ? cmd.name : typeof cmd.commandName === 'string' ? cmd.commandName : '';
    const rawStatus = typeof cmd.status === 'string' ? cmd.status : '';
    if (!rawName && !rawStatus) return null;

    const title = formatCommandName(rawName);
    const { tone, statusLabel, terminal } = classifyCommandStatus(rawStatus || 'queued', cmd.result);
    const rawDetail =
      typeof cmd.message === 'string' && cmd.message.trim()
        ? cmd.message.trim()
        : typeof cmd.body?.message === 'string' && cmd.body.message.trim()
          ? cmd.body.message.trim()
          : '';
    const idPart = cmd.id !== undefined && cmd.id !== null ? String(cmd.id) : title;
    const key = `${domain}:${idPart}`;
    const next: CommandToast = {
      key,
      domain,
      title,
      statusLabel,
      detail: rawDetail,
      tone,
      updatedAt: now,
    };

    const existingTimer = this.timers.get(key);
    if (existingTimer) {
      clearTimeout(existingTimer);
      this.timers.delete(key);
    }

    this.items.set(key, next);
    while (this.items.size > MAX_TOASTS) {
      const oldest = Array.from(this.items.values()).sort((a, b) => a.updatedAt - b.updatedAt)[0];
      if (!oldest) break;
      this.removeInternal(oldest.key);
    }

    if (terminal) {
      const delay = tone === 'failed' ? FAILED_DISMISS_MS : COMPLETE_DISMISS_MS;
      const timer = setTimeout(() => {
        this.dismiss(key);
      }, delay);
      this.timers.set(key, timer);
    }

    this.emit();
    return next;
  }

  private removeInternal(key: string) {
    const timer = this.timers.get(key);
    if (timer) {
      clearTimeout(timer);
      this.timers.delete(key);
    }
    this.items.delete(key);
  }

  dismiss(key: string): boolean {
    if (!this.items.has(key)) return false;
    this.removeInternal(key);
    this.emit();
    return true;
  }

  clear(domain?: MediaDomain): void {
    for (const item of this.items.values()) {
      if (!domain || item.domain === domain) this.removeInternal(item.key);
    }
    this.emit();
  }
}

export const commandMessages = new CommandMessageStore();
