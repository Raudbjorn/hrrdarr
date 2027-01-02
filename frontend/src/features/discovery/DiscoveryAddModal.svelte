<script lang="ts">
  import { tick } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type {
    ApiPage,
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
    type DiscoveryActionResult,
  } from '../../lib/discovery-view';

  const tr = useTranslation();

  let {
    roots,
    rootsPage = null,
    loadingRoots = false,
    onLoadRoots,
    profiles,
    profilesPage = null,
    loadingProfiles = false,
    onLoadProfiles,
    tags,
    artworkAttempt = 0,
    saving = false,
    onconfirm,
    onrefresh,
  }: {
    roots: readonly RootFolder[];
    rootsPage?: ApiPage<RootFolder> | null;
    loadingRoots?: boolean;
    onLoadRoots?: (offset: number) => void | Promise<void>;
    profiles: readonly QualityProfileSummary[];
    profilesPage?: ApiPage<QualityProfileSummary> | null;
    loadingProfiles?: boolean;
    onLoadProfiles?: (offset: number) => void | Promise<void>;
    tags: readonly Tag[];
    artworkAttempt?: number;
    saving?: boolean;
    onconfirm: (movie: DiscoveryMovie, defaults: AddDefaults) => Promise<DiscoveryActionResult>;
    onrefresh?: () => void | Promise<void>;
  } = $props();

  let dialog: HTMLDialogElement;
  let heading = $state<HTMLHeadingElement>();
  let opener: HTMLElement | null = null;
  let movie = $state<DiscoveryMovie | null>(null);
  let root = $state<number | null>(null);
  let rootPathCache = $state<string | undefined>(undefined);
  let profile = $state<number | null>(null);
  let profileNameCache = $state<string | undefined>(undefined);
  let availability = $state<MinimumAvailability>('released');
  let monitored = $state(true);
  let searchOnAdd = $state(false);
  let tagIds = $state<number[]>([]);
  let localError = $state('');
  let invalidated = $state(false);

  const visibleRoot = $derived(roots.find(r => r.id === root));
  const visibleProfile = $derived(profiles.find(p => p.id === profile));
  const directory = $derived(visibleRoot?.path ?? rootPathCache);
  const profileName = $derived(visibleProfile?.name ?? profileNameCache);
  const ready = $derived(!!movie && root !== null && profile !== null && !!directory && !saving && !invalidated);

  function selectRoot(raw: string) {
    if (!raw) {
      root = null;
      rootPathCache = undefined;
      return;
    }
    const id = Number(raw);
    if (!Number.isSafeInteger(id)) return;
    root = id;
    const match = roots.find(r => r.id === id);
    if (match) rootPathCache = match.path;
  }

  function selectProfile(raw: string) {
    if (!raw) {
      profile = null;
      profileNameCache = undefined;
      return;
    }
    const id = Number(raw);
    if (!Number.isSafeInteger(id)) return;
    profile = id;
    const match = profiles.find(p => p.id === id);
    if (match) profileNameCache = match.name;
  }

  export async function open(target: DiscoveryMovie, initial: AddDefaults, trigger?: HTMLElement | null) {
    opener = trigger ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    movie = target;
    root = initial.root ?? roots[0]?.id ?? null;
    rootPathCache = initial.rootPath ?? roots.find(r => r.id === root)?.path;
    profile = initial.profile ?? profiles[0]?.id ?? null;
    profileNameCache = initial.profileName ?? profiles.find(p => p.id === profile)?.name;
    availability = initial.availability;
    monitored = initial.monitored;
    searchOnAdd = initial.search;
    tagIds = [...initial.tags];
    localError = '';
    invalidated = false;
    dialog.showModal();
    await tick();
    heading?.focus();
  }

  function close() {
    if (dialog.open) dialog.close();
  }

  function closeAndRefresh() {
    close();
    void onrefresh?.();
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!movie || !ready) return;
    localError = '';
    const res = await onconfirm(movie, {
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
    if (res.ok) {
      close();
    } else {
      localError = res.error;
      invalidated = res.invalidated;
    }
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
      <fieldset disabled={saving || invalidated}>
        <label>
          {tr('Root folder')}
          <select
            value={root === null ? '' : String(root)}
            required
            onchange={e => selectRoot(e.currentTarget.value)}
          >
            <option value="">{tr('Choose a root')}</option>
            {#if root !== null && !visibleRoot && rootPathCache}
              <option value={String(root)}>{rootPathCache}</option>
            {/if}
            {#each roots as item (item.id)}<option value={String(item.id)}>{item.path}</option>{/each}
          </select>
        </label>
        {#if rootsPage && rootsPage.total > rootsPage.limit && onLoadRoots}
          <div class="pager">
            <button type="button" disabled={loadingRoots || !rootsPage.offset} onclick={() => onLoadRoots(Math.max(0, rootsPage.offset - rootsPage.limit))}>{tr('Previous roots')}</button>
            <button type="button" disabled={loadingRoots || rootsPage.offset + rootsPage.limit >= rootsPage.total} onclick={() => onLoadRoots(rootsPage.offset + rootsPage.limit)}>{tr('Next roots')}</button>
          </div>
        {/if}
        <label>
          {tr('Quality profile')}
          <select
            value={profile === null ? '' : String(profile)}
            required
            onchange={e => selectProfile(e.currentTarget.value)}
          >
            <option value="">{tr('Choose a profile')}</option>
            {#if profile !== null && !visibleProfile && profileNameCache}
              <option value={String(profile)}>{profileNameCache}</option>
            {/if}
            {#each profiles as item (item.id)}<option value={String(item.id)}>{item.name}</option>{/each}
          </select>
        </label>
        {#if profilesPage && profilesPage.total > profilesPage.limit && onLoadProfiles}
          <div class="pager">
            <button type="button" disabled={loadingProfiles || !profilesPage.offset} onclick={() => onLoadProfiles(Math.max(0, profilesPage.offset - profilesPage.limit))}>{tr('Previous profiles')}</button>
            <button type="button" disabled={loadingProfiles || profilesPage.offset + profilesPage.limit >= profilesPage.total} onclick={() => onLoadProfiles(profilesPage.offset + profilesPage.limit)}>{tr('Next profiles')}</button>
          </div>
        {/if}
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
        {#if invalidated}
          <button type="button" class="primary" onclick={closeAndRefresh}>{tr('Close and refresh')}</button>
        {:else}
          <button type="submit" class="primary" disabled={!ready}>{saving ? tr('Adding…') : tr('Add movie')}</button>
        {/if}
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
  .pager { display: flex; gap: 0.5rem; flex-wrap: wrap; }
  .tag-group { display: flex; flex-wrap: wrap; gap: 0.5rem 0.9rem; border: 1px solid #cbd5de; padding: 0.6rem; border-radius: 4px; }
  .dest { margin: 0; font-size: 0.85rem; overflow-wrap: anywhere; }
  .dialog-actions { display: flex; justify-content: flex-end; gap: 0.6rem; margin-top: 1rem; }
  :global(html[data-theme='dark']) dialog {
    background: #192632;
    color: #e6eef5;
    border-color: #495d6f;
  }
</style>
