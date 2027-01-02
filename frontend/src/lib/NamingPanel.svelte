<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { confirmUnload } from './confirmation';
  import { onMount } from 'svelte';
  import type { ColonReplacement, MediaDomain, MovieNamingConfig, MovieNamingUpdate, TvNamingConfig, TvNamingUpdate, TvNamingExamples, MultiEpisodeNamingExample } from './api.generated';
  import { getTvNaming, updateTvNaming, getTvNamingExamples, getMovieNaming, updateMovieNaming, getMovieNamingExamples } from './api';

  const tr = useTranslation();
  let domain: MediaDomain = $state('tv');
  let config: TvNamingConfig | MovieNamingConfig | null = $state(null);
  let revision = $state(0);
  let renameEnabled = $state(false), replaceIllegal = $state(true), colonReplacement: ColonReplacement = $state('smart'), customColon = $state('');
  let standardEpisode = $state(''), dailyEpisode = $state(''), animeEpisode = $state(''), seriesFolder = $state(''), seasonFolder = $state(''), specialsFolder = $state(''), multiEpisodeStyle = $state('');
  let standardMovie = $state(''), movieFolder = $state('');
  let examples: Record<string, string | null> | null = $state(null);
  let multiExamples: MultiEpisodeNamingExample[] = $state([]);
  let previewLoading = $state(false), previewError = $state(''), previewSkipped = $state(false);
  let loading = $state(false), busy = $state(false), dirty = $state(false), conflict = $state(false), uncertain = $state(false);
  let error = $state(''), notice = $state('');
  let alive = true, loadVersion = 0, previewVersion = 0, previewTimer: ReturnType<typeof setTimeout> | undefined;

  function normalizeFormat(value: string): string | null { return value.trim() === '' ? null : value; }
  function normalizeCustom(value: string): string | null { return value === '' ? null : value; }

  function fillFromTv(item: TvNamingConfig) {
    revision = item.revision; renameEnabled = item.rename_enabled; replaceIllegal = item.replace_illegal_characters; colonReplacement = item.colon_replacement; customColon = item.custom_colon_replacement ?? '';
    standardEpisode = item.standard_episode_format ?? ''; dailyEpisode = item.daily_episode_format ?? ''; animeEpisode = item.anime_episode_format ?? '';
    seriesFolder = item.series_folder_format ?? ''; seasonFolder = item.season_folder_format ?? ''; specialsFolder = item.specials_folder_format ?? '';
    multiEpisodeStyle = item.multi_episode_style === null ? '' : String(item.multi_episode_style);
  }
  function fillFromMovie(item: MovieNamingConfig) {
    revision = item.revision; renameEnabled = item.rename_enabled; replaceIllegal = item.replace_illegal_characters; colonReplacement = item.colon_replacement; customColon = item.custom_colon_replacement ?? '';
    standardMovie = item.standard_movie_format ?? ''; movieFolder = item.movie_folder_format ?? '';
  }

  function buildTvUpdate(): TvNamingUpdate {
    return {
      revision, rename_enabled: renameEnabled, replace_illegal_characters: replaceIllegal, colon_replacement: colonReplacement,
      custom_colon_replacement: colonReplacement === 'custom' ? normalizeCustom(customColon) : null,
      standard_episode_format: normalizeFormat(standardEpisode), daily_episode_format: normalizeFormat(dailyEpisode), anime_episode_format: normalizeFormat(animeEpisode),
      series_folder_format: normalizeFormat(seriesFolder), season_folder_format: normalizeFormat(seasonFolder), specials_folder_format: normalizeFormat(specialsFolder),
      multi_episode_style: multiEpisodeStyle === '' ? null : Number(multiEpisodeStyle),
    };
  }
  function buildMovieUpdate(): MovieNamingUpdate {
    return {
      revision, rename_enabled: renameEnabled, replace_illegal_characters: replaceIllegal, colon_replacement: colonReplacement,
      custom_colon_replacement: colonReplacement === 'custom' ? normalizeCustom(customColon) : null,
      standard_movie_format: normalizeFormat(standardMovie), movie_folder_format: normalizeFormat(movieFolder),
    };
  }

  async function load() {
    const version = ++loadVersion, scope = domain;
    loading = true; error = ''; notice = ''; conflict = false; uncertain = false; config = null; examples = null; previewError = ''; previewSkipped = false; previewLoading = false;
    clearTimeout(previewTimer); ++previewVersion; multiExamples = [];
    const result = scope === 'tv' ? await getTvNaming() : await getMovieNaming();
    if (!alive || version !== loadVersion) return;
    loading = false;
    if (result.ok) {
      config = result.data;
      if (scope === 'tv') fillFromTv(result.data as TvNamingConfig); else fillFromMovie(result.data as MovieNamingConfig);
      dirty = false; schedulePreview();
    } else error = result.error;
  }
  async function changeDomain(next: MediaDomain) {
    if (busy || loading || domain === next) return;
    if ((dirty || uncertain) && !await confirmAction('Discard unsaved naming changes?')) return;
    dirty = false; domain = next; void load();
  }

  function schedulePreview() { clearTimeout(previewTimer); ++previewVersion; multiExamples = []; previewTimer = setTimeout(() => void loadPreview(), 400); }
  async function loadPreview() {
    const version = ++previewVersion, scope = domain;
    if (colonReplacement === 'custom' && normalizeCustom(customColon) === null) {
      previewSkipped = true; previewError = ''; previewLoading = false;
      return;
    }
    previewSkipped = false; previewLoading = true; previewError = '';
    const common = { rename_enabled: renameEnabled, replace_illegal_characters: replaceIllegal, colon_replacement: colonReplacement, ...(colonReplacement === 'custom' ? { custom_colon_replacement: customColon } : {}) };
    let result, blanked: string[];
    if (scope === 'tv') {
      const fields = {
        standard_episode_format: normalizeFormat(standardEpisode), daily_episode_format: normalizeFormat(dailyEpisode), anime_episode_format: normalizeFormat(animeEpisode),
        series_folder_format: normalizeFormat(seriesFolder), season_folder_format: normalizeFormat(seasonFolder), specials_folder_format: normalizeFormat(specialsFolder),
      };
      blanked = Object.entries(fields).filter(([, value]) => value === null).map(([key]) => key);
      result = await getTvNamingExamples({
        ...common,
        multi_episode_draft: true,
        ...(multiEpisodeStyle !== '' ? { multi_episode_style: Number(multiEpisodeStyle) } : {}),
        ...(fields.standard_episode_format !== null ? { standard_episode_format: fields.standard_episode_format } : {}),
        ...(fields.daily_episode_format !== null ? { daily_episode_format: fields.daily_episode_format } : {}),
        ...(fields.anime_episode_format !== null ? { anime_episode_format: fields.anime_episode_format } : {}),
        ...(fields.series_folder_format !== null ? { series_folder_format: fields.series_folder_format } : {}),
        ...(fields.season_folder_format !== null ? { season_folder_format: fields.season_folder_format } : {}),
        ...(fields.specials_folder_format !== null ? { specials_folder_format: fields.specials_folder_format } : {}),
      });
    } else {
      const fields = { standard_movie_format: normalizeFormat(standardMovie), movie_folder_format: normalizeFormat(movieFolder) };
      blanked = Object.entries(fields).filter(([, value]) => value === null).map(([key]) => key);
      result = await getMovieNamingExamples({
        ...common,
        ...(fields.standard_movie_format !== null ? { standard_movie_format: fields.standard_movie_format } : {}),
        ...(fields.movie_folder_format !== null ? { movie_folder_format: fields.movie_folder_format } : {}),
      });
    }
    if (!alive || version !== previewVersion || scope !== domain) return;
    previewLoading = false;
    if (result.ok) {
      let data: Record<string, string | null>;
      if (scope === 'tv') {
        const { multi_episode_examples, ...singleExamples } = result.data as TvNamingExamples;
        multiExamples = multi_episode_examples;
        data = singleExamples;
      } else {
        multiExamples = [];
        data = { ...result.data } as Record<string, string | null>;
      }
      for (const key of blanked) data[key] = null;
      examples = data;
    } else previewError = result.error;
  }

  async function save() {
    if (busy || conflict || uncertain) return;
    error = ''; notice = '';
    const version = loadVersion, scope = domain; busy = true;
    const result = scope === 'tv' ? await updateTvNaming(buildTvUpdate()) : await updateMovieNaming(buildMovieUpdate());
    if (!alive || version !== loadVersion || scope !== domain) return;
    busy = false;
    if (result.ok) {
      config = result.data;
      if (scope === 'tv') fillFromTv(result.data as TvNamingConfig); else fillFromMovie(result.data as MovieNamingConfig);
      dirty = false; notice = 'Naming settings saved.'; schedulePreview();
    } else {
      error = result.error; conflict = result.status === 409; uncertain = !result.status;
      if (uncertain) error += ' The response was lost or unreadable. Reload the saved naming settings before saving again; the change may have committed.';
    }
  }

  function previewLabel(key: string): string {
    if (!examples) return '';
    const value = examples[key];
    return value === null ? 'Not configured.' : `Example: ${value}`;
  }
  function previewStatus(): string {
    if (previewSkipped) return 'Enter a custom colon replacement value above to preview rendered examples.';
    if (previewLoading) return 'Updating preview…';
    if (previewError) return `Preview error: ${previewError}`;
    return '';
  }

  onMount(() => { alive = true; void load(); return () => { alive = false; ++loadVersion; ++previewVersion; clearTimeout(previewTimer); }; });
