export type ConfirmTone = 'default' | 'danger';

export interface ConfirmOptions {
  title?: string;
  message: string;
  confirmLabel?: string;
  cancelLabel?: string;
  tone?: ConfirmTone;
}

export interface ActiveConfirmRequest {
  readonly id: number;
  readonly title: string;
  readonly message: string;
  readonly confirmLabel: string;
  readonly cancelLabel: string;
  readonly tone: ConfirmTone;
  readonly opener: HTMLElement | null;
}

interface QueuedConfirm {
  request: ActiveConfirmRequest;
  resolve: (accepted: boolean) => void;
}

const DANGER_PATTERN =
  /\b(delete|remove|permanently|cannot be undone|revoke|disconnect|forget|clear|cancel entire|replace existing|replaces an existing|install hrrdarr)\b/i;
const DISCARD_PATTERN = /\b(discard|replace (this|the|your) (draft|current|unsaved)|leave this root)\b/i;

export function normalizeConfirmOptions(input: string | ConfirmOptions): Required<ConfirmOptions> {
  const opts: ConfirmOptions = typeof input === 'string' ? { message: input } : input;
  const message = opts.message.trim();
  const isDanger = opts.tone === 'danger' || (opts.tone === undefined && DANGER_PATTERN.test(message));
  const isDiscard = !isDanger && DISCARD_PATTERN.test(message);
  const title =
    opts.title ??
    (isDanger ? 'Confirm destructive action' : isDiscard ? 'Discard unsaved changes?' : 'Confirm action');
  const confirmLabel = opts.confirmLabel ?? (isDiscard ? 'Discard' : 'Confirm');
  const cancelLabel = opts.cancelLabel ?? 'Cancel';
  return {
    title,
    message,
    confirmLabel,
    cancelLabel,
    tone: isDanger ? 'danger' : 'default',
  };
}

/**
 * FIFO queue backing the reusable accessible `<dialog>` ConfirmModal.
 * Fails closed (`false`) if no modal host is mounted so callers never hang or open a native prompt.
 */
export class ConfirmDialogController {
  private nextId = 1;
  private active: QueuedConfirm | null = null;
  private readonly queue: QueuedConfirm[] = [];
  private readonly listeners = new Set<(current: ActiveConfirmRequest | null) => void>();

  private emit() {
    const snapshot = this.active?.request ?? null;
    for (const listener of this.listeners) {
      listener(snapshot);
    }
  }

  private advance() {
    if (this.active || this.queue.length === 0) return;
    this.active = this.queue.shift() ?? null;
    this.emit();
  }

  current(): ActiveConfirmRequest | null {
    return this.active?.request ?? null;
  }

  hasHost(): boolean {
    return this.listeners.size > 0;
  }

  subscribe(listener: (current: ActiveConfirmRequest | null) => void): () => void {
    this.listeners.add(listener);
    listener(this.current());
    return () => {
      this.listeners.delete(listener);
    };
  }

  request(input: string | ConfirmOptions): Promise<boolean> {
    if (this.listeners.size === 0) {
      return Promise.resolve(false);
    }
    const normalized = normalizeConfirmOptions(input);
    const opener =
      typeof document !== 'undefined' && document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;
    const request: ActiveConfirmRequest = {
      id: this.nextId++,
      ...normalized,
      opener,
    };
    return new Promise<boolean>((resolve) => {
      this.queue.push({ request, resolve });
      this.advance();
    });
  }

  settle(id: number, accepted: boolean): boolean {
    if (!this.active || this.active.request.id !== id) return false;
    const settled = this.active;
    this.active = null;
    settled.resolve(accepted);
    if (this.queue.length > 0) {
      this.advance();
    } else {
      this.emit();
    }
    return true;
  }

  clear(): void {
    if (this.active) {
      const settled = this.active;
      this.active = null;
      settled.resolve(false);
    }
    while (this.queue.length > 0) {
      this.queue.shift()?.resolve(false);
    }
    this.emit();
  }
}

export const confirmDialog = new ConfirmDialogController();

export function confirmAction(input: string | ConfirmOptions): Promise<boolean> {
  return confirmDialog.request(input);
}
