<script lang="ts">
  import { onMount } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type { ExtraFile } from '../../lib/api.generated';
  import { listExtraFiles, listMediaFiles, type MediaFileResource } from '../../lib/api';

  const tr = useTranslation();

  let { movieId, title, refreshVersion = 0 }: {
    movieId: number;
    title: string;
    refreshVersion?: number;
  } = $props();

  type ExtraRow = { fileId: number; filePath: string; extra: ExtraFile };

  const kindLabels = { subtitle: 'Subtitle', metadata: 'Metadata', other: 'Other' } as const;
  let loading = $state(true);
  let error = $state('');
  let movieFileCount = $state(0);
  let rows = $state<ExtraRow[]>([]);
  let alive = true;
  let generation = 0;

  async function load() {
    const captured = movieId;
    const version = ++generation;
    loading = true;
    error = '';
    const files: MediaFileResource[] = [];
    for (let offset = 0; offset < 250; ) {
      const page = await listMediaFiles('movies', captured, offset);
      if (!alive || version !== generation || captured !== movieId) return;
      if (!page.ok) {
        loading = false;
        error = page.error;
        return;
      }
      files.push(...page.data.items);
      if (!page.data.items.length || files.length >= page.data.total) break;
      offset += page.data.items.length;
    }
    movieFileCount = files.length;
    if (!files.length) {
      rows = [];
      loading = false;
      return;
    }
    const results = await Promise.all(
      files.map(async file => ({ file, res: await listExtraFiles('movies', captured, file.id) })),
    );
    if (!alive || version !== generation || captured !== movieId) return;
    loading = false;
    const errors = results.flatMap(entry => (entry.res.ok ? [] : [entry.res.error]));
    if (errors.length) {
      error = errors.join(' ');
      return;
    }
    const collected: ExtraRow[] = [];
    for (const entry of results) {
      if (!entry.res.ok) continue;
      const label = entry.file.relative_path ?? entry.file.path;
      for (const extra of entry.res.data.items) {
        collected.push({ fileId: entry.file.id, filePath: label, extra });
      }
    }
    rows = collected;
  }

  $effect(() => {
    void movieId;
    void refreshVersion;
    void load();
  });

  onMount(() => () => {
    alive = false;
    ++generation;
  });
</script>

<section class="movie-extra-files" aria-label={tr('Extra files for {0}', { 0: title })} aria-busy={loading}>
  <div class="bar">
    <h2>{tr('Extra files')}</h2>
    <button type="button" disabled={loading} onclick={() => void load()}>{tr('Refresh extra files')}</button>
  </div>
  {#if loading}
    <p role="status">{tr('Checking for companion files…')}</p>
  {:else if error}
    <p role="alert" class="error">{error}</p>
    <button type="button" onclick={() => void load()}>{tr('Retry extra files')}</button>
  {:else if movieFileCount === 0}
    <p>{tr('No movie files imported yet, so no companion extra files are tracked.')}</p>
  {:else if !rows.length}
    <p>{tr('No matching companion files found.')}</p>
  {:else}
    <div class="scroll">
      <table>
        <thead>
          <tr>
            <th scope="col">{tr('Relative path')}</th>
            <th scope="col">{tr('Type')}</th>
            <th scope="col">{tr('Extension')}</th>
            <th scope="col">{tr('Languages')}</th>
            <th scope="col">{tr('Size')}</th>
          </tr>
        </thead>
        <tbody>
          {#each rows as row (`${row.fileId}:${row.extra.relative_path}`)}
            <tr>
              <td class="path">{row.extra.relative_path}</td>
              <td><strong>{kindLabels[row.extra.kind]}</strong></td>
              <td>{row.extra.extension}</td>
              <td>{row.extra.language_tags.length ? row.extra.language_tags.join(', ') : tr('Unknown')}</td>
              <td>{row.extra.size === null ? tr('Unknown') : `${row.extra.size.toLocaleString()} ${tr('bytes')}`}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</section>

<style>
  .movie-extra-files { margin-block: 1rem; overflow-wrap: anywhere; }
  .bar { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: .6rem; }
  .scroll { overflow-x: auto; }
  table { width: 100%; border-collapse: collapse; text-align: left; }
  th, td { padding: .55rem; border-bottom: 1px solid #cbd5de; vertical-align: top; }
  .path { overflow-wrap: anywhere; }
</style>
