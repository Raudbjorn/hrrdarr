<script lang="ts">
  import { useTranslation } from './i18n';
  import { onMount, tick } from 'svelte';
  import { listApplicationKeys, revokeApplicationKey, rotateApplicationKey } from './api';
  import type { ApplicationKeyIssued, ApplicationKeyStatus, KeyApplication } from './api.generated';

  const tr = useTranslation();

  const labels: Record<KeyApplication, string> = { native: 'Native', sonarr: 'Sonarr', radarr: 'Radarr' };
  const apps = Object.keys(labels) as KeyApplication[];
  type Change = { row: ApplicationKeyStatus; action: 'generation' | 'rotation' | 'revocation' };
  let rows = $state.raw<ApplicationKeyStatus[]>([]);
  let pending = $state.raw<Change | null>(null);
  let issued = $state.raw<ApplicationKeyIssued | null>(null);
  let busy = $state(false);
  let error = $state('');
  let notice = $state('');
  let alive = true;
  let hideTimer: ReturnType<typeof setTimeout> | undefined;

  let trigger: HTMLButtonElement | undefined;

  function focusMessage(node: HTMLElement) {
    void tick().then(() => {
      // The triggering action disappears or becomes disabled. Respect anyone
      // who has already moved to another control while awaiting the response.
      if (!alive || !node.isConnected || (document.activeElement !== document.body && document.activeElement !== trigger)) return;
      node.focus({ preventScroll: true });
      node.scrollIntoView({ block: 'center' });
    });
  }

  async function dismiss() {
    pending = null;
    hide();
    await tick();
    if (alive && document.activeElement === document.body) trigger?.focus();
  }

  function hide() {
    clearTimeout(hideTimer);
    issued = null;
  }

  function uncertain() {
    rows = [];
    error = 'The change could not be confirmed. Reload key status before taking another action. If a key was created but lost, rotate it again.';
  }

  async function load() {
    if (busy) return;
    busy = true;
    hide();
    rows = [];
    pending = null;
    error = notice = '';
    const result = await listApplicationKeys();
    if (!alive) return;
    busy = false;
    const items = result.ok ? result.data?.items : null;
    if (!Array.isArray(items) || items.length !== apps.length ||
        !apps.every(app => items.some(row => row?.application === app &&
          Number.isSafeInteger(row.revision) && row.revision >= 0 &&
          typeof row.configured === 'boolean' && (!row.configured || row.revision > 0)))) {
      error = 'Could not verify application key status. No keys have been changed by this request.';
      return;
    }
    // Retain only the public status fields.
    rows = apps.map(application => {
      const { revision, configured } = items.find(row => row.application === application)!;
      return { application, revision, configured };
    });
  }

  function select(button: HTMLButtonElement, row: ApplicationKeyStatus, action: Change['action']) {
    trigger = button;
    notice = '';
    pending = { row, action };
  }

  async function confirm() {
    if (!pending || busy) return;
    const { row: { application, revision }, action } = pending;
    const input = { expected_revision: revision };
    busy = true;
    pending = null;
    const result = action === 'revocation'
      ? await revokeApplicationKey(application, input)
      : await rotateApplicationKey(application, input);
    if (!alive) return;
    busy = false;
    if (!result.ok || result.data?.application !== application || result.data.revision !== revision + 1) {
      uncertain();
      return;
    }
    const next = result.data;
    if (action === 'revocation') {
      if (!('configured' in next) || next.configured !== false) return uncertain();
      notice = `${labels[application]} key revoked.`;
    } else {
      if (!('key' in next) || typeof next.key !== 'string' || !/^[a-f0-9]{32}$/.test(next.key)) return uncertain();
      issued = next;
      hideTimer = setTimeout(hide, 60_000);
    }
    rows = rows.map(row => row.application === application
      ? { application, revision: next.revision, configured: action !== 'revocation' } : row);
  }

  onMount(() => {
    void load();
    return () => { alive = false; hide(); };
  });
</script>

<section aria-label={tr("Application API keys")} aria-busy={busy}>
  <h2>{tr("Application API keys")}</h2>
  <p>{tr("Send each key in the")} <code>X-Api-Key</code> {tr("header for its own API. Only a signed-in administrator can manage keys.")}</p>
  {#if error}<p role="alert" tabindex="-1" use:focusMessage>{tr(error)}</p>{/if}
  {#if busy}<p role="status">{rows.length ? tr('Applying key change…') : tr('Loading key status…')}</p>{/if}
  {#if notice}<p role="status" tabindex="-1" use:focusMessage>{tr(notice)}</p>{/if}
  {#each rows as row (row.application)}
    {@const label = labels[row.application]}
    <div class="key-row">
      <div><strong>{label}</strong><small>{row.configured ? tr('Active') : tr('No active key')} {tr("· revision")} {row.revision}</small></div>
      <div class="actions">
        <button type="button" disabled={busy || !!pending || !!issued} onclick={event => select(event.currentTarget, row, row.configured ? 'rotation' : 'generation')}>
          {row.configured ? tr('Rotate') : tr('Generate')} {label} {tr("key")}
        </button>
        {#if row.configured}
          <button type="button" disabled={busy || !!pending || !!issued} onclick={event => select(event.currentTarget, row, 'revocation')}>{tr("Revoke")} {label} {tr("key")}</button>
        {/if}
      </div>
    </div>
  {/each}
  {#if pending}
    <div class="confirm">
      <p tabindex="-1" use:focusMessage>{tr("Confirm")} {labels[pending.row.application]} {tr("key")} {pending.action}?</p>
      {#if pending.row.configured}<p>{tr("The current key will stop working immediately for all clients using it.")}</p>{/if}
      {#if pending.action !== 'revocation'}<p>{tr("The new key will appear only once. Stay here until you have saved it.")}</p>{/if}
      <div class="actions">
        <button class="primary" type="button" onclick={confirm}>{tr("Confirm")} {pending.action}</button>
        <button type="button" onclick={dismiss}>{tr("Cancel")}</button>
      </div>
    </div>
  {:else if issued}
    <div class="confirm">
      <p role="status" tabindex="-1" use:focusMessage>{tr("Save this key now. It disappears in one minute or when you leave this page.")}</p>
      <label>{tr("New")} {labels[issued.application]} {tr("key")}<input readonly autocomplete="off" spellcheck={false} value={issued.key} onfocus={event => event.currentTarget.select()} /></label>
      <button type="button" onclick={dismiss}>{tr("Hide key")}</button>
    </div>
  {:else}
    <button type="button" disabled={busy} onclick={load}>{tr("Reload key status")}</button>
  {/if}
</section>

<style>
  .key-row,.actions{display:flex;align-items:center;flex-wrap:wrap;gap:.6rem}
  .key-row{justify-content:space-between;border-top:1px solid #cbd5de;padding:.8rem 0}
  small{display:block;color:var(--muted, #455f72)}
  [role="alert"]{color:var(--danger, #9b271e)}
  .confirm{border-left:4px solid #245ba8;background:#f3f6f8;padding:1rem;overflow-wrap:anywhere}
  .confirm p:first-child{margin-top:0}
  label,input{display:block;width:100%}
  input{font-family:monospace;margin:.35rem 0 1rem}
</style>
