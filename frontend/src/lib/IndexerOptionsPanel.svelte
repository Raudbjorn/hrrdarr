<script lang="ts">
  import { useTranslation } from './i18n';
  import type { IndexerOptions, MediaDomain } from './api.generated';
  import { getIndexerOptions, saveIndexerOptions, type SettingsWriteState } from './api';

  const tr = useTranslation();

  let { locked, onwrite }: { locked: boolean; onwrite: (state: SettingsWriteState) => void } = $props();
  let domain = $state<MediaDomain>('tv'), draft = $state<IndexerOptions | null>(null);
  let loading = $state(false), dirty = $state(false), conflict = $state(false);
  let write = $state<SettingsWriteState>('idle'), error = $state(''), notice = $state('');
  const busy = $derived(locked || loading || write === 'busy');
  const disabled = $derived(busy || conflict || write === 'uncertain');
  $effect(() => onwrite(write));

  async function load(next = domain) {
    if (busy || (dirty && !window.confirm('Discard unsaved indexer options and load the saved settings?'))) return;
    if (next !== domain) {
      domain = next;
      draft = null;
      dirty = conflict = false;
    }
    loading = true;
    error = notice = '';
    const result = await getIndexerOptions(domain);
    loading = false;
    if (!result.ok) { error = `Could not load indexer options. ${result.error}`; return; }
    draft = result.data;
    if (write === 'uncertain') notice = 'Saved settings loaded. Review them before making another change.';
    write = 'idle';
    dirty = conflict = false;
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!draft || !dirty || disabled) return;
    error = notice = '';
    const tags = draft.whitelisted_hardcoded_subs;
    if (tags && (new TextEncoder().encode(tags).length > 1024 || /[\u0000-\u001f\u007f-\u009f]/.test(tags) ||
        tags.split(',').some(tag => !tag.trim() || [...tag].length > 64))) {
      error = 'Separate nonempty subtitle tags with commas. Use up to 64 characters per tag and 1,024 bytes in total.';
      return;
    }
    write = 'busy';
    const result = await saveIndexerOptions(domain, draft);
    write = 'idle';
    if (!result.ok) {
      if (result.status === 409) conflict = true;
      else if (!result.status || result.status === 408 || result.status >= 500) write = 'uncertain';
      if (!conflict) error = result.error;
      return;
    }
    draft = result.data;
    dirty = false;
    notice = `${domain === 'tv' ? 'TV' : 'Movie'} indexer options saved.`;
  }
</script>

<svelte:window onbeforeunload={event=>{if(dirty || write !== 'idle'){event.preventDefault();event.returnValue='';}}}/>
<details class="surface" ontoggle={event=>{if(event.currentTarget.open && !draft)void load();}}>
  <summary>{tr("Global indexer options")}{write === 'uncertain' ? ' · Check pending change' : dirty ? ' · Unsaved changes' : ''}</summary>
  <section aria-label={tr("Global indexer options")}>
    <div class="actions">
      <label>{tr("Indexer library")}
        <select value={domain} disabled={busy || write === 'uncertain'} onchange={event=>{
          void load(event.currentTarget.value as MediaDomain);
          event.currentTarget.value = domain;
        }}>
          <option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option>
        </select>
      </label>
      <button disabled={busy} onclick={()=>load()}>{tr("Reload indexer options")}</button>
    </div>
    {#if loading || write === 'busy'}<p role="status">{loading ? tr('Loading') : tr('Saving')} {tr("indexer options…")}</p>{/if}
    {#if error}<p role="alert">{tr(error)}</p>{/if}
    {#if conflict}<p role="alert">{tr("These options changed elsewhere. Reload before saving again.")}</p>{/if}
    {#if write === 'uncertain'}<p role="alert">{tr("Save outcome unknown. Reload indexer options to check the saved values.")}</p>{/if}
    {#if notice}<p role="status">{tr(notice)}</p>{/if}
    {#if draft}
      <form onsubmit={save} oninput={()=>{dirty=true;notice=error='';}}>
        <fieldset disabled={disabled}>
          <legend>{domain === 'tv' ? tr('TV') : tr('Movie')} {tr("release limits · Revision")} {draft.revision}</legend>
          <p>Use 0 for no limit. Minimum age and retention apply only to Usenet. Maximum size applies to Usenet and torrents.</p>
          <div class="limits">
            <label>{tr("Minimum age (minutes)")}<input type="number" required min="0" max="2147483647" step="1" bind:value={draft.minimum_age_minutes} /></label>
            <label>{tr("Retention (days)")}<input type="number" required min="0" max="2147483647" step="1" bind:value={draft.retention_days} /></label>
            <label>{tr("Maximum size (MiB)")}<input type="number" required min="0" max="2147483647" step="1" bind:value={draft.maximum_size_mib} /></label>
          </div>
          {#if domain === 'movies'}
            <label class="check"><input type="checkbox" bind:checked={draft.prefer_indexer_flags} />{tr("Prefer releases with indexer flags")}</label>
            <label class="check"><input type="checkbox" bind:checked={draft.allow_hardcoded_subs} />{tr("Allow hardcoded subtitles")}</label>
            <label>{tr("Allowed hardcoded subtitle tags")}<input maxlength="1024" bind:value={draft.whitelisted_hardcoded_subs} aria-describedby="subtitle-tag-help" /></label>
            <p id="subtitle-tag-help">{tr("When hardcoded subtitles are blocked, allow exceptions by entering comma-separated tags such as KORSUB.")}</p>
          {/if}
          <button class="primary" disabled={!dirty}>{tr("Save indexer options")}</button>
        </fieldset>
      </form>
    {/if}
  </section>
</details>

<style>
  summary{cursor:pointer;font-weight:600}
  .actions{margin-block:1rem;align-items:end;flex-wrap:wrap}
  fieldset,.limits{display:grid;gap:.8rem;min-width:0}
  fieldset{grid-template-columns:minmax(0,1fr);border:1px solid #cbd5de;padding:1rem;margin:0}
  .limits{grid-template-columns:repeat(auto-fit,minmax(min(12rem,100%),1fr))}
  legend{font-weight:600}
  fieldset p{margin:0;font-size:.9rem}
  label,input,select{min-width:0}
  .check{display:flex;align-items:center;gap:.6rem}
  .check input{width:auto}
  fieldset button{justify-self:start}
</style>
