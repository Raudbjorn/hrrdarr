<script lang="ts">
  import { useTranslation } from './i18n';
  import { onMount, tick } from 'svelte';
  import { createProvider, createRootFolder, getProviderSchema, getQualityProfile, getRootFolder, getUiSettings, listDirectories, listProviders, listQualityProfiles, listRootFolders, listRssSchedules, saveRssSchedule, saveUiSettings, testProviderDraft, type Result } from './api';
  import type { FilesystemContents, MediaDomain, Provider, ProviderInput, ProviderPreset, RssSchedule, UiSettings } from './api.generated';
  import { hashFor, libraryHash } from './routes';
  import { checksReleases, isDownloadClient, isIndexer, missingForDownloads } from './provider-draft';
  import { CLIENTS, DOMAINS, RSS_INTERVAL_SECONDS, chooseProfile, clientDraft, clientSpec, connectionProblem, domainLabel, folderProblem, freeName, indexerDraft, isRecommended, testSummary, withDefaults, type ClientKind, type ProfileChoice, type Draft, type IndexerKind } from './setup-draft';

  const tr = useTranslation();

  interface Props {
    onsaved: (settings: UiSettings) => void;
    onproviders: () => void;
    onclose: (hash: string) => void;
  }
  let { onsaved, onproviders, onclose }: Props = $props();

  const STEPS = ['Folders', 'Quality', 'Download client', 'Indexer', 'Finish'] as const;
  let step = $state(0), busy = $state(''), error = $state(''), notice = $state(''), ready = $state(false);
  let heading = $state<HTMLHeadingElement>();
  let alive = true;

  let folders = $state<Record<MediaDomain, string>>({ tv: '', movies: '' });
  let folderErrors = $state<Record<MediaDomain, string>>({ tv: '', movies: '' });
  let roots = $state<Record<MediaDomain, number | null>>({ tv: null, movies: null });
  let browseRequest = 0, opening = $state(false);
  let browsing = $state<MediaDomain | null>(null), listing = $state<FilesystemContents | null>(null);

  let profiles = $state<Record<MediaDomain, ProfileChoice[]>>({ tv: [], movies: [] });
  let profile = $state<Record<MediaDomain, number | null>>({ tv: null, movies: null });

  let providers = $state<Provider[]>([]), presets = $state<ProviderPreset[]>([]);
  let clientKind = $state<ClientKind>('qbittorrent'), clientAddress = $state(clientSpec('qbittorrent').endpoint);
  let username = $state(''), password = $state(''), clientKey = $state('');
  let indexerKind = $state<IndexerKind>('torznab'), preset = $state(''), indexerName = $state(''), indexerAddress = $state(''), indexerKey = $state('');

  const active = $derived(DOMAINS.filter(domain => roots[domain] !== null));
  const spec = $derived(clientSpec(clientKind));
  const clients = $derived(providers.filter(isDownloadClient));
  const indexers = $derived(providers.filter(isIndexer));

  // Null until read, so the finish page never promises checks it has not seen.
  let schedules = $state<RssSchedule[] | null>(null);
  const unchecked = $derived(active.filter(domain => !checksReleases(providers, schedules ?? [], domain)));
  // One need for every library reads as one sentence; otherwise each names its own.
  const missing = $derived.by(() => {
    const needs = unchecked.map(domain => ({ domain, need: missingForDownloads(providers, domain) }));
    if (needs.length === active.length && needs.every(({ need }) => need === needs[0]?.need)) return needs[0]?.need ?? '';
    return needs.filter(({ need }) => need).map(({ domain, need }) => `${need} for ${domainLabel(domain)}`).join(' and ');
  });
  async function finish() {
    schedules = null;
    await go(4);
    // Either may have changed in another tab since the wizard opened.
    const [found, current] = await Promise.all([listRssSchedules(), loadProviders()]);
    if (!alive || !current) return;
    if (found.ok) schedules = found.data; else error = `Could not read the release checks. ${found.error}`;
  }

  async function go(next: number) {
    step = next; error = notice = ''; browsing = null;
    await tick();
    heading?.focus();
  }

  async function loadProviders(): Promise<boolean> {
    const found: Provider[] = [];
    // A few pages are plenty to name what is already configured.
    for (let offset = 0; offset < 200;) {
      const page = await listProviders(offset);
      if (!page.ok) { error = page.error; return false; }
      found.push(...page.data.items);
      offset += page.data.limit;
      if (offset >= page.data.total) break;
    }
    if (alive) providers = found;
    return true;
  }

  /** The saved row, even off the first page. Undefined when there is none; null, with `error` set, when unknown. */
  async function savedChoice<T extends { id: number }>(page: { items: T[]; total: number }, id: number | undefined, read: (id: number) => Promise<Result<T>>): Promise<T | undefined | null> {
    const listed = page.items.find(item => item.id === id);
    if (listed || id === undefined || page.total <= page.items.length) return listed;
    const found = await read(id);
    if (found.ok) return found.data;
    if (found.status === 404) return undefined;
    error = found.error;
    return null;
  }

  async function load() {
    busy = 'Reading current settings…'; error = '';
    const [settings, tvRoots, movieRoots, tvProfiles, movieProfiles, schema] = await Promise.all([
      getUiSettings(), listRootFolders('tv'), listRootFolders('movies'),
      listQualityProfiles('tv'), listQualityProfiles('movies'), getProviderSchema('tv', 'indexer')]);
    const listed = await loadProviders();
    if (!alive) return;
    const failed = [settings, tvRoots, movieRoots, tvProfiles, movieProfiles].find(result => !result.ok);
    if (failed && !failed.ok) { busy = ''; error = failed.error; return; }
    if (!listed) busy = '';
    if (!listed || !settings.ok || !tvRoots.ok || !movieRoots.ok || !tvProfiles.ok || !movieProfiles.ok) return;
    const saved = settings.data.library;
    for (const [domain, found, available] of [['tv', tvRoots.data, tvProfiles.data], ['movies', movieRoots.data, movieProfiles.data]] as const) {
      // The installer registers folders first. Keeping their IDs lets even a skipped setup use them.
      const savedRoot = await savedChoice(found, saved[domain].root_folder_id, id => getRootFolder(domain, id));
      const chosen = savedRoot === null ? null : await savedChoice<ProfileChoice>(available, saved[domain].quality_profile_id, id => getQualityProfile(domain, id));
      if (!alive) return;
      // Guessing here would let a skipped setup overwrite a default that still exists.
      if (savedRoot === null || chosen === null) { busy = ''; return; }
      const root = savedRoot ?? found.items[0];
      folders[domain] = root?.path ?? '';
      roots[domain] = root?.id ?? null;
      profiles[domain] = chosen && !available.items.some(item => item.id === chosen.id) ? [chosen, ...available.items] : available.items;
      profile[domain] = chooseProfile(profiles[domain], saved[domain].quality_profile_id);
    }
    // Presets only prefill addresses. Without them the form still works.
    presets = schema.ok ? schema.data.templates.flatMap(t => t.implementation === 'newznab' ? t.presets.filter(p => p.endpoint) : []) : [];
    busy = '';
    ready = true;
  }

  async function browse(domain: MediaDomain, path: string) {
    const request = ++browseRequest;
    // Another library's listing must not be selectable while this one loads.
    if (browsing !== domain) listing = null;
    browsing = domain; opening = true; error = '';
    const result = await listDirectories(path.trim() || '/');
    if (!alive || request !== browseRequest) return;
    opening = false;
    if (browsing !== domain) return;
    if (result.ok) listing = result.data;
    else { listing = null; error = `Could not open that folder. ${result.error}`; }
  }
  function useFolder(domain: MediaDomain) {
    if (listing) { folders[domain] = listing.path.replace(/(.)\/$/, '$1'); folderErrors[domain] = ''; }
    browsing = null;
  }

  async function saveFolders() {
    error = ''; folderErrors = { tv: '', movies: '' };
    if (!DOMAINS.some(domain => folders[domain].trim())) { error = 'Choose a folder for TV, movies or both.'; return; }
    busy = 'Checking folders…';
    let failed = false;
    for (const domain of DOMAINS) {
      const path = folders[domain].trim();
      roots[domain] = null;
      if (!path) continue;
      // Looking first keeps a repeated or interrupted save from reporting a duplicate.
      const existing = await listRootFolders(domain, 0, path);
      const match = existing.ok ? existing.data.items[0] : undefined;
      const result: Result<{ id: number }> = match ? { ok: true, data: match } : await createRootFolder(domain, path);
      if (!alive) return;
      if (result.ok) roots[domain] = result.data.id;
      else { failed = true; folderErrors[domain] = folderProblem(result); }
    }
    busy = '';
    if (!failed) await go(1);
  }

  async function persist(replace: boolean): Promise<boolean> {
    const choices = { tv: { root: roots.tv, profile: roots.tv === null ? null : profile.tv }, movies: { root: roots.movies, profile: roots.movies === null ? null : profile.movies } };
    // Reread before writing: these preferences are shared, and another editor may be open.
    for (let attempt = 0; ; attempt++) {
      const current = await getUiSettings();
      const saved = current.ok ? await saveUiSettings(withDefaults(current.data, choices, replace)) : current;
      if (!alive) return false;
      if (saved.ok) { onsaved(saved.data); return true; }
      if (saved.status === 409 && attempt < 2) continue;
      error = saved.error;
      return false;
    }
  }
  /** Every folder was checked on the way here, so a library without one was left out on purpose. */
  async function saveQuality() {
    busy = 'Saving…'; error = '';
    const saved = await persist(true);
    busy = '';
    if (saved) await go(2);
  }
  /** Skipping is a choice too: saving records it, so the wizard never opens by itself again. */
  async function skip() {
    busy = 'Saving…'; error = '';
    const saved = await persist(false);
    busy = '';
    if (saved) onclose(hashFor('library'));
  }

  /** Tests first, saves second: a provider that cannot connect is never stored. */
  async function connect(draft: Draft, name: string): Promise<Provider | null> {
    error = notice = '';
    if ('problem' in draft) { error = draft.problem; return null; }
    busy = 'Testing the connection…';
    const tested = await testProviderDraft({ source: null, config: draft.input });
    if (!alive) return null;
    if (!tested.ok) { busy = ''; error = `${connectionProblem(tested, name, 'endpoint' in draft.input.settings ? draft.input.settings.endpoint : '')} Nothing was saved.`; return null; }
    busy = 'Saving…';
    const saved = await save(draft.input);
    if (!alive) return null;
    busy = '';
    if (!saved) return null;
    await loadProviders();
    onproviders();
    notice = testSummary(tested.data.result);
    return saved;
  }
  async function save(input: ProviderInput): Promise<Provider | null> {
    const result = await createProvider(input);
    if (result.ok) return result.data;
    if (result.status === undefined || result.status >= 500) {
      // The reply was lost. The name was free before, so finding it now means it was saved.
      if (await loadProviders()) {
        const landed = providers.find(provider => provider.name === input.name);
        if (landed) return landed;
      }
    }
    error = result.error;
    return null;
  }
  const names = () => providers.map(provider => provider.name);

  async function addClient() {
    const saved = await connect(clientDraft(clientKind, clientAddress, { username, password, apiKey: clientKey }, active, freeName(spec.label, names())), spec.label);
    if (saved) { username = password = clientKey = ''; }
  }

  function applyPreset() {
    const chosen = presets.find(item => item.key === preset);
    indexerAddress = chosen?.endpoint ?? '';
    indexerName = chosen?.name ?? '';
  }
  async function addIndexer() {
    const saved = await connect(indexerDraft(indexerKind, freeName(indexerName.trim() || (indexerKind === 'torznab' ? 'Torznab' : 'Newznab'), names()), indexerAddress, indexerKey, active), 'an indexer');
    if (!saved) return;
    indexerKey = indexerAddress = indexerName = preset = '';
    busy = 'Scheduling new release checks…';
    for (const domain of active) {
      const schedule = await saveRssSchedule({ interval_seconds: RSS_INTERVAL_SECONDS, enabled: true,
        target: { media_type: domain, indexer_id: saved.id, indexer_revision: saved.revision, client_selection: { kind: 'default' } } });
      if (!alive) return;
      if (schedule.ok) continue;
      // The server adds the same schedule itself, and can be first.
      const current = await listRssSchedules();
      if (!alive) return;
      if (!current.ok || !current.data.some(item => item.enabled && item.target.media_type === domain && item.target.indexer_id === saved.id)) error = `${saved.name} was saved, but automatic checks for ${domainLabel(domain)} were not scheduled. ${schedule.error} Set them up under System → RSS.`;
    }
    busy = '';
  }

  onMount(() => { void load(); return () => { alive = false; }; });
