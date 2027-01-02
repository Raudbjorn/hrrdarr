<script lang="ts">
  import { tick } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type { DiscoveryMovie } from '../../lib/api.generated';
  import ArtworkImage from '../../lib/ArtworkImage.svelte';
  import { thumbnailPath } from '../../lib/artwork';
  import { posterPath, type DiscoveryActionResult } from '../../lib/discovery-view';

  const tr = useTranslation();

  let {
    artworkAttempt = 0,
    saving = false,
    onconfirm,
    onrefresh,
  }: {
    artworkAttempt?: number;
    saving?: boolean;
    onconfirm: (movie: DiscoveryMovie) => Promise<DiscoveryActionResult>;
    onrefresh?: () => void | Promise<void>;
  } = $props();

  let dialog: HTMLDialogElement;
  let heading = $state<HTMLHeadingElement>();
  let opener: HTMLElement | null = null;
  let movie = $state<DiscoveryMovie | null>(null);
  let localError = $state('');
  let invalidated = $state(false);

  export async function open(target: DiscoveryMovie, trigger?: HTMLElement | null) {
    opener = trigger ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    movie = target;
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

  async function confirm() {
    if (!movie || saving || invalidated) return;
    localError = '';
    const res = await onconfirm(movie);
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
  aria-labelledby="exclude-movie-heading"
  oncancel={event => { if (saving) event.preventDefault(); }}
  onclose={() => { opener?.focus(); opener = null; }}
>
  {#if movie}
    <h2 id="exclude-movie-heading" tabindex="-1" bind:this={heading}>
      {tr('Exclude movie')}
    </h2>
    <div class="summary">
      <span class="poster">
        <ArtworkImage path={thumbnailPath(posterPath(movie.tmdb_id))} attempt={artworkAttempt} alt="" fallback="No poster" />
      </span>
      <div>
        <p class="title"><strong>{movie.title}</strong>{movie.year ? ` (${movie.year})` : ''}</p>
        <p class="meta">TMDB {movie.tmdb_id}</p>
        <p>{tr('Excluding this movie hides it from Discover and prevents movie import lists from adding it automatically.')}</p>
      </div>
    </div>
    {#if localError}<p role="alert">{localError}</p>{/if}
    <div class="dialog-actions">
      <button type="button" disabled={saving} onclick={close}>{tr('Cancel')}</button>
      {#if invalidated}
        <button type="button" class="primary" onclick={closeAndRefresh}>{tr('Close and refresh')}</button>
      {:else}
        <button type="button" class="primary" disabled={saving} onclick={confirm}>
          {saving ? tr('Excluding…') : tr('Exclude movie')}
        </button>
      {/if}
    </div>
  {/if}
</dialog>

<style>
  dialog {
    width: min(30rem, 92vw);
    padding: 1.25rem;
    border: 1px solid #cbd5de;
    border-radius: 0.5rem;
    background: #fff;
    color: #243746;
  }
  dialog::backdrop { background: rgba(16, 35, 53, 0.55); }
  h2 { margin: 0 0 0.75rem; }
  .summary { display: flex; gap: 0.85rem; align-items: flex-start; }
  .poster { display: block; width: 3.5rem; height: 5.25rem; flex: none; border-radius: 4px; overflow: hidden; background: #e4ebf1; }
  .title { margin: 0 0 0.25rem; }
  .meta { margin: 0 0 0.5rem; font-size: 0.85rem; color: var(--muted, #485f72); }
  .dialog-actions { display: flex; justify-content: flex-end; gap: 0.6rem; margin-top: 1rem; }
  :global(html[data-theme='dark']) dialog {
    background: #192632;
    color: #e6eef5;
    border-color: #495d6f;
  }
</style>
