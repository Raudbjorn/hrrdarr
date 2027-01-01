<script lang="ts">
  import { useTranslation } from './i18n';
  import { getLibrary, listEpisodes, listSeriesStatistics } from './api';
  import type { LibrarySavedFilter, LibraryStatistics } from './api.generated';
  import { formatBytes } from './backup-view';
  import { formatPageRange } from './pagination';

  const tr = useTranslation();

  let { query, saved }: { query: string; saved: LibrarySavedFilter | null } = $props();
  const seriesLimit = 10, seasonLimit = 10;
  let series = $state.raw<ReturnType<typeof listSeriesStatistics> | null>(null);
  let detail = $state.raw<ReturnType<typeof getLibrary> | null>(null);
  let episodes = $state.raw<ReturnType<typeof listEpisodes> | null>(null);
  let owner = $state<number | null>(null);
  let seriesOffset = $state(0), seasonOffset = $state(0), episodeOffset = $state(0);

  // Only the latest promise in each await block can render. Changing the
  // series discards both child pages, including any still in flight.
  function select(id: number | null) {
    owner = id;
    seasonOffset = episodeOffset = 0;
    detail = id === null ? null : getLibrary('tv', id);
    episodes = id === null ? null : listEpisodes(id, 0);
  }
  function loadSeries(offset: number) {
    select(null);
    seriesOffset = offset;
    series = listSeriesStatistics(offset, {
      q: query, saved_filter: saved?.id, filter_revision: saved?.revision,
      limit: seriesLimit, sort: 'title',
    });
  }
  function loadEpisodes(offset: number) {
    if (owner === null) return;
    episodeOffset = offset;
    episodes = listEpisodes(owner, offset);
  }
  function toggle(open: boolean) {
    if (open) loadSeries(0);
    else { series = null; select(null); }
  }
  const digits = (n: number) => String(n).padStart(2, '0');
</script>

