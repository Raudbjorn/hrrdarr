<script lang="ts">
  import { useTranslation } from './i18n';
  import { onMount, untrack } from 'svelte';
  import type { CustomFormatChoice, LibraryItem, MediaDomain, MediaTarget, QualityDefinition, ReleaseTarget } from './api.generated';
  import TitlePicker from './TitlePicker.svelte';
  import { getLibrary, listSeasonEpisodes, listLanguages, listQualityDefinitions, type SearchGrabInput } from './api';

  const tr = useTranslation();

  let {
    domain,
    defaultTarget,
    matchedTarget,
    disabled = false,
    onsubmit,
    oncancel,
  }: {
    domain: MediaDomain;
    defaultTarget: MediaTarget;
    matchedTarget: ReleaseTarget | null;
    disabled?: boolean;
    onsubmit: (override: SearchGrabInput) => void;
    oncancel: () => void;
  } = $props();

  let qualities = $state<QualityDefinition[]>([]);
  let languages = $state<CustomFormatChoice[]>([]);
  let loading = $state(false);
  let loadError = $state('');
  let formError = $state('');

  let overrideTarget = $state(false);
  let enterIds = $state(false);
  let picked = $state<LibraryItem|null>(null);
  let season = $state<number|null>(null);
  let selectedEpisodes = $state<number[]>([]);
  const series = $derived(picked?.media_type==='tv' ? getLibrary('tv',picked.id) : null);
  const episodes = $derived(picked && season!==null ? listSeasonEpisodes(picked.id,season) : null);
  function pick(item:LibraryItem|null) {
    picked=item;
    season=null;
    selectedEpisodes=[];
    formError='';
  }
  let movieId = $state(untrack(() => defaultTarget.media_type === 'movie' ? String(defaultTarget.id) : ''));
  let seriesId = $state(untrack(() => matchedTarget?.media_type === 'tv' ? String(matchedTarget.series_id) : ''));
  let episodeIds = $state(untrack(() =>
    matchedTarget?.media_type === 'tv' && matchedTarget.episode_ids.length
      ? matchedTarget.episode_ids.join(', ')
      : defaultTarget.media_type === 'episode'
        ? String(defaultTarget.id)
        : '',
  ));
  let qualityId = $state('');
  let selectedLanguages = $state<number[]>([]);

  function positiveInt(raw: string): number | null {
    const trimmed = raw.trim();
    if (!/^[1-9]\d*$/.test(trimmed)) return null;
    const n = Number(trimmed);
    return Number.isSafeInteger(n) && n > 0 ? n : null;
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    formError = '';
    const input: SearchGrabInput = {};

    if (overrideTarget) {
      if (!enterIds) {
        if(!picked || picked.media_type!==domain || (domain==='tv' && !selectedEpisodes.length)){
          formError=domain==='tv'?'Choose a series and its episodes.':'Choose a movie.';
          return;
        }
        input.target=domain==='tv'
          ? {media_type:'tv',series_id:picked.id,episode_ids:selectedEpisodes}
          : {media_type:'movies',movie_id:picked.id};
      } else if (domain === 'movies') {
        const parsedMovie = positiveInt(movieId);
        if (parsedMovie === null) {
          formError = 'Enter a positive movie ID for the target override.';
          return;
        }
        input.target = { media_type: 'movies', movie_id: parsedMovie };
      } else {
        const parsedSeries = positiveInt(seriesId);
        if (parsedSeries === null) {
          formError = 'Enter a positive series ID for the TV target override.';
          return;
        }
        const parts = episodeIds.split(',').map(v => v.trim()).filter(Boolean);
        const parsedEpisodes = parts.map(positiveInt);
        if (!parsedEpisodes.length || parsedEpisodes.some(v => v === null)) {
          formError = 'Enter one or more positive episode IDs separated by commas.';
          return;
        }
        const unique = [...new Set(parsedEpisodes as number[])];
        input.target = { media_type: 'tv', series_id: parsedSeries, episode_ids: unique };
      }
    }

    if (qualityId !== '') {
      const parsedQuality = Number(qualityId);
      if (!Number.isSafeInteger(parsedQuality) || parsedQuality < 0) {
        formError = 'Choose a valid quality override.';
        return;
      }
      input.quality_id = parsedQuality;
    }

    if (selectedLanguages.length > 0) {
      input.languages = [...new Set(selectedLanguages)];
    }

    onsubmit(input);
  }

  onMount(() => {
    let alive = true;
    loading = true;
    void Promise.all([listQualityDefinitions(domain), listLanguages(domain)]).then(([q, l]) => {
      if (!alive) return;
      loading = false;
      if (q.ok) qualities = q.data;
      if (l.ok) languages = l.data.filter(item => item.value >= 0);
      const failed = [q, l].find(r => !r.ok);
      if (failed && !failed.ok) loadError = failed.error;
    });
    return () => { alive = false; };
  });
