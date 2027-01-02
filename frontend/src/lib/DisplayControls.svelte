<script lang="ts">
  import { INTERFACE_LANGUAGES, useTranslation } from './i18n';
  import type { InterfaceLanguage, LibraryDisplay, MediaDomain, MovieRuntimeFormat } from './api.generated';
  import { columns, columnKeys, defaultDisplay, locales, MOVIE_RUNTIME_FORMATS, zones } from './display';
  import { RELEASE_LABELS, RELEASE_TYPES, WEEKDAYS } from './calendar-view';

  const tr = useTranslation();

  const { domain, value, interfaceLanguage, onchange }: {
    domain: MediaDomain;
    value?: LibraryDisplay;
    interfaceLanguage?: InterfaceLanguage;
    onchange: (value: LibraryDisplay) => void;
  } = $props();
  const display = $derived(value ?? defaultDisplay(domain));
  const labels = $derived(new Intl.DisplayNames([interfaceLanguage ?? display.language], {type: 'language'}));
  function update(patch: Partial<LibraryDisplay>) { onchange({...display, ...patch}); }
</script>

<details>
  <summary>{tr("Display and Calendar")}</summary>
  <div class="fields">
    <label>{tr("Interface language")} ({domain === 'tv' ? tr('TV series') : tr('Movies')})
      <select value={display.language} onchange={e=>update({language:e.currentTarget.value as InterfaceLanguage})}>
        {#each INTERFACE_LANGUAGES as option (option.code)}
          <option value={option.code} lang={option.code}>{option.nativeName}</option>
        {/each}
      </select>
    </label>
    {#if domain === 'movies'}
      <label>{tr("Movie information language")}
        <select value={display.movie_info_language ?? ''} onchange={e=>update({movie_info_language:e.currentTarget.value || undefined})}>
          <option value="">{tr("Use interface language")}</option>
          {#each new Set([...locales.map(locale=>locale.slice(0,2)), ...(display.movie_info_language ? [display.movie_info_language] : [])]) as code}
            <option value={code}>{labels.of(code)}</option>
          {/each}
        </select>
        <small>{tr("Titles and overviews use the default metadata when a translation is unavailable.")}</small>
      </label>
      <label>{tr("Movie runtime format")}
        <select value={display.movie_runtime_format ?? 'hours_minutes'} onchange={e=>update({movie_runtime_format:e.currentTarget.value as MovieRuntimeFormat})}>
          {#each MOVIE_RUNTIME_FORMATS as option (option.value)}
            <option value={option.value}>{tr(option.label)}</option>
          {/each}
        </select>
      </label>
    {/if}
    <label>{tr("Locale")}
      <select value={display.locale} onchange={e=>update({locale:e.currentTarget.value})}>
        {#each new Set([...locales,display.locale]) as locale}
          <option value={locale}>{labels.of(locale)} ({locale})</option>
        {/each}
      </select>
    </label>
    <label>{tr("Time zone")}
      <select value={display.time_zone} onchange={e=>update({time_zone:e.currentTarget.value})}>
        {#each new Set([...zones,display.time_zone]) as zone}
          <option value={zone}>{zone==='local'?tr('Browser time zone'):zone.replaceAll('_',' ')}</option>
        {/each}
      </select>
    </label>
    <label>{tr("Date style")}
      <select value={display.date_style} onchange={e=>update({date_style:e.currentTarget.value as LibraryDisplay['date_style']})}>
        <option value="short">{tr("Short")}</option><option value="medium">{tr("Medium")}</option>
        <option value="long">{tr("Long")}</option><option value="full">{tr("Full")}</option>
      </select>
    </label>
    <label>{tr("First day of week")}
      <select value={display.first_day_of_week ?? 0} onchange={e=>update({first_day_of_week:Number(e.currentTarget.value)})}>
        {#each WEEKDAYS as name, day}<option value={day}>{tr(name)}</option>{/each}
      </select>
    </label>
    <label>{tr("Week column header")}
      <select value={display.week_column_header ?? 'short'} onchange={e=>update({week_column_header:e.currentTarget.value as LibraryDisplay['week_column_header']})}>
        <option value="short">{tr("Short weekday")}</option><option value="long">{tr("Full weekday")}</option>
        <option value="short_date">{tr("Weekday and date")}</option><option value="date">{tr("Date only")}</option>
      </select>
    </label>
    <label><input type="checkbox" checked={display.show_relative_dates ?? false} onchange={e=>update({show_relative_dates:e.currentTarget.checked})}/>{tr("Show relative dates (yesterday, today, tomorrow)")}</label>
    <label>{tr("Time style")}
      <select value={display.time_style} onchange={e=>update({time_style:e.currentTarget.value as LibraryDisplay['time_style']})}>
        <option value="locale">{tr("Locale default")}</option><option value="twelve">{tr("12-hour")}</option><option value="twenty_four">{tr("24-hour")}</option>
      </select>
    </label>
  </div>
  <p>{tr("Choose a separate interface language for this library or use the global selector to update both libraries. Calendar uses the selected zone for air times. Movie releases always keep their release date.")}</p>
  <fieldset>
    <legend>{tr("Visible library columns")}</legend>
    {#each columnKeys(domain) as key}
      <label><input type="checkbox" checked={display.columns.includes(key)}
        onchange={e=>update({columns:columnKeys(domain).filter(c=>c===key?e.currentTarget.checked:display.columns.includes(c))})}/>{tr(columns[key])}</label>
    {/each}
  </fieldset>
  <fieldset>
    <legend>{tr("Calendar defaults")}</legend>
    <label><input type="checkbox" checked={display.unmonitored} onchange={e=>update({unmonitored:e.currentTarget.checked})}/>{tr("Include unmonitored")}</label>
    {#if domain==='tv'}
      <label><input type="checkbox" checked={display.specials??true} onchange={e=>update({specials:e.currentTarget.checked})}/>{tr("Include specials")}</label>
      <label><input type="checkbox" checked={display.premieres_only??false} onchange={e=>update({premieres_only:e.currentTarget.checked})}/>{tr("Season premieres only")}</label>
      <label><input type="checkbox" checked={display.all_day??false} onchange={e=>update({all_day:e.currentTarget.checked})}/>{tr("All-day TV feed (UTC)")}</label>
    {:else}
      {#each RELEASE_TYPES as type}
        <label><input type="checkbox" checked={display.release_types?.includes(type)??true}
          onchange={e=>update({release_types:RELEASE_TYPES.filter(t=>t===type?e.currentTarget.checked:(display.release_types?.includes(t)??true))})}/>{tr(RELEASE_LABELS[type])}</label>
      {/each}
    {/if}
    <p>{tr("Saved Calendar options in this browser take precedence.")}</p>
  </fieldset>
</details>

<style>
  details{margin-block:1rem}summary{cursor:pointer;font-weight:650;padding-block:.45rem}
  .fields{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,13rem),1fr));gap:.75rem}
  fieldset{display:flex;flex-wrap:wrap;gap:.6rem 1rem;min-width:0;margin-block:1rem;border:1px solid #cbd5de}
  legend{font-weight:600}label{min-width:0}p{margin:.5rem 0}
</style>
