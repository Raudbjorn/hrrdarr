<script module lang="ts">
  export type SeasonChoices = Record<number, '' | 'monitor' | 'unmonitor'>;
</script>

<script lang="ts">
  import { useTranslation } from './i18n';
  import {untrack} from 'svelte';
  import type { LibrarySeason, LibrarySeasonInput } from './api.generated';

  const tr = useTranslation();
  let { choices = $bindable(), seasons, disabled, save }: {
    choices: SeasonChoices;
    seasons:LibrarySeason[]; disabled:boolean; save:(changes:LibrarySeasonInput[])=>Promise<void>;
  } = $props();
  let expanded = $state(untrack(() => Object.values(choices).some(Boolean)));
  const changes = $derived(seasons.filter(s => choices[s.number] && (choices[s.number]==='monitor')!==s.monitored).map(s => ({
    number: s.number, monitored: choices[s.number] === 'monitor'
  })));
  function chooseAll(value:'monitor'|'unmonitor') {
    choices = Object.fromEntries(seasons.map(s=>[s.number,value]));
  }
</script>

{#if seasons.length}
  <details bind:open={expanded}>
    <summary>{tr("Edit multiple seasons")}</summary>
    <fieldset disabled={disabled}>
      <legend>{tr("Season monitoring")}</legend>
      <p>{tr("Changing a season also updates its episodes. Unchanged seasons keep individual episode choices.")}</p>
      {#if Object.values(choices).some(Boolean)}
        <p>{tr("Save or reset these choices before editing individual seasons or title settings.")}</p>
      {/if}
      <button onclick={()=>chooseAll('monitor')}>{tr("Monitor all seasons")}</button>
      <button onclick={()=>chooseAll('unmonitor')}>{tr("Unmonitor all seasons")}</button>
      {#each seasons as season (season.number)}
        <label>{season.number === 0 ? tr('Specials') : 'Season ' + season.number}
          <select value={choices[season.number] ?? ''} onchange={event=>choices[season.number]=event.currentTarget.value as '' | 'monitor' | 'unmonitor'}>
            <option value="">{tr("Keep")} {season.monitored ? 'monitored' : 'unmonitored'}</option>
            <option value="monitor">{tr("Monitor")}</option><option value="unmonitor">{tr("Unmonitor")}</option>
          </select>
        </label>
      {/each}
      <button disabled={!Object.values(choices).some(Boolean)} onclick={()=>choices={}}>{tr("Reset changes")}</button>
      <button aria-keyshortcuts="Control+s Meta+s" class="primary" disabled={!changes.length} onclick={()=>save(changes)}>{tr("Save season changes (")}{changes.length})</button>
    </fieldset>
  </details>
{/if}

<style>
  details { margin-block:1rem; }
  summary { cursor:pointer; font-weight:600; }
  fieldset { min-width:0; border:1px solid #cbd5de; }
  label { display:flex; align-items:center; justify-content:space-between; flex-wrap:wrap; gap:.5rem; margin-block:.6rem; }
  button { margin:.25rem; }
</style>
