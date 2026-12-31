<script lang="ts">
  import { useTranslation } from './i18n';
  import { SETTINGS_INDEX_HASH, hashFor } from './routes';

  const tr = useTranslation();
  let { path }: { path: string } = $props();
</script>

<section role="alert" aria-labelledby="not-found-title">
  <h1 id="not-found-title">{tr("Page not found")}</h1>
  <p>{tr("No page exists at")} <code>{path}</code>.</p>
  <p><a href={hashFor('library')}>{tr("Go to Library")}</a> · <a href={SETTINGS_INDEX_HASH}>{tr("Go to Settings")}</a></p>
</section>
