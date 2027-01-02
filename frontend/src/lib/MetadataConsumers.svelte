<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { onMount } from 'svelte';
  import type {
    ApiPage,
    ConsumerJobs,
    ConsumerOptions,
    ConsumerPreview,
    ConsumerSetting,
    ConsumerTarget,
    CustomFormatChoice,
    Episode,
    LibraryPage,
    MediaDomain,
    RootFolder,
  } from './api.generated';
  import {
    certificationCountries,
    consumerName,
    listLanguages,
    listConsumers,
    listEpisodes,
    listLibrary,
    listRootFolders,
    previewConsumer,
    retryConsumerJobs,
    saveConsumer,
    writeConsumer,
  } from './api';
  import { uncertainFailure } from './write-readback';

  const tr = useTranslation();

  let domain = $state<MediaDomain>('tv');
  let saved = $state<ConsumerSetting | null>(null);
  let titles = $state<LibraryPage | null>(null),
    roots = $state<ApiPage<RootFolder> | null>(null);
  let enabled = $state(false),
    episodes = $state(false);
  let options = $state<ConsumerOptions>({});
  let languages = $state<CustomFormatChoice[]>([]);
  let titleId = $state(0),
    rootId = $state(0);
  let writing = $state(false);
  let busy = $state(''),
    error = $state(''),
    previewCode = $state(''),
    message = $state('');
  let pending = $state<'settings' | 'file' | null>(null);
  let reviewed = $state<{ target: ConsumerTarget; preview: ConsumerPreview } | null>(null);
  let jobs = $state<ConsumerJobs | null>(null);
  const failures: Record<string, string> = {
    metadata_file_user_owned: 'A file you created or edited is at this path. It was kept; move or remove it, then retry.',
    metadata_shared_episode_file: 'The episodes sharing this file could not be described together.',
    metadata_root_folder_missing: 'The folder is not directly inside a configured root folder.',
    metadata_consumer_filesystem_unavailable: 'The folder could not be written. Check its permissions and storage.',
  };
  const tv = $derived(domain === 'tv');
  const labels: Record<string, string> = {
    plex: 'Plex',
    mediabrowser: 'Media Browser',
    kodi: 'Kodi',
    wdtv: 'WDTV',
    roksbox: 'Roksbox',
  };
  // Sonarr's and Radarr's names for each option; a writer lists only the ones it offers.
  const optionLabels: Record<keyof ConsumerOptions, string> = {
    plex_match_file: 'Write the .plexmatch file',
    series_metadata: 'Series metadata (tvshow.nfo)',
    series_episode_guide: 'Add the episode guide to tvshow.nfo',
    series_url: 'Add the TheTVDB URL to tvshow.nfo',
    episode_metadata: 'Episode metadata',
    series_images: 'Series images',
    season_images: 'Season images',
    episode_images: 'Episode images',
    episode_image_thumb: 'Add the episode image URL to the NFO',
    certification_country: 'Certification country',
    movie_metadata_language: 'Movie metadata language',
    movie_metadata: 'Movie metadata',
    movie_nfo: 'Name the document movie.nfo',
    movie_url: 'Add the TMDb and IMDb URLs',
    collection_name: 'Add the collection name',
    movie_images: 'Movie images',
  };
  type ArtworkOptionKey = 'series_images' | 'season_images' | 'episode_images' | 'episode_image_thumb' | 'movie_images';
  const artworkKeys = new Set<keyof ConsumerOptions>(['series_images', 'season_images', 'episode_images', 'episode_image_thumb', 'movie_images']);
  const optionKeys = (value: ConsumerOptions) =>
    (Object.keys(optionLabels) as (keyof ConsumerOptions)[]).filter((key) => value[key] !== undefined);
  const documentOptionKeys = (value: ConsumerOptions) => optionKeys(value).filter((key) => !artworkKeys.has(key));
  const artworkOptionKeys = (value: ConsumerOptions) =>
    optionKeys(value).filter((key): key is ArtworkOptionKey => artworkKeys.has(key));
  function setAllArtwork(checked: boolean) {
    if (!saved) return;
    const patch: Partial<ConsumerOptions> = {};
    for (const key of artworkOptionKeys(saved.options)) {
      (patch as Record<string, boolean>)[key] = checked;
    }
    options = { ...options, ...patch };
    changed();
  }
  const sameOptions = (a: ConsumerOptions, b: ConsumerOptions) =>
    optionKeys(a).length === optionKeys(b).length && optionKeys(a).every((key) => a[key] === b[key]);
  let writers = $state<string[]>([]);
  let writer = $state<string>('plex');
  let episodePage = $state<ApiPage<Episode> | null>(null);
  let episodeId = $state(0),
    movieFilename = $state(false);
  const episodeChoice = $derived(tv && writer !== 'plex');
  const episodeRequired = $derived(episodeChoice && writer !== 'kodi');
  const episode = $derived(episodePage?.items.find((row) => row.id === episodeId && row.has_file));
  const needsEpisode = $derived(episodeChoice && (episodeRequired || !!episodeId) && !episode);

  const title = $derived(titles?.items.find((row) => row.id === titleId));
  const root = $derived(roots?.items.find((row) => row.id === rootId));
  const previewProblem = $derived.by(() => {
    if (!title) return '';
    const companion = !tv && (writer === 'roksbox' || writer === 'wdtv' || (writer === 'kodi' && movieFilename));
    if (companion && title.statistics?.file_count === 0) {
      const name = title.year ? `${title.title} (${title.year})` : title.title;
      return `${labels[writer]} names this document after the movie file. ${name} has no file yet. Import one first.`;
    }
    const folder = title.path.replace(/\/+$/, '');
    const parent = folder.slice(0, folder.lastIndexOf('/')) || '/';
    if (root && (root.path.replace(/\/+$/, '') || '/') !== parent)
      return `The title's folder is not directly inside ${root.path}. Choose ${parent}.`;
    return '';
  });
  const dirty = $derived(
    !!saved && (enabled !== saved.enabled || episodes !== saved.episode_mappings || !sameOptions(options, saved.options)),
  );
  const locked = $derived(!!busy || !!pending);

  function valid(setting: ConsumerSetting | undefined): setting is ConsumerSetting {
    return (
      !!setting &&
      (setting.implementation === consumerName(domain) ||
        ['kodi', 'wdtv', 'roksbox'].includes(setting.implementation)) &&
      typeof setting.enabled === 'boolean' &&
      typeof setting.episode_mappings === 'boolean' &&
      (setting.implementation === 'plex' || !setting.episode_mappings) &&
      !!setting.options &&
      typeof setting.options === 'object' &&
      Object.entries(setting.options).every(([key, value]) => {
        if (key === 'certification_country')
          return domain === 'movies' && setting.implementation !== 'mediabrowser' &&
            typeof value === 'string' && (value === 'global' || Object.hasOwn(certificationCountries, value));
        if (key === 'movie_metadata_language')
          return domain === 'movies' && setting.implementation === 'kodi' && typeof value === 'number' && Number.isSafeInteger(value) && (value === -2 || value > 0);
        return Object.hasOwn(optionLabels, key) && typeof value === 'boolean';
      }) &&
      Number.isSafeInteger(setting.revision) &&
      setting.revision > 0
    );
  }
  function readSetting(settings: ConsumerSetting[] | null) {
    if (!Array.isArray(settings) || !settings.length || !settings.every(valid)) return;
    const keys = settings.map((item) => item.implementation);
    if (new Set(keys).size !== keys.length) return;
    writers = keys;
    return settings.find((item) => item.implementation === writer);
  }
  async function selectTitle(id: number, offset = 0) {
    if (locked) return;
    changed();
    titleId = id;
    episodePage = null;
    episodeId = 0;
    if (!episodeChoice || !id) return;
    busy = 'Loading episodes…';
    const result = await listEpisodes(id, offset);
    busy = '';
    if (!result.ok) {
      error = result.error;
      return;
    }
    if (
      !Array.isArray(result.data?.items) ||
      result.data.items.some(
        (row) => !row || row.series_id !== id || !Number.isSafeInteger(row.id) || row.id <= 0,
      )
    ) {
      error = 'The episodes do not match this series.';
      return;
    }
    episodePage = result.data;
  }
  function accept(setting: ConsumerSetting) {
    saved = setting;
    enabled = setting.enabled;
    episodes = setting.episode_mappings;
    options = { ...setting.options };
    reviewed = null;
  }
  function changed() {
    reviewed = null;
    message = error = previewCode = '';
  }
  function readJobs(value: ConsumerJobs | undefined): ConsumerJobs | null {
    if (!value || !Number.isSafeInteger(value.pending) || !Array.isArray(value.failed)) return null;
    return value.failed.every(
      (row) => row && Number.isSafeInteger(row.owner_id) && typeof row.title === 'string' && typeof row.error === 'string',
    )
      ? value
      : null;
  }
  async function retry(owner?: number) {
    if (locked) return;
    busy = 'Queuing metadata writes again…';
    error = message = previewCode = '';
    writing = true;
    const result = await retryConsumerJobs(domain, owner === undefined ? {} : { owner_id: owner });
    writing = false;
    if (!result.ok) {
      busy = '';
      error = result.error;
      return;
    }
    const catalog = await listConsumers(domain);
    busy = '';
    jobs = catalog.ok ? readJobs(catalog.data?.jobs) : jobs;
    message = `${result.data?.retried ?? 0} queued again. Writes run when the library is idle.`;
  }
  async function load(
    next = domain,
    titleOffset = 0,
    rootOffset = 0,
    nextWriter = next === domain ? writer : consumerName(next),
  ) {
    if (locked || (dirty && !await confirmAction('Discard your unsaved metadata settings?'))) return;
    domain = next;
    writer = nextWriter;
    episodePage = null;
    movieFilename = false;
    episodeId = 0;
    busy = 'Loading metadata settings and library…';
    saved = null;
    roots = null;
    titles = null;
    titleId = rootId = 0;
    changed();
    const [catalog, library, folders, choices] = await Promise.all([
      listConsumers(domain),
      listLibrary(domain, titleOffset),
      listRootFolders(domain, rootOffset),
      domain === 'movies' && writer === 'kodi' ? listLanguages(domain) : null,
    ]);
    busy = '';
    jobs = catalog.ok ? readJobs(catalog.data?.jobs) : null;
    const settings = catalog.ok ? catalog.data?.consumers : null;
    const selected = readSetting(settings);
    if (!selected) {
      error = catalog.ok ? 'Unexpected metadata settings. Reload before continuing.' : catalog.error;
      return;
    }
    if (selected.options.movie_metadata_language !== undefined) {
      if (!choices?.ok || !Array.isArray(choices.data)) {
        error = choices && !choices.ok ? choices.error : 'Could not load movie languages. Reload before continuing.';
        return;
      }
      languages = choices.data.filter((item) => Number.isSafeInteger(item?.value) &&
        (item.value === -2 || item.value > 0) && typeof item.label === 'string');
      if (!languages.some((item) => item.value === selected.options.movie_metadata_language)) {
        error = 'The saved language is unavailable. Reload before continuing.';
        return;
      }
    }
    accept(selected);
    if (!library.ok) {
      error = library.error;
      return;
    }
    if (!folders.ok) {
      error = folders.error;
      return;
    }
    if (
      !Array.isArray(library.data?.items) ||
      !Array.isArray(folders.data?.items) ||
      [...library.data.items, ...folders.data.items].some(
        (row) =>
          !row ||
          row.media_type !== domain ||
          !Number.isSafeInteger(row.id) ||
          row.id <= 0 ||
          typeof row.path !== 'string',
      )
    ) {
      error = 'Library or root selection did not match the requested domain.';
      return;
    }
    titles = library.data;
    roots = folders.data;
  }
  async function save() {
    if (locked || !saved || !dirty) return;
    busy = 'Saving metadata settings…';
    changed();
    const revision = saved.revision;
    writing = true;
    const result = await saveConsumer(
      domain,
      { enabled, episode_mappings: writer === 'plex' && episodes, options: { ...options }, revision },
      writer,
    );
    writing = false;
    busy = '';
    if (!result.ok) {
      if (uncertainFailure(result)) pending = 'settings';
      error =
        result.status === 409
          ? 'Settings changed or library busy. Reload settings and review.'
          : result.error;
      return;
    }
    if (
      !valid(result.data) ||
      result.data.implementation !== writer ||
      result.data.revision !== revision + 1 ||
      result.data.enabled !== enabled ||
      result.data.episode_mappings !== episodes ||
      !sameOptions(result.data.options, options)
    ) {
      pending = 'settings';
      return;
    }
    accept(result.data);
    message = 'Metadata settings saved.';
  }
  function validPreview(value: ConsumerPreview) {
    return (
      typeof value?.file_name === 'string' &&
      value.file_name.length > 0 &&
      !/[\\\u0000-\u001f\u007f]/.test(value.file_name) &&
      value.file_name.split('/').every((part) => part && part !== '.' && part !== '..') &&
      typeof value.content === 'string' &&
      typeof value.unchanged === 'boolean' &&
      typeof value.proof === 'string' &&
      !!value.proof
    );
  }
  async function preview() {
    if (locked || dirty || !saved?.enabled || !title || !root || needsEpisode || previewProblem) return;
    const target: ConsumerTarget = {
      library_id: title.id,
      root_folder_id: root.id,
      revision: saved.revision,
      ...(episodeChoice && episode ? { episode_id: episode.id } : {}),
      ...(!tv && writer === 'kodi' && movieFilename ? { use_movie_filename: true } : {}),
    };
    busy = 'Preparing metadata preview…';
    changed();
    const result = await previewConsumer(domain, target, writer);
    busy = '';
    if (!result.ok) {
      previewCode = result.code ?? '';
      error = failures[previewCode] ?? (previewCode === 'metadata_option_disabled'
        ? "This writer's options turn that file off."
        : 'Could not preview this file. Reload metadata settings to check the current title and folder.');
      return;
    }
    if (!validPreview(result.data)) {
      error = 'Unexpected file preview. Reload before continuing.';
      return;
    }
    reviewed = { target, preview: result.data };
  }
  async function write() {
    if (locked || dirty || !reviewed || reviewed.preview.unchanged || !title || !root || !saved?.enabled)
      return;
    const { target, preview } = reviewed;
    const fileName = preview.file_name;
    if (
      target.revision !== saved.revision ||
      target.library_id !== title.id ||
      target.root_folder_id !== root.id
    )
      return;
    if (
      !await confirmAction('Create ' + fileName + ' in ' + title.path + '? Existing files will not be replaced.')
    )
      return;
    busy = 'Writing metadata file…';
    message = error = previewCode = '';
    writing = true;
    const result = await writeConsumer(domain, { target, proof: preview.proof }, writer);
    writing = false;
    busy = '';
    if (!result.ok) {
      if (uncertainFailure(result)) pending = 'file';
      else reviewed = null;
      error =
        result.status === 409
          ? 'File or settings changed, or library busy. Review a new preview before writing.'
          : result.error;
      return;
    }
    if (result.data?.file_name !== fileName || typeof result.data.created !== 'boolean') {
      pending = 'file';
      return;
    }
    reviewed = null;
    message = result.data.created ? 'Created ' + fileName + '.' : 'Matching file already present.';
  }

  // Never replay a PUT or write. A fresh catalog and a read-only preview can
  // show current state, but cannot establish which attempt created a file.
  async function check() {
    if (busy || !pending) return;
    busy = 'Checking saved state…';
    message = error = previewCode = '';
    try {
      const result = await listConsumers(domain);
      const settings = result.ok ? result.data?.consumers : null;
      const current = readSetting(settings);
      if (!current) {
        error = 'Could not verify saved settings. Check again.';
        return;
      }

      if (pending === 'file' && reviewed) {
        const check = await previewConsumer(domain, reviewed.target, writer);
        if (!check.ok || !validPreview(check.data)) {
          if (check.ok || !check.status || check.status >= 500 || check.code === 'library_busy') {
            error = 'Could not verify the file. Check again.';
            return;
          }
          if (
            !await confirmAction(
              'The original preview can no longer be checked. The write is unconfirmed. Clear this preview and review the file on disk?',
            )
          )
            return;
          message = 'Previous write unconfirmed. Inspect the file before creating a new preview.';
        } else {
          message =
            check.data.unchanged &&
            check.data.file_name === reviewed.preview.file_name &&
            check.data.content === reviewed.preview.content
              ? 'Matching file found.'
              : 'The current file does not match the previous preview. Review a new preview.';
        }
      } else {
        message =
          current.enabled === enabled && current.episode_mappings === episodes && sameOptions(current.options, options)
            ? 'Matching settings found.'
            : 'Loaded current settings. Review them before making changes.';
      }
      accept(current);
      pending = null;
    } finally {
      busy = '';
    }
  }
  onMount(() => {
    void load();
  });
