// Names for library targets and providers. IDs stay available beside these labels for support.
import type { MediaTarget, ReleaseTarget, TargetName } from './api.generated';
import { episodeCode } from './wanted-view.ts';

const LISTED_EPISODES = 3;

/**
 * `name` is null when the server no longer finds the target. The ID then keeps the row traceable,
 * and its type keeps an episode apart from a movie with the same number.
 */
export function targetLabel(target: MediaTarget | ReleaseTarget, name?: TargetName | null): string {
  if (!name) {
    const label = 'movie_id' in target ? `Movie ${target.movie_id}`
      : 'episode_ids' in target ? `Episode ${target.episode_ids.join(', ')}`
      : `${target.media_type === 'episode' ? 'Episode' : 'Movie'} ${target.id}`;
    return name === null ? `${label} (no longer in the library)` : label;
  }
  const { title, year, episodes } = name;
  if (!episodes.length) return year === null ? title : `${title} (${year})`;
  if (episodes.length === 1) {
    const [episode] = episodes;
    return `${title} · ${episodeCode(episode.season, episode.number)}${episode.title ? ` “${episode.title}”` : ''}`;
  }
  const codes = episodes.map(episode => episodeCode(episode.season, episode.number));
  return codes.length <= LISTED_EPISODES ? `${title} · ${codes.join(', ')}`
    : `${title} · ${codes[0]} to ${codes[codes.length - 1]} (${codes.length} episodes)`;
}

export const providerLabel = (name: string | null | undefined, kind: 'indexer' | 'client') => name ?? `Deleted ${kind}`;
