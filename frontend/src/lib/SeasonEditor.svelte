<script lang="ts">
  import type { LibrarySeason, LibrarySeasonInput } from './api.generated';
  let { seasons, disabled, save }: {
    seasons:LibrarySeason[]; disabled:boolean; save:(changes:LibrarySeasonInput[])=>Promise<void>;
  } = $props();
  let choices = $state<Record<number, '' | 'monitor' | 'unmonitor'>>({});
  const changes = $derived(seasons.filter(s => choices[s.number] && (choices[s.number]==='monitor')!==s.monitored).map(s => ({
    number: s.number, monitored: choices[s.number] === 'monitor'
  })));
  function chooseAll(value:'monitor'|'unmonitor') {
    choices = Object.fromEntries(seasons.map(s=>[s.number,value]));
  }
</script>

{#if seasons.length}
  <details>
    <summary>Edit multiple seasons</summary>
    <fieldset disabled={disabled}>
      <legend>Season monitoring</legend>
      <p>Changing a season also updates its episodes. Unchanged seasons keep individual episode choices.</p>
      <button onclick={()=>chooseAll('monitor')}>Monitor all seasons</button>
      <button onclick={()=>chooseAll('unmonitor')}>Unmonitor all seasons</button>
      {#each seasons as season (season.number)}
        <label>{season.number === 0 ? 'Specials' : 'Season ' + season.number}
          <select value={choices[season.number] ?? ''} onchange={event=>choices[season.number]=event.currentTarget.value as '' | 'monitor' | 'unmonitor'}>
            <option value="">Keep {season.monitored ? 'monitored' : 'unmonitored'}</option>
            <option value="monitor">Monitor</option><option value="unmonitor">Unmonitor</option>
          </select>
        </label>
      {/each}
      <button disabled={!Object.values(choices).some(Boolean)} onclick={()=>choices={}}>Reset changes</button>
      <button class="primary" disabled={!changes.length} onclick={()=>save(changes)}>Save season changes ({changes.length})</button>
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
