import { isInterfaceLanguage } from './i18n.ts';
import type { HeaderColor, LibrarySort, LibraryDisplay, MediaDomain, MovieRuntimeFormat } from './api.generated';

export const HEADER_COLORS: ReadonlyArray<{ value: HeaderColor; label: string }> = [
  { value: 'default', label: 'Default (Slate Blue)' },
  { value: 'blue', label: 'Ocean Blue' },
  { value: 'slate', label: 'Dark Slate' },
  { value: 'purple', label: 'Indigo Purple' },
  { value: 'green', label: 'Forest Green' },
  { value: 'amber', label: 'Warm Bronze' },
  { value: 'red', label: 'Crimson' },
];

export const HEADER_COLOR_VALUES: readonly HeaderColor[] = HEADER_COLORS.map((c) => c.value);

export const MOVIE_RUNTIME_FORMATS: ReadonlyArray<{ value: MovieRuntimeFormat; label: string }> = [
  { value: 'hours_minutes', label: 'Hours and minutes (1h 55m)' },
  { value: 'minutes', label: 'Minutes (115 mins)' },
];

export function formatMovieRuntime(minutes: number, format: MovieRuntimeFormat = 'hours_minutes'): string {
  if (format === 'minutes') return `${minutes} mins`;
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  if (h === 0) return `${m}m`;
  if (m === 0) return `${h}h`;
  return `${h}h ${m}m`;
}

const tv = {
  network:'Network', next_airing:'Next airing', previous_airing:'Previous airing',
  seasons:'Seasons', latest_season:'Latest season', episodes:'Episodes', progress:'Progress (%)',
  average_size:'Average size per episode (bytes)',
};
const movies = {
  studio:'Studio', collection:'Collection', in_cinemas:'In cinemas', digital_release:'Digital release',
  physical_release:'Physical release', release_date:'First release', original_title:'Original title',
  wanted:'Wanted', has_file:'Has file', available:'Available', cutoff_unmet:'Cutoff unmet',
  tmdb_rating:'TMDB rating', imdb_rating:'IMDb rating',
  rotten_tomatoes_rating:'Rotten Tomatoes rating', trakt_rating:'Trakt rating',
};
export const columns: Record<LibrarySort,string> = {
  title:'Title', year:'Year', profile:'Quality profile', size:'Size', files:'Files', monitoring:'Monitoring',
  added:'Date added', status:'Status', path:'Path', genres:'Genres', rating:'Rating',
  certification:'Certification', original_language:'Original language ID', tags:'Tags',
  release_groups:'Release groups', qualities:'Quality IDs', languages:'Language IDs', missing:'Missing',
  ...tv, ...movies,
};
export const defaultColumns: LibrarySort[] = ['year','profile','size','files','monitoring'];
const keys = Object.keys(columns) as LibrarySort[];
export function sortKeys(domain:MediaDomain) {
  return keys.filter(key=>!Object.hasOwn(domain==='tv'?movies:tv,key));
}
export function columnKeys(domain:MediaDomain) {
  return sortKeys(domain).filter((key):boolean=>key!=='title');
}
export function booleanField(key:LibrarySort,domain:MediaDomain) {
  return domain==='movies' && ['wanted','has_file','available','cutoff_unmet','missing'].includes(key);
}
export function extraColumns(selected:LibrarySort[]) {
  return selected.filter(key=>!defaultColumns.includes(key));
}

export function defaultDisplay(domain: MediaDomain): LibraryDisplay {
  return {
    language: 'en', locale: 'en-US', time_zone: 'local', date_style: 'full',
    time_style: 'twenty_four', theme: 'light', columns: [...defaultColumns], unmonitored: false,
    ...(domain === 'tv' ? { specials: true, premieres_only: false, all_day: false }
      : { release_types: ['in_cinemas', 'digital', 'physical'] }),
  };
}

export const locales = [
  'en-US', 'en-GB', 'en-CA', 'en-AU', 'is-IS', 'da-DK', 'nb-NO', 'sv-SE', 'fi-FI', 'de-DE',
  'es-ES', 'fr-FR', 'it-IT', 'nl-NL', 'pl-PL', 'pt-BR', 'ja-JP', 'ko-KR', 'zh-CN',
];
export const zones = ['local', 'UTC', ...Intl.supportedValuesOf('timeZone')];

// An older browser can have older time-zone data than the editor that saved the choice.
export function validDisplay(d: LibraryDisplay | undefined, domain: MediaDomain) {
  if (d === undefined) return true;
  if (!d || !isInterfaceLanguage(d.language) || typeof d.locale !== 'string' ||
      !/^[a-z]{2}-[A-Z]{2}$/.test(d.locale) || typeof d.time_zone !== 'string' || d.time_zone.length > 64 ||
      !['short', 'medium', 'long', 'full'].includes(d.date_style) ||
      (d.first_day_of_week !== undefined && (!Number.isInteger(d.first_day_of_week) || d.first_day_of_week < 0 || d.first_day_of_week > 6)) ||
      (d.week_column_header !== undefined && !['short', 'long', 'short_date', 'date'].includes(d.week_column_header)) ||
      (d.show_relative_dates !== undefined && typeof d.show_relative_dates !== 'boolean') ||
      !['locale', 'twelve', 'twenty_four'].includes(d.time_style) || !['light','dark','system'].includes(d.theme) ||
      !Array.isArray(d.columns) || d.columns.length > keys.length ||
      d.columns.some(c => !columnKeys(domain).includes(c)) || new Set(d.columns).size !== d.columns.length ||
      typeof d.unmonitored !== 'boolean') return false;
  if (d.movie_info_language !== undefined && (domain !== 'movies' ||
      typeof d.movie_info_language !== 'string' || !/^[a-z]{2,3}(-[a-z]{2})?$/.test(d.movie_info_language))) return false;
  if (d.movie_runtime_format !== undefined && (domain !== 'movies' ||
      !['hours_minutes', 'minutes'].includes(d.movie_runtime_format))) return false;
  const tv = [d.specials, d.premieres_only, d.all_day];
  if (domain === 'tv') {
    if (d.release_types !== undefined || !tv.every(flag => flag === undefined || typeof flag === 'boolean')) return false;
  } else if (tv.some(flag => flag !== undefined) ||
    (d.release_types !== undefined && (!Array.isArray(d.release_types) || d.release_types.length > 3 ||
    d.release_types.some(t => !['in_cinemas','digital','physical'].includes(t)) ||
    new Set(d.release_types).size !== d.release_types.length))) return false;
  return ['local','UTC'].includes(d.time_zone) ||
    /^[A-Za-z][A-Za-z0-9_+-]*(?:\/[A-Za-z][A-Za-z0-9_+-]*){1,2}$/.test(d.time_zone);
}
