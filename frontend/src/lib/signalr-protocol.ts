import type { MediaDomain } from './api.generated';

/** ASCII Record Separator terminating every SignalR JSON hub frame. */
export const SIGNALR_RS = '\x1e';
export const SIGNALR_MAX_FRAME_CHARS = 1024 * 1024 + 128;

export const SIGNALR_CHANNELS = [
  'series',
  'movie',
  'episode',
  'episodefile',
  'moviefile',
  'collection',
  'command',
  'queue',
  'queue/details',
  'queue/status',
  'health',
  'tag',
  'qualitydefinition',
  'downloadclient',
  'indexer',
  'importlist',
  'notification',
  'metadata',
  'rootfolder',
  'system/task',
  'calendar',
  'wanted/missing',
  'wanted/cutoff',
  'version',
] as const;

export type SignalRChannel = (typeof SIGNALR_CHANNELS)[number];
export type RealtimeTopic = SignalRChannel | 'resync';
export type RealtimeConnectionState = 'idle' | 'connecting' | 'live' | 'reconnecting' | 'polling';

export interface SignalRFrame {
  type?: number;
  target?: string;
  arguments?: unknown[];
  error?: string;
}

export interface RealtimePushEvent {
  readonly domain: MediaDomain;
  readonly topic: RealtimeTopic;
  readonly action: string;
  readonly resource?: unknown;
  readonly receivedAt: number;
}

export function encodeSignalRHandshake(): string {
  return `${JSON.stringify({ protocol: 'json', version: 1 })}${SIGNALR_RS}`;
}

export function encodeSignalRPing(): string {
  return `${JSON.stringify({ type: 6 })}${SIGNALR_RS}`;
}

/**
 * Splits a SignalR WebSocket text message on ASCII 0x1E and parses valid JSON frames.
 * Rejects oversized frames cleanly so malformed payloads never crash the hub listener.
 */
export function parseSignalRFrames(raw: string): SignalRFrame[] {
  if (typeof raw !== 'string' || !raw || raw.length > SIGNALR_MAX_FRAME_CHARS) return [];
  const parts = raw.split(SIGNALR_RS);
  const frames: SignalRFrame[] = [];
  for (const part of parts) {
    if (!part) continue;
    try {
      const parsed = JSON.parse(part) as unknown;
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        frames.push(parsed as SignalRFrame);
      }
    } catch {
      // Ignore malformed frames; the connection watchdog or server will recover.
    }
  }
  return frames;
}

export function isHandshakeResponse(frame: SignalRFrame): { ok: true } | { ok: false; error: string } | null {
  if (typeof frame.type === 'number') return null;
  if (typeof frame.error === 'string' && frame.error.length > 0) {
    return { ok: false, error: frame.error };
  }
  return { ok: true };
}

export function isPingFrame(frame: SignalRFrame): boolean {
  return frame.type === 6;
}

/**
 * Normalizes a SignalR `receiveMessage` invocation frame into a typed `RealtimePushEvent`.
 */
export function extractPushEvent(
  frame: SignalRFrame,
  domain: MediaDomain,
  now = Date.now(),
): RealtimePushEvent | null {
  if (frame.type !== 1 || frame.target !== 'receiveMessage' || !Array.isArray(frame.arguments)) {
    return null;
  }
  const envelope = frame.arguments[0];
  if (!envelope || typeof envelope !== 'object' || Array.isArray(envelope)) return null;
  const record = envelope as { name?: unknown; body?: unknown };
  if (typeof record.name !== 'string' || !record.name) return null;
  const topic = record.name.toLowerCase() as SignalRChannel;
  if (!SIGNALR_CHANNELS.includes(topic)) return null;
  const body =
    record.body && typeof record.body === 'object' && !Array.isArray(record.body)
      ? (record.body as { action?: unknown; resource?: unknown })
      : null;
  const action = typeof body?.action === 'string' && body.action ? body.action : 'sync';
  return {
    domain,
    topic,
    action,
    ...(body && 'resource' in body ? { resource: body.resource } : {}),
    receivedAt: now,
  };
}

const FIRST_RETRY_MS = 1_000;
const MAX_RETRY_MS = 30_000;
const UNSUPPORTED_RETRY_MS = 60_000;

export function computeReconnectDelay(attempt: number, unsupported = false): number {
  if (unsupported) return UNSUPPORTED_RETRY_MS;
  const clamped = Math.max(0, Math.min(attempt, 10));
  return Math.min(MAX_RETRY_MS, FIRST_RETRY_MS * 2 ** clamped);
}

export function combineConnectionStates(
  tv: RealtimeConnectionState,
  movies: RealtimeConnectionState,
): RealtimeConnectionState {
  if (tv === 'live' && movies === 'live') return 'live';
  if (tv === 'reconnecting' || movies === 'reconnecting') return 'reconnecting';
  if (tv === 'connecting' || movies === 'connecting') return 'connecting';
  if (tv === 'polling' || movies === 'polling') return 'polling';
  return 'idle';
}
