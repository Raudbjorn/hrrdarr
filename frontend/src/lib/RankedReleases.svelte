<script lang="ts" generics="T extends EvaluatedRelease & {indexer:string}">
  import { useTranslation } from './i18n';
  import type {Snippet} from 'svelte';
  import type {EvaluatedRelease} from './api.generated';
  import {columns,compareOffers,type Column} from './release-order';

  const tr = useTranslation();
  let {items,children}: {items:T[],children:Snippet<[T]>}=$props();
  let column=$state<Column>('Best match'),reverse=$state(false);
  let offset=$state(0);
  const start=$derived(offset<items.length?offset:0);
  const sorted=$derived([...items].sort((a,b)=>compareOffers(a,b,column)*(reverse?-1:1)));
</script>
{#if items.length}
  <label>{tr("Sort releases by")} <select bind:value={column} onchange={()=>{reverse=false;offset=0;}}>
    {#each columns as name}<option>{name}</option>{/each}
  </select></label>
  <button aria-pressed={reverse} onclick={()=>{reverse=!reverse;offset=0;}}>{tr("Reverse order")}</button>
  <ul>{#each sorted.slice(start,start+25) as item}<li>{@render children(item)}</li>{/each}</ul>
  {#if items.length>25}
    <button disabled={!start} onclick={()=>offset=start-25}>{tr("Previous results")}</button>
    {start+1}–{Math.min(start+25,items.length)} of {items.length}
    <button disabled={start+25>=items.length} onclick={()=>offset=start+25}>{tr("Next results")}</button>
  {/if}
{/if}
<style>
  ul{padding-left:1.25rem}li{border-bottom:1px solid #cbd5de;padding:.5rem 0}
</style>
