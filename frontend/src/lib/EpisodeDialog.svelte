<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { getHistory, getMediaFile } from './api';
  import type { Episode, MediaDomain, SearchMode } from './api.generated';
  import { fileValueLabel } from './file-metadata-draft';
  import { describeEvent } from './history-view';
  import { useTranslation } from './i18n';
  import { formatInstant } from './instant';
  import ReleaseSearchPanel from './ReleaseSearchPanel.svelte';

  let { episode, series, initialSearch, onclose, onsettings }: {
    episode: Episode; series: string; initialSearch?: SearchMode;
    onclose: () => void; onsettings: (domain: MediaDomain) => void;
  } = $props();
  const tr = useTranslation();
  let dialog: HTMLDialogElement;
  const tabs = ['Summary', 'History', 'Search'] as const;
  let tab = $state<typeof tabs[number]>(untrack(() => initialSearch ? 'Search' : 'Summary'));
  let searchOpened = $state(untrack(() => !!initialSearch));
  let offset = $state(0);
  const history = $derived(tab==='History' ? getHistory({media_type:'tv',episode_id:episode.id,limit:25,offset}) : null);
  const file = $derived(episode.episode_file_id ? getMediaFile('tv',episode.episode_file_id) : null);
  const label = $derived(`${series} · S${episode.season} E${episode.number} · ${episode.title}`);
  onMount(() => dialog.showModal());
</script>

<dialog bind:this={dialog} aria-label={label} {onclose}>
  <header><h2>{label}</h2><button onclick={()=>dialog.close()}>{tr('Close')}</button></header>
  <div role="group" aria-label={tr('Episode details')}>
    {#each tabs as name}
      <button aria-pressed={tab===name} onclick={()=>{tab=name;if(name==='Search')searchOpened=true;}}>{tr(name)}</button>
    {/each}
  </div>
  {#if tab==='Summary'}
    <p>{episode.overview || tr('No overview available.')}</p>
    {#if episode.runtime}<p>{episode.runtime} min</p>{/if}
    {#if episode.air_date_utc}<p>{tr('Air date')} {formatInstant(episode.air_date_utc)}</p>{:else if episode.air_date}<p>{episode.air_date}</p>{/if}
    {#if file}
      <h3>{episode.quality_name || tr('Quality unknown')}</h3>
      {#await file}
        <p role="status">{tr('Loading media information…')}</p>
      {:then result}
        {#if !result.ok}<p role="alert">{result.error}</p>
        {:else if !('series_id' in result.data) || result.data.series_id!==episode.series_id}
          <p role="alert">{tr('File belongs to another series.')}</p>
        {:else}
          <p>{result.data.path}</p>
          {#if result.data.media_info}
            <dl>{#each Object.entries(result.data.media_info) as [key,value]}
              {#if value!=null}<dt>{key.replaceAll('_',' ')}</dt><dd>{fileValueLabel(value)}</dd>{/if}
            {/each}</dl>
          {:else}<p>{tr('Media information is unknown.')}</p>{/if}
        {/if}
      {/await}
    {:else}<p>{tr('No episode file.')}</p>{/if}
  {:else if history}
    {#await history}
      <p role="status">{tr('Loading history…')}</p>
    {:then result}
      {#if !result.ok}<p role="alert">{result.error}</p>
      {:else}
        {#each result.data.items as item}
          {@const event=describeEvent(item)}
          <details>
            <summary>{event.eventLabel} · {formatInstant(event.time)}</summary>
            <dl>{#each event.facts as fact}<dt>{fact.label}</dt><dd>{fact.value}</dd>{/each}</dl>
          </details>
        {:else}<p>{tr('No episode history.')}</p>{/each}
        {#if offset || result.data.total>result.data.limit}
          <button disabled={!offset} onclick={()=>offset=Math.max(0,offset-result.data.limit)}>{tr('Previous')}</button>
          <button disabled={offset+result.data.limit>=result.data.total} onclick={()=>offset+=result.data.limit}>{tr('Next')}</button>
        {/if}
      {/if}
    {/await}
  {/if}
  {#if searchOpened}
    <div hidden={tab!=='Search'}>
      <ReleaseSearchPanel target={{media_type:'episode',id:episode.id}} {label} initialSearch={initialSearch??'interactive'}
        onsettings={domain=>{dialog.close();onsettings(domain);}} />
    </div>
  {/if}
</dialog>

<style>
  dialog{width:min(65rem,92vw);max-height:88vh;border:1px solid #cbd5de;border-radius:.5rem;color:inherit;overflow-wrap:anywhere}
  dialog::backdrop{background:#10233588}
  header{display:flex;align-items:center;justify-content:space-between;gap:1rem}
  button[aria-pressed=true]{font-weight:bold;text-decoration:underline;text-underline-offset:.25em}
  dl{display:grid;grid-template-columns:1fr 2fr;gap:.35rem}
  dd{margin:0}
</style>
