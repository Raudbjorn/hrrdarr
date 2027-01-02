export type ShortcutAction =
  | 'search'
  | 'help'
  | 'save'
  | 'scroll-top'
  | 'scroll-bottom'
  | 'detail-prev'
  | 'detail-next';

export interface ShortcutEventLike {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  defaultPrevented: boolean;
  repeat: boolean;
  isComposing: boolean;
}

export interface ShortcutContext {
  singleKeys: boolean;
  inEditable: boolean;
  dialogOpen: boolean;
  onDetailPage: boolean;
}

/**
 * Classifies an application-wide keyboard shortcut while guarding open modals, text inputs,
 * IME composition, and user single-key preferences.
 */
export function classifyShortcut(
  event: ShortcutEventLike,
  ctx: ShortcutContext,
): ShortcutAction | null {
  if (event.defaultPrevented || event.repeat || event.isComposing || event.altKey) {
    return null;
  }
  const mod = event.ctrlKey || event.metaKey;
  if (mod) {
    if (event.shiftKey) return null;
    const key = event.key.toLowerCase();
    if (key === 's') return 'save';
    if (ctx.dialogOpen || ctx.inEditable) return null;
    if (event.key === 'Home') return 'scroll-top';
    if (event.key === 'End') return 'scroll-bottom';
    return null;
  }
  if (ctx.dialogOpen || !ctx.singleKeys || ctx.inEditable) {
    return null;
  }
  if (event.key === 's' && !event.shiftKey) return 'search';
  if (event.key === '?') return 'help';
  if (ctx.onDetailPage) {
    if (event.key === '[') return 'detail-prev';
    if (event.key === ']') return 'detail-next';
  }
  return null;
}

export function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return Boolean(
    target.isContentEditable || target.closest('input,select,textarea,[role="textbox"],[role="combobox"]'),
  );
}

const SAVE_SELECTOR = 'button[aria-keyshortcuts="Control+s Meta+s"]';

// Never send a save to a different form or to the content behind a modal.
export function findSaveButton(target: EventTarget | null, mainRoot: HTMLElement) {
  const element = target instanceof HTMLElement ? target : null;
  const modal = element?.closest('dialog[open], [role="alertdialog"]') ??
    document.querySelector('dialog[open], [role="alertdialog"]');
  const form = element?.closest('form');
  const scopes = form && (!modal || modal.contains(form)) ? [form] :
    modal ? [modal] : [element?.closest('fieldset,section,article'), mainRoot];
  for (const scope of scopes) {
    if (!scope) continue;
    const candidates = Array.from(scope.querySelectorAll<HTMLButtonElement>(SAVE_SELECTOR))
      .filter(button => button.getClientRects().length && !button.closest('[hidden]'));
    if (!candidates.length) continue;
    const enabled = candidates.filter(button => !button.matches(':disabled'));
    return { button: enabled.length === 1 ? enabled[0] : null, matched: true };
  }
  return { button: null, matched: false };
}

export function adjacentItem<T extends { id: number }>(
  items: readonly T[],
  currentId: number,
  direction: 'prev' | 'next',
): T | null {
  const index = items.findIndex((item) => item.id === currentId);
  if (index < 0) return null;
  const targetIndex = direction === 'prev' ? index - 1 : index + 1;
  return targetIndex >= 0 && targetIndex < items.length ? items[targetIndex] : null;
}
