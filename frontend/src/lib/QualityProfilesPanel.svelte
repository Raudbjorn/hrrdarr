<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { confirmUnload, confirmation } from './confirmation';
  import { onMount } from 'svelte';
  import type { MediaDomain, QualityProfilePage, QualityProfileInput, QualityDefinition, CustomFormat, CustomFormatChoice, QualityProfileLeafInput } from './api.generated';
  import type { SettingsWriteState } from './api';
  import { listQualityProfiles, getQualityProfile, getQualityProfileSchema, listQualityDefinitions, createQualityProfile, updateQualityProfile, deleteQualityProfile, listCustomFormats, listLanguages } from './api';
  import { fromInput, toInput, addGroup, validateDraft, type Draft } from './profile-draft';
  import QualityProfileItemsEditor from '../features/settings/QualityProfileItemsEditor.svelte';

  const tr = useTranslation();
  let { onchange = (_domain: MediaDomain) => {}, catalogVersions = {tv:0,movies:0}, relatedWrites = {tv:'idle',movies:'idle'}, onwritestate = (_domain:MediaDomain,_state:SettingsWriteState)=>{} } = $props<{ onchange?: (domain: MediaDomain) => void; catalogVersions?: Record<MediaDomain,number>; relatedWrites?: Record<MediaDomain,SettingsWriteState>; onwritestate?: (domain:MediaDomain,state:SettingsWriteState)=>void }>();
  let domain: MediaDomain = $state('tv'), page: QualityProfilePage | null = $state(null), draft: Draft | null = $state(null), id: number | null = $state(null);
  let catalog: QualityDefinition[] = $state([]), formats: CustomFormat[] = $state([]), languages: CustomFormatChoice[] = $state([]), template: QualityProfileInput | null = $state(null);
  let loading = $state(false), busy = $state(false), dirty = $state(false), uncertain = $state(false), error = $state(''), notice = $state(''), deleting = $state(false);
  let stale = $state(false);
  let savedRevision = $state('');
  let conflict = $state(false);
  let savedName = $state('');
  const seenCatalogVersions = {tv:0,movies:0};
  $effect(() => {
    const revision = catalogVersions[domain];
    if (revision !== seenCatalogVersions[domain]) {
      seenCatalogVersions[domain] = revision;
      deleting = false;
      if (draft) stale = true;
    }
  });
  $effect(()=>{if(relatedWrites[domain]!=='idle')deleting=false;});
  let groupName = $state(''), addQuality = $state('');
  let alive = true, epoch = 0;
  const title = (quality: number) => catalog.find(d => d.quality.id === quality)?.title ?? `Unknown quality ${quality}`;
  const used = $derived.by(() => new Set(draft?.roots.flatMap(r => r.item.kind === 'group' ? r.item.items.map(l => l.quality_id) : [r.item.quality_id]) ?? []));
  async function discard(): Promise<boolean> { return !dirty || await confirmAction('Discard unsaved profile changes?'); }
  async function load(offset = 0) {
    if (busy || loading) return;
    deleting = false;
    const version = ++epoch, scope = domain; loading = true; error = '';
    const [p,c,f,s,t] = await Promise.all([listQualityProfiles(scope,offset),listQualityDefinitions(scope),listCustomFormats(scope),listLanguages(scope),getQualityProfileSchema(scope)]);
    if (!alive || version !== epoch) return;
    loading = false;
    if (!p.ok || !c.ok || !f.ok || !s.ok || !t.ok) { error = [p,c,f,s,t].filter(r => !r.ok).map(r => r.ok ? '' : r.error).join(' '); return; }
    page = p.data; catalog = c.data; formats = f.data; languages = s.data; template = t.data;
  }
  async function changeDomain(next: MediaDomain) {
    if (next === domain || busy || loading || uncertain || !await discard()) return;
    domain = next; draft = null; id = null; stale = false; dirty = false; uncertain = false; page = null; template = null; await load();
  }
  function fill(input: QualityProfileInput, profileId: number | null) {
    savedName = input.name;
    savedRevision = input.revision ?? '';
    conflict = false;
    draft = fromInput(input); id = profileId; stale = false; dirty = false; uncertain = false; deleting = false; error = ''; notice = ''; onwritestate(domain,'idle');
    if (draft.policy) {
      const scores = new Map(draft.policy.format_items.map(f => [f.format_id,f.score]));
      // Preserve unknown references so stale/deleted formats cannot silently lose a configured score.
      for (const format of formats) if (!scores.has(format.id)) draft.policy.format_items.push({format_id:format.id,score:0});
    }
  }
  async function edit(profileId: number, duplicate = false) {
    if (busy || loading || !await discard()) return;
    deleting = false;
    const version = ++epoch, catalogVersion = catalogVersions[domain]; loading = true; error = '';
    const [result, definitions] = await Promise.all([getQualityProfile(domain,profileId), listQualityDefinitions(domain)]);
    if (!alive || version !== epoch) return;
    loading = false;
    if (!result.ok || !definitions.ok) { error = !result.ok ? result.error : !definitions.ok ? definitions.error : ''; return; }
    catalog = definitions.data;
    fill({...result.data,name:duplicate ? `${result.data.name} copy` : result.data.name},duplicate ? null : profileId); dirty = duplicate; stale = catalogVersion !== catalogVersions[domain] || relatedWrites[domain]!=='idle';
  }
  async function create() { if (!busy && !loading && !uncertain && template && await discard()) { fill(template,null); dirty = true; } }
  function configure() {
    if (!draft || !template?.policy) return;
    draft.policy = JSON.parse(JSON.stringify(template.policy)); draft.cutoff = ''; dirty = true;
  }
  function writeFailed(result: { error: string; status?: number; code?: string }) {
    conflict = result.code === 'profile_changed';
    if (conflict) stale = true;
    else error = result.error;
    uncertain = result.status === undefined || result.status >= 500;
    onwritestate(domain,uncertain?'uncertain':'idle');
  }
  async function save() {
    if (!draft || busy || loading || uncertain || stale || relatedWrites[domain]!=='idle') return;
    const problem = validateDraft(draft,domain);
    if (problem) {error = problem; return;}
    const input = toInput(draft), scope = domain, version = epoch, catalogVersion = catalogVersions[domain];
    deleting = false; busy = true; error = ''; notice = ''; onwritestate(scope,'busy');
    const result = id === null ? await createQualityProfile(scope,input) : await updateQualityProfile(scope,id,{...input,revision:savedRevision});
    if (!alive || version !== epoch) return;
    busy = false;
    if (!result.ok) { writeFailed(result); return; }
    fill(result.data,result.data.id); stale = catalogVersion !== catalogVersions[domain] || relatedWrites[domain]!=='idle'; notice = 'Profile saved.'; onchange(scope); await load(page?.offset ?? 0);
  }
  async function remove() {
    if (id === null || busy || loading || uncertain || stale || relatedWrites[domain]!=='idle' || !deleting) return;
    const scope = domain, version = epoch; busy = true; error = ''; onwritestate(scope,'busy');
    const result = await deleteQualityProfile(scope,id,savedRevision);
    if (!alive || version !== epoch) return;
    busy = false; deleting = false;
    if (!result.ok) { writeFailed(result); return; }
    draft = null; id = null; stale = false; dirty = false; notice = 'Profile deleted.'; onwritestate(scope,'idle'); onchange(scope); await load();
  }
  function insertQuality() {
    if (!draft || addQuality === '') return;
    const qualityId = Number(addQuality);
    const leaf = template?.items.flatMap(i => i.kind === 'group' ? i.items : [i]).find(l => l.quality_id === qualityId);
    if (leaf && !used.has(qualityId)) { const single = fromInput({name:'',items:[{...leaf,kind:'quality'}]}); draft.roots.push(single.roots[0]); dirty = true; addQuality = ''; }
  }
  onMount(() => { void load(); return () => { alive = false; ++epoch; }; });
