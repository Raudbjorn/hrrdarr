import type { MediaDomain } from './api.generated';
import { negotiateSignalR, signalrWebSocketUrl, type SignalRApplication } from './api.ts';
import { onReconnect } from './connection.ts';
import {
  combineConnectionStates,
  computeReconnectDelay,
  encodeSignalRHandshake,
  encodeSignalRPing,
  extractPushEvent,
  isHandshakeResponse,
  isPingFrame,
  parseSignalRFrames,
  type RealtimeConnectionState,
  type RealtimePushEvent,
  type RealtimeTopic,
} from './signalr-protocol.ts';

export type { RealtimeConnectionState, RealtimePushEvent, RealtimeTopic };

export interface RealtimeStatusSnapshot {
  readonly overall: RealtimeConnectionState;
  readonly tv: RealtimeConnectionState;
  readonly movies: RealtimeConnectionState;
}

const PING_INTERVAL_MS = 15_000;
const IDLE_TIMEOUT_MS = 40_000;

interface HubSlot {
  readonly domain: MediaDomain;
  readonly app: SignalRApplication;
  state: RealtimeConnectionState;
  socket: WebSocket | null;
  abort: AbortController | null;
  retryTimer: ReturnType<typeof setTimeout> | undefined;
  pingTimer: ReturnType<typeof setInterval> | undefined;
  idleTimer: ReturnType<typeof setTimeout> | undefined;
  attempt: number;
  everConnected: boolean;
  handshakeDone: boolean;
  unsupported: boolean;
  generation: number;
}

function createSlot(domain: MediaDomain, app: SignalRApplication): HubSlot {
  return {
    domain,
    app,
    state: 'idle',
    socket: null,
    abort: null,
    retryTimer: undefined,
    pingTimer: undefined,
    idleTimer: undefined,
    attempt: 0,
    everConnected: false,
    handshakeDone: false,
    unsupported: false,
    generation: 0,
  };
}

/**
 * Dual-domain SignalR WebSocket client connecting to `/sonarr/signalr/messages` (TV) and
 * `/radarr/signalr/messages` (Movies) with graceful exponential reconnect and polling fallback.
 */
export class RealtimeHubManager {
  private readonly slots: Record<MediaDomain, HubSlot> = {
    tv: createSlot('tv', 'sonarr'),
    movies: createSlot('movies', 'radarr'),
  };
  private readonly topicListeners = new Map<RealtimeTopic, Set<(event: RealtimePushEvent) => void>>();
  private readonly statusListeners = new Set<(status: RealtimeStatusSnapshot) => void>();
  private running = false;
  private unwatchReconnect: (() => void) | null = null;
  private visibilityHandler: (() => void) | null = null;
  private onlineHandler: (() => void) | null = null;

  status(): RealtimeStatusSnapshot {
    const tv = this.slots.tv.state;
    const movies = this.slots.movies.state;
    return { overall: combineConnectionStates(tv, movies), tv, movies };
  }

  private emitStatus() {
    const snapshot = this.status();
    for (const listener of this.statusListeners) {
      listener(snapshot);
    }
  }

  private emitEvent(event: RealtimePushEvent) {
    const listeners = this.topicListeners.get(event.topic);
    if (!listeners) return;
    for (const listener of listeners) {
      listener(event);
    }
  }

  private setSlotState(slot: HubSlot, next: RealtimeConnectionState) {
    if (slot.state === next) return;
    slot.state = next;
    this.emitStatus();
  }

  private clearSlotTimers(slot: HubSlot) {
    clearTimeout(slot.retryTimer);
    slot.retryTimer = undefined;
    clearInterval(slot.pingTimer);
    slot.pingTimer = undefined;
    clearTimeout(slot.idleTimer);
    slot.idleTimer = undefined;
  }

  private teardownSlot(slot: HubSlot) {
    slot.generation++;
    this.clearSlotTimers(slot);
    slot.abort?.abort();
    slot.abort = null;
    slot.handshakeDone = false;
    const socket = slot.socket;
    slot.socket = null;
    if (socket) {
      socket.onopen = null;
      socket.onmessage = null;
      socket.onerror = null;
      socket.onclose = null;
      try {
        if (socket.readyState === WebSocket.CONNECTING || socket.readyState === WebSocket.OPEN) {
          socket.close();
        }
      } catch {
        // Ignore browser close errors during teardown.
      }
    }
  }