</script>
<svelte:window onbeforeunload={event => confirmUnload(event, dirty || busy || uncertain)} />

<section aria-labelledby="naming-heading" class="naming-panel">
  <div class="heading">
    <div><h1 id="naming-heading">{tr("Naming")}</h1><p>{tr("Configure destination filename and folder templates for TV and movies. Filename formats are used by the automated import path when renaming is enabled. Automatic imports place episodes in the season or specials folder when the series uses season folders and a folder format is set, and Rename applies the same folders; otherwise episodes stay in the series folder.")}</p></div>
    <nav aria-label={tr("Naming domain")}><button aria-pressed={domain === 'tv'} disabled={busy || loading} onclick={() => changeDomain('tv')}>{tr("TV")}</button><button aria-pressed={domain === 'movies'} disabled={busy || loading} onclick={() => changeDomain('movies')}>{tr("Movies")}</button></nav>
  </div>
  {#if error}<p class="error" role="alert">{tr(error)}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if loading}<p role="status">{tr("Loading naming settings…")}</p>{/if}
  {#if conflict || uncertain}
    <div class="conflict">
      <p>{conflict ? tr('Naming settings changed elsewhere since these were loaded. Reload before saving again.') : 'The previous save outcome is unknown; it may have committed.'}</p>
      <button disabled={busy} onclick={load}>{tr("Reload saved naming settings")}</button>
    </div>
  {/if}
  {#if config}
    {#if config.format_problems?.length}
      <div class="error" role="alert"><p>{tr("Some saved formats need to change before anything else here can be saved:")}</p>
        <ul>{#each config.format_problems as problem (problem.field)}<li>{problem.message}</li>{/each}</ul></div>
    {/if}
    <form onsubmit={(event) => { event.preventDefault(); void save(); }} oninput={() => { dirty = true; schedulePreview(); }} onchange={() => { dirty = true; schedulePreview(); }}>
      <fieldset disabled={busy || conflict || uncertain}><legend>{tr("Behavior")}</legend>
        <label class="check"><input type="checkbox" bind:checked={renameEnabled} />{tr("Rename on automated import")}</label>
        <p>{tr("Single-episode and movie examples render the configured template. Multi-episode examples retain the original filename when renaming is disabled.")}</p>
        <label class="check"><input type="checkbox" bind:checked={replaceIllegal} />{tr("Replace illegal filename characters")}</label>
        <label>{tr("Colon replacement")}<select bind:value={colonReplacement}>
          <option value="delete">{tr("Delete")}</option><option value="dash">{tr("Dash ( - )")}</option><option value="space_dash">{tr("Space + dash ( -)")}</option><option value="space_dash_space">{tr("Space + dash + space ( - )")}</option><option value="smart">{tr("Smart")}</option><option value="custom">{tr("Custom")}</option>
        </select></label>
        {#if colonReplacement === 'custom'}<label>{tr("Custom colon replacement text")}<input bind:value={customColon} maxlength="16" required placeholder={tr("e.g. ~")} /></label>{/if}
      </fieldset>

      <p class="preview-status" role="status" aria-live="polite">{previewStatus()}</p>

      {#if domain === 'tv'}
        <fieldset disabled={busy || conflict || uncertain}><legend>{tr("TV filename formats")}</legend>
          <label>{tr("Standard episode format")}<input bind:value={standardEpisode} maxlength="1024" aria-describedby="preview-standard_episode_format" placeholder="{'{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]'}" /></label>
          <p class="preview" id="preview-standard_episode_format">{previewLabel('standard_episode_format')}</p>
          <p class="muted">{tr("If it is empty, episodes that need it keep their original file names.")}</p>
          <label>{tr("Daily episode format")}<input bind:value={dailyEpisode} maxlength="1024" aria-describedby="preview-daily_episode_format" placeholder="{'{Series Title} - {Air-Date} - {Episode Title} [{Quality Title}]'}" /></label>
          <p class="preview" id="preview-daily_episode_format">{previewLabel('daily_episode_format')}</p>
          <p class="muted">{tr("Used for series of type Daily. If it is empty, or an episode has no air date for it, the standard format is used.")}</p>
          <label>{tr("Anime episode format")}<input bind:value={animeEpisode} maxlength="1024" aria-describedby="preview-anime_episode_format" placeholder="{'{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]'}" /></label>
          <p class="preview" id="preview-anime_episode_format">{previewLabel('anime_episode_format')}</p>
          <p class="muted">{tr("Used for series of type Anime. If it is empty, the standard format is used. Anime formats also accept")} {'{absolute:000}'} when complete absolute numbering is available.</p>
          <label>{tr("Multi-episode style")}<select bind:value={multiEpisodeStyle}><option value="">{tr("Not set")}</option><option value="0">{tr("Extend")}</option><option value="1">Duplicate</option><option value="2">{tr("Repeat")}</option><option value="3">{tr("Scene")}</option><option value="4">{tr("Range")}</option><option value="5">{tr("Prefixed range")}</option></select></label>
          <p class="muted">{tr("Choose how a filename represents several episodes. When renaming needs this setting, an unset style requires a choice before import.")}</p>
          {#if multiExamples.length && !previewLoading && !previewError && !previewSkipped}
            <div aria-labelledby="multi-episode-examples-heading" aria-live="polite">
              <h2 id="multi-episode-examples-heading">{tr("Multi-episode examples")}</h2>
              <dl class="multi-examples">
                {#each multiExamples as example}
                  <dt>{example.field === 'standard_episode_format' ? tr('Standard') : example.field === 'daily_episode_format' ? tr('Daily') : 'Anime'} — {example.contiguous ? 'consecutive' : 'nonconsecutive'} {tr("episodes")} {example.episodes.join(', ')}</dt>
                  <dd>
                    {#if example.status === 'rendered'}{example.filename}
                    {:else if example.status === 'preserved'}{tr("Original filename retained:")} {example.filename}
                    {:else if example.status === 'needs_policy'}{tr("Choose a multi-episode style to preview this filename.")}
                    {:else}{tr("Cannot render this example")}{example.reason ? `: ${example.reason.replaceAll('_', ' ')}` : '.'}{/if}
                  </dd>
                {/each}
              </dl>
            </div>
          {/if}
        </fieldset>
        <fieldset disabled={busy || conflict || uncertain}><legend>{tr("TV folder formats")}</legend>
          <p class="muted">{tr("Series folder formats are used when adding or moving series and previewing folders. Season and specials folder formats are applied by both automated imports and Rename when the series uses season folders.")}</p>
          <label>Series folder format<input bind:value={seriesFolder} maxlength="1024" aria-describedby="preview-series_folder_format" placeholder="{'{Series Title}'}" /></label>
          <p class="preview" id="preview-series_folder_format">{previewLabel('series_folder_format')}</p>
          <label>{tr("Season folder format")}<input bind:value={seasonFolder} maxlength="1024" aria-describedby="preview-season_folder_format" placeholder="{'Season {season:00}'}" /></label>
          <p class="preview" id="preview-season_folder_format">{previewLabel('season_folder_format')}</p>
          <label>{tr("Specials folder format")}<input bind:value={specialsFolder} maxlength="1024" aria-describedby="preview-specials_folder_format" placeholder={tr("Specials")} /></label>
          <p class="preview" id="preview-specials_folder_format">{previewLabel('specials_folder_format')}</p>
        </fieldset>
      {:else}
        <fieldset disabled={busy || conflict || uncertain}><legend>{tr("Movie filename format")}</legend>
          <label>{tr("Standard movie format")}<input bind:value={standardMovie} maxlength="1024" aria-describedby="preview-standard_movie_format" placeholder="{'{Movie Title} ({Release Year}) {Edition Tags} [{Quality Title}]'}" /></label>
          <p class="preview" id="preview-standard_movie_format">{previewLabel('standard_movie_format')}</p>
          <p class="muted">{tr("If it is empty, movies keep their original file names.")}</p>
        </fieldset>
        <fieldset disabled={busy || conflict || uncertain}><legend>{tr("Movie folder format")}</legend>
          <p class="muted">{tr("Movie folder formats are used when adding new movies, creating library folders, and previewing folder moves.")}</p>
          <label>{tr("Movie folder format")}<input bind:value={movieFolder} maxlength="1024" aria-describedby="preview-movie_folder_format" placeholder="{'{Movie Title} ({Release Year})'}" /></label>
          <p class="preview" id="preview-movie_folder_format">{previewLabel('movie_folder_format')}</p>
        </fieldset>
      {/if}
      <button aria-keyshortcuts="Control+s Meta+s" class="primary" disabled={busy || conflict || uncertain || !dirty}>{tr("Save naming settings")}</button>
    </form>
  {:else if !loading && !error}
    <p>{tr("No naming settings loaded.")}</p>
  {/if}

  <details class="token-reference">
    <summary>{tr("Naming token reference")}</summary>
    <h2>{tr("TV tokens")}</h2>
    <p><code>{'{Series Title}'}</code>, <code>{'{Series Year}'}</code>, <code>{'{Series TitleFirstCharacter}'}</code>, <code>{'{TvdbId}'}</code>, <code>{'{ImdbId}'}</code>, <code>{'{season:00}'}</code>, <code>{'{episode:00}'}</code>, <code>{'{Season Title}'}</code>, <code>{'{Season CleanTitle}'}</code>, <code>{'{Episode Title}'}</code>, <code>{'{Episode CleanTitle}'}</code>, <code>{'{Air-Date}'}</code>{tr(". Anime filename formats also accept")} <code>{'{absolute:000}'}</code>{tr(". The zeros set how many digits a number has;")} <code>{'{season}'}</code> {tr("does not pad.")}</p>
    <h2>{tr("Movie tokens")}</h2>
    <p><code>{'{Movie Title}'}</code>, <code>{'{Release Year}'}</code>, <code>{'{Movie TitleFirstCharacter}'}</code>, <code>{'{TmdbId}'}</code>, <code>{'{ImdbId}'}</code>, <code>{'{Edition Tags}'}</code>.</p>
    <p>{tr("Use")} <code>{'{Movie Title:DE}'}</code> {tr("for German, or replace DE with another language code. If no translation is saved, the movie title is used.")}</p>
    <p><code>{'{Movie OriginalTitle}'}</code> {tr("is the original movie title, not the release name.")} <code>{'{Movie CleanOriginalTitle}'}</code> {tr("drops punctuation.")} <code>{'{Movie Collection}'}</code>, <code>{'{Movie CleanCollection}'}</code>, <code>{'{Movie CollectionThe}'}</code>, <code>{'{Movie CleanCollectionThe}'}</code> {tr("and")} <code>{'{Movie Certification}'}</code> {tr("also work in folders. Missing catalog details are left out.")}</p>
    <h2>{tr("File tokens, for filenames of both")}</h2>
    <p><code>{'{Quality Full}'}</code>, <code>{'{Quality Title}'}</code>, <code>{'{Quality Proper}'}</code>, <code>{'{Quality Real}'}</code>, <code>{'{Release Group}'}</code>, <code>{'{Release Hash}'}</code>, <code>{'{Original Title}'}</code>, <code>{'{Custom Formats}'}</code>, <code>{'{Custom Format:A}'}</code>.</p>
    <h2>{tr("Media tokens, for filenames of both")}</h2>
    <p><code>{'{MediaInfo VideoCodec}'}</code>, <code>{'{MediaInfo VideoBitDepth}'}</code>, <code>{'{MediaInfo VideoDynamicRange}'}</code>, <code>{'{MediaInfo VideoDynamicRangeType}'}</code>, <code>{'{MediaInfo AudioCodec}'}</code>, <code>{'{MediaInfo AudioChannels}'}</code>, <code>{'{MediaInfo AudioLanguages}'}</code>, <code>{'{MediaInfo AudioLanguagesAll}'}</code>, <code>{'{MediaInfo SubtitleLanguages}'}</code>, <code>{'{MediaInfo Simple}'}</code>, <code>{'{MediaInfo Full}'}</code>{tr(". Movies also accept")} <code>{'{MediaInfo 3D}'}</code>{tr(". They are empty for files that were never measured.")}</p>
    <p><code>{'{MediaInfo AudioLanguages:EN+DE}'}</code> {tr("writes only these languages,")} <code>{'{MediaInfo AudioLanguages:-DE}'}</code> {tr("leaves one out, and")} <code>{'{MediaInfo AudioLanguages:EN+}'}</code> {tr("writes")} <code>--</code> {tr("for the rest. English is left out when it is the only audio language;")} <code>{'{MediaInfo AudioLanguagesAll}'}</code> {tr("always writes it.")}</p>
    <h2>{tr("Variants")}</h2>
    <p>{tr("Titles can be written as")} <code>{'{Movie CleanTitle}'}</code> {tr("(no punctuation),")} <code>{'{Movie TitleThe}'}</code> (<code>Title, The</code>), <code>{'{Movie TitleYear}'}</code> {tr("and")} <code>{'{Movie TitleWithoutYear}'}</code>{tr(", or combined as")} <code>{'{Movie CleanTitleTheYear}'}</code>{tr(". The same works for series.")}</p>
    <p><code>{'{Series.Title}'}</code> {tr("writes dots for spaces,")} <code>{'{series_title}'}</code> {tr("lowercase and")} <code>{'{SERIES TITLE}'}</code> {tr("uppercase.")} <code>{'{Episode Title:30}'}</code> {tr("keeps at most 30 bytes;")} <code>{'{Episode Title:-30}'}</code> {tr("keeps the end.")}</p>
    <p>{tr("Text inside the braces appears only when there is a value:")} <code>{'{-Release Group}'}</code>, <code>{'{[Quality Full]}'}</code>. <code>{'{imdb-{ImdbId}}'}</code> {tr("keeps its outer braces, as media servers expect.")}</p>
    <p>{tr("Custom formats include matching names marked for renaming, regardless of score. Use")} {'{Custom Formats:A,B}'} {tr("to include exact names or")} {'{Custom Formats:-A,B}'} {tr("to exclude them.")} {'{[Custom Formats]}'} {tr("adds brackets only when matches exist.")} {'{CUSTOM.FORMATS}'} {tr("uses uppercase names and dots. Examples use the sample names Surround Sound and x265.")}</p>
    <h2>{tr("Allowed tokens per field")}</h2>
    <table>
      <thead><tr><th scope="col">{tr("Field")}</th><th scope="col">{tr("Allowed tokens")}</th></tr></thead>
      <tbody>
        <tr><td>{tr("Standard / daily / anime episode format")}</td><td>TV, file and media tokens</td></tr>
        <tr><td>Series folder format</td><td>{tr("Series title, year and ID tokens")}</td></tr>
        <tr><td>{tr("Season / specials folder format")}</td><td>{tr("The same, and")} <code>{'{season:00}'}</code></td></tr>
        <tr><td>{tr("Standard movie format")}</td><td>{tr("Movie, file and media tokens")}</td></tr>
        <tr><td>{tr("Movie folder format")}</td><td>{tr("Movie tokens")}</td></tr>
      </tbody>
    </table>
    <p class="muted">{tr("An unrecognized token, a token from the other domain or a token not allowed in a given field is rejected with the offending text named in the error.")}</p>
  </details>
</section>
<style>
  .heading{display:flex;justify-content:space-between;align-items:start;gap:1rem;flex-wrap:wrap}
  .conflict{border-left:3px solid #a12637;padding:.8rem;background:#fff0f2;margin:1rem 0}
  .conflict button{margin-top:.5rem}
  .preview{margin:0 0 .8rem;font-size:.85rem;color:var(--link, #245ba8);min-height:1.2em}
  .preview-status{font-size:.85rem;color:var(--muted, #596b7b);min-height:1.2em}
  .multi-examples dt{font-weight:600;margin-top:.6rem;font-size:.85rem}
  .multi-examples dd{margin:.2rem 0 .8rem;overflow-wrap:anywhere;font-size:.85rem}
  .muted{font-size:.85rem;color:var(--muted, #596b7b)}
  .token-reference{margin-top:2rem;background:#fff;border:1px solid #cbd5de;padding:1rem}
  .token-reference summary{cursor:pointer;font-weight:600}
  .token-reference h2{font-size:.95rem;margin:1rem 0 .3rem}
  .token-reference table{border-collapse:collapse;width:100%;margin-top:.5rem}
  .token-reference th,.token-reference td{text-align:left;padding:.4rem .6rem;border-bottom:1px solid #dce3e9;font-size:.85rem;vertical-align:top}
</style>
