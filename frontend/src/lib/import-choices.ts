import type { EpisodeMonitoringPreset, LibraryPatch, MediaDomain, MinimumAvailability, SeriesType } from './api.generated';

/** What to monitor on an imported title. Presets that look at files are left out: the files are only found afterwards. */
export type ImportMonitoring = 'all' | 'off' | Exclude<EpisodeMonitoringPreset, 'all' | 'missing' | 'existing' | 'monitor_specials' | 'unmonitor_specials'>;
export type ImportChoices = {
  /** `null` is an explicit "no profile"; `undefined` means the profiles have not been read yet. */
  profile: number | null | undefined;
  monitoring: ImportMonitoring;
  tags: number[];
  seriesType: SeriesType;
  seasonFolder: boolean;
  availability: MinimumAvailability;
};
type Option<T> = { value: T; label: string };

export const defaultChoices = (): ImportChoices =>
  ({ profile: undefined, monitoring: 'all', tags: [], seriesType: 'standard', seasonFolder: true, availability: 'released' });

const EPISODE_MONITORING: readonly Option<ImportMonitoring>[] = [
  { value: 'all', label: 'All regular episodes' }, { value: 'future', label: 'Future and undated episodes' },
  { value: 'recent', label: 'Last 90 days and future' }, { value: 'pilot', label: 'Pilot only' },
  { value: 'first_season', label: 'First regular season' }, { value: 'last_season', label: 'Last regular season' },
  { value: 'none', label: 'No episodes' }, { value: 'off', label: 'Series not monitored' },
];
const MOVIE_MONITORING: readonly Option<ImportMonitoring>[] = [{ value: 'all', label: 'Monitored' }, { value: 'off', label: 'Not monitored' }];
export const monitoringOptions = (domain: MediaDomain) => domain === 'tv' ? EPISODE_MONITORING : MOVIE_MONITORING;

/** The settings sent with one title: only those its library has. */
export function choicePatch(domain: MediaDomain, choices: ImportChoices): LibraryPatch {
  const { monitoring } = choices;
  const patch: LibraryPatch = { monitored: monitoring !== 'off' };
  if (choices.profile) patch.quality_profile_id = choices.profile;
  if (choices.tags.length) patch.tags = { mode: 'replace', ids: choices.tags };
  if (domain === 'movies') return { ...patch, minimum_availability: choices.availability };
  // Without a preset the server monitors every regular episode and no specials.
  if (monitoring !== 'all' && monitoring !== 'off') patch.episode_monitor = monitoring;
  return { ...patch, series_type: choices.seriesType, season_folder: choices.seasonFolder };
}
