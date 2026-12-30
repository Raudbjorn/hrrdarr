import type { LibraryColumn, LibraryDisplay, MediaDomain } from './api.generated';

export const columns: Record<LibraryColumn, string> = {
  year: 'Year', profile: 'Quality profile', size: 'Size', files: 'Files', monitoring: 'Monitoring',
};
export const columnKeys = Object.keys(columns) as LibraryColumn[];

export function defaultDisplay(domain: MediaDomain): LibraryDisplay {
  return {
    language: 'en', locale: 'en-US', time_zone: 'local', date_style: 'full',
    time_style: 'twenty_four', theme: 'light', columns: [...columnKeys], unmonitored: false,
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
  if (!d || !['en', 'is'].includes(d.language) || typeof d.locale !== 'string' ||
      !/^[a-z]{2}-[A-Z]{2}$/.test(d.locale) || typeof d.time_zone !== 'string' || d.time_zone.length > 64 ||
      !['short', 'medium', 'long', 'full'].includes(d.date_style) ||
      (d.first_day_of_week !== undefined && (!Number.isInteger(d.first_day_of_week) || d.first_day_of_week < 0 || d.first_day_of_week > 6)) ||
      (d.week_column_header !== undefined && !['short', 'long', 'short_date', 'date'].includes(d.week_column_header)) ||
      (d.show_relative_dates !== undefined && typeof d.show_relative_dates !== 'boolean') ||
      !['locale', 'twelve', 'twenty_four'].includes(d.time_style) || !['light','dark','system'].includes(d.theme) ||
      !Array.isArray(d.columns) || d.columns.length > columnKeys.length ||
      d.columns.some(c => !columnKeys.includes(c)) || new Set(d.columns).size !== d.columns.length ||
      typeof d.unmonitored !== 'boolean') return false;
  if (d.movie_info_language !== undefined && (domain !== 'movies' ||
      typeof d.movie_info_language !== 'string' || !/^[a-z]{2,3}(-[a-z]{2})?$/.test(d.movie_info_language))) return false;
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
