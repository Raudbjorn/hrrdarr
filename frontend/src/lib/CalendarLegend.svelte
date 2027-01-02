<script lang="ts">
  import { useTranslation } from './i18n';
  import { RELEASE_LABELS, RELEASE_TYPES } from './calendar-view';
  import { SEMANTIC_STATUS_LIST } from './calendar-options';

  const tr = useTranslation();

  let {
    tvZone = 'local air time',
    fullColor = false,
    enhanced = false,
  }: {
    tvZone?: string;
    fullColor?: boolean;
    enhanced?: boolean;
  } = $props();
</script>

<section class="legend" aria-labelledby="calendar-legend-heading">
  <h2 id="calendar-legend-heading">{tr('Legend')}</h2>
  <ul class="legend-statuses" aria-label={tr('Status colors')}>
    {#each SEMANTIC_STATUS_LIST as item (item.status)}
      <li>
        <span
          class={`swatch sem-${item.status}`}
          class:full-color={fullColor}
          class:enhanced={enhanced}
          aria-hidden="true"
        >{item.mark}</span>
        <span>{tr(item.label)}</span>
      </li>
    {/each}
  </ul>
  <ul class="legend-meta" aria-label={tr('Media types and icons')}>
    <li><span class="swatch tv" aria-hidden="true"></span>TV episode ({tvZone})</li>
    {#each RELEASE_TYPES as type (type)}
      <li><span class={`swatch type-${type}`} aria-hidden="true"></span>{tr('Movie:')} {tr(RELEASE_LABELS[type])} {tr('(all day)')}</li>
    {/each}
    <li><span class="icon-chip icon-cutoff" aria-hidden="true">▲</span><span>{tr('Cutoff unmet')}</span></li>
    <li><span class="icon-chip icon-premiere" aria-hidden="true">★</span><span>{tr('Premiere')}</span></li>
    <li><span class="icon-chip icon-finale" aria-hidden="true">⚑</span><span>{tr('Finale')}</span></li>
    <li><span class="icon-chip icon-special" aria-hidden="true">✦</span><span>{tr('Special')}</span></li>
  </ul>
</section>

<style>
  .legend h2 { font-size: 1rem; margin: .5rem 0; }
  .legend ul {
    display: flex;
    flex-wrap: wrap;
    gap: .4rem 1rem;
    list-style: none;
    padding: 0;
    margin: 0 0 .6rem;
  }
  .legend li {
    display: inline-flex;
    align-items: center;
    gap: .35rem;
    font-size: .85rem;
  }
  .swatch {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    min-width: 1.25rem;
    height: 1.2rem;
    padding: 0 .2rem;
    font-size: .75rem;
    font-weight: 700;
    border-left: 4px solid #1d5ba8;
    background: #e8f1fb;
    color: #15212b;
    border-radius: .15rem;
  }
  .swatch.sem-downloaded { border-color: #1b7a3d; background: #e7f6ec; color: #124d27; }
  .swatch.sem-missing { border-color: #b42318; background: #fdecec; color: #7f1d1d; }
  .swatch.sem-queued { border-color: #6b2fb3; background: #f3ebfc; color: #4c1d95; }
  .swatch.sem-airing { border-color: #a15500; background: #fef4e2; color: #78350f; }
  .swatch.sem-unaired { border-color: #1d5ba8; background: #e8f1fb; color: #173f73; }
  .swatch.sem-continuing { border-color: #0e6b74; background: #e5f6f8; color: #0b4c53; }
  .swatch.sem-unmonitored { border-color: #52606d; border-left-style: dashed; background: #f1f4f7; color: #334155; }

  .swatch.full-color.sem-downloaded { background: #166534; border-color: #0f4c26; color: #fff; }
  .swatch.full-color.sem-missing { background: #991b1b; border-color: #701313; color: #fff; }
  .swatch.full-color.sem-queued { background: #5b21a6; border-color: #411678; color: #fff; }
  .swatch.full-color.sem-airing { background: #92400e; border-color: #6e2f0a; color: #fff; }
  .swatch.full-color.sem-unaired { background: #1d4f91; border-color: #143868; color: #fff; }
  .swatch.full-color.sem-continuing { background: #0f5b63; border-color: #093d43; color: #fff; }
  .swatch.full-color.sem-unmonitored { background: #475569; border-color: #334155; color: #fff; }

  .swatch.enhanced { border-left-width: 6px; outline: 1px solid currentColor; outline-offset: -1px; }
  .swatch.enhanced.sem-missing { border-left-style: double; }
  .swatch.enhanced.sem-queued { border-left-style: dotted; }
  .swatch.enhanced.sem-unmonitored { border-left-style: dashed; }

  .swatch.tv { border-color: #1d5ba8; background: #e8f1fb; }
  .swatch.type-in_cinemas { border-color: #7c2da8; background: #f4eafa; }
  .swatch.type-digital { border-color: #166b5c; background: #e6f5f2; }
  .swatch.type-physical { border-color: #9a5200; background: #fbefe0; }

  .icon-chip {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 1.2rem;
    height: 1.2rem;
    border-radius: .2rem;
    font-size: .75rem;
    font-weight: 700;
    border: 1px solid currentColor;
  }
  .icon-cutoff { color: #9a5200; background: #fef4e2; }
  .icon-premiere { color: #16549a; background: #e8f1fb; }
  .icon-finale { color: #8c1d40; background: #fcebef; }
  .icon-special { color: #5b21a6; background: #f3ebfc; }

  :global(html[data-theme="dark"]) .swatch.sem-downloaded { background: #193826; border-color: #7ce09d; color: #d8f8e2; }
  :global(html[data-theme="dark"]) .swatch.sem-missing { background: #462023; border-color: #ff9b96; color: #ffd9d6; }
  :global(html[data-theme="dark"]) .swatch.sem-queued { background: #34204c; border-color: #d7b8ff; color: #efe3ff; }
  :global(html[data-theme="dark"]) .swatch.sem-airing { background: #422e14; border-color: #f7be6d; color: #fde8c8; }
  :global(html[data-theme="dark"]) .swatch.sem-unaired { background: #1d3550; border-color: #8bc4ff; color: #dceeff; }
  :global(html[data-theme="dark"]) .swatch.sem-continuing { background: #16363b; border-color: #7fdbe4; color: #d4f4f8; }
  :global(html[data-theme="dark"]) .swatch.sem-unmonitored { background: #29323b; border-color: #aebbc7; color: #dde6ee; }
  :global(html[data-theme="dark"]) .swatch.full-color.sem-downloaded { background: #166534; color: #fff; }
  :global(html[data-theme="dark"]) .swatch.full-color.sem-missing { background: #991b1b; color: #fff; }
  :global(html[data-theme="dark"]) .swatch.full-color.sem-queued { background: #5b21a6; color: #fff; }
  :global(html[data-theme="dark"]) .swatch.full-color.sem-airing { background: #92400e; color: #fff; }
  :global(html[data-theme="dark"]) .swatch.full-color.sem-unaired { background: #1d4f91; color: #fff; }
  :global(html[data-theme="dark"]) .swatch.full-color.sem-continuing { background: #0f5b63; color: #fff; }
  :global(html[data-theme="dark"]) .swatch.full-color.sem-unmonitored { background: #475569; color: #fff; }
  :global(html[data-theme="dark"]) .icon-cutoff { color: #f7be6d; background: #422e14; }
  :global(html[data-theme="dark"]) .icon-premiere { color: #8bc4ff; background: #1d3550; }
  :global(html[data-theme="dark"]) .icon-finale { color: #ffacc3; background: #4a1e2e; }
  :global(html[data-theme="dark"]) .icon-special { color: #d7b8ff; background: #34204c; }
</style>
