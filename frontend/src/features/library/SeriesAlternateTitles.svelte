<script lang="ts">
  import { useTranslation } from '../../lib/i18n';
  import type { SeriesAlternateTitle } from '../../lib/api.generated';

  const tr = useTranslation();

  let { titles, inverted = false }: { titles: readonly SeriesAlternateTitle[]; inverted?: boolean } = $props();
  let expanded = $state(false);

  function seasonBadge(sceneSeason: number | null | undefined): string | null {
    if (sceneSeason === null || sceneSeason === undefined || sceneSeason < 0) return null;
    return sceneSeason === 0 ? tr('Specials') : `Season ${sceneSeason}`;
  }
</script>

{#if titles.length}
  <div class="alt-titles" class:inverted>
    {#if titles.length === 1}
      {@const only = titles[0]}
      {@const badge = seasonBadge(only.scene_season)}
      <p class="alt-inline">
        <span class="alt-label">{tr('Alternate title:')}</span>
        <span>{only.title}</span>
        {#if badge}<span class="alt-badge">{badge}</span>{/if}
        <span class="alt-badge">{only.source}</span>
      </p>
    {:else}
      <div class="alt-summary">
        <span class="alt-label">{tr('Alternate titles:')}</span>
        <span class="alt-primary">{titles[0].title}</span>
        <button
          type="button"
          class="alt-toggle"
          aria-expanded={expanded}
          aria-controls="series-alternate-titles-list"
          onclick={() => { expanded = !expanded; }}
        >
          {expanded
            ? tr('Hide alternate titles')
            : tr('Show all {0} alternate titles', { 0: titles.length })}
        </button>
      </div>
      {#if expanded}
        <ul id="series-alternate-titles-list" class="alt-list" aria-label={tr('Series alternate titles')}>
          {#each titles as item (`${item.title}:${item.scene_season ?? ''}:${item.source}`)}
            {@const badge = seasonBadge(item.scene_season)}
            <li>
              <span class="alt-title">{item.title}</span>
              {#if badge}<span class="alt-badge">{badge}</span>{/if}
              <span class="alt-badge">{item.source}</span>
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  </div>
{/if}

<style>
  .alt-titles { margin-top: .4rem; font-size: .88rem; }
  .alt-inline, .alt-summary { display: flex; flex-wrap: wrap; align-items: center; gap: .35rem .5rem; margin: 0; }
  .alt-label { font-weight: 600; }
  .alt-toggle { padding: .2rem .55rem; font-size: .8rem; min-height: 1.85rem; }
  .alt-list {
    list-style: none;
    padding: .5rem .75rem;
    margin: .4rem 0 0;
    border-radius: 4px;
    border: 1px solid #cbd5de;
    background: #f5f8fb;
    display: grid;
    gap: .3rem;
  }
  .alt-list li { display: flex; flex-wrap: wrap; align-items: center; gap: .35rem; }
  .alt-badge {
    font-size: .75rem;
    padding: .05rem .4rem;
    border-radius: 999px;
    border: 1px solid #8ea3b5;
    background: #e7eef6;
    color: #1f3649;
  }
  .inverted .alt-label { color: var(--hero-muted, #d6e4f0); }
  .inverted .alt-toggle { background: #1e3347; border-color: #6b88a3; color: #f1f6fb; }
  .inverted .alt-toggle:hover { background: #2b4761; color: #ffffff; }
  .inverted .alt-list { background: #1a2c3d; border-color: #536e86; color: #f1f6fb; }
  .inverted .alt-badge { background: #253d53; border-color: #6d8aa4; color: #e6f0f8; }
</style>
