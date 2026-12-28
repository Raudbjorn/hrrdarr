<script lang="ts">
  // One line that answers "do I have this movie, and in what quality?" before any other section.
  import { listMediaFiles, listQualityDefinitions } from './api';

  let { movieId, count, refreshVersion = 0 }: { movieId: number; count: number; refreshVersion?: number } = $props();
  const names = $derived.by(() => {
    void refreshVersion;
    return count > 0 ? qualities(movieId) : null;
  });
  async function qualities(id: number): Promise<string> {
    const [files, definitions] = await Promise.all([listMediaFiles('movies', id), listQualityDefinitions('movies')]);
    if (!files.ok || !files.data.items.length) return '';
    const title = (quality: number) => definitions.ok ? definitions.data.find(d => d.quality.id === quality)?.title : undefined;
    return files.data.items.map(file => file.quality ? title(file.quality.quality_id) ?? `Quality ${file.quality.quality_id}` : 'quality unknown').join(', ');
  }
</script>

<p class="file-status" data-fact="file-status">
  {#if names === null}<strong>No file yet</strong>
  {:else}<strong>In library</strong>{#await names then text}{#if text}{' · ' + text}{/if}{/await}{/if}
</p>