</script>
<svelte:window onbeforeunload={event => confirmUnload(event, dirty || busy || uncertain)} />

<section aria-label={tr("Quality profiles")} class="profiles">
  <h2>{tr("Quality profiles")}</h2>
  <p>{tr("Configure TV and movie quality preferences separately. Higher entries in this editor have higher priority; move or drag qualities up to prefer them.")}</p>
  <nav aria-label={tr("Profile media type")}><button disabled={busy || loading || uncertain} aria-pressed={domain === 'tv'} onclick={() => changeDomain('tv')}>{tr("TV")}</button><button disabled={busy || loading || uncertain} aria-pressed={domain === 'movies'} onclick={() => changeDomain('movies')}>{tr("Movies")}</button></nav>
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if loading}<p role="status">{tr("Loading profiles…")}</p>{/if}
  {#if relatedWrites[domain]!=='idle'}<p role="status">{tr("Global quality write")} {relatedWrites[domain]==='busy'?'in progress':'outcome unknown'}{tr(". Profile writes are blocked until it completes or is reconciled in Quality settings.")}</p>{/if}
  {#if stale && conflict && id !== null}
    <p role="alert">{tr("This profile changed elsewhere. Your draft is still visible. Reloading replaces it with the saved profile.")}</p>
    <button disabled={busy || loading} onclick={() => edit(id!)}>{tr("Reload saved profile")}</button>
  {:else if stale}<p role="alert">{tr("Global quality settings changed. This profile draft is retained but cannot be saved or deleted. Reopen the profile to read its current sizes, or explicitly create a new profile.")}</p>{/if}
  {#if uncertain}<p role="alert">{tr("The write outcome is unknown. Your draft is retained and retries are blocked. Refresh the list and reopen the saved profile to reconcile before making another write.")}</p><button disabled={busy || loading} onclick={async () => {if(await confirmAction('Have you checked the saved profiles? Discard this uncertain draft and start a new action?')) {draft=null;id=null;dirty=false;uncertain=false;stale=false;onwritestate(domain,'idle');}}}>{tr("Discard uncertain draft after checking saved profiles")}</button>{/if}
  <button disabled={busy || loading} onclick={() => load(page?.offset ?? 0)}>{tr("Refresh list and catalogs")}</button>
  <button disabled={busy || loading || !template || uncertain} onclick={create}>{tr("New profile")}</button>
  {#if page}
    <ul>{#each page.items as profile (profile.id)}<li><strong>{profile.name}</strong> <button disabled={busy || loading} onclick={() => edit(profile.id)}>{tr("Edit")} {profile.name}</button> <button disabled={busy || loading || uncertain} onclick={() => edit(profile.id,true)}>Duplicate {profile.name}</button></li>{/each}</ul>
    {#if page.total === 0}<p>{tr("No profiles in this media domain. Create a profile to configure quality preferences.")}</p>{/if}
    <p>{page.total} profiles</p><button disabled={busy || loading || page.offset === 0} onclick={() => load(Math.max(0,page!.offset-page!.limit))}>{tr("Previous profiles")}</button><button disabled={busy || loading || page.offset+page.limit >= page.total} onclick={() => load(page!.offset+page!.limit)}>{tr("Next profiles")}</button>
  {/if}
  {#if draft}
    <form onsubmit={event => {event.preventDefault(); void save();}} oninput={() => dirty = true}>
      <fieldset disabled={busy || loading || uncertain || stale || relatedWrites[domain]!=='idle'}>
        <legend>{id === null ? tr('Create profile') : tr('Edit profile')}</legend>
        <label>{tr("Profile name")} <input required maxlength="100" bind:value={draft.name} /></label>
        <p>{tr("Changes are saved together. If someone else changes this profile, reload it before saving or deleting.")}</p>
        <h3>{tr("Qualities and groups")}</h3>
        <label>{tr("Add missing quality")} <select bind:value={addQuality}><option value="">{tr("Choose quality")}</option>{#each catalog.filter(c => !used.has(c.quality.id)) as definition}<option value={String(definition.quality.id)}>{definition.title}</option>{/each}</select></label><button type="button" onclick={insertQuality}>{tr("Add quality")}</button>
        <label>{tr("New group name")} <input bind:value={groupName} /></label><button type="button" disabled={!groupName.trim()} onclick={() => {addGroup(draft!,groupName); groupName=''; dirty=true;}}>{tr("Create group")}</button>
        <QualityProfileItemsEditor
          {draft}
          {domain}
          {catalog}
          disabled={busy || loading || uncertain || stale || relatedWrites[domain] !== 'idle'}
          ondirty={() => { dirty = true; }}
        />
        {#if draft.policy}
          <h3>{tr("Upgrade policy")}</h3>
          <label><input type="checkbox" bind:checked={draft.policy.upgrade_allowed} /> {tr("Allow upgrades")}</label>
          <label>{tr("Quality cutoff")} <select aria-label={tr("Quality cutoff")} bind:value={draft.cutoff}><option value="">{tr("Select allowed quality or group")}</option>{#each [...draft.roots].reverse().filter(r => r.item.allowed) as root}<option value={root.key}>{root.item.kind==='group' ? root.item.name : title(root.item.quality_id)}</option>{/each}</select></label>
          {#if domain === 'movies'}<label>{tr("Movie language")} <select bind:value={draft.policy.language_id}>{#each languages as language}<option value={language.value}>{language.label}</option>{/each}</select></label>{/if}
          <label>{tr("Minimum custom format score")} <input type="number" step="1" bind:value={draft.policy.min_format_score} /></label>
          <label>{tr("Custom format upgrade cutoff")} <input type="number" step="1" bind:value={draft.policy.cutoff_format_score} /></label>
          <label>{tr("Minimum score improvement")} <input type="number" min="1" step="1" bind:value={draft.policy.min_upgrade_format_score} /></label>
          <h3>{tr("Custom format scores")}</h3>
          {#if draft.policy.format_items.length === 0}<p>{tr("No custom formats in this domain.")}</p>{/if}
          {#each draft.policy.format_items as score (score.format_id)}<label>{formats.find(f=>f.id===score.format_id)?.name ?? `Unavailable format ${score.format_id}`} {tr("score")} <input type="number" step="1" bind:value={score.score} /></label>{#if !formats.some(f=>f.id===score.format_id)}<button type="button" onclick={() => {draft!.policy!.format_items=draft!.policy!.format_items.filter(f=>f.format_id!==score.format_id);dirty=true;}}>{tr("Remove unavailable format")} {score.format_id}</button>{/if}{/each}
        {:else}<p>{tr("This legacy profile has no upgrade policy. Saving quality edits preserves that state.")}</p><button type="button" onclick={configure}>{tr("Configure upgrade policy")}</button>{/if}
        <button aria-keyshortcuts="Control+s Meta+s" type="submit">{busy ? tr('Saving…') : tr('Save profile')}</button>
        {#if id !== null}<button type="button" onclick={() => deleting=true}>{tr("Delete profile")}</button>{/if}
      </fieldset>
    </form>
    {#if deleting}<div role="group" aria-label={tr("Confirm profile deletion")} {@attach confirmation(()=>{if(!busy&&!loading)deleting=false;})}><p>Delete quality profile “{savedName}{tr("”? This cannot be undone. Assigned profiles cannot be deleted.")}</p><button disabled={busy || loading || uncertain || stale || relatedWrites[domain]!=='idle'} onclick={remove}>{tr("Confirm delete profile")}</button><button disabled={busy || loading} onclick={() => deleting=false}>{tr("Cancel deletion")}</button></div>{/if}
    {#if dirty}<p role="status">{tr("Unsaved changes")}</p>{/if}
  {/if}
</section>

<style>
  .profiles{max-width:1100px;margin:1rem auto}label{display:block;margin:.5rem 0}button{margin:.2rem}input,select{margin-left:.4rem}fieldset{border:1px solid #777;padding:1rem;margin:.7rem 0}[role=alert]{color:var(--danger, #b42318)}
</style>
