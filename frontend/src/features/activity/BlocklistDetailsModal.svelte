<script lang="ts">
  import { onMount } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import { formatBytes } from '../../lib/backup-view';
  import { formatInstant } from '../../lib/instant';
  import { libraryHash } from '../../lib/routes';
  import { blocklistOriginLabel, describeBlocklistQuality } from '../../lib/blocklist-options';
  import type { BlocklistEntry } from '../../lib/api.generated';
  import ActivityIcon from './ActivityIcon.svelte';

  const tr = useTranslation();

  let {
    entry,
    disabled = false,
    onremove,
    onclose,
  }: {
    entry: BlocklistEntry;
    disabled?: boolean;
    onremove: (entry: BlocklistEntry) => void;
    onclose: () => void;
  } = $props();

  let dialog: HTMLDialogElement;

  const targetId = $derived(entry.target.media_type === 'tv' ? entry.target.series_id : entry.target.movie_id);
  const protocolKind = $derived(entry.protocol === 'torrent' ? 'torrent' : entry.protocol === 'usenet' ? 'usenet' : 'unknown');
  const protocolLabel = $derived(entry.protocol === 'torrent' ? 'Torrent' : entry.protocol === 'usenet' ? 'Usenet' : entry.protocol === 'unknown' ? 'Unknown' : 'Not supplied');
  const languages = $derived(entry.language_names.join(', ') || 'Unknown');
  const formats = $derived(entry.custom_formats === null ? 'Unavailable' : entry.custom_formats.join(', ') || 'None');
  const dateLabel = (value: string | null) => (value === null ? 'Unknown' : formatInstant(value));

  onMount(() => {
    dialog.showModal();
  });
</script>

