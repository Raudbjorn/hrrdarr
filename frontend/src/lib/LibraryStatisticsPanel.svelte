<script lang="ts">
  import { libraryTotals, type Result } from './api';
  import type { LibraryTotals, MediaDomain } from './api.generated';
  import { formatBytes } from './backup-view';
  import { libraryHash } from './routes';
  const breakdowns = [
    ['profiles','Quality profiles','No profile'],
    ['qualities','File qualities','Unknown quality'],
    ['tags','Tags','Untagged'],
  ] as const;
  const domains: MediaDomain[] = ['tv', 'movies'];
  let filter = $state(''), query = $state(''), revision = $state(0);
  let results = $state<Partial<Record<MediaDomain, Result<LibraryTotals>>>>({});
  function apply() { query = filter.trim(); revision++; }
  $effect(() => {
    revision;
    const q = query;
    let stopped = false;
    results = {};
    for (const domain of domains) {
      libraryTotals(domain, {q}).then(result => { if (!stopped) results[domain] = result; });
    }
    return () => { stopped = true; };
  });
</script>
<h1>Statistics</h1>
<form role="search" onsubmit={e => { e.preventDefault(); apply(); }}>
  <label>Filter titles<input type="search" maxlength="120" bind:value={filter}/></label>
  <button>Apply filter</button>
  {#if query}<button type="button" onclick={()=>{filter='';apply();}}>Clear filter</button>{/if}
</form>
<p>{query ? `Matching “${query}”` : 'All library titles'}. Shared episode files count once. Sizes come from library records, not a disk scan.</p>
{#each domains as domain}
  {@const result = results[domain]}
  <section aria-labelledby={`stats-${domain}`}>
    <h2 id={`stats-${domain}`}><a href={libraryHash(domain)}>{domain==='tv'?'TV series':'Movies'}</a></h2>
    {#if !result}<p role="status">Loading statistics…</p>
    {:else if !result.ok}<p role="alert">{result.error}</p><button onclick={()=>revision++}>Retry statistics</button>
    {:else if !result.data.titles}<p role="status">{query?'No matching titles.':'No titles yet.'}</p>
    {:else}
      {@const data = result.data}
      <dl>
        <div><dt>Titles</dt><dd>{data.titles}</dd></div>
        <div><dt>Monitored</dt><dd>{data.monitored}</dd></div>
        {#if data.episodes!==null}<div><dt>Episodes</dt><dd>{data.episodes}</dd></div>{/if}
        <div><dt>Files</dt><dd>{data.files}</dd></div>
        <div><dt>Recorded size</dt><dd>{data.bytes===null?'Unknown':formatBytes(data.bytes)}</dd></div>
      </dl>
      {#each breakdowns as [key,label,fallback]}
        <details>
          <summary>{label}</summary>
          {#if !data[key].length}
            <p>No files recorded.</p>
          {:else}
            {#if key==='tags'}<p>Titles with multiple tags count once under each tag.</p>
            {:else if key==='qualities'}<p>A title can have files of different qualities.</p>{/if}
            <table aria-label={label}>
              <thead><tr><th scope="col">Name</th><th scope="col">Titles</th><th scope="col">Files</th><th scope="col">Size</th></tr></thead>
              <tbody>
                {#each data[key] as group (group.id)}
                  <tr><th scope="row">{group.name ?? fallback}</th><td>{group.titles}</td><td>{group.files}</td><td>{group.bytes===null?'Unknown':formatBytes(group.bytes)}</td></tr>
                {/each}
              </tbody>
            </table>
          {/if}
        </details>
      {/each}
    {/if}
  </section>
{/each}
<style>
  details{margin-top:.8rem;border-top:1px solid #d7e0e7}
  summary{cursor:pointer;padding:.6rem 0;font-weight:600}
  table{width:100%;border-collapse:collapse;overflow-wrap:anywhere}
  td,th{text-align:end;padding:.35rem;border-bottom:1px solid #d7e0e7;font-variant-numeric:tabular-nums}
  th:first-child{text-align:start}

  form,dl{display:flex;gap:1rem;flex-wrap:wrap;align-items:end}label{min-width:0}section{background:white;border:1px solid #cbd5de;margin-block:1rem;padding:1rem}h2{font-size:1.2rem;margin:0}a{color:#164f95}dl{margin-bottom:0}dl div{flex:1 1 8rem}dt{color:#485f72}dd{margin:0;font-weight:650;font-size:1.35rem;font-variant-numeric:tabular-nums}
</style>
