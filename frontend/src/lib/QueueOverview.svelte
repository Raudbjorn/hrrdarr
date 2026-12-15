<script lang="ts">
  import { getQueueSnapshot, listQueueClients } from './api';
  import type { MediaDomain, QueueSnapshot } from './api.generated';
  import { hashFor, receiptHash } from './routes';

  type Scope = { key: string; name: string; media: string; snapshot?: QueueSnapshot; error?: string };
  let { providerVersion }: { providerVersion: number } = $props();
  let scopes = $state<Scope[]>([]), error = $state(''), busy = $state(false);
  let offset = $state(0), total = $state(0), limit = $state(0), refresh = $state(0);
  const positions = new Map<string, number>();
  const domains: MediaDomain[] = ['tv', 'movies'];
  function page(next: number) { positions.clear(); scopes = []; offset = next; }
  function move(key: string, next: number) { positions.set(key, next); refresh++; }

  $effect(() => {
    const start = offset;
    refresh; providerVersion;
    let stopped = false, reading = false, timer: ReturnType<typeof setTimeout>;
    async function read() {
      if (reading || stopped || document.hidden) return;
      reading = busy = true;
      const clients = await listQueueClients(start);
      if (stopped) return;
      if (!clients.ok) {
        error = clients.error;
        scopes = [];
      } else {
        const result = clients.data;
        if (start && !result.items.length) { page(0); return; }
        total = result.total; limit = result.limit; error = '';
        // The client page is capped at four, each with at most two independent scopes.
        const observations = await Promise.all(result.items.flatMap(client => domains
          .filter(domain => client.settings[domain])
          .map(async (domain): Promise<Scope> => {
            const key = `${client.id}:${client.revision}:${domain}`;
            const scope = { key, name: client.name, media: domain === 'tv' ? 'TV' : 'Movies' };
            const response = await getQueueSnapshot({ provider_id: client.id, media_type: domain }, positions.get(key));
            if (!response.ok) return response.code === 'queue_snapshot_unavailable' ? scope : { ...scope, error: response.error };
            const snapshot = response.data;
            if (snapshot.provider_revision !== client.revision || snapshot.target.provider_id !== client.id || snapshot.target.media_type !== domain)
              return { ...scope, error: 'The client or scope changed. Refresh downloads for the current settings.' };
            return { ...scope, snapshot };
          })));
        if (stopped) return;
        // Only a live effect can change the position shared with future polls.
        for (const { key, snapshot } of observations) {
          if (snapshot?.offset && !snapshot.items.length) positions.delete(key);
        }
        scopes = observations;
      }
      reading = busy = false;
      if (!document.hidden) timer = setTimeout(read, 5000);
    }
    function visibility() { clearTimeout(timer); if (!document.hidden) void read(); }
    document.addEventListener('visibilitychange', visibility);
    void read();
    return () => { stopped = true; clearTimeout(timer); document.removeEventListener('visibilitychange', visibility); };
  });
</script>

<section aria-labelledby="queue-title" aria-busy={busy}>
  <header><h2 id="queue-title">Client downloads</h2><button disabled={busy} onclick={() => refresh++}>Reload client downloads</button></header>
  {#if error}<p role="alert">Cannot read enabled clients: {error}</p>
  {:else if !scopes.length}
    {#if busy}<p role="status">Reading client downloads…</p>
    {:else}<p>No enabled download clients. <a href={hashFor('providers')}>Configure a client</a></p>{/if}
  {:else}
    {#each scopes as scope (scope.key)}
      {@const snapshot = scope.snapshot}
      {@const label = `${scope.name} · ${scope.media}`}
      {#if scope.error}<p role="alert">{label} unavailable: {scope.error}</p>
      {:else if !snapshot}<p>{label}: no successful observation yet.</p>
      {:else}
        <h3>{label} <small>Observed {new Date(snapshot.observed_at * 1000).toLocaleString()}</small></h3>
        {#if snapshot.items.length}
          <table aria-label={label}>
            <thead><tr><th>Download</th><th>Client status</th><th>Library</th></tr></thead>
            <tbody>{#each snapshot.items as item}
              <tr><th scope="row">{item.download.name}<small>{scope.media} · {item.download.category}</small></th>
                <td>{item.download.status} · {Math.round(item.download.progress * 100)}%{#if item.download.diagnostic}<small>{item.download.diagnostic}</small>{/if}</td>
                <td>{#if item.receipt_id && item.association && item.download.domain === snapshot.target.media_type}
                  <a href={receiptHash(item.receipt_id)}>{item.association.media_type} {item.association.id} · {item.processing ?? 'observed'}</a>
                {:else}Unassociated{/if}</td>
              </tr>
            {/each}</tbody>
          </table>
        {:else}<p>{snapshot.total ? 'Queue changed. Returning to the first page…' : 'No downloads observed.'}</p>{/if}
        {#if snapshot.total > snapshot.limit || snapshot.offset}
          <div role="group" aria-label={label}>
            <button disabled={busy || !snapshot.offset} onclick={() => move(scope.key, Math.max(0, snapshot.offset - snapshot.limit))}>Previous observations</button>
            <button disabled={busy || snapshot.offset + snapshot.limit >= snapshot.total} onclick={() => move(scope.key, snapshot.offset + snapshot.limit)}>Next observations</button>
          </div>
        {/if}
      {/if}
    {/each}
  {/if}
  {#if !error && total > limit}
    <footer><button disabled={busy || offset === 0} onclick={() => page(Math.max(0, offset - limit))}>Previous queue clients</button>
      <span>Clients {offset + 1}–{Math.min(total, offset + limit)} of {total}</span>
      <button disabled={busy || offset + limit >= total} onclick={() => page(offset + limit)}>Next queue clients</button></footer>
  {/if}
</section>

<style>
  section{background:white;border:1px solid #cbd5de;padding:clamp(.8rem,2vw,1.25rem);margin:1rem 0;overflow-wrap:anywhere}
  header,footer,div{display:flex;align-items:center;justify-content:space-between;flex-wrap:wrap;gap:.6rem}footer,div{margin-top:1rem}
  h2{margin:0}h3{margin:1.25rem 0 .35rem;font-size:1rem}small{display:block;color:#485f72;font-weight:400}
  table{border-collapse:collapse;width:100%;table-layout:fixed;text-align:left}th,td{padding:.65rem .4rem;border-bottom:1px solid #dce3e9;vertical-align:top}th:first-child{width:42%}
  a{color:#194a8e;text-underline-offset:.15em}[role=alert]{color:#86232e}
  @media(max-width:560px){table{font-size:.9rem}th:first-child{width:36%}th,td{padding:.55rem .2rem}}
</style>
