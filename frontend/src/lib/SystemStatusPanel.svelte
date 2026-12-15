<script lang="ts">
  import { onMount } from 'svelte';
  import { getSystemStatus } from './api';
  import type { SystemRoot, SystemStatus } from './api.generated';
  import { formatBytes } from './backup-view';

  let status = $state<SystemStatus | null>(null);
  let checked = $state('');
  let loading = $state(false);
  let error = $state('');

  async function refresh() {
    if (loading) return;
    loading = true;
    const result = await getSystemStatus();
    loading = false;
    if (!result.ok) {
      error = result.error;
      return;
    }
    error = '';
    checked = new Date().toLocaleString();
    status = result.data;
  }
  onMount(() => { void refresh(); });
</script>

{#snippet roots(items: SystemRoot[])}
  <ul>
    {#each items as root}
      <li><strong>{root.media_type === 'tv' ? 'TV' : 'Movies'}</strong> <code>{root.path}</code></li>
    {/each}
  </ul>
{/snippet}

<h1>System status</h1>
<button onclick={refresh} disabled={loading}>Refresh status</button>
<p role="status">{loading ? 'Reading system status…' : checked ? 'Last checked ' + checked : ''}</p>
{#if error}
  <p role="alert">Unable to read system status. {error} {status ? 'The readings below may be stale.' : ''}</p>
{/if}
{#if status}
  <section aria-label="Runtime">
    <h2>Runtime</h2>
    <dl>
      <dt>Version</dt><dd>{status.version}</dd>
      <dt>Platform</dt><dd>{status.os} ({status.architecture})</dd>
      <dt>Database</dt><dd>{status.database}</dd>
      <dt>Uptime at last check</dt>
      <dd>{Math.floor(status.uptime_seconds / 3600)}h {Math.floor(status.uptime_seconds / 60) % 60}m {status.uptime_seconds % 60}s</dd>
    </dl>
  </section>
  <section aria-label="Library storage">
    <h2>Library storage</h2>
    <p>Space available to this process is shown once per filesystem. A pooled volume can hide a full branch.</p>
    {#if status.truncated}<p role="alert">Only the first 256 library roots were checked.</p>{/if}
    {#each status.disks as disk, i}
      <article>
        <h3>Filesystem {i + 1}</h3>
        <p>{disk.free_bytes === null ? 'Available space unknown' : formatBytes(disk.free_bytes) + ' available'}
          / {disk.total_bytes === null ? 'Total space unknown' : formatBytes(disk.total_bytes) + ' total'}</p>
        {@render roots(disk.roots)}
      </article>
    {:else}
      <p>{status.unavailable.length ? 'No accessible filesystems.' : 'No library roots configured.'}</p>
    {/each}
    {#if status.unavailable.length}
      <h3>Unavailable roots</h3>
      {@render roots(status.unavailable)}
    {/if}
  </section>
{/if}

<style>
  section { max-width: 52rem; overflow-wrap: anywhere; }
  dl { display: grid; grid-template-columns: minmax(6rem, 1fr) 2fr; gap: .5rem 1rem; }
  dt { font-weight: 600; }
  dd { margin: 0; min-width: 0; }
  article { border-top: 1px solid #cbd5de; }
  ul { padding-inline-start: 1.25rem; }
  li { margin-block: .4rem; }
  code { white-space: pre-wrap; }
</style>
