<script lang="ts">
  import { useTranslation } from './i18n';
  import { onMount } from 'svelte';
  import { onReconnect } from './connection';
  import SeriesStatistics from './SeriesStatistics.svelte';
  import LibraryFilters from '../features/library/LibraryFilters.svelte';
  import { libraryTotals, type Result } from './api';
  import type { LibraryTotals, LibrarySavedFilter, MediaDomain } from './api.generated';
  import { formatBytes } from './backup-view';
  import { libraryHash } from './routes';

  const tr = useTranslation();
  const breakdowns = [
    ['statuses','Status','Unknown status'],
    ['series_types','Series types','Unknown type'],
    ['roots','Root folders','No matching root'],
    ['profiles','Quality profiles','No profile'],
    ['qualities','File qualities','Unknown quality'],
    ['tags','Tags','Untagged'],
  ] as const;
  const domains: MediaDomain[] = ['tv', 'movies'];
  let filter = $state(''), query = $state('');
  let revision = $state<Record<MediaDomain, number>>({tv: 0, movies: 0});
  let results = $state<Partial<Record<MediaDomain, Result<LibraryTotals>>>>({});
  let selected = $state<Record<MediaDomain, LibrarySavedFilter | null>>({tv: null, movies: null});
  function apply() { query = filter.trim(); revision.tv++; revision.movies++; }

  // A movie filter or retry must not discard an open TV series and its page.
  function load(domain: MediaDomain) {
    revision[domain];
    const saved = selected[domain];
    let stopped = false;
    results[domain] = undefined;
    libraryTotals(domain, {q: query, saved_filter: saved?.id, filter_revision: saved?.revision})
      .then(result => { if (!stopped) results[domain] = result; });
    return () => { stopped = true; };
  }
  onMount(() => onReconnect(() => { revision.tv++; revision.movies++; }));
  $effect(() => load('tv'));
  $effect(() => load('movies'));
</script>
<h1>{tr("Statistics")}</h1>
<form role="search" onsubmit={e => { e.preventDefault(); apply(); }}>
  <label>{tr("Filter titles")}<input type="search" maxlength="120" bind:value={filter}/></label>
  <button>{tr("Apply filter")}</button>
  {#if query}<button type="button" onclick={()=>{filter='';apply();}}>{tr("Clear filter")}</button>{/if}
</form>
<p>{#if query}{tr("Matching “")}{query}”. {/if}{tr("Shared episode files count once. Sizes come from library records.")}</p>
{#each domains as domain}
  {@const result = results[domain]}
  {@const saved = selected[domain]}
  <section aria-labelledby={`stats-${domain}`}>
    <h2 id={`stats-${domain}`}><a href={libraryHash(domain)}>{domain==='tv'?tr('TV series'):tr('Movies')}</a></h2>
    <LibraryFilters {domain} statistics active={saved} disabled={false} onapply={next => selected[domain] = next} />
    {#if !result}<p role="status">{tr("Loading statistics…")}</p>
    {:else if !result.ok}<p role="alert">{result.error}</p><button onclick={()=>revision[domain]++}>{tr("Retry statistics")}</button>
    {:else if !result.data.titles}<p role="status">{query||saved?tr('No matching titles.'):tr('No titles yet.')}</p>
    {:else}
      {@const data = result.data}
      <dl>
        <div><dt>{tr("Titles")}</dt><dd>{data.titles}</dd></div>
        <div><dt>{tr("Monitored")}</dt><dd>{data.monitored}</dd></div>
        {#if data.episodes!==null}
          <div><dt>Completed series</dt><dd>{data.completed_series}</dd></div>
          <div><dt>{tr("Seasons")}</dt><dd>{data.seasons}</dd></div>
          <div><dt>Completed seasons</dt><dd>{data.completed_seasons}</dd></div>
          <div><dt>{tr("Episodes")}</dt><dd>{data.episodes}</dd></div>
          <div><dt>{tr("Monitored episodes")}</dt><dd>{data.monitored_episodes}</dd></div>
          <div><dt>{tr("Downloaded episodes")}</dt><dd>{data.downloaded_episodes}</dd></div>
          <div><dt>{tr("Missing episodes")}</dt><dd>{data.missing_episodes}</dd></div>
          <div><dt>{tr("Unaired or undated without files")}</dt><dd>{data.unaired_episodes}</dd></div>
        {/if}
        <div><dt>{tr("Files")}</dt><dd>{data.files}</dd></div>
        <div><dt>{tr("Recorded size")}</dt><dd>{data.bytes===null?tr('Unknown'):formatBytes(data.bytes)}</dd></div>
      </dl>
      {#if domain==='tv'}
        <p>{tr("Series totals include specials. Season counts exclude specials. Completion requires at least one download and files for every aired monitored episode.")}</p>
        {#key data}<SeriesStatistics {query} {saved} />{/key}
      {/if}
      {#each breakdowns.filter(([key])=>domain==='tv'||key!=='series_types') as [key,label,fallback]}
        <details>
          <summary>{label}</summary>
          {#if !data[key].length}
            <p>{tr("No files recorded.")}</p>
          {:else}
            {#if key==='tags'}<p>{tr("Titles with multiple tags count once under each tag.")}</p>
            {:else if key==='qualities'}<p>{tr("A title can have files of different qualities.")}</p>
            {:else if key==='roots'}<p>{tr("Each title counts once, under its most specific root folder.")}</p>{/if}
            <table aria-label={label} class:roots={key==='roots'}>
              <thead><tr><th scope="col">{tr("Name")}</th><th scope="col">{tr("Titles")}</th><th scope="col">{tr("Files")}</th><th scope="col">{tr("Size")}</th></tr></thead>
              <tbody>
                {#each data[key] as group (group.id??group.name)}
                  <tr><th scope="row">{group.name ?? fallback}</th><td>{group.titles}</td><td>{group.files}</td><td>{group.bytes===null?tr('Unknown'):formatBytes(group.bytes)}</td></tr>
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
  .roots th[scope="row"]{font-weight:500;white-space:pre-wrap}
  @media(max-width:560px){.roots td,.roots th{padding:.3rem .2rem}.roots th:first-child{width:42%}}

  form,dl{display:flex;gap:1rem;flex-wrap:wrap;align-items:end}label{min-width:0}section{background:white;border:1px solid #cbd5de;margin-block:1rem;padding:1rem}h2{font-size:1.2rem;margin:0}a{color:var(--link, #164f95)}dl{margin-bottom:0}dl div{flex:1 1 8rem}dt{color:var(--muted, #485f72)}dd{margin:0;font-weight:650;font-size:1.35rem;font-variant-numeric:tabular-nums}
</style>
