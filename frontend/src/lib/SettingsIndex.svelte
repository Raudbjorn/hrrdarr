<script lang="ts">
  import { useTranslation } from './i18n';
  import { SETTINGS_SECTIONS, UNAVAILABLE_SECTIONS, hashFor } from './routes';

  const tr = useTranslation();
</script>

<section class="settings-index">
  <h1>{tr("Settings")}</h1>
  <p><a href={hashFor('setup')}>{tr("Run the setup wizard")}</a> <span>{tr("Folders, quality, download client and indexer in a few steps")}</span></p>
  <nav aria-label={tr("Settings sections")}>
    <ul>
      {#each SETTINGS_SECTIONS as section (section.view)}
        <li><a href={hashFor(section.view)}>{tr(section.label)}</a> <span>{tr(section.description)}</span></li>
      {/each}
    </ul>
  </nav>
  {#if UNAVAILABLE_SECTIONS.length}
  <h2>{tr("Not available in this build")}</h2>
  <ul aria-label={tr("Settings sections not available in this build")}>
    {#each UNAVAILABLE_SECTIONS as name (name)}<li>{name}</li>{/each}
  </ul>
  {/if}
</section>

<style>
  .settings-index ul{padding-left:1.25rem}.settings-index li{margin:.35rem 0}.settings-index span{color:var(--muted, #5b6e7c)}
</style>
