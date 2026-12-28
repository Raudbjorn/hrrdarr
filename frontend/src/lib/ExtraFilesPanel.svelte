<script lang="ts">
  import type { MediaDomain } from './api.generated';
  import { listExtraFiles } from './api';

  let { domain, ownerId, fileId }: { domain: MediaDomain; ownerId: number; fileId: number } = $props();
  let open = $state(false);
  let revision = $state(0);
  const labels = { subtitle: 'Subtitle', metadata: 'Metadata', other: 'Other' } as const;
</script>

<details bind:open>
  <summary aria-label={`Extra files for file ${fileId}`}>Extra files</summary>
  {#if open}
    {#key revision}
      {#await listExtraFiles(domain, ownerId, fileId)}
        <p role="status">Checking for companion files…</p>
      {:then result}
        {#if !result.ok}
          <p role="alert">{result.error}</p>
        {:else if !result.data.items.length}
          <p role="status">No matching companion files found.</p>
        {:else}
          <ul>
            {#each result.data.items as item (item.relative_path)}
              <li>
                <strong>{labels[item.kind]}</strong>
                {#if item.language_tags.length} · {item.language_tags.join(', ')}{/if}
                {#if item.size !== null} · {item.size.toLocaleString()} bytes{/if}
                <span>{item.relative_path}</span>
              </li>
            {/each}
          </ul>
        {/if}
        <button type="button" onclick={() => revision++}>{result.ok ? 'Refresh extra files' : 'Try again'}</button>
      {:catch}
        <p role="alert">Could not load companion files.</p>
        <button type="button" onclick={() => revision++}>Try again</button>
      {/await}
    {/key}
  {/if}
</details>

<style>
  details { margin-top: .45rem; max-width: 28rem; }
  summary { cursor: pointer; padding-block: .35rem; }
  ul { list-style: none; padding: 0; margin: .25rem 0 .6rem; }
  li { padding-block: .4rem; border-bottom: 1px solid #cbd5de; }
  span { display: block; overflow-wrap: anywhere; }
  button { min-height: 2.5rem; }
  [role=alert] { color:var(--danger, #a12637); }
</style>
