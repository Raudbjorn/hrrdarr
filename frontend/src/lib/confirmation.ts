import { tick } from 'svelte';
import type { Attachment } from 'svelte/attachments';

/** Ask the browser to confirm leaving only while a draft or unconfirmed write is at risk. */
export function confirmUnload(event: BeforeUnloadEvent, atRisk: boolean) {
  if (!atRisk) return;
  event.preventDefault();
  event.returnValue = '';
}

const REMOVAL_WAIT_MS = 10_000;

/** Runs `close` when Escape is pressed inside the element, unless something within handled it. */
export const onEscape = (close: () => void): Attachment<HTMLElement> => node => {
  const keydown = (event: KeyboardEvent) => {
    if (event.key !== 'Escape' || event.defaultPrevented) return;
    event.preventDefault();
    close();
  };
  node.addEventListener('keydown', keydown);
  return () => node.removeEventListener('keydown', keydown);
};

/**
 * Keyboard behaviour shared by every inline confirmation: focus moves to its first button when it
 * opens, Escape runs `cancel`, and when it closes focus returns to the control that opened it.
 * `cancel` must do nothing while the confirmed action is running.
 */
export const confirmation = (cancel: () => void, opener?: HTMLElement): Attachment<HTMLElement> => node => {
  const trigger = opener ?? (document.activeElement as HTMLElement | null);
  const section = node.parentElement?.closest('section');
  const removeEscape = onEscape(cancel)(node);
  const first = node.querySelector<HTMLElement>('button:enabled');
  if (!first) node.tabIndex = -1;
  (first ?? node).focus();

  const focusLost = () => !document.activeElement || document.activeElement === document.body;
  const focusSection = () => {
    const heading = section?.querySelector<HTMLElement>(':scope > :is(h1,h2,h3)') ?? section;
    if (!heading) return;
    heading.tabIndex = -1;
    heading.focus();
  };
  return () => {
    removeEscape?.();
    // A route change or a click elsewhere has already chosen where focus goes.
    if (!focusLost() && !node.contains(document.activeElement)) return;
    void tick().then(() => {
      if (!focusLost()) return;
      trigger?.focus();
      // Disabled or gone, for example after the action it opened succeeded.
      if (!trigger || document.activeElement !== trigger || trigger === document.body) return focusSection();
      // A deleted row disappears only once the list is read again, taking its button with it.
      const observer = new MutationObserver(() => {
        if (trigger.isConnected) return;
        observer.disconnect();
        if (focusLost()) focusSection();
      });
      if (section) observer.observe(section, { childList: true, subtree: true });
      setTimeout(() => observer.disconnect(), REMOVAL_WAIT_MS);
    });
  };
};
