<script lang="ts">
  import { confirmAction } from '../../lib/confirm-dialog.ts';
  import { onMount } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type { CompletedDownloadHandling, MediaDomain } from '../../lib/api.generated';
  import {
    readDownloadHandling,
    saveCompletedDownloadHandling,
    type SettingsWriteState,
  } from '../../lib/api';
  import { hashFor } from '../../lib/routes';

  const tr = useTranslation();

  let {
    locked = false,
    onwrite = () => {},
  }: {
    locked?: boolean;
    onwrite?: (state: SettingsWriteState) => void;
  } = $props();

  let domain = $state<MediaDomain>('tv');
  let settings = $state<Partial<Record<MediaDomain, CompletedDownloadHandling>>>({});
  let enabled = $state(true);
  let dirty = $state(false);
  let stale = $state(false);
  let loading = $state(false);
  let write = $state<SettingsWriteState>('idle');
  let error = $state('');
  let notice = $state('');
  let alive = true;
  let epoch = 0;

  const current = $derived(settings[domain] ?? null);
  const busy = $derived(locked || loading || write === 'busy');
  const disabled = $derived(busy || stale || write === 'uncertain' || !current);

  $effect(() => onwrite(write));

  function syncDraft(scope: MediaDomain) {
    const saved = settings[scope];
    if (saved) {
      enabled = saved.enabled;
    }
    dirty = false;
    stale = false;
  }

  async function load(next: MediaDomain = domain) {
    if (busy) return;
    if (next !== domain && dirty && !await confirmAction(tr('Discard unsaved completed-download handling changes?'))) {
      return;
    }
    const switching = next !== domain;
    domain = next;
    if (switching) {
      // Clear previous library's draft immediately and mark stale until the target library loads.
      enabled = settings[next]?.enabled ?? true;
      dirty = false;
      stale = true;
    }
    loading = true;
    error = '';
    notice = '';
    const version = ++epoch;
    const result = await readDownloadHandling();
    if (!alive || version !== epoch) return;
    loading = false;
    if (!result.ok) {
      stale = true;
      error = result.error;
      return;
    }
    settings = result.data.settings;
    syncDraft(domain);
    if (write === 'uncertain') {
      notice = 'Saved completed-download settings loaded. Review before making another change.';
    }
    write = 'idle';
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (disabled || !current || !dirty) return;
    error = '';
    notice = '';
    write = 'busy';
    const version = ++epoch;
    const scope = domain;
    const result = await saveCompletedDownloadHandling(scope, {
      enabled,
      revision: current.revision,
    });
    if (!alive || version !== epoch) return;
    if (!result.ok) {
      stale = result.status === 409;
      write = !result.status || result.status >= 500 ? 'uncertain' : 'idle';
      error = stale
        ? 'Completed-download handling changed elsewhere. Reload before saving again.'
        : result.error;
      return;
    }
    settings = { ...settings, [scope]: result.data };
    write = 'idle';
    syncDraft(scope);
    notice = `${scope === 'tv' ? 'TV' : 'Movie'} completed-download handling saved.`;
  }

  onMount(() => {
    alive = true;
    void load();
    return () => {
      alive = false;
      ++epoch;
      onwrite('idle');
    };
  });
</script>

<svelte:window
  onbeforeunload={(event) => {
    if (dirty || write !== 'idle') {
      event.preventDefault();
      event.returnValue = '';
    }
  }}
/>

<details class="surface" open>
  <summary>
    {tr('Completed download handling')}{write === 'uncertain' ? ' · Check pending change' : dirty ? ' · Unsaved changes' : ''}
  </summary>
  <section aria-labelledby="dc-cdh-heading">
    <h2 id="dc-cdh-heading">{tr('Completed download handling')}</h2>
    <p>
      {tr('Control automatic importing of confirmed completed downloads per media domain. Per-client transfer overrides and queue monitoring remain available in')}
      <a href={hashFor('activity')}>{tr('Activity → Queue')}</a>.
    </p>
    <div class="actions">
      <label>
        {tr('Completed-download library')}
        <select
          value={domain}
          disabled={busy || write === 'uncertain'}
          onchange={(event) => {
            const next = event.currentTarget.value as MediaDomain;
            void load(next);
            event.currentTarget.value = domain;
          }}
        >
          <option value="tv">{tr('TV')}</option>
          <option value="movies">{tr('Movies')}</option>
        </select>
      </label>
      <button type="button" disabled={busy} onclick={() => void load()}>
        {tr('Reload completed-download handling')}
      </button>
    </div>
    {#if loading || write === 'busy'}
      <p role="status">{loading ? tr('Loading') : tr('Saving')} {tr('completed-download handling…')}</p>
    {/if}
    {#if error}<p role="alert">{tr(error)}</p>{/if}
    {#if write === 'uncertain'}
      <p role="alert">{tr('Save outcome unknown. Reload completed-download handling to verify saved values.')}</p>
    {/if}
    {#if notice}<p role="status">{tr(notice)}</p>{/if}
    {#if current}
      <form onsubmit={save}>
        <fieldset {disabled}>
          <legend>{domain === 'tv' ? tr('TV') : tr('Movie')} {tr('completed-download handling · Revision')} {current.revision}</legend>
          <label class="check">
            <input
              type="checkbox"
              bind:checked={enabled}
              onchange={() => {
                dirty = enabled !== current.enabled;
                notice = '';
              }}
            />
            {tr('Enable completed-download handling')}
          </label>
          <p>
            {tr('Applies to confirmed owned submissions. Disabling stops new automatic imports while already-linked operations retain recovery.')}
          </p>
          <button aria-keyshortcuts="Control+s Meta+s" type="submit" class="primary" disabled={!dirty}>
            {tr('Save completed-download handling')}
          </button>
        </fieldset>
      </form>
    {/if}
  </section>
</details>

<style>
  .surface {
    background: var(--panel, #ffffff);
    border: 1px solid var(--line, #cbd5de);
    padding: 1rem 1.25rem;
    margin: 1rem 0;
  }
  summary {
    cursor: pointer;
    font-weight: 600;
  }
  h2 {
    margin-top: 0.75rem;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: 0.75rem;
    margin-block: 0.75rem;
  }
  fieldset {
    display: grid;
    gap: 0.75rem;
    border: 1px solid var(--line, #cbd5de);
    padding: 1rem;
    min-width: 0;
  }
  legend {
    font-weight: 600;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 0.55rem;
  }
  .check input {
    width: auto;
  }
  fieldset button {
    justify-self: start;
  }
</style>
