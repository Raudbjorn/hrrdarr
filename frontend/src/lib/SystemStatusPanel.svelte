<script lang="ts">
  import { formatInstant } from './instant';
  import { onMount } from 'svelte';
  import { onReconnect } from './connection';
  import { canManageProcess, getSystemStatus, manageProcess, restartAvailable } from './api';
  import type { SystemRoot, SystemStatus } from './api.generated';
  import { formatBytes } from './backup-view';

  let status = $state<SystemStatus | null>(null);
  let checked = $state('');
  let loading = $state(false);
  let error = $state('');

  const routesPerPage = 50;
  let filter = $state('');
  let visibleRoutes = $state(routesPerPage);
  const query = $derived(filter.trim().toLowerCase());
  const matchingRoutes = $derived((status?.routes?.items ?? []).filter(
    row => !query || (row.method + ' ' + row.path).toLowerCase().includes(query),
  ));

  let action = $state<'restart'|'shutdown'>();
  let pending = $state(false);
  let message = $state('');
  let canRestart = $state(false);
  let restartHint = $state('');
  const supervisorRequired = 'Restart requires a local supervisor. Start hrrdarr with --supervise.';
  async function confirmAction() {
    if (!action || pending) return;
    pending = true;
    const result = await manageProcess(action);
    if (result.ok && result.data) {
      message = action === 'restart'
        ? 'Restart accepted. Reload after the service returns. Unless you chose to stay signed in, sign in again.'
        : 'Shutdown accepted. Both libraries will go offline.';
    } else if (!result.ok && result.status) {
      if (action === 'restart' && result.status === 503) {
        canRestart = false;
        restartHint = supervisorRequired;
      } else {
        message = result.error;
      }
      pending = false;
    } else {
      message = 'No acknowledgement received. Check the service before retrying.';
    }
    action = undefined;
  }

  async function refresh() {
    if (loading) return;
    loading = true;
    const [result, available] = await Promise.all([
      getSystemStatus(), canManageProcess() ? restartAvailable() : null,
    ]);
    canRestart = available?.ok === true && available.data === true;
    restartHint = !available?.ok ? 'Could not check the supervisor. Refresh status to try again.'
      : canRestart ? '' : supervisorRequired;
    loading = false;
    if (!result.ok) {
      error = result.error;
      return;
    }
    error = '';
    checked = formatInstant(new Date());
    status = result.data;
  }
  onMount(() => { void refresh(); return onReconnect(() => void refresh()); });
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
  {#if canManageProcess()}
    <section aria-label="Service controls">
      <h2>Service controls</h2>
      {#if action}
        <p>This affects both libraries. The service will stop accepting requests and sign you out.</p>
        <button disabled={pending} onclick={confirmAction}>{action === 'restart' ? 'Confirm restart' : 'Confirm shutdown'}</button>
        <button disabled={pending} onclick={() => action = undefined}>Cancel</button>
      {:else}
        <button disabled={pending || !canRestart} onclick={() => { action = 'restart'; message = ''; }}>Restart service</button>
        <button disabled={pending} onclick={() => { action = 'shutdown'; message = ''; }}>Shut down service</button>
      {/if}
      {#if restartHint}<p>{restartHint}</p>{/if}
      <p role="status">{pending && action ? 'Waiting for the service…' : message}</p>
    </section>
  {/if}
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
  <section aria-label="Runtime routes">
    <h2>Runtime routes</h2>
    {#if !status.routes}
      <p>Route inventory unavailable. Sign in to the installed service to view routes.</p>
    {:else}
      <p>Native API and calendar endpoints, plus Sonarr and Radarr V3 routes.</p>
      {#if status.routes.duplicates.length}
        <h3>Duplicate routes</h3>
        <ul>
          {#each status.routes.duplicates as row}
            <li><code>{row.method} {row.path}</code> registered {row.count} times</li>
          {/each}
        </ul>
      {:else}
        <p>No duplicate routes detected.</p>
      {/if}
      <details>
        <summary>View routes ({status.routes.items.length})</summary>
        <label>Filter by method or path
          <input type="search" maxlength="512" bind:value={filter} oninput={() => visibleRoutes = routesPerPage} />
        </label>
        <p role="status">Showing {Math.min(visibleRoutes, matchingRoutes.length)} of {matchingRoutes.length} matching routes.</p>
        <ul>
          {#each matchingRoutes.slice(0, visibleRoutes) as row}
            <li><code>{row.method} {row.path}</code></li>
          {:else}
            <li>{query ? 'No routes match this filter.' : 'No routes reported.'}</li>
          {/each}
        </ul>
        {#if matchingRoutes.length > visibleRoutes}
          <button onclick={() => visibleRoutes += routesPerPage}>Show more routes</button>
        {/if}
      </details>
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
  summary { cursor: pointer; font-weight: 600; margin-block: 1rem; }
  input { display: block; margin-top: .35rem; width: min(100%, 26rem); box-sizing: border-box; }
</style>
