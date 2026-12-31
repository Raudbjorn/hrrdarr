<script lang="ts">
  import { useTranslation } from './i18n';
  const tr = useTranslation();
  // One media scope of a tracker indexer: RSS/search policy, minimum seeders and (where the tracker has them) category ids.
  import type {TrackerDraft, TrackerInfo} from './provider-draft';
  let {label, info, draft = $bindable()}: {label: string; info: TrackerInfo; draft: TrackerDraft} = $props();
  const codecs=[[1,'H.264'],[2,'MPEG-2'],[3,'VC-1'],[4,'Xvid'],[5,'HEVC']] as const;
  const mediums=[[1,'Blu-ray'],[3,'Encode'],[4,'Capture'],[5,'Remux'],[6,'WEB-DL']] as const;
</script>
<label class="check"><input type="checkbox" bind:checked={draft.rss} />{label} {tr("RSS")}</label>
{#if info.searchable}
  <label class="check"><input type="checkbox" bind:checked={draft.automatic} />{label} {tr("automatic search")}</label>
  <label class="check"><input type="checkbox" bind:checked={draft.interactive} />{label} {tr("interactive search")}</label>
{:else}
  <p>{info.label} {tr("has no search API; only RSS sync is available.")}</p>
{/if}
<label>{label} minimum seeders<input inputmode="numeric" bind:value={draft.minimum} maxlength="7" placeholder={tr("none")} /></label>
{#if info.filters==='feed'}
  <label class="check"><input type="checkbox" bind:checked={draft.allowZeroSize} />{label} {tr("allow zero-size releases")}</label>
  <p>{tr("Enable this only if the feed omits release sizes. Size limits cannot check an unknown size.")}</p>
{:else if info.filters==='anime'&&label==='TV'}
  <label class="check"><input type="checkbox" bind:checked={draft.standardAnime} />{tr("TV search anime by season and episode")}</label>
{:else if info.filters==='filelist'||info.filters==='hdbits'}
  <label>{label} {tr("category ids")}<input bind:value={draft.categories} placeholder={tr("Comma-separated IDs")} /></label>
  {#if info.filters==='filelist'&&label==='TV'}
    <label>{tr("TV anime category IDs")}<input bind:value={draft.animeCategories} placeholder="24" /></label>
    <p>{tr("RSS uses both lists. For anime only, leave TV category IDs empty and enter anime IDs.")}</p>
  {:else if info.filters==='hdbits'}
    <p>{tr("Leave a filter empty to include all choices.")}</p>
    <fieldset>
      <legend>{label} {tr("codecs")}</legend>
      {#each codecs as [value,name] (value)}
        <label class="check"><input type="checkbox" {value} bind:group={draft.codecs} />{name}</label>
      {/each}
    </fieldset>
    <fieldset>
      <legend>{label} {tr("mediums")}</legend>
      {#each mediums as [value,name] (value)}
        <label class="check"><input type="checkbox" {value} bind:group={draft.mediums} />{name}</label>
      {/each}
    </fieldset>
  {/if}
{/if}
<style>
  fieldset{display:flex;flex-wrap:wrap;gap:.6rem 1rem;min-width:0;margin:0;padding:.8rem;border:1px solid #cbd5de}
  legend{font-weight:600}
  label,input{min-width:0}
  .check{display:flex;align-items:center;gap:.6rem}
  .check input{width:auto}
  p{margin:0;font-size:.9rem}
</style>
