<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { confirmUnload, confirmation } from './confirmation';
  import { onMount, untrack } from 'svelte';
  import type { AutoTag, AutoTagPreview, AutoTagSchemaEntry, MediaDomain, Tag } from './api.generated';
  import { previewAutoTagReapply, reapplyAutoTags, listAutoTags, getAutoTagSchema, createAutoTag, updateAutoTag, deleteAutoTag, listTags } from './api';
  import { unknownTagWrite } from './tag-draft';
  import { emptyRule, newSpec, initFields, draftFromRule, toInput, parseIntList, summarizeSpecification, valueLabel, MAX_RULE_TAGS, MAX_SPECIFICATIONS, type RuleDraft, type SpecDraft } from './autotag-draft';
  import { loadChoices, offeredChoices, pickerFor, type Choice } from './autotag-choices';

  const tr = useTranslation();

  // A rule another workspace asked to open; taken once, so a later visit starts normally.
  let { target = null, ontaken }: { target?: { domain: MediaDomain; id: number } | null; ontaken?: () => void } = $props();
  let domain = $state<MediaDomain>('tv'), rules = $state<AutoTag[]>([]), tags = $state<Tag[]>([]), schema = $state<AutoTagSchemaEntry[]>([]);
  let loading = $state(false), loaded = $state(false), busy = $state(false), uncertain = $state(false);
  let error = $state(''), notice = $state('');
  let savedRevision = $state("");
  let draft = $state<RuleDraft | null>(null), editingId = $state<number | null>(null), deleting = $state<AutoTag | null>(null);
  let epoch = 0, alive = true;
  let preview = $state<AutoTagPreview | null>(null);
  let applying = $state(false), stopping = $state(false);
  let examined = $state(0), changed = $state(0);
  const blocked = $derived(busy || loading || uncertain || !!preview);
  const scopeName = $derived(domain === 'tv' ? 'TV series' : 'movies');
  const titles = (count:number) => domain === 'movies' && count===1 ? 'movie' : scopeName;
  const tagLabel = (id: number) => tags.find(t => t.id === id)?.label ?? `tag ${id}`;
  // Picker lists by domain and implementation. A failed refresh keeps the last complete list.
  let choices = $state<Record<string, Choice[]>>({}), choiceErrors = $state<Record<string, string>>({});
  const choiceRequests = new Map<string, object>();
  const choiceKey = (scope: MediaDomain, impl: string) => `${scope}:${impl}`;
  const choicesFor = (impl: string): Choice[] | undefined => choices[choiceKey(domain, impl)];
  const idsOf = (text: string | undefined) => (parseIntList(text ?? '') ?? []).map(String);
  const usedPickers = $derived([...new Set([
    ...rules.flatMap(r => r.specifications.map(s => s.condition.implementation as string)),
    ...(draft?.specs ?? []).map(s => s.implementation)])].filter(pickerFor));
  async function readChoices(scope: MediaDomain, impl: string) {
    const key = choiceKey(scope, impl), request = {};
    choiceRequests.set(key, request);
    delete choiceErrors[key];
    const result = await loadChoices(scope, impl);
    if (!alive || choiceRequests.get(key) !== request) return;
    if (result.ok) choices[key] = result.data;
    else choiceErrors[key] = `${pickerFor(impl)?.label ?? impl} could not be loaded: ${result.error}`;
  }
  $effect(() => {
    if (!loaded) return;
    const scope = domain, used = usedPickers;
    untrack(() => { for (const impl of used) if (!choiceRequests.has(choiceKey(scope, impl))) void readChoices(scope, impl); });
  });
  const entryFor = (impl: string) => schema.find(e => e.implementation === impl);

  async function review() {
    if (blocked || draft || deleting || !loaded || !tags.length) return;
    const scope = domain, version = ++epoch;
    loading = true; error = ''; notice = '';
    const [result, catalog] = await Promise.all([previewAutoTagReapply(scope), listTags(scope)]);
    if (!alive || version !== epoch) return;
    loading = false;
    if (!result.ok) { error = result.error; return; }
    if (!catalog.ok) { error = catalog.error; return; }
    const data = result.data;
    const tagIds = new Set(Array.isArray(catalog.data) ? catalog.data.map(t => t?.id) : []);
    if (!data || typeof data.revision !== 'string' || !data.revision ||
        !Number.isSafeInteger(data.total) || data.total < 0 ||
        !Number.isSafeInteger(data.through_id) || data.through_id < data.total ||
        !Array.isArray(data.rules) || !Array.isArray(catalog.data) ||
        new Set(data.rules.map(r => r?.id)).size !== data.rules.length ||
        catalog.data.some(t => t?.media_type !== scope) ||
        data.rules.some(r => r?.media_type !== scope || typeof r.name !== 'string' ||
          typeof r.remove_tags_automatically !== 'boolean' || !Array.isArray(r.tag_ids) ||
          !r.tag_ids.length || new Set(r.tag_ids).size !== r.tag_ids.length ||
          !r.tag_ids.every(id => tagIds.has(id)) ||
          !Array.isArray(r.specifications) || !r.specifications.length ||
          new Set(r.specifications.map(s => s?.id)).size !== r.specifications.length ||
          !r.specifications.every(s => typeof s?.condition?.implementation === 'string'))) {
      error = 'Invalid or outdated rule preview. Reload and review the rules again.';
      return;
    }
    rules = data.rules; tags = catalog.data;
    // A preview can discover rules added or removed in a different tab.
    // Keep New rule available when the current server policy is empty.
    if (!data.rules.length) {
      notice = tags.length ? 'No rules to reapply. Choose New rule to create one.' : '';
      return;
    }
    preview = data;
  }

  async function reapply() {
    if (!preview || !preview.total || !preview.rules.length || busy || loading || uncertain) return;
    const {revision, through_id, total} = preview;
    const scope = domain;
    busy = applying = true;
    stopping = false; examined = changed = 0;
    error = notice = '';
    let after_id = 0;
    while (alive) {
      const result = await reapplyAutoTags(scope, {revision, through_id, after_id});
      // Leaving this view stops the loop after the submitted request settles.
      if (!alive) return;
      if (!result.ok) {
        uncertain = unknownTagWrite(result);
        error = result.status === 409
          ? 'The rules changed. Review a new preview before continuing.'
          : uncertain ? 'The last batch may have completed. Check library tags before starting again.'
          : result.error;
        break;
      }
      const batch = result.data;
      const next = batch?.next_after_id;
      if (!batch || !Number.isSafeInteger(batch.examined) || batch.examined < 0 ||
          !Number.isSafeInteger(batch.changed) || batch.changed < 0 || batch.changed > batch.examined ||
          !Number.isSafeInteger(examined + batch.examined) ||
          (next !== null && (!Number.isSafeInteger(next) || next <= after_id || next > through_id || !batch.examined))) {
        uncertain = true;
        error = 'Invalid batch result. Check library tags before starting again.';
        break;
      }
      examined += batch.examined;
      changed += batch.changed;
      if (next === null) {
        notice = `Finished reapplying rules to ${scopeName}. Examined ${examined} of ${total} previewed, changed ${changed}.`;
        break;
      }
      if (stopping) {
        notice = `Stopped after examining ${examined} ${scopeName}. Changed ${changed}. Completed batches are saved.`;
        break;
      }
      after_id = next;
    }
    if (error) error += ` Confirmed batches examined ${examined} ${scopeName} and changed ${changed}.`;
    preview = null;
    busy = applying = stopping = false;
  }

  async function load() {
    if (busy) return;
    preview = null;
    const version = ++epoch, scope = domain;
    loading = true; loaded = false; error = ''; deleting = null;
    const [r, t, s] = await Promise.all([listAutoTags(scope), listTags(scope), getAutoTagSchema(scope)]);
    if (!alive || version !== epoch) return;
    loading = false;
    if (!r.ok) { error = r.error; return; }
    if (!t.ok) { error = t.error; return; }
    if (!s.ok) { error = s.error; return; }
    choiceRequests.clear();
    rules = r.data; tags = t.data; schema = s.data; loaded = true; uncertain = false;
  }
  let baseline = $state('');
  const dirty = $derived(draft !== null && JSON.stringify(draft) !== baseline);
  async function switchDomain(next: MediaDomain) {
    if (busy || uncertain || next === domain) return;
    if (dirty && !await confirmAction('Discard unsaved auto tagging changes?')) return;
    domain = next; rules = []; tags = []; schema = []; draft = null; editingId = null; notice = '';
    void load();
  }
  function startCreate() {
    if (blocked || !loaded) return;
    notice = ''; error = ''; deleting = null; editingId = null;
    draft = emptyRule(); draft.specs.push(newSpec(schema[0]));
    baseline = JSON.stringify(draft);
  }
  function startEdit(rule: AutoTag, clone = false) {
    if (blocked || !loaded) return;
    error = ''; deleting = null;
    editingId = clone ? null : rule.id;
    savedRevision = clone ? '' : rule.revision;
    draft = draftFromRule(rule, schema);
    baseline = clone ? '' : JSON.stringify(draft);
    notice = clone ? `Copied ${rule.name}. Choose a unique rule name before creating it.` : '';
    if (clone) draft.name = '';
  }
  function cancel() { if (busy) return; draft = null; editingId = null; error = ''; notice = ''; }
  function addSpec() { if (draft && draft.specs.length < MAX_SPECIFICATIONS) draft.specs.push(newSpec(schema[0])); }
  function removeSpec(key: number) { if (draft) draft.specs = draft.specs.filter(s => s.key !== key); }
  function changeImplementation(spec: SpecDraft, impl: string) {
    const previous = entryFor(spec.implementation);
    if (!spec.name.trim() || spec.name === previous?.label) spec.name = entryFor(impl)?.label ?? spec.name;
    spec.implementation = impl; initFields(spec, entryFor(impl));
  }
  function toggleTag(id: number, on: boolean) {
    if (!draft) return;
    draft.tagIds = on ? [...new Set([...draft.tagIds, id])] : draft.tagIds.filter(t => t !== id);
  }
  function toggleChoice(spec: SpecDraft, field: string, value: string, on: boolean) {
    const ids = idsOf(spec.text[field]).filter(id => id !== value);
    spec.text[field] = (on ? [...ids, value] : ids).join(', ');
  }
  async function save() {
    if (blocked || !loaded || !draft) return;
    const converted = toInput(draft, schema, tags);
    if (!converted.ok) { error = converted.error; return; }
    const scope = domain, id = editingId;
    busy = true; error = ''; notice = '';
    const result = id === null ? await createAutoTag(scope, converted.input) : await updateAutoTag(scope, id, {...converted.input,revision:savedRevision});
    if (!alive) return;
    busy = false;
    if (scope !== domain) return;
    if (!result.ok) { error = result.error; uncertain = unknownTagWrite(result); return; }
    draft = null; editingId = null;
    await load();
    if (alive && scope === domain) notice = id === null ? 'Rule created.' : 'Rule saved.';
  }
  async function remove() {
    if (blocked || !deleting) return;
    const id = deleting.id, scope = domain;
    busy = true; error = ''; notice = '';
    const result = await deleteAutoTag(scope, id);
    if (!alive) return;
    busy = false; deleting = null;
    if (scope !== domain) return;
    if (!result.ok) { error = result.error; uncertain = unknownTagWrite(result); return; }
    await load();
    if (alive && scope === domain) notice = 'Rule deleted.';
  }
  async function start() {
    const wanted = target;
    if (wanted) { domain = wanted.domain; ontaken?.(); }
    await load();
    if (!alive || !wanted || !loaded || domain !== wanted.domain) return;
    const rule = rules.find(r => r.id === wanted.id);
    if (rule) startEdit(rule); else error = `Auto tagging rule ${wanted.id} no longer exists.`;
  }
  onMount(() => { void start(); return () => { alive = false; ++epoch; }; });