</script>

<svelte:window onbeforeunload={event=>{if(dirty||pending||writing){event.preventDefault();event.returnValue='';}}} />

<h1>{tr("Metadata")}</h1>
<section class="surface" aria-label={tr("Metadata files")}>
  <p>{tr("An enabled writer keeps its metadata files current after each import and metadata refresh. Enabling one writes nothing by itself, and a file you created or edited is never replaced. You can also preview and write one file now.")}</p>
  <div class="actions">
    <button disabled={locked} aria-pressed={tv} onclick={()=>load('tv')}>{tr("TV")}</button>
    <button disabled={locked} aria-pressed={!tv} onclick={()=>load('movies')}>{tr("Movies")}</button>
    <button disabled={locked} onclick={()=>load()}>{tr("Reload metadata settings")}</button>
  </div>
  {#if busy}<p role="status">{busy}</p>{/if}
  {#if message}<p role="status">{message}</p>{/if}
  {#if error}
    <p role="alert">{tr(error)}</p>
    {#if previewCode}<details><summary>{tr("Technical details")}</summary><code>{previewCode}</code></details>{/if}
  {/if}
  {#if pending}
    <p role="alert">The {pending} {tr("write is unconfirmed. Check its outcome before another change.")}</p>
    <button disabled={!!busy} onclick={check}>{tr("Check metadata outcome")}</button>
  {/if}
  {#if saved}
    <div class="actions" role="group" aria-label={tr("Metadata writer")}>
      {#each writers as key (key)}
        <button disabled={locked} aria-pressed={key===writer} onclick={()=>load(domain,0,0,key)}>{labels[key]}</button>
      {/each}
    </div>
    {#if jobs}
      <section aria-label={tr("Automatic writes")}>
        <h2>{tr("Automatic writes")}</h2>
        <p role="status">{jobs.pending} {jobs.pending===1?'title':'titles'} {tr("queued")}{jobs.failed.length?` · ${jobs.failed.length} failed`:''}</p>
        {#if jobs.failed.length}
          <ul>
            {#each jobs.failed as row (row.owner_id)}
              <li>
                <strong>{row.title||`#${row.owner_id}`}</strong>: {failures[row.error]??row.error}
                {#if row.path}<code>{row.path}</code>{/if}
                <button disabled={locked} onclick={()=>retry(row.owner_id)}>{tr("Retry")} {row.title||`#${row.owner_id}`}</button>
              </li>
            {/each}
          </ul>
          <button disabled={locked} onclick={()=>retry()}>{tr("Retry all failed writes")}</button>
        {/if}
      </section>
    {/if}
    <h2>{labels[writer]} for {tv?tr('TV'):'movies'}</h2>
    <p>{tr("Revision")} {saved.revision}{dirty?' · Unsaved changes':''}</p>
    <fieldset disabled={locked}>
      <legend>{tr("Writer settings")}</legend>
      <label><input type="checkbox" bind:checked={enabled} onchange={changed}/> {tr("Enable writer")}</label>
      {#if writer==='plex'}<label><input type="checkbox" bind:checked={episodes} onchange={changed}/> {tr("Include episode mappings")}</label>{/if}
      {#if documentOptionKeys(saved.options).length}
        <fieldset class="option-group" disabled={locked}>
          <legend>{tr("Metadata documents and options")}</legend>
          {#each documentOptionKeys(saved.options) as key (key)}
            {#if key === 'certification_country'}
              <label>{optionLabels[key]}
                <select bind:value={options.certification_country} onchange={changed}>
                  <option value="global">{tr("Use library setting")}</option>
                  {#each Object.entries(certificationCountries) as [code, name]}<option value={code}>{name}</option>{/each}
                </select>
              </label>
            {:else if key === 'movie_metadata_language'}
              <label>{optionLabels[key]}
                <select bind:value={options.movie_metadata_language} onchange={changed}>
                  {#each languages as language}<option value={language.value}>{language.label}</option>{/each}
                </select>
              </label>
            {:else}
              <label><input type="checkbox" checked={options[key]} onchange={event=>{options={...options,[key]:event.currentTarget.checked};changed();}}/> {optionLabels[key]}</label>
            {/if}
          {/each}
        </fieldset>
      {/if}
      {#if artworkOptionKeys(saved.options).length}
        <fieldset class="option-group" disabled={locked}>
          <legend>{tr("Artwork and images")}</legend>
          {#each artworkOptionKeys(saved.options) as key (key)}
            <label><input type="checkbox" checked={options[key]} onchange={event=>{options={...options,[key]:event.currentTarget.checked};changed();}}/> {optionLabels[key]}</label>
          {/each}
          {#if artworkOptionKeys(saved.options).length > 1}
            <div class="actions">
              <button type="button" onclick={()=>setAllArtwork(true)}>{tr("Enable all artwork")}</button>
              <button type="button" onclick={()=>setAllArtwork(false)}>{tr("Disable all artwork")}</button>
            </div>
          {/if}
        </fieldset>
      {/if}
      <button aria-keyshortcuts="Control+s Meta+s" disabled={!dirty} onclick={save}>{tr("Save metadata settings")}</button>
    </fieldset>
    {#if saved.enabled&&titles&&roots}
      <fieldset disabled={locked||dirty}>
        <legend>{tr("Export one file")}</legend>
        {#if !titles.items.length}<p>{tr("No titles on this page. Add a title to the library or reload.")}</p>{/if}
        <label>{tr("Library title")}<select value={titleId} onchange={event=>selectTitle(Number(event.currentTarget.value))}>
          <option value={0}>{tr("Select a title")}</option>
          {#each titles.items as entry (entry.id)}<option value={entry.id}>{entry.title}{entry.year?' ('+entry.year+')':''} · #{entry.id}</option>{/each}
        </select></label>
        {#if titles.offset||titles.total>titles.limit}
          <div class="actions">
            <button disabled={!titles.offset} onclick={()=>load(domain,Math.max(0,titles!.offset-titles!.limit),roots!.offset)}>{tr("Previous titles")}</button>
            <button disabled={titles.offset+titles.limit>=titles.total} onclick={()=>load(domain,titles!.offset+titles!.limit,roots!.offset)}>{tr("Next titles")}</button>
          </div>
        {/if}
        {#if title}<p>{tr("Destination folder")} <code>{title.path}</code></p>{/if}
        {#if episodeChoice&&title}
          <label>{tr("Export episode")}<select bind:value={episodeId} onchange={changed}>
            <option value={0}>{episodeRequired?tr('Select an episode with a file'):tr('Series metadata')}</option>
            {#each episodePage?.items??[] as entry (entry.id)}
              <option disabled={!entry.has_file} value={entry.id}>S{entry.season} E{entry.number} · {entry.title}{entry.has_file?'':' · No file'}</option>
            {/each}
          </select></label>
          {#if episodePage&&(episodePage.offset||episodePage.total>episodePage.limit)}
            <div class="actions">
              <button disabled={!episodePage.offset} onclick={()=>selectTitle(titleId,Math.max(0,episodePage!.offset-episodePage!.limit))}>{tr("Previous episodes")}</button>
              <button disabled={episodePage.offset+episodePage.limit>=episodePage.total} onclick={()=>selectTitle(titleId,episodePage!.offset+episodePage!.limit)}>{tr("Next episodes")}</button>
            </div>
          {/if}
          <p>{tr("Episode exports require a file associated with one episode. WDTV and Roksbox may use the same output name.")}</p>
        {:else if !tv&&writer==='kodi'}
          <label><input type="checkbox" bind:checked={movieFilename} onchange={changed}/> {tr("Use movie filename for the NFO")}</label>
        {/if}
        {#if !roots.items.length}<p>{tr("No root folders on this page. Configure a library root or reload.")}</p>{/if}
        <label>{tr("Parent library root")}<select bind:value={rootId} onchange={changed}>
          <option value={0}>{tr("Select the direct parent folder")}</option>
          {#each roots.items as folder (folder.id)}<option value={folder.id}>{folder.path}</option>{/each}
        </select></label>
        {#if roots.offset||roots.total>roots.limit}
          <div class="actions">
            <button disabled={!roots.offset} onclick={()=>load(domain,titles!.offset,Math.max(0,roots!.offset-roots!.limit))}>{tr("Previous roots")}</button>
            <button disabled={roots.offset+roots.limit>=roots.total} onclick={()=>load(domain,titles!.offset,roots!.offset+roots!.limit)}>{tr("Next roots")}</button>
          </div>
        {/if}
        {#if previewProblem}<p role="status">{previewProblem}</p>{/if}
        <button disabled={!title||!root||needsEpisode||!!previewProblem} onclick={preview}>{tr("Preview metadata file")}</button>
        {#if reviewed}
          <h3>{reviewed.preview.file_name}</h3>
          <pre>{reviewed.preview.content}</pre>
          {#if reviewed.preview.unchanged}<p role="status">{tr("Matching file already present.")}</p>
          {:else}<button class="primary" onclick={write}>{tr("Create metadata file")}</button>{/if}
        {/if}
      </fieldset>
    {/if}
  {/if}
</section>
<style>
  section,fieldset{min-width:0}
  fieldset{display:grid;gap:.8rem;margin:1rem 0;max-width:46rem}
  label:has(input){display:flex;gap:.5rem;align-items:center}
  button{justify-self:start}
  select{max-width:100%;min-width:0}
  pre,code,p{overflow-wrap:anywhere;white-space:pre-wrap}
  ul{display:grid;gap:.6rem;padding-left:1.2rem}
  li{display:grid;gap:.3rem;justify-items:start}
</style>
