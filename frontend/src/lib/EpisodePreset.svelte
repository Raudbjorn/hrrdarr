<script lang="ts">
  import type { EpisodeMonitoringPreset } from './api.generated';
  let { value = $bindable(), disabled = false, adding = false }: { value: EpisodeMonitoringPreset | ''; disabled?: boolean; adding?: boolean } = $props();
</script>
<label>Episode monitoring
  <select bind:value {disabled}>
    <option value="">{adding ? 'All regular episodes, no specials (default)' : 'Keep existing choices'}</option>
    {#if !adding}<option value="all">All regular episodes</option>{/if}
    <option value="future">Future and undated episodes</option>
    <option value="recent">Last 90 days, future and undated episodes</option>
    <option value="missing">Missing episodes</option>
    <option value="existing">Episodes with files</option>
    <option value="pilot">Pilot only</option>
    <option value="first_season">First regular season</option>
    <option value="last_season">Last regular season</option>
    <option value="none">No episodes</option>
    <option value="monitor_specials">Enable specials only, keep regular choices</option>
    <option value="unmonitor_specials">Disable specials only, keep regular choices</option>
  </select>
</label>
<style>label{min-width:0;max-width:100%}select{width:100%}</style>
