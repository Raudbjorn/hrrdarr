<script lang="ts">
  import { useTranslation } from './i18n';
  import type { RescanCommand } from './api.generated';
  import { unmatchedReason } from './rescan-state';

  const tr = useTranslation();
  let { command }: { command: RescanCommand } = $props();
  const total = $derived(command.files_unmatched ?? 0), rest = $derived(total - command.unmatched_files.length);
</script>

{#if total > 0}
  <details open={total <= 5}>
    <summary>{total === 1 ? '1 video file was found but not used' : `${total} video files were found but not used`}</summary>
    <ul>
      {#each command.unmatched_files as file (file.path)}<li><code>{file.path}</code>: {unmatchedReason(file.reason)}</li>{/each}
      {#if rest > 0}<li>{tr("and")} {rest} {tr("more")}</li>{/if}
    </ul>
  </details>
{/if}

<style>code{overflow-wrap:anywhere}ul{margin:.3rem 0}</style>
