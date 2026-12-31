<script lang="ts">
  import type { LibraryDisplay, MediaDomain } from './api.generated';
  import { columns, columnKeys, defaultDisplay, locales, zones } from './display';
  import { RELEASE_LABELS, RELEASE_TYPES, WEEKDAYS } from './calendar-view';

  const { domain, value, onchange }: {
    domain: MediaDomain;
    value?: LibraryDisplay;
    onchange: (value: LibraryDisplay) => void;
  } = $props();
  const display = $derived(value ?? defaultDisplay(domain));
  const labels = new Intl.DisplayNames(['en'], {type: 'language'});
  function update(patch: Partial<LibraryDisplay>) { onchange({...display, ...patch}); }
</script>

<details>
  <summary>Display and Calendar</summary>
  <div class="fields">
    <label>Navigation language
      <select value={display.language} onchange={e=>update({language:e.currentTarget.value as LibraryDisplay['language']})}>
        <option value="en">English</option><option value="is" lang="is">Íslenska</option>
      </select>
    </label>
    {#if domain === 'movies'}
      <label>Movie information language
        <select value={display.movie_info_language ?? ''} onchange={e=>update({movie_info_language:e.currentTarget.value || undefined})}>
          <option value="">Use navigation language</option>
          {#each new Set([...locales.map(locale=>locale.slice(0,2)), ...(display.movie_info_language ? [display.movie_info_language] : [])]) as code}
            <option value={code}>{labels.of(code)}</option>
          {/each}
        </select>
        <small>Titles and overviews use the default metadata when a translation is unavailable.</small>
      </label>
    {/if}
    <label>Locale
      <select value={display.locale} onchange={e=>update({locale:e.currentTarget.value})}>
        {#each new Set([...locales,display.locale]) as locale}
          <option value={locale}>{labels.of(locale)} ({locale})</option>
        {/each}
      </select>
    </label>
    <label>Time zone
      <select value={display.time_zone} onchange={e=>update({time_zone:e.currentTarget.value})}>
        {#each new Set([...zones,display.time_zone]) as zone}
          <option value={zone}>{zone==='local'?'Browser time zone':zone.replaceAll('_',' ')}</option>
        {/each}
      </select>
    </label>
    <label>Date style
      <select value={display.date_style} onchange={e=>update({date_style:e.currentTarget.value as LibraryDisplay['date_style']})}>
        <option value="short">Short</option><option value="medium">Medium</option>
        <option value="long">Long</option><option value="full">Full</option>
      </select>
    </label>
    <label>First day of week
      <select value={display.first_day_of_week ?? 0} onchange={e=>update({first_day_of_week:Number(e.currentTarget.value)})}>
        {#each WEEKDAYS as name, day}<option value={day}>{name}</option>{/each}
      </select>
    </label>
    <label>Week column header
      <select value={display.week_column_header ?? 'short'} onchange={e=>update({week_column_header:e.currentTarget.value as LibraryDisplay['week_column_header']})}>
        <option value="short">Short weekday</option><option value="long">Full weekday</option>
        <option value="short_date">Weekday and date</option><option value="date">Date only</option>
      </select>
    </label>
    <label><input type="checkbox" checked={display.show_relative_dates ?? false} onchange={e=>update({show_relative_dates:e.currentTarget.checked})}/>Show relative dates (yesterday, today, tomorrow)</label>
    <label>Time style
      <select value={display.time_style} onchange={e=>update({time_style:e.currentTarget.value as LibraryDisplay['time_style']})}>
        <option value="locale">Locale default</option><option value="twelve">12-hour</option><option value="twenty_four">24-hour</option>
      </select>
    </label>
    <label>Theme
      <select value={display.theme} onchange={e=>update({theme:e.currentTarget.value as LibraryDisplay['theme']})}>
        <option value="light">Light</option><option value="dark">Dark</option><option value="system">Use system theme</option>
      </select>
    </label>
  </div>
  <p>Navigation and theme follow the current library. Calendar uses the selected zone for air times. Movie releases always keep their release date.</p>
  <fieldset>
    <legend>Visible library columns</legend>
    {#each columnKeys(domain) as key}
      <label><input type="checkbox" checked={display.columns.includes(key)}
        onchange={e=>update({columns:columnKeys(domain).filter(c=>c===key?e.currentTarget.checked:display.columns.includes(c))})}/>{columns[key]}</label>
    {/each}
  </fieldset>
  <fieldset>
    <legend>Calendar defaults</legend>
    <label><input type="checkbox" checked={display.unmonitored} onchange={e=>update({unmonitored:e.currentTarget.checked})}/>Include unmonitored</label>
    {#if domain==='tv'}
      <label><input type="checkbox" checked={display.specials??true} onchange={e=>update({specials:e.currentTarget.checked})}/>Include specials</label>
      <label><input type="checkbox" checked={display.premieres_only??false} onchange={e=>update({premieres_only:e.currentTarget.checked})}/>Season premieres only</label>
      <label><input type="checkbox" checked={display.all_day??false} onchange={e=>update({all_day:e.currentTarget.checked})}/>All-day TV feed (UTC)</label>
    {:else}
      {#each RELEASE_TYPES as type}
        <label><input type="checkbox" checked={display.release_types?.includes(type)??true}
          onchange={e=>update({release_types:RELEASE_TYPES.filter(t=>t===type?e.currentTarget.checked:(display.release_types?.includes(t)??true))})}/>{RELEASE_LABELS[type]}</label>
      {/each}
    {/if}
    <p>Saved Calendar options in this browser take precedence.</p>
  </fieldset>
</details>

<style>
  details{margin-block:1rem}summary{cursor:pointer;font-weight:650;padding-block:.45rem}
  .fields{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr));gap:.75rem}
  fieldset{display:flex;flex-wrap:wrap;gap:.6rem 1rem;min-width:0;margin-block:1rem;border:1px solid #cbd5de}
  legend{font-weight:600}label{min-width:0}p{margin:.5rem 0}
</style>
