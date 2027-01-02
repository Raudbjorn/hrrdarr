<script lang="ts">
  import { confirmAction } from '../../lib/confirm-dialog.ts';
  import { onMount } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type { UiSettings } from '../../lib/api.generated';
  import { certificationCountries, getUiSettings, saveUiSettings, type Result } from '../../lib/api';

  const tr = useTranslation();

  let {
    initialSettings,
    onapply = (_saved: UiSettings) => {},
  }: {
    initialSettings?: Result<UiSettings>;
    onapply?: (saved: UiSettings) => void;
  } = $props();

  let saved = $state<UiSettings | null>(null);
  let country = $state('us');
  let loading = $state(false);
  let saving = $state(false);
  let dirty = $state(false);
  let conflict = $state(false);
  let stale = $state(false);
  let error = $state('');
  let notice = $state('');
  let alive = true;
  let epoch = 0;

  $effect(() => {
    if (!initialSettings?.ok || dirty || loading || saving) return;
    if (!saved || initialSettings.data.revision > saved.revision) {
      saved = structuredClone($state.snapshot(initialSettings.data));
      country = initialSettings.data.certification_country ?? 'us';
      conflict = false;
      stale = false;
      error = '';
    }
  });

  async function load() {
    if (loading || saving) return;
    if (dirty && !await confirmAction(tr('Discard unsaved metadata options and reload?'))) return;
    loading = true;
    error = '';
    notice = '';
    const version = ++epoch;
    const result = await getUiSettings();
    if (!alive || version !== epoch) return;
    loading = false;
    if (!result.ok) {
      error = result.error;
      return;
    }
    saved = result.data;
    country = result.data.certification_country ?? 'us';
    dirty = conflict = stale = false;
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!saved || loading || saving || stale || !dirty) return;
    saving = true;
    error = '';
    notice = '';
    const version = ++epoch;
    const payload: UiSettings = {
      ...structuredClone($state.snapshot(saved)),
      certification_country: country,
    };
    const result = await saveUiSettings(payload);
    if (!alive || version !== epoch) return;
    saving = false;
    if (!result.ok) {
      conflict = result.status === 409;
      stale = conflict || !result.status || result.status >= 500;
      error = conflict
        ? 'Metadata options changed elsewhere. Reload before saving again.'
        : result.error;
      return;
    }
    saved = result.data;
    country = result.data.certification_country ?? 'us';
    dirty = conflict = stale = false;
    notice = 'Metadata options saved.';
    onapply(result.data);
  }

  onMount(() => {
    alive = true;
    void load();
    return () => {
      alive = false;
      ++epoch;
    };
  });
</script>

<section class="surface metadata-options" aria-labelledby="metadata-options-heading">
  <h2 id="metadata-options-heading">{tr('Metadata options')}</h2>
  <p>
    {tr('Configure shared metadata lookup preferences for movie ratings and certifications. Individual metadata writers below can inherit or override this country.')}
  </p>
  <div class="actions">
    <button type="button" disabled={loading || saving} onclick={() => void load()}>
      {tr('Reload metadata options')}
    </button>
  </div>
  {#if loading}<p role="status">{tr('Loading metadata options…')}</p>{/if}
  {#if saving}<p role="status">{tr('Saving metadata options…')}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if saved}
    <form onsubmit={save}>
      <fieldset disabled={loading || saving || stale}>
        <legend>{tr('Movies certification')}</legend>
        <label>
          {tr('Movie certification country')}
          <select
            value={country}
            onchange={(event) => {
              country = event.currentTarget.value;
              dirty = country !== (saved?.certification_country ?? 'us');
              notice = '';
            }}
          >
            {#each Object.entries(certificationCountries) as [code, name] (code)}
              <option value={code}>{name}</option>
            {/each}
          </select>
        </label>
        <p class="hint">
          {tr('Applies to future metadata lookups and refreshes. Existing ratings stay unchanged until refreshed.')}
        </p>
        <button aria-keyshortcuts="Control+s Meta+s" type="submit" class="primary" disabled={!dirty}>
          {tr('Save metadata options')}
        </button>
      </fieldset>
    </form>
  {/if}
</section>

<style>
  .metadata-options {
    background: var(--panel, #ffffff);
    border: 1px solid var(--line, #cbd5de);
    padding: 1rem 1.25rem;
    margin: 1rem 0;
    max-width: 46rem;
  }
  h2 {
    margin-top: 0;
  }
  fieldset {
    display: grid;
    gap: 0.75rem;
    border: 1px solid var(--line, #cbd5de);
    padding: 1rem;
    min-width: 0;
    margin: 0.75rem 0 0;
  }
  legend {
    font-weight: 600;
  }
  .hint {
    margin: 0;
    font-size: 0.9rem;
    color: var(--muted, #42586a);
  }
  fieldset button {
    justify-self: start;
  }
</style>