{#snippet pages(label: string, offset: number, limit: number, total: number, load: (offset: number) => void)}
  {#if offset > 0 || total > limit}
    <nav aria-label={tr('{0} pages', { 0: label })}>
      <button type="button" disabled={offset===0} onclick={() => load(Math.max(0, offset-limit))}>{tr("Previous")} {label}</button>
      <span>{formatPageRange(offset, limit, total)}</span>
      <button type="button" disabled={offset+limit>=total} onclick={() => load(offset+limit)}>{tr("Next")} {label}</button>
    </nav>
  {/if}
{/snippet}

{#snippet counts(stats: LibraryStatistics)}
  <td>{stats.episode_file_count ?? tr('Unknown')} of {stats.total_episode_count ?? tr('Unknown')}</td>
  <td>{stats.file_count}</td>
  <td>{stats.size_on_disk === null ? tr('Unknown') : formatBytes(stats.size_on_disk)}</td>
{/snippet}

{#snippet columns(name: string)}
  <thead><tr><th scope="col">{name}</th><th scope="col">{tr("Covered")}</th><th scope="col">{tr("Files")}</th><th scope="col">{tr("Size")}</th></tr></thead>
{/snippet}

<details ontoggle={event => toggle(event.currentTarget.open)}>
  <summary>{tr("Series, seasons and episodes")}</summary>
  <p>{tr("Open a series to view its seasons and episodes. Coverage counts episodes with files. A shared file can cover several episodes.")}</p>
  {#if series}
    {#await series}
      <p role="status">{tr("Loading series…")}</p>
    {:then result}
      {#if !result.ok || result.data.items.some(item => item.media_type !== 'tv')}
        <p role="alert">{result.ok ? tr('The series list did not match the TV library.') : result.error}</p>
        <button type="button" onclick={() => loadSeries(seriesOffset)}>{tr("Retry series")}</button>
      {:else}
        {@const page = result.data}
        {#if page.items.length}
          <table aria-label={tr("Series statistics")}>
            {@render columns('Series')}
            <tbody>
              {#each page.items as item (item.id)}
                <tr>
                  <th scope="row">
                    <button type="button" aria-expanded={owner===item.id} onclick={() => select(owner===item.id ? null : item.id)}>
                      {item.title}{item.year === null ? '' : ` (${item.year})`}
                    </button>
                    <small>{item.monitored ? tr('Monitored') : tr('Unmonitored')}</small>
                  </th>
                  {@render counts(item.statistics)}
                </tr>
                {#if owner===item.id && detail && episodes}
                  <tr><td colspan="4" class="drilldown">
                    {#await detail}
                      <p role="status">{tr("Loading seasons…")}</p>
                    {:then response}
                      {#if !response.ok || response.data.media_type!=='tv' || response.data.id!==item.id}
                        <p role="alert">{response.ok ? 'The series details did not match the selection.' : response.error}</p>
                        <button type="button" onclick={() => select(item.id)}>{tr("Retry details")}</button>
                      {:else}
                        {@const seasons = response.data.seasons ?? []}
                        <h3>{tr("Seasons for")} {item.title}</h3>
                        {#if seasons.length}
                          <table aria-label={tr('Seasons for {0}', { 0: item.title })}>
                            {@render columns('Season')}
                            <tbody>
                              {#each seasons.slice(seasonOffset,seasonOffset+seasonLimit) as season (season.number)}
                                <tr>
                                  <th scope="row">{season.number===0 ? tr('Specials') : 'Season '+season.number}
                                    <small>{season.monitored ? tr('Monitored') : tr('Unmonitored')}</small>
                                  </th>
                                  {@render counts(season.statistics)}
                                </tr>
                              {/each}
                            </tbody>
                          </table>
                          {@render pages('seasons',seasonOffset,seasonLimit,seasons.length,offset => seasonOffset=offset)}
                        {:else}<p>{tr("No seasons recorded.")}</p>{/if}
                        <h3>{tr("Episodes for")} {item.title}</h3>
                        {#await episodes}
                          <p role="status">{tr("Loading episodes…")}</p>
                        {:then rows}
                          {#if !rows.ok || rows.data.items.some(e => e.series_id!==item.id)}
                            <p role="alert">{rows.ok ? tr('The episodes did not match the selected series.') : rows.error}</p>
                            <button type="button" onclick={() => loadEpisodes(episodeOffset)}>{tr("Retry episodes")}</button>
                          {:else}
                            {@const batch = rows.data}
                            {#if batch.items.length}
                              <table aria-label={tr('Episodes for {0}', { 0: item.title })}>
                                <thead><tr><th scope="col">{tr("Episode")}</th><th scope="col">{tr("Monitored")}</th><th scope="col">{tr("File")}</th></tr></thead>
                                <tbody>
                                  {#each batch.items as episode (episode.id)}
                                    <tr>
                                      <th scope="row">S{digits(episode.season)}E{digits(episode.number)} {episode.title}</th>
                                      <td>{episode.monitored ? tr('Yes') : 'No'}</td>
                                      <td>{episode.has_file ? tr('Yes') : 'No'}</td>
                                    </tr>
                                  {/each}
                                </tbody>
                              </table>
                            {:else}<p>{tr("No episodes on this page.")}</p>{/if}
                            {@render pages('episodes',batch.offset,batch.limit,batch.total,loadEpisodes)}
                          {/if}
                        {/await}
                      {/if}
                    {/await}
                  </td></tr>
                {/if}
              {/each}
            </tbody>
          </table>
        {:else}<p>{tr("No series on this page.")}</p>{/if}
        {@render pages('series',page.offset,page.limit,page.total,loadSeries)}
      {/if}
    {/await}
  {/if}
</details>

<style>
  details{margin-top:.8rem;border-top:1px solid #d7e0e7}
  summary{cursor:pointer;padding:.6rem 0;font-weight:600}
  table{width:100%;border-collapse:collapse;overflow-wrap:anywhere;font-variant-numeric:tabular-nums}
  td,th{text-align:end;padding:.45rem;border-bottom:1px solid #d7e0e7}
  th:first-child,.drilldown{text-align:start}
  th button{max-width:100%;text-align:start;white-space:normal;overflow-wrap:anywhere}
  th button[aria-expanded="true"]{font-weight:700;text-decoration:underline}
  small{display:block;font-weight:400;margin-top:.25rem}
  .drilldown{padding:.5rem .5rem 1rem;border-inline-start:3px solid #7591ad}
  h3{font-size:1rem;margin:.75rem 0 .25rem;overflow-wrap:anywhere}
  nav{display:flex;gap:.6rem;flex-wrap:wrap;align-items:center;justify-content:space-between;margin-top:.65rem}
  @media(max-width:560px){td,th{padding:.35rem .15rem;font-size:.88rem}.drilldown{padding:.2rem .1rem .8rem}th:first-child{width:38%}nav{justify-content:center}}
</style>