  private armIdleWatchdog(slot: HubSlot, generation: number) {
    clearTimeout(slot.idleTimer);
    slot.idleTimer = setTimeout(() => {
      if (!this.running || slot.generation !== generation) return;
      this.scheduleReconnect(slot, false);
    }, IDLE_TIMEOUT_MS);
  }

  private scheduleReconnect(slot: HubSlot, unsupported: boolean) {
    this.teardownSlot(slot);
    if (!this.running) {
      this.setSlotState(slot, 'idle');
      return;
    }
    slot.unsupported = unsupported;
    const nextState: RealtimeConnectionState = unsupported || slot.attempt >= 2 ? 'polling' : 'reconnecting';
    this.setSlotState(slot, nextState);
    const delay = computeReconnectDelay(slot.attempt, unsupported);
    slot.attempt = Math.min(slot.attempt + 1, 10);
    const generation = slot.generation;
    slot.retryTimer = setTimeout(() => {
      if (!this.running || slot.generation !== generation) return;
      void this.connectSlot(slot);
    }, delay);
  }

  private async connectSlot(slot: HubSlot) {
    if (!this.running || typeof WebSocket === 'undefined') {
      this.setSlotState(slot, 'polling');
      return;
    }
    this.teardownSlot(slot);
    const generation = slot.generation;
    this.setSlotState(slot, slot.everConnected ? 'reconnecting' : 'connecting');
    const abort = new AbortController();
    slot.abort = abort;

    const negotiated = await negotiateSignalR(slot.app, abort.signal);
    if (!this.running || slot.generation !== generation) return;
    if (!negotiated.ok) {
      const unsupported =
        negotiated.status === 404 ||
        negotiated.status === 405 ||
        negotiated.status === 501 ||
        negotiated.status === 401 ||
        negotiated.status === 403;
      this.scheduleReconnect(slot, unsupported);
      return;
    }

    const ticket = negotiated.data.connectionToken ?? negotiated.data.connectionId;
    let socket: WebSocket;
    try {
      socket = new WebSocket(signalrWebSocketUrl(slot.app, ticket));
    } catch {
      this.scheduleReconnect(slot, true);
      return;
    }
    slot.socket = socket;
    slot.handshakeDone = false;
    this.armIdleWatchdog(slot, generation);

    socket.onopen = () => {
      if (!this.running || slot.generation !== generation) return;
      try {
        socket.send(encodeSignalRHandshake());
      } catch {
        this.scheduleReconnect(slot, false);
      }
    };

    socket.onmessage = (event) => {
      if (!this.running || slot.generation !== generation) return;
      if (typeof event.data !== 'string') return;
      this.armIdleWatchdog(slot, generation);
      const frames = parseSignalRFrames(event.data);
      for (const frame of frames) {
        if (!slot.handshakeDone) {
          const handshake = isHandshakeResponse(frame);
          if (handshake) {
            if (!handshake.ok) {
              this.scheduleReconnect(slot, false);
              return;
            }
            slot.handshakeDone = true;
            const reconnected = slot.everConnected;
            slot.everConnected = true;
            slot.attempt = 0;
            slot.unsupported = false;
            this.setSlotState(slot, 'live');
            clearInterval(slot.pingTimer);
            slot.pingTimer = setInterval(() => {
              if (!this.running || slot.generation !== generation || socket.readyState !== WebSocket.OPEN) return;
              try {
                socket.send(encodeSignalRPing());
              } catch {
                this.scheduleReconnect(slot, false);
              }
            }, PING_INTERVAL_MS);
            if (reconnected) {
              this.emitEvent({
                domain: slot.domain,
                topic: 'resync',
                action: 'sync',
                receivedAt: Date.now(),
              });
            }
            continue;
          }
        }
        if (frame.type === 7 || !slot.handshakeDone) {
          this.scheduleReconnect(slot, false);
          return;
        }
        if (isPingFrame(frame)) {
          if (socket.readyState === WebSocket.OPEN) {
            try {
              socket.send(encodeSignalRPing());
            } catch {
              // Close handler will reconnect.
            }
          }
          continue;
        }
        const push = extractPushEvent(frame, slot.domain);
        if (push) {
          this.emitEvent(push);
        }
      }
    };

    socket.onerror = () => {
      // Browser always follows onerror with onclose; avoid double scheduling.
    };

    socket.onclose = () => {
      if (!this.running || slot.generation !== generation) return;
      this.scheduleReconnect(slot, false);
    };
  }

