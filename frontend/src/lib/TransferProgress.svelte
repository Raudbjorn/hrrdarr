<script lang="ts">
  import type { DownloadItem } from './api.generated';
  import { transfer } from './download-status';
  import { formatSeconds } from './instant';
  let { item, observedAt }: {item:DownloadItem; observedAt:number} = $props();
</script>

<progress aria-label={item.name} value={item.progress} max="1"></progress>
<span>{transfer(item)}</span>
{#if !item.completed && (item.status==='downloading' || item.status==='warning') && item.eta_seconds!=null && item.eta_seconds>0}
  <small>ETA {formatSeconds(observedAt+item.eta_seconds)}</small>
{/if}

<style>
  progress,small{display:block}
  progress{max-width:100%;width:7rem;margin-block:.3rem}
</style>
