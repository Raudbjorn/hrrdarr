<script lang="ts">
  import { useTranslation } from './i18n';
  import { onMount } from 'svelte';
  import type { LibrarySeasonInput } from './api.generated';
  import { lookupSeriesDetail } from './api';

  const tr = useTranslation();

  let {
    tvdbId,
    disabled = false,
    presetActive = false,
    seasons = $bindable<LibrarySeasonInput[] | null>(null),
    oncustomize = () => {},
  }: {
    tvdbId: number;
    disabled?: boolean;
    presetActive?: boolean;
    seasons: LibrarySeasonInput[] | null;
    oncustomize?: () => void;
  } = $props();

  let available = $state<number[]>([]);
  let checked = $state<Record<number, boolean>>({});
  let loading = $state(false);
  let loadError = $state('');
  let customized = $state(false);

  $effect(() => {
    if (presetActive && customized) {
      customized = false;
      seasons = null;
    }
  });

  function defaultsFor(numbers: number[]): Record<number, boolean> {
    return Object.fromEntries(numbers.map(n => [n, n > 0]));
  }

  function emit(next: Record<number, boolean>) {
    checked = next;
    customized = true;
    seasons = available.map(number => ({ number, monitored: !!next[number] }));
    oncustomize();
  }

  function toggle(number: number, value: boolean) {
    emit({ ...checked, [number]: value });
  }

  function setAll(value: boolean) {
    emit(Object.fromEntries(available.map(n => [n, value])));
  }

  function resetToPreset() {
    customized = false;
    checked = defaultsFor(available);
    seasons = null;
  }

  onMount(() => {
    const controller = new AbortController();
    loading = true;
    loadError = '';
    void lookupSeriesDetail(tvdbId, controller.signal).then(result => {
      if (controller.signal.aborted) return;
      loading = false;
      if (!result.ok) {
        loadError = result.error;
        return;
      }
      const unique = [...new Set((result.data.seasons ?? []).filter(n => Number.isSafeInteger(n) && n >= 0))].sort((a, b) => a - b);
      available = unique;
      checked = defaultsFor(unique);
    });
    return () => controller.abort();
  });
</script>

{#if loading}
  <p role="status">{tr("Loading seasons…")}</p>
{:else if available.length}
  <fieldset class="season-picker" {disabled}>
    <legend>{tr("Monitor individual seasons")}</legend>
    <p>{customized
      ? 'Individual season choices apply on add (episode preset is cleared).'
      : tr('Check or uncheck seasons directly, or choose an episode monitoring preset above. Regular seasons start monitored and specials start unmonitored.')}</p>
    <div class="actions">
      <button type="button" onclick={() => setAll(true)}>{tr("Monitor all seasons")}</button>
      <button type="button" onclick={() => setAll(false)}>{tr("Unmonitor all seasons")}</button>
      {#if customized}
        <button type="button" onclick={resetToPreset}>{tr("Use episode preset instead")}</button>
      {/if}
    </div>
    <div class="season-list">
      {#each available as number (number)}
        <label>
          <input type="checkbox" checked={!!checked[number]} onchange={e => toggle(number, e.currentTarget.checked)} />
          {number === 0 ? tr('Specials') : `Season ${number}`}
        </label>
      {/each}
    </div>
  </fieldset>
{:else if loadError}
  <p class="muted">{tr("Individual seasons could not be loaded (")}{tr(loadError)}{tr("). You can still add using an episode monitoring preset.")}</p>
{/if}

<style>
  .season-picker { border: 1px solid #cbd5de; padding: .8rem; margin: .5rem 0; display: grid; gap: .6rem; min-width: 0; }
  .season-list { display: grid; grid-template-columns: repeat(auto-fit, minmax(9rem, 1fr)); gap: .35rem .8rem; }
  p { margin: 0; font-size: .9rem; }
</style>