</script>
<svelte:window onbeforeunload={event => confirmUnload(event, dirty || busy || uncertain)} />

<section aria-label={tr("Auto tagging settings")}>
  <h1>{tr("Auto tagging")}</h1>
  <nav aria-label={tr("Auto tagging media type")}>
    <button disabled={busy || uncertain} aria-pressed={domain === 'tv'} onclick={() => switchDomain('tv')}>{tr("TV")}</button>
    <button disabled={busy || uncertain} aria-pressed={domain === 'movies'} onclick={() => switchDomain('movies')}>{tr("Movies")}</button>
  </nav>
  <p>{tr("Rules add their tags to library items that match. A rule matches when every required specification matches and, if there are optional ones, at least one of them matches. Unknown facts never match, even when negated.")}</p>
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if uncertain}<p role="alert">{tr("Write outcome unknown. Reload rules and review them before any further write.")}</p>{/if}
  {#if loading}<p role="status">{tr("Loading auto tagging rules…")}</p>{/if}
  {#if applying && preview}
    <p role="status">{tr("Reapplying to")} {scopeName}{tr(". Examined")} {examined} of {preview.total} {tr("previewed, changed")} {changed}.</p>
    <button disabled={stopping} onclick={()=>stopping=true}>{stopping ? tr('Stopping after this batch…') : tr('Stop after this batch')}</button>
  {:else if busy}<p role="status">{tr("Saving auto tagging change…")}</p>{/if}
  <p><button disabled={busy || loading} onclick={async ()=>{if(!dirty||await confirmAction("Discard this draft and reload saved rules?")){cancel();void load();}}}>{tr("Reload rules")}</button>
    <button disabled={blocked || !loaded || !!draft || tags.length === 0} onclick={startCreate}>{tr("New rule")}</button>
    <button disabled={blocked || !loaded || !!draft || !!deleting || !tags.length} onclick={review}>{tr("Preview reapply")}</button></p>
  {#if loaded && !tags.length}
    <p role="status">{tr("Rules need a tag. Open")} <a href="#/settings/tags">{tr("Tags")}</a>{tr(", select")}
      {domain === 'tv' ? tr('TV') : tr('Movies')} {tr("and create a tag. Then return to Auto tagging for")} {scopeName}.</p>
  {:else if loaded && !rules.length && !draft && !notice}
    <p>{tr("Choose New rule to start tagging")} {scopeName}{tr(". Preview reapply checks for the latest saved rules.")}</p>
  {/if}

  {#if draft}
    <form aria-label={editingId === null ? tr('Create rule') : tr('Edit rule')} onsubmit={event => { event.preventDefault(); void save(); }}>
      <fieldset disabled={blocked}>
        <legend>{editingId === null ? tr('Create rule') : `Edit rule ${editingId}`}</legend>
        <label>{tr("Rule name")}<input bind:value={draft.name} required maxlength="256" /></label>
        <label><input type="checkbox" bind:checked={draft.remove} /> {tr("Remove tags automatically when the rule stops matching")}</label>
        <fieldset>
          <legend>{tr("Tags (1 to")} {MAX_RULE_TAGS})</legend>
          {#each tags as tag (tag.id)}
            <label><input type="checkbox" checked={draft.tagIds.includes(tag.id)} onchange={event => toggleTag(tag.id, event.currentTarget.checked)} /> {tag.label}</label>
          {/each}
        </fieldset>
        {#each draft.specs as spec, index (spec.key)}
          {@const entry = entryFor(spec.implementation)}
          <fieldset aria-label={tr('Specification {0}', { 0: index + 1 })}>
            <legend>{tr("Specification")} {index + 1}</legend>
            <label>{tr("Specification name")}<input bind:value={spec.name} required maxlength="256" /></label>
            <label>{tr("Implementation")}
              <select value={spec.implementation} onchange={event => changeImplementation(spec, event.currentTarget.value)}>
                {#each schema as option (option.implementation)}<option value={option.implementation}>{option.label}</option>{/each}
                {#if !entry}<option value={spec.implementation}>{spec.implementation} {tr("(unavailable)")}</option>{/if}
              </select>
            </label>
            <label><input type="checkbox" bind:checked={spec.required} /> {tr("Required")}</label>
            <label><input type="checkbox" bind:checked={spec.negate} /> {tr("Negate")}</label>
            {#each entry?.fields ?? [] as field (field.name)}
              {#if field.kind === 'boolean'}
                <label><input type="checkbox" bind:checked={spec.flag[field.name]} /> {field.label}</label>
              {:else if field.kind === 'enum_list'}
                <fieldset><legend>{field.label}</legend>
                  {#each field.options as option (option)}
                    <label><input type="checkbox" value={option} bind:group={spec.pick[field.name]} /> {valueLabel(option)}</label>
                  {/each}
                </fieldset>
              {:else if pickerFor(spec.implementation)}
                {@const picker = pickerFor(spec.implementation)!}
                {@const known = choicesFor(spec.implementation)}
                {@const failure = choiceErrors[choiceKey(domain, spec.implementation)]}
                {#if failure}
                  <div role="alert"><p>{failure}{known ? ' Showing the list loaded earlier.' : ''}</p>
                    <button type="button" onclick={() => void readChoices(domain, spec.implementation)}>{tr("Retry")} {picker.label.toLowerCase()}</button></div>
                {:else if !known}<p role="status">{tr("Loading")} {picker.label.toLowerCase()}…</p>
                {:else if !known.length}<p>{picker.empty}</p>{/if}
                {#if field.kind === 'integer_list'}
                  {@const picked = idsOf(spec.text[field.name])}
                  {@const offered = offeredChoices(spec.implementation, known, idsOf(spec.saved[field.name]), picked)}
                  {#if offered.length}
                    <fieldset class="choices"><legend>{picker.label}</legend>
                      {#each offered as choice (choice.value)}
                        <label><input type="checkbox" checked={picked.includes(choice.value)} onchange={event => toggleChoice(spec, field.name, choice.value, event.currentTarget.checked)} /> {choice.label}</label>
                      {/each}
                    </fieldset>
                  {/if}
                {:else}
                  <label>{picker.label}
                    <select aria-label={picker.label} bind:value={spec.text[field.name]}>
                      <option value="">{tr("Choose…")}</option>
                      {#each offeredChoices(spec.implementation, known, [spec.saved[field.name] ?? '', spec.text[field.name] ?? '']) as choice (choice.value)}<option value={choice.value}>{choice.label}</option>{/each}
                    </select>
                  </label>
                {/if}
              {:else if field.kind === 'text_list' || field.kind === 'integer_list'}
                <label>{field.label} {tr("(comma or newline separated)")}<textarea rows="2" bind:value={spec.text[field.name]}></textarea></label>
              {:else if field.kind === 'integer'}
                <label>{field.label}<input inputmode="numeric" bind:value={spec.text[field.name]} /></label>
              {:else}
                <label>{field.label}<input bind:value={spec.text[field.name]} /></label>
              {/if}
            {/each}
            <button type="button" disabled={draft.specs.length <= 1} onclick={() => removeSpec(spec.key)}>{tr("Remove specification")} {index + 1}</button>
          </fieldset>
        {/each}
        <button type="button" disabled={draft.specs.length >= MAX_SPECIFICATIONS} onclick={addSpec}>{tr("Add specification")}</button>
        <button aria-keyshortcuts="Control+s Meta+s" type="submit">{editingId === null ? tr('Create rule') : tr('Save rule')}</button>
        <button type="button" disabled={busy} onclick={cancel}>{tr("Cancel")}</button>
      </fieldset>
    </form>
  {/if}

  {#if loaded}
    <ul aria-label={tr("Auto tagging rules")}>
      {#each rules as rule (rule.id)}
        <li>
          <strong>{rule.name}</strong>
          {tr("· tags:")} {#each rule.tag_ids as id, i (id)}{i ? ', ' : ''}{tagLabel(id)}{/each}
          {#if rule.remove_tags_automatically}{tr("· removes tags automatically")}{/if}
          <ul>{#each rule.specifications as spec (spec.id)}<li>{summarizeSpecification(spec, choicesFor(spec.condition.implementation))}</li>{/each}</ul>
          <button disabled={blocked || !!draft} onclick={() => startEdit(rule)}>{tr("Edit")} {rule.name}</button>
          <button disabled={blocked || !!draft} onclick={() => startEdit(rule, true)}>{tr("Clone")} {rule.name}</button>
          <button disabled={blocked} onclick={() => { deleting = rule; }}>{tr("Delete")} {rule.name}</button>
        </li>
      {:else}
        <li>{tr("No auto tagging rules in this media type.")}</li>
      {/each}
    </ul>
  {/if}
  {#if preview && !applying}
    <fieldset>
      <legend>{tr("Review rules for")} {scopeName}</legend>
      {#if preview.total === 0}
        <p>{tr("There are no")} {scopeName} {tr("to update.")}
          <a href={domain === 'tv' ? '#/add/tv' : '#/add/movies'}>{domain === 'tv' ? tr('Add a series') : tr('Add a movie')}</a>
          {tr("before previewing again.")}</p>
      {:else}
        <p>{preview.total} {titles(preview.total)} {tr("in this preview. Matching rules above can add tags.\n          Rules with automatic removal can remove their tags from titles that no longer match.")}</p>
        <p>{tr("Completed batches stay saved. Leaving this view stops new batches.")}</p>
        <button disabled={!preview.total || !preview.rules.length} onclick={reapply}>{tr("Reapply to")} {preview.total} {titles(preview.total)}</button>
      {/if}
      <button onclick={()=>preview=null}>{tr("Cancel reapply")}</button>
    </fieldset>
  {/if}
  {#if deleting}
    <div role="group" aria-label={tr("Confirm rule deletion")} {@attach confirmation(() => { if (!busy) deleting = null; })}>
      <p>{tr("Delete rule “")}{deleting.name}{tr("”? Tags it already applied stay on library items.")}</p>
      <button disabled={blocked} onclick={remove}>{tr("Confirm delete rule")}</button>
      <button disabled={busy} onclick={() => { deleting = null; }}>{tr("Cancel rule deletion")}</button>
    </div>
  {/if}
</section>

<style>
  .choices { max-height: 16rem; overflow-y: auto; }
</style>