<dialog bind:this={dialog} class="blocklist-details-dialog" aria-labelledby="blocklist-details-title" {onclose}>
  <header class="modal-header">
    <div class="title-block">
      <div class="badges">
        <span class="badge tone-neutral">{entry.target.media_type === 'tv' ? tr('TV') : tr('Movies')}</span>
        <span class={`badge ${protocolKind === 'torrent' ? 'tone-info' : protocolKind === 'usenet' ? 'tone-success' : 'tone-neutral'}`}>
          <ActivityIcon name={protocolKind} size={14} />
          <span>{tr(protocolLabel)}</span>
        </span>
      </div>
      <h2 id="blocklist-details-title">{entry.source_title}</h2>
      <p class="subtitle">{tr(blocklistOriginLabel(entry))} · {dateLabel(entry.occurred_at)}</p>
    </div>
    <button type="button" onclick={() => dialog.close()}>{tr('Close')}</button>
  </header>

  <dl class="facts-list" aria-label={tr('Blocklist entry detail')}>
    <dt>{tr('Reason')}</dt>
    <dd>{tr(blocklistOriginLabel(entry))}</dd>
    {#if entry.failure}
      <dt>{tr('Skipped')}</dt>
      <dd>
        {entry.failure.scope === 'title'
          ? tr('Every release with this title')
          : entry.failure.scope === 'title_from_indexer'
            ? tr('Every release with this title from its indexer')
            : tr('This release from its indexer; the same title from another indexer is allowed')}
      </dd>
      <dt>{tr('Indexer')}</dt>
      <dd>{entry.failure.indexer ?? tr('Removed')}</dd>
    {/if}
    {#if 'source_id' in entry.id}
      <dt>{tr('Snapshot application')}</dt>
      <dd>{entry.id.application}</dd>
      <dt>{tr('Snapshot fingerprint')}</dt>
      <dd><code>{entry.id.fingerprint}</code></dd>
      <dt>{tr('Source record ID')}</dt>
      <dd>{entry.id.source_id}</dd>
    {/if}
    <dt>{tr('Library target')}</dt>
    <dd>
      <a href={libraryHash(entry.target.media_type, targetId)} onclick={() => dialog.close()}>{entry.library_title}</a>
      {#each entry.episode_titles as episodeTitle, idx (idx)}
        <small>{episodeTitle || tr('Untitled episode')}</small>
      {/each}
    </dd>
    <dt>{tr('Date')}</dt>
    <dd>{dateLabel(entry.occurred_at)}</dd>
    <dt>{tr('Published')}</dt>
    <dd>{dateLabel(entry.published_at)}</dd>
    <dt>{tr('Protocol')}</dt>
    <dd>{tr(protocolLabel)}</dd>
    <dt>{tr('Size')}</dt>
    <dd>
      {#if entry.size_bytes !== null}
        {formatBytes(entry.size_bytes)} <small>({entry.size_bytes} bytes)</small>
      {:else}
        {tr('Unknown')}
      {/if}
    </dd>
    <dt>{tr('Quality')}</dt>
    <dd>{describeBlocklistQuality(entry.quality)}</dd>
    <dt>{tr('Languages')}</dt>
    <dd>{languages}</dd>
    <dt>{tr('Custom formats')}</dt>
    <dd>{formats}</dd>
  </dl>

  <footer class="modal-footer">
    <button
      type="button"
      class="danger"
      {disabled}
      onclick={() => { dialog.close(); onremove(entry); }}
    >
      <ActivityIcon name="trash" size={14} />
      <span>{tr('Remove this entry')}</span>
    </button>
  </footer>
</dialog>

<style>
  .blocklist-details-dialog {
    width: min(44rem, 95vw);
    max-height: 90vh;
    border: 1px solid var(--line, #cbd5de);
    border-radius: .5rem;
    padding: 1.25rem;
    color: var(--ink, #15212b);
    background: var(--panel, #fff);
    overflow: auto;
  }
  .blocklist-details-dialog::backdrop { background: #10233588; }
  .modal-header {
    display: flex;
    justify-content: space-between;
    align-items: start;
    gap: 1rem;
    border-bottom: 1px solid var(--line, #dce3e9);
    padding-bottom: .75rem;
    margin-bottom: 1rem;
  }
  .title-block { display: grid; gap: .35rem; min-width: 0; }
  .title-block h2 { margin: 0; font-size: 1.15rem; overflow-wrap: anywhere; }
  .subtitle { margin: 0; color: var(--muted, #475569); font-size: .9rem; }
  .badges { display: flex; flex-wrap: wrap; gap: .4rem; }
  .badge {
    display: inline-flex;
    align-items: center;
    gap: .3rem;
    padding: .15rem .5rem;
    border-radius: 999px;
    border: 1px solid transparent;
    font-size: .8rem;
    font-weight: 600;
  }
  .tone-info { background: #e6f0fc; color: #13437f; border-color: #8cb5e8; }
  .tone-success { background: #e4f5ea; color: #11552c; border-color: #7fc79a; }
  .tone-neutral { background: #eef2f6; color: #33485a; border-color: #b4c3d0; }
  :global(html[data-theme="dark"]) .tone-info { background: #1c3554; color: #c4e0ff; border-color: #5d97d6; }
  :global(html[data-theme="dark"]) .tone-success { background: #153924; color: #b8f2ca; border-color: #58b67b; }
  :global(html[data-theme="dark"]) .tone-neutral { background: #243444; color: #d7e3ee; border-color: #6b8196; }
  .facts-list {
    display: grid;
    grid-template-columns: minmax(9rem, 13rem) minmax(0, 1fr);
    gap: .45rem .8rem;
    margin: 0 0 1rem;
  }
  .facts-list dt { font-weight: 600; color: var(--muted, #475569); }
  .facts-list dd { margin: 0; overflow-wrap: anywhere; }
  small { display: block; color: var(--muted, #475569); }
  code { font-size: .86em; overflow-wrap: anywhere; }
  .danger {
    display: inline-flex;
    align-items: center;
    gap: .35rem;
    color: var(--danger, #a12637);
  }
  .modal-footer {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: .6rem;
    padding-top: .75rem;
    border-top: 1px solid var(--line, #dce3e9);
  }
  @media (max-width: 600px) {
    .facts-list { grid-template-columns: 1fr; }
  }
</style>