</script>

<section class="wizard" aria-labelledby="setup-title">
  <h1 id="setup-title" tabindex="-1" bind:this={heading}>
    {#if step === 0}{tr("Where is your media?")}{:else if step === 1}{tr("What quality do you want?")}{:else if step === 2}{tr("Connect a download client")}{:else if step === 3}{tr("Add an indexer")}{:else}{tr("You’re set up")}{/if}
  </h1>
  <ol class="steps" aria-label={tr("Setup progress")}>
    {#each STEPS as label, index (label)}<li aria-current={index === step ? 'step' : undefined} class:done={index < step}>{label}</li>{/each}
  </ol>

  {#if busy}<p role="status">{busy}</p>{:else if notice}<p role="status" class="ok">{tr(notice)}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if !ready}
    {#if error}<button type="button" onclick={load}>{tr("Try again")}</button>{/if}
  {:else if step === 0}
    <form onsubmit={event => { event.preventDefault(); void saveFolders(); }}>
      <p>{tr("Finished downloads are copied into these folders, one subfolder per title. Leave one blank if you don’t need it.")}</p>
      {#each DOMAINS as domain (domain)}
        <div class="field">
          <label for={`setup-${domain}`}>{domainLabel(domain)} {tr("folder")}</label>
          <div class="row">
            <input id={`setup-${domain}`} bind:value={folders[domain]} maxlength="4096" spellcheck="false" autocapitalize="none" disabled={!!busy} oninput={() => folderErrors[domain] = ''}
              placeholder={domain === 'tv' ? '/path/to/TV' : '/path/to/Movies'} aria-invalid={!!folderErrors[domain]} aria-describedby={folderErrors[domain] ? `setup-${domain}-error` : undefined} />
            <button type="button" disabled={!!busy} aria-expanded={browsing === domain} aria-label={tr('Browse for the {0} folder', { 0: domainLabel(domain) })}
              onclick={() => browsing === domain ? (browsing = null) : browse(domain, folders[domain])}>{tr("Browse")}</button>
          </div>
          {#if folderErrors[domain]}<p id={`setup-${domain}-error`} role="alert">{folderErrors[domain]}</p>{/if}
          {#if browsing === domain && listing}
            <div class="browser">
              <p><code>{listing.path}</code></p>
              <ul>
                {#if listing.parent}<li><button type="button" onclick={() => browse(domain, listing!.parent!)}>{tr("↑ Up")}</button></li>{/if}
                {#each listing.directories as entry (entry.path)}<li><button type="button" onclick={() => browse(domain, entry.path)}>{entry.name}</button></li>{/each}
              </ul>
              <button type="button" class="primary" disabled={opening} onclick={() => useFolder(domain)}>{tr("Use this folder")}</button>
            </div>
          {/if}
        </div>
      {/each}
      <div class="actions"><button class="primary" disabled={!!busy}>{tr("Continue")}</button></div>
    </form>
  {:else if step === 1}
    <form onsubmit={event => { event.preventDefault(); void saveQuality(); }}>
      <p>{tr("New titles start with this profile. hrrdarr takes the best release it allows and upgrades later if a better one appears.")}</p>
      {#each active as domain (domain)}
        <label>{domainLabel(domain)} {tr("quality")}
          <select bind:value={profile[domain]} disabled={!!busy}>
            {#each profiles[domain] as item (item.id)}<option value={item.id}>{item.name}{isRecommended(item) ? ' (recommended)' : ''}</option>{/each}
          </select>
        </label>
      {/each}
      <div class="actions"><button type="button" disabled={!!busy} onclick={() => go(0)}>{tr("Back")}</button><button class="primary" disabled={!!busy}>{tr("Continue")}</button></div>
    </form>
  {:else if step === 2}
    {#if clients.length}<p class="ok">{tr("Connected:")} {clients.map(item => item.name).join(', ')}</p>{/if}
    <details class="plain" open={!clients.length}>
      <summary>{clients.length ? tr('Add another client') : tr('Client details')}</summary>
      <form onsubmit={event => { event.preventDefault(); void addClient(); }}>
        <label>{tr("Client")}
          <select bind:value={clientKind} disabled={!!busy} onchange={event => { clientAddress = clientSpec(event.currentTarget.value as ClientKind).endpoint; error = ''; }}>
            {#each CLIENTS as item (item.kind)}<option value={item.kind}>{item.label} ({item.transfer === 'torrent' ? 'torrents' : 'Usenet'})</option>{/each}
          </select>
        </label>
        <label>{tr("Address")}<input bind:value={clientAddress} maxlength="2048" spellcheck="false" autocapitalize="none" disabled={!!busy} /></label>
        {#if spec.login === 'api-key'}
          <label>{tr("API key")}<input type="password" autocomplete="off" bind:value={clientKey} disabled={!!busy} /></label>
        {:else}
          <label>{tr("Username")}<input autocomplete="off" autocapitalize="none" spellcheck="false" bind:value={username} disabled={!!busy} /></label>
          <label>{tr("Password")}<input type="password" autocomplete="off" bind:value={password} disabled={!!busy} /></label>
        {/if}
        <p class="hint">{spec.note}</p>
        <div class="actions"><button aria-keyshortcuts="Control+s Meta+s" class:primary={!clients.length} disabled={!!busy}>{tr("Test and save")}</button></div>
      </form>
    </details>
    <p class="hint">{tr("Using something else, or a client on another machine?")} <a href={hashFor('download-clients')}>{tr("Download clients")}</a> {tr("has every supported client and path mappings.")}</p>
    <div class="actions"><button type="button" disabled={!!busy} onclick={() => go(1)}>{tr("Back")}</button><button type="button" class:primary={!!clients.length} disabled={!!busy} onclick={() => go(3)}>{clients.length ? tr('Continue') : tr('Do this later')}</button></div>
  {:else if step === 3}
    {#if indexers.length}<p class="ok">{tr("Added:")} {indexers.map(item => item.name).join(', ')}</p>{/if}
    <details class="plain" open={!indexers.length}>
      <summary>{indexers.length ? tr('Add another indexer') : tr('Indexer details')}</summary>
      <form onsubmit={event => { event.preventDefault(); void addIndexer(); }}>
        <label>{tr("Type")}
          <select bind:value={indexerKind} disabled={!!busy} onchange={() => { preset = indexerAddress = indexerName = error = ''; }}>
            <option value="torznab">{tr("Torznab: torrents, via Prowlarr or Jackett")}</option>
            <option value="newznab">{tr("Newznab: Usenet")}</option>
          </select>
        </label>
        {#if indexerKind === 'newznab' && presets.length}
          <label>{tr("Site")}<select bind:value={preset} disabled={!!busy} onchange={applyPreset}><option value="">{tr("Other")}</option>{#each presets as item (item.key)}<option value={item.key}>{item.name}</option>{/each}</select></label>
        {/if}
        <label>{tr("Name")}<input bind:value={indexerName} maxlength="120" disabled={!!busy} placeholder={indexerKind === 'torznab' ? 'Torznab' : 'Newznab'} /></label>
        <label>{tr("Feed address")}<input bind:value={indexerAddress} maxlength="2048" spellcheck="false" autocapitalize="none" disabled={!!busy}
          placeholder={indexerKind === 'torznab' ? 'http://127.0.0.1:9696/1/api' : 'https://indexer.example/api'} /></label>
        <label>{tr("API key")}<input type="password" autocomplete="off" bind:value={indexerKey} disabled={!!busy} /></label>
        {#if indexerKind === 'torznab'}<p class="hint">{tr("In Prowlarr, open the indexer and copy its Torznab URL. In Jackett, use “Copy Torznab Feed”. The API key is shown in each app’s settings.")}</p>{/if}
        <div class="actions"><button aria-keyshortcuts="Control+s Meta+s" class:primary={!indexers.length} disabled={!!busy}>{tr("Test and save")}</button></div>
      </form>
    </details>
    <p class="hint">hrrdarr checks each indexer for new releases every 15 minutes.</p>
    <div class="actions"><button type="button" disabled={!!busy} onclick={() => go(2)}>{tr("Back")}</button><button type="button" class:primary={!!indexers.length} disabled={!!busy} onclick={finish}>{indexers.length ? tr('Continue') : tr('Do this later')}</button></div>
  {:else}
    <dl>
      {#each active as domain (domain)}<dt>{domainLabel(domain)}</dt><dd>{folders[domain]} · {profiles[domain].find(item => item.id === profile[domain])?.name ?? tr('No quality profile')}</dd>{/each}
      <dt>{tr("Download client")}</dt><dd>{clients.map(item => item.name).join(', ') || tr('None yet')}</dd>
      <dt>{tr("Indexer")}</dt><dd>{indexers.map(item => item.name).join(', ') || tr('None yet')}</dd>
    </dl>
    {#if !schedules}
      <p>{tr("You can add titles now.")}</p>
    {:else if missing}
      <p>{tr("You can add titles now. Downloads start once you have")} {missing}.</p>
    {:else if unchecked.length}
      <p>{tr("You can add titles now, but nothing checks for new")} {unchecked.map(domainLabel).join(' and ')} {tr("releases yet. Turn on a schedule under")} <a href={hashFor('rss')}>{tr("RSS")}</a>.</p>
    {:else}
      <p>{tr("Add a title and hrrdarr will download new releases as they appear.")}</p>
    {/if}
    <div class="actions">
      {#each active as domain, index (domain)}<button type="button" class:primary={index === 0} onclick={() => onclose(`#/add/${domain}`)}>{domain === 'tv' ? tr('Add a series') : tr('Add a movie')}</button>{/each}
      <button type="button" onclick={() => onclose(hashFor('import-existing'))}>{tr("Import titles I already have")}</button>
      <button type="button" onclick={() => onclose(libraryHash(active[0] ?? 'tv'))}>{tr("Go to library")}</button>
    </div>
  {/if}

  {#if ready && step < 4}<p class="skip-setup"><button type="button" class="link" disabled={!!busy} onclick={skip}>{tr("Skip setup")}</button> {tr("You can run it again from Settings.")}</p>{/if}
</section>

<style>
  .wizard{width:100%;max-width:42rem;margin:0 auto;padding:clamp(1rem,4vw,2rem);background:#fff;border:1px solid #cbd5de;border-radius:.5rem}
  h1{margin:0 0 .75rem;font-size:1.65rem;line-height:1.2}
  .steps{display:flex;flex-wrap:wrap;gap:.25rem 1.25rem;margin:0 0 1.5rem;padding:0 0 .75rem;border-bottom:1px solid #d7e0e7;list-style-position:inside;color:var(--muted, #5b6e7c)}
  .steps [aria-current]{font-weight:700;color:var(--link, #164f95)}
  .steps .done{color:var(--success, #25633c)}
  form,.field{display:grid;gap:1rem;min-width:0}
  .field{gap:.4rem}
  label{display:grid;gap:.35rem;font-weight:600;min-width:0}
  input,select{width:100%;min-width:0;font-weight:400}
  .row{display:flex;gap:.5rem;align-items:stretch}
  .row button{flex-shrink:0}
  .actions{display:flex;flex-wrap:wrap;gap:.6rem;margin-top:.5rem}
  .browser{border:1px solid #cbd5de;border-radius:.35rem;padding:.75rem}
  .browser p{margin:0 0 .5rem;overflow-wrap:anywhere}
  .browser ul{list-style:none;margin:0 0 .75rem;padding:0;max-height:15rem;overflow:auto}
  .browser li button{width:100%;text-align:left;border-color:transparent;background:none}
  .plain summary{cursor:pointer;font-weight:600;margin-bottom:.85rem}
  p{margin:0 0 1rem}
  form p{margin:0}
  .hint{color:var(--muted, #455f72);font-size:.92rem}
  .plain + .hint{margin-top:1rem}
  .ok{color:var(--success, #25633c);font-weight:600}
  [role="alert"]{color:var(--danger, #9b271e)}
  dl{display:grid;grid-template-columns:max-content minmax(0,1fr);gap:.5rem 1.25rem;margin:0 0 1.25rem}
  dt{font-weight:600}
  dd{margin:0;overflow-wrap:anywhere}
  .skip-setup{margin:1.5rem 0 0;padding-top:.85rem;border-top:1px solid #d7e0e7;color:var(--muted, #455f72);font-size:.92rem}
  .link{border:0;background:none;padding:.4rem .3rem .4rem 0;color:var(--link, #164f95);text-decoration:underline}
  @media(max-width:480px){dl{grid-template-columns:minmax(0,1fr);gap:.15rem}dd{margin-bottom:.6rem}}
</style>