</script>

<form class="override-form" aria-label={tr("Override match and grab")} onsubmit={submit}>
  <h4>{tr("Override match")}</h4>
  <p>{tr("Override the matched target, quality or languages before sending this release to the download client. Leave a field unset to keep the parsed match.")}</p>
  {#if loading}<p role="status">{tr("Loading quality and language choices…")}</p>{/if}
  {#if loadError}<p role="alert">{tr("Some override choices could not be loaded:")} {tr(loadError)}</p>{/if}
  {#if formError}<p role="alert">{formError}</p>{/if}

  <fieldset {disabled}>
    <legend>{tr("Match override options")}</legend>
    <label class="check">
      <input type="checkbox" bind:checked={overrideTarget} />
      {tr("Override target (")}{domain === 'tv' ? 'series and episodes' : 'movie'})
    </label>
    {#if overrideTarget}
      <label class="check"><input type="checkbox" bind:checked={enterIds} />{tr('Enter IDs manually')}</label>
      {#if !enterIds}
        <TitlePicker domains={[domain]} chosen={picked?.title??''} onpick={pick} />
        {#if series}
          {#await series}
            <p role="status">{tr('Loading seasons…')}</p>
          {:then result}
            {#if !result.ok}<p role="alert">{result.error}</p>
            {:else if !result.data.seasons?.length}<p>{tr('No seasons available.')}</p>
            {:else}
              <label>{tr('Season')}
                <select bind:value={season} onchange={()=>selectedEpisodes=[]}>
                  <option value={null}>{tr('Choose a season')}</option>
                  {#each result.data.seasons as row}<option value={row.number}>{row.number===0?tr('Specials'):row.number}</option>{/each}
                </select>
              </label>
            {/if}
          {/await}
        {/if}
        {#if episodes}
          {#await episodes}
            <p role="status">{tr('Loading episodes…')}</p>
          {:then result}
            {#if !result.ok}<p role="alert">{result.error}</p>
            {:else}
              {#each result.data.items.filter(row=>row.series_id===picked?.id && row.season===season) as row (row.id)}
                <label class="check"><input type="checkbox" bind:group={selectedEpisodes} value={row.id}/>E{row.number} {row.title}</label>
              {:else}<p>{tr('No episodes in this season.')}</p>{/each}
              {#if result.data.total>result.data.items.length}<p>{tr('Use manual IDs for episodes outside this page.')}</p>{/if}
            {/if}
          {/await}
        {/if}
      {:else if domain === 'movies'}
        <label>{tr("Override movie ID")} <input inputmode="numeric" bind:value={movieId} required /></label>
      {:else}
        <label>{tr("Override series ID")} <input inputmode="numeric" bind:value={seriesId} required /></label>
        <label>{tr("Override episode IDs")} <input bind:value={episodeIds} placeholder={tr("e.g. 12 or 12, 13")} required /></label>
      {/if}
    {/if}

    <label>{tr("Override quality")}
      <select bind:value={qualityId}>
        <option value="">{tr("Keep parsed quality")}</option>
        {#each qualities as def (def.quality.id)}
          <option value={String(def.quality.id)}>{def.title}</option>
        {/each}
      </select>
    </label>

    {#if languages.length}
      <fieldset class="lang-choices">
        <legend>{tr("Override languages (leave unchecked to keep parsed)")}</legend>
        {#each languages as lang (lang.value)}
          <label class="check">
            <input type="checkbox" value={lang.value} bind:group={selectedLanguages} />
            {lang.label}
          </label>
        {/each}
      </fieldset>
    {/if}

    <div class="actions">
      <button type="submit" class="primary">{tr("Download with overrides")}</button>
      <button type="button" onclick={oncancel}>{tr("Cancel override")}</button>
    </div>
  </fieldset>
</form>

<style>
  .override-form { border: 1px solid #245ba8; background: #f6f9fd; padding: .85rem; margin-top: .6rem; display: grid; gap: .6rem; }
  .override-form h4 { margin: 0; }
  fieldset { border: 1px solid #cbd5de; padding: .7rem; display: grid; gap: .55rem; min-width: 0; }
  .lang-choices { display: grid; grid-template-columns: repeat(auto-fit, minmax(9rem, 1fr)); gap: .25rem .7rem; }
  .check { display: flex; align-items: center; gap: .45rem; }
  .actions { display: flex; flex-wrap: wrap; gap: .5rem; }
</style>
