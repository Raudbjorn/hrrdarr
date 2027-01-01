<script lang="ts" generics="T extends EvaluatedRelease & {indexer:string}">
  import { useTranslation } from './i18n';
  import type {Snippet} from 'svelte';
  import type {EvaluatedRelease} from './api.generated';
  import {columns,compareOffers,type Column} from './release-order';

  import { formatInstant } from './instant';
  import { scrollable } from './scrollable';
  import { formatBytes } from './backup-view';

  function age(published:string) {
    const minutes=Math.floor((Date.now()-Date.parse(published))/60000);
    if(!Number.isFinite(minutes))return 'Publication date unknown';
    if(minutes<0)return `Published ${formatInstant(published)}`;
    if(minutes<60)return `${minutes} min ago`;
    if(minutes<1440)return `${Math.floor(minutes/60)} h ago`;
    return `${Math.floor(minutes/1440)} d ago`;
  }
  const tr = useTranslation();
  let {items,children}: {items:T[],children:Snippet<[T]>}=$props();
  let column=$state<Column>('Best match'),reverse=$state(false);
  let offset=$state(0);
  let term=$state(''), disposition=$state('');
  const query=$derived(term.trim().toLowerCase());
  const sorted=$derived(items.filter(({metadata,decision,indexer})=>
    (!disposition||decision.disposition===disposition) &&
    (!query||[metadata.title,indexer,decision.parsed?.quality_name,...decision.reasons].some(value=>value?.toLowerCase().includes(query)))
  ).sort((a,b)=>compareOffers(a,b,column)*(reverse?-1:1)));
  const start=$derived(offset<sorted.length?offset:0);
  function sort(name:Column) {
    reverse=column===name&&!reverse;
    column=name;
    offset=0;
  }
  function direction(name:Column) {
    if(column!==name)return 'none';
    return (name==='Title'||name==='Indexer'||name==='Age')!==reverse?'ascending':'descending';
  }
</script>
{#if items.length}
  <div class="filters">
    <label>{tr('Filter releases')} <input type="search" bind:value={term} oninput={()=>offset=0} placeholder={tr('Title, indexer, quality or reason')} /></label>
    <label>{tr('Decision')} <select aria-label={tr('Decision')} bind:value={disposition} onchange={()=>offset=0}>
      <option value="">{tr('All')}</option><option value="accept">{tr('Eligible')}</option>
      <option value="delay">{tr('Delayed')}</option><option value="reject">{tr('Rejected')}</option>
    </select></label>
    <label>{tr("Sort releases by")} <select bind:value={column} onchange={()=>{reverse=false;offset=0;}}>
      {#each columns as name}<option value={name}>{tr(name)}</option>{/each}
    </select></label>
    <button aria-pressed={reverse} onclick={()=>{reverse=!reverse;offset=0;}}>{tr("Reverse order")}</button>
  </div>
  <p role="status">{sorted.length} / {items.length} {tr('releases')}</p>
  {#if sorted.length}
    <div class="results" role="region" aria-label={tr('Release results')} use:scrollable>
      <table aria-label={tr('Ranked releases')}>
        <thead><tr>
          {#each columns.slice(1) as name}
            <th scope="col" aria-sort={direction(name)}><button onclick={()=>sort(name)}>{tr(name)}{column===name?(direction(name)==='ascending'?' ↑':' ↓'):''}</button></th>
          {/each}
        </tr></thead>
        <tbody>
          {#each sorted.slice(start,start+25) as item ('id' in item?item.id:item)}
            {@const release=item.metadata}
            {@const decision=item.decision}
            <tr>
              <td><strong>{release.title??tr('Untitled release')}</strong>{@render children(item)}</td>
              <td>{decision.parsed?.quality_name??(decision.quality_id==null?tr('Quality unknown'):`Quality ${decision.quality_id}`)}</td>
              <td>{decision.custom_formats?.score??'—'}</td>
              <td title={formatInstant(release.published_at)}>{age(release.published_at)}</td>
              <td>{release.size_bytes==null?'—':formatBytes(release.size_bytes)}</td>
              <td>{release.seeders??'—'}
                {#if release.leechers!=null}<br />{release.leechers} {tr('leechers')}{/if}
                {#if release.peers!=null}<br />{release.peers} {tr('peers')}{/if}
              </td>
              <td>{item.indexer}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else}
    <p>{tr('No releases match these filters.')}</p>
  {/if}
  {#if sorted.length>25}
    <button disabled={!start} onclick={()=>offset=start-25}>{tr("Previous results")}</button>
    {start+1}–{Math.min(start+25,sorted.length)} of {sorted.length}
    <button disabled={start+25>=sorted.length} onclick={()=>offset=start+25}>{tr("Next results")}</button>
  {/if}
{/if}
<style>
  .filters{display:flex;flex-wrap:wrap;gap:.65rem;align-items:end}
  label,input,select{max-width:100%;min-width:0}
  .results{overflow:auto;max-width:100%}
  table{width:100%;border-collapse:collapse;font-variant-numeric:tabular-nums}
  th,td{padding:.5rem;text-align:start;vertical-align:top;border-bottom:1px solid #cbd5de}
  th button{white-space:nowrap}
  td:first-child{min-width:min(22rem,65vw);max-width:35rem;overflow-wrap:anywhere}
  td:last-child{min-width:6rem;overflow-wrap:anywhere}
</style>
