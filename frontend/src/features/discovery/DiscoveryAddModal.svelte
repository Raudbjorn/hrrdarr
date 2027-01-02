<script lang="ts">
  import { tick } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type {
    DiscoveryMovie,
    MinimumAvailability,
    QualityProfileSummary,
    RootFolder,
    Tag,
  } from '../../lib/api.generated';
  import ArtworkImage from '../../lib/ArtworkImage.svelte';
  import { thumbnailPath } from '../../lib/artwork';
  import {
    AVAILABILITY_LABELS,
    formatDiscoveryDate,
    formatDiscoveryRating,
    posterPath,
    type AddDefaults,
  } from '../../lib/discovery-view';

  const tr = useTranslation();

  let {
    roots,
    profiles,
    tags,
    artworkAttempt = 0,
    saving = false,
    onconfirm,
  }: {
    roots: readonly RootFolder[];
    profiles: readonly QualityProfileSummary[];
    tags: readonly Tag[];
    artworkAttempt?: number;
    saving?: boolean;
    onconfirm: (movie: DiscoveryMovie, defaults: AddDefaults) => Promise<boolean>;
  } = $props();

  let dialog: HTMLDialogElement;
  let heading = $state<HTMLHeadingElement>();
  let opener: HTMLElement | null = null;
  let movie = $state<DiscoveryMovie | null>(null);
  let root = $state<number | null>(null);
  let profile = $state<number | null>(null);
  let availability = $state<MinimumAvailability>('released');
  let monitored = $state(true);
  let searchOnAdd = $state(false);
  let tagIds = $state<number[]>([]);
  let localError = $state('');

  const directory = $derived(roots.find(r => r.id === root)?.path);
  const profileName = $derived(profiles.find(p => p.id === profile)?.name);
  const ready = $derived(!!movie && root !== null && profile !== null && !!directory && !saving);

  export async function open(target: DiscoveryMovie, initial: AddDefaults, trigger?: HTMLElement | null) {
    opener = trigger ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    movie = target;
    root = initial.root ?? roots[0]?.id ?? null;
    profile = initial.profile ?? profiles[0]?.id ?? null;
    availability = initial.availability;
    monitored = initial.monitored;
    searchOnAdd = initial.search;
    tagIds = [...initial.tags];
    localError = '';
    dialog.showModal();
    await tick();
    heading?.focus();
  }

  function close() {
    if (dialog.open) dialog.close();
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!movie || !ready) return;
    localError = '';
    const ok = await onconfirm(movie, {
      root,
      rootPath: directory,
      profile,
      profileName,
      monitored,
      availability,
      tags: tagIds,
      tagLabels: new Map(tags.map(t => [t.id, t.label])),
      search: monitored && searchOnAdd,
    });
    if (ok) close();
    else localError = tr('Could not add movie. Review the error above and try again.');
  }
</script>

<dialog
  bind:this={dialog}
  aria-labelledby="quick-add-heading"
  oncancel={event => { if (saving) event.preventDefault(); }}
  onclose={() => { opener?.focus(); opener = null; }}
>
  {#if movie}
    <h2 id="quick-add-heading" tabindex="-1" bind:this={heading}>
      {tr('Add movie')}: {movie.title}{movie.year ? ` (${movie.year})` : ''}
    </h2>
    <div class="summary">
      <span class="poster">
        <ArtworkImage path={thumbnailPath(posterPath(movie.tmdb_id))} attempt={artworkAttempt} alt="" fallback="No poster" />
      </span>
      <div class="facts">
        <p class="meta">
          TMDB {movie.tmdb_id}
          {#if movie.runtime} · {movie.runtime} {tr('min')}{/if}
          {#if movie.rating !== undefined && movie.rating !== null} · {tr('Rating')} {formatDiscoveryRating(movie.rating)}{/if}
          {#if movie.in_cinemas} · {tr('In cinemas')} {formatDiscoveryDate(movie.in_cinemas)}{/if}
        </p>
        {#if movie.overview}<p class="overview">{movie.overview}</p>{/if}
      </div>
    </div>

    <form onsubmit={submit}>
      <fieldset disabled={saving}>
        <label>
          {tr('Root folder')}
          <select bind:value={root} required>
            <option value={null}>{tr('Choose a root')}</option>
            {#each roots as item (item.id)}<option value={item.id}>{item.path}</option>{/each}
          </select>
        </label>
        <label>
          {tr('Quality profile')}
          <select bind:value={profile} required>
            <option value={null}>{tr('Choose a profile')}</option>
            {#each profiles as item (item.id)}<option value={item.id}>{item.name}</option>{/each}
          </select>
        </label>
        <label>
          {tr('Minimum availability')}
          <select bind:value={availability}>
            {#each Object.entries(AVAILABILITY_LABELS) as [value, label]}
              <option {value}>{tr(label)}</option>
            {/each}
          </select>
        </label>
        <label><input type="checkbox" bind:checked={monitored} /> {tr('Monitor movie')}</label>
        <label><input type="checkbox" bind:checked={searchOnAdd} disabled={!monitored} /> {tr('Search on add')}</label>
        {#if tags.length}
          <fieldset class="tag-group">
            <legend>{tr('Tags')}</legend>
            {#each tags as tag (tag.id)}
              <label><input type="checkbox" value={tag.id} bind:group={tagIds} /> {tag.label}</label>
            {/each}
          </fieldset>
        {/if}
        {#if directory}
          <p class="dest">{tr('Destination path')}: <code>{directory.replace(/\/$/, '')}/{movie.folder}</code></p>
        {/if}
      </fieldset>
      {#if localError}<p role="alert">{localError}</p>{/if}
      <div class="dialog-actions">
        <button type="button" disabled={saving} onclick={close}>{tr('Cancel')}</button>
        <button type="submit" class="primary" disabled={!ready}>{saving ? tr('Adding…') : tr('Add movie')}</button>
      </div>
    </form>
  {/if}
</dialog>

<style>
  dialog {
    width: min(36rem, 94vw);
    max-height: 88vh;
    overflow: auto;
    padding: 1.25rem;
    border: 1px solid #cbd5de;
    border-radius: 0.5rem;
    background: #fff;
    color: #243746;
  }
  dialog::backdrop { background: rgba(16, 35, 53, 0.55); }
  h2 { margin: 0 0 0.75rem; }
  .summary { display: flex; gap: 0.85rem; align-items: flex-start; margin-bottom: 0.75rem; }
  .poster { display: block; width: 4rem; height: 6rem; flex: none; border-radius: 4px; overflow: hidden; background: #e4ebf1; }
  .facts { min-width: 0; }
  .meta { margin: 0 0 0.35rem; font-size: 0.85rem; color: var(--muted, #485f72); }
  .overview { margin: 0; font-size: 0.88rem; }
  form { max-width: none; margin: 0.5rem 0 0; }
  fieldset { display: grid; gap: 0.65rem; border: none; padding: 0; margin: 0; }
  .tag-group { display: flex; flex-wrap: wrap; gap: 0.5rem 0.9rem; border: 1px solid #cbd5de; padding: 0.6rem; border-radius: 4px; }
  .dest { margin: 0; font-size: 0.85rem; overflow-wrap: anywhere; }
  .dialog-actions { display: flex; justify-content: flex-end; gap: 0.6rem; margin-top: 1rem; }
  :global(html[data-theme='dark']) dialog {
    background: #192632;
    color: #e6eef5;
    border-color: #495d6f;
  }
</style>
