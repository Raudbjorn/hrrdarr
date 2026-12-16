<script lang="ts">
  import { onMount } from 'svelte';
  import { releaseChecks } from './api';
  import type { ReleaseChecks, ReleaseCheckResult } from './api.generated';

  const pollIntervalMs = 1000;
  let report = $state<ReleaseChecks | null>(null);
  let busy = $state(false);
  let error = $state('');
  let mounted = false;
  let timer: number | undefined;

  function describe(result: ReleaseCheckResult) {
    switch (result.state) {
      case 'available': return 'Verified release ' + result.version + ' is newer.';
      case 'current': return 'The signed release matches the running version.';
      case 'failed': return 'Check failed. ' + result.reason;
    }
  }

  async function load(manual = false) {
    if (busy) return;
    busy = true;
    error = '';
    const result = await releaseChecks(manual);
    if (!mounted) return;
    busy = false;
    if (!result.ok) {
      report = null;
      error = result.status === 404
        ? 'Release checks require administrator sign-in on this deployment.'
        : 'Could not read the check result. Refresh updates to retry.';
      return;
    }
    report = result.data;
    if (report.checking) timer = window.setTimeout(() => void load(), pollIntervalMs);
  }

  onMount(() => {
    mounted = true;
    void load();
    return () => { mounted = false; window.clearTimeout(timer); };
  });
</script>

<h2>Signed release checks</h2>
{#if error}
  <p role="alert">{error}</p>
{:else if report?.unsupported}
  <p>{report.unsupported}</p>
{:else if report}
  <p>Channel {report.channel} · {report.target} · Checks run at startup and every six hours.</p>
  <button disabled={busy || report.checking} onclick={() => load(true)}>Check for updates</button>
  <p role="status">
    {#if report.checking || busy}Checking the signed manifest and both artifacts…
    {:else if report.history.length}{describe(report.history[0].result)}
    {:else}Waiting for the first check.{/if}
  </p>
  {#if report.history.length}
    <details>
      <summary>Recent checks since startup ({report.history.length})</summary>
      <ol>
        {#each report.history as check}
          <li>
            <time datetime={new Date(check.checked_at * 1000).toISOString()}>{new Date(check.checked_at * 1000).toLocaleString()}</time>
            · {check.manual ? 'Manual' : 'Scheduled'} · {describe(check.result)}
          </li>
        {/each}
      </ol>
    </details>
  {/if}
{:else}
  <p role="status">Loading release checks…</p>
{/if}
