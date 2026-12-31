<script lang="ts">
  import { useTranslation } from './i18n';
  import type { EpisodeMonitoringPreset } from './api.generated';

  const tr = useTranslation();
  let { value = $bindable(), disabled = false, adding = false }: { value: EpisodeMonitoringPreset | ''; disabled?: boolean; adding?: boolean } = $props();
</script>
<label>{tr("Episode monitoring")}
  <select bind:value {disabled}>
    <option value="">{adding ? tr('All regular episodes, no specials (default)') : tr('Keep existing choices')}</option>
    {#if !adding}<option value="all">{tr("All regular episodes")}</option>{/if}
    <option value="future">{tr("Future and undated episodes")}</option>
    <option value="recent">{tr("Last 90 days, future and undated episodes")}</option>
    <option value="missing">{tr("Missing episodes")}</option>
    <option value="existing">{tr("Episodes with files")}</option>
    <option value="pilot">{tr("Pilot only")}</option>
    <option value="first_season">{tr("First regular season")}</option>
    <option value="last_season">{tr("Last regular season")}</option>
    <option value="none">{tr("No episodes")}</option>
    <option value="monitor_specials">{tr("Enable specials only, keep regular choices")}</option>
    <option value="unmonitor_specials">{tr("Disable specials only, keep regular choices")}</option>
  </select>
</label>
<style>label{min-width:0;max-width:100%}select{width:100%}</style>
