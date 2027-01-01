export type UnresolvedWriteKind = 'search' | 'grab' | 'import' | 'library' | 'settings';

export type UnresolvedWriteInput = {
  key: string;
  requestId?: string;
  kind: UnresolvedWriteKind;
  summary: string;
  routeHash?: string;
  onReconcile?: () => void | Promise<void>;
};

export type UnresolvedWriteRecord = {
  readonly key: string;
  readonly requestId: string;
  readonly kind: UnresolvedWriteKind;
  readonly summary: string;
  readonly routeHash: string | null;
  readonly onReconcile?: () => void | Promise<void>;
  readonly createdAt: number;
  readonly dismissed: boolean;
};

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const MAX_SUMMARY_LENGTH = 200;

function generateUuid(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  const bytes = new Uint8Array(16);
  if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < bytes.length; i++) bytes[i] = Math.floor(Math.random() * 256);
  }
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

function sanitizeSummary(summary: string): string {
  const clean = summary.replace(/[\u0000-\u001f\u007f-\u009f]/g, ' ').replace(/\s+/g, ' ').trim();
  if (!clean) return 'Write outcome unknown.';
  return clean.length > MAX_SUMMARY_LENGTH ? `${clean.slice(0, MAX_SUMMARY_LENGTH)}…` : clean;
}

function sanitizeRequestId(requestId: string | undefined, fallback: () => string): string {
  if (requestId && UUID_PATTERN.test(requestId.trim())) {
    return requestId.trim().toLowerCase();
  }
  return fallback();
}

/**
 * In-memory registry of unresolved write operations across the app shell.
 * Survives route transitions until explicitly reconciled or dismissed, never persists
 * secrets to browser storage, and never auto-retries unknown mutations.
 */
export class UnresolvedWriteRegistry {
  private readonly records = new Map<string, UnresolvedWriteRecord>();
  private readonly listeners = new Set<(items: readonly UnresolvedWriteRecord[]) => void>();
  private readonly nextId: () => string;

  constructor(nextId: () => string = generateUuid) {
    this.nextId = nextId;
  }

  private emit() {
    const snapshot = this.visible();
    for (const listener of this.listeners) {
      listener(snapshot);
    }
  }

  /**
   * Records or updates an unresolved write entry. Reuses the existing request UUID for
   * the same key unless a new explicit requestId is provided (which also un-dismisses).
   */
  record(input: UnresolvedWriteInput): UnresolvedWriteRecord {
    const existing = this.records.get(input.key);
    const normalizedExplicit =
      input.requestId && UUID_PATTERN.test(input.requestId.trim())
        ? input.requestId.trim().toLowerCase()
        : undefined;
    const isNewRequest =
      !existing || (normalizedExplicit !== undefined && normalizedExplicit !== existing.requestId);
    const requestId = isNewRequest
      ? sanitizeRequestId(input.requestId, this.nextId)
      : existing.requestId;
    const routeHash =
      input.routeHash && input.routeHash.startsWith('#/') ? input.routeHash : null;
    const next: UnresolvedWriteRecord = {
      key: input.key,
      requestId,
      kind: input.kind,
      summary: sanitizeSummary(input.summary),
      routeHash,
      onReconcile: input.onReconcile,
      createdAt: isNewRequest ? Date.now() : existing.createdAt,
      dismissed: isNewRequest ? false : existing.dismissed,
    };
    const changed =
      !existing ||
      existing.requestId !== next.requestId ||
      existing.kind !== next.kind ||
      existing.summary !== next.summary ||
      existing.routeHash !== next.routeHash ||
      existing.onReconcile !== next.onReconcile ||
      existing.dismissed !== next.dismissed;
    if (changed) {
      this.records.set(input.key, next);
      this.emit();
    }
    return next;
  }

  /** Convenience helper for boolean/SettingsWriteState flags: records when active, resolves when false. */
  sync(active: boolean, input: UnresolvedWriteInput): void {
    if (active) {
      this.record(input);
    } else {
      this.resolve(input.key);
    }
  }

  /** Marks an unresolved write as reconciled and removes it from the banner. */
  resolve(key: string): boolean {
    if (!this.records.delete(key)) return false;
    this.emit();
    return true;
  }

  /**
   * Explicitly hides a banner entry without claiming the write succeeded or retrying it.
   * The entry reappears if the key resolves and later enters a new uncertain write,
   * or receives a new requestId.
   */
  dismiss(key: string): boolean {
    const existing = this.records.get(key);
    if (!existing || existing.dismissed) return false;
    this.records.set(key, { ...existing, dismissed: true });
    this.emit();
    return true;
  }

  /** Returns all active (non-dismissed) unresolved writes in creation order. */
  visible(): UnresolvedWriteRecord[] {
    return Array.from(this.records.values())
      .filter((item) => !item.dismissed)
      .sort((a, b) => a.createdAt - b.createdAt);
  }

  /** Returns all tracked entries including dismissed ones (for inspection/tests). */
  all(): UnresolvedWriteRecord[] {
    return Array.from(this.records.values()).sort((a, b) => a.createdAt - b.createdAt);
  }

  subscribe(listener: (items: readonly UnresolvedWriteRecord[]) => void): () => void {
    this.listeners.add(listener);
    listener(this.visible());
    return () => {
      this.listeners.delete(listener);
    };
  }

  clear(): void {
    if (this.records.size === 0) return;
    this.records.clear();
    this.emit();
  }
}

export const unresolvedWrites = new UnresolvedWriteRegistry();