  private nudgeDisconnected() {
    if (!this.running) return;
    if (typeof document !== 'undefined' && document.hidden) return;
    for (const domain of ['tv', 'movies'] as const) {
      const slot = this.slots[domain];
      if (slot.state !== 'live' && slot.state !== 'connecting' && !slot.unsupported) {
        slot.attempt = 0;
        void this.connectSlot(slot);
      }
    }
  }

  start(): () => void {
    if (this.running) return () => this.stop();
    this.running = true;
    void this.connectSlot(this.slots.tv);
    void this.connectSlot(this.slots.movies);
    this.unwatchReconnect = onReconnect(() => {
      for (const domain of ['tv', 'movies'] as const) {
        this.slots[domain].unsupported = false;
      }
      this.nudgeDisconnected();
    });
    if (typeof document !== 'undefined') {
      this.visibilityHandler = () => {
        if (!document.hidden) this.nudgeDisconnected();
      };
      document.addEventListener('visibilitychange', this.visibilityHandler);
    }
    if (typeof window !== 'undefined') {
      this.onlineHandler = () => this.nudgeDisconnected();
      window.addEventListener('online', this.onlineHandler);
    }
    return () => this.stop();
  }

  stop(): void {
    if (!this.running) return;
    this.running = false;
    this.unwatchReconnect?.();
    this.unwatchReconnect = null;
    if (this.visibilityHandler && typeof document !== 'undefined') {
      document.removeEventListener('visibilitychange', this.visibilityHandler);
      this.visibilityHandler = null;
    }
    if (this.onlineHandler && typeof window !== 'undefined') {
      window.removeEventListener('online', this.onlineHandler);
      this.onlineHandler = null;
    }
    this.teardownSlot(this.slots.tv);
    this.teardownSlot(this.slots.movies);
    this.slots.tv.state = 'idle';
    this.slots.movies.state = 'idle';
    this.slots.tv.attempt = 0;
    this.slots.movies.attempt = 0;
    this.slots.tv.everConnected = false;
    this.slots.movies.everConnected = false;
    this.emitStatus();
  }

  subscribe(topics: readonly RealtimeTopic[], listener: (event: RealtimePushEvent) => void): () => void {
    for (const topic of topics) {
      let set = this.topicListeners.get(topic);
      if (!set) {
        set = new Set();
        this.topicListeners.set(topic, set);
      }
      set.add(listener);
    }
    return () => {
      for (const topic of topics) {
        const set = this.topicListeners.get(topic);
        set?.delete(listener);
        if (set && set.size === 0) this.topicListeners.delete(topic);
      }
    };
  }

  subscribeStatus(listener: (status: RealtimeStatusSnapshot) => void): () => void {
    this.statusListeners.add(listener);
    listener(this.status());
    return () => {
      this.statusListeners.delete(listener);
    };
  }
}

export const realtimeHub = new RealtimeHubManager();

// A single write can emit several entity, queue and calendar events in one burst.
export function refreshOn(topics: readonly RealtimeTopic[], refresh: () => void, fallbackMs?: number) {
  let pending: ReturnType<typeof setTimeout> | undefined;
  const unsubscribe = realtimeHub.subscribe([...topics, 'resync'], () => {
    pending ??= setTimeout(() => {
      pending = undefined;
      if (!document.hidden) refresh();
    }, 100);
  });
  const fallback = fallbackMs && setInterval(() => {
    if (!document.hidden && realtimeHub.status().overall !== 'live') refresh();
  }, fallbackMs);
  return () => { unsubscribe(); clearTimeout(pending); clearInterval(fallback); };
}
