// Clean-room external ID links and clipboard helpers for Series and Movie detail headers.
import type { LibraryItem } from './api.generated';

export type ExternalLink = {
  id: string;
  label: string;
  href: string;
  copyValue?: string;
  copyLabel?: string;
};

const IMDB_ID_RE = /^tt\d{1,12}$/;
const YOUTUBE_ID_RE = /^[A-Za-z0-9_-]{11}$/;

export const validPositiveId = (value: number | null | undefined): value is number =>
  typeof value === 'number' && Number.isSafeInteger(value) && value >= 1;

export const validImdbId = (value: string | null | undefined): value is string =>
  typeof value === 'string' && IMDB_ID_RE.test(value);

export const validYoutubeId = (value: string | null | undefined): value is string =>
  typeof value === 'string' && YOUTUBE_ID_RE.test(value);

const trimmedQuery = (title: string | null | undefined, year: number | null | undefined): string | null => {
  const clean = (title ?? '').trim();
  if (!clean) return null;
  return typeof year === 'number' && Number.isSafeInteger(year) && year >= 1800 && year <= 9999
    ? `${clean} ${year}`
    : clean;
};

/** External links for a TV series: TVDB, IMDb, TVmaze, Trakt, MDBList, and TMDB. */
export function seriesExternalLinks(
  item: Pick<LibraryItem, 'tvdb_id' | 'imdb_id' | 'tvmaze_id' | 'tmdb_id'>,
): ExternalLink[] {
  const links: ExternalLink[] = [];
  const tvdb = validPositiveId(item.tvdb_id) ? item.tvdb_id : null;
  const imdb = validImdbId(item.imdb_id) ? item.imdb_id : null;
  const tvmaze = validPositiveId(item.tvmaze_id) ? item.tvmaze_id : null;
  const tmdb = validPositiveId(item.tmdb_id) ? item.tmdb_id : null;

  if (tvdb !== null) {
    links.push({
      id: 'tvdb',
      label: 'TVDB',
      href: `https://thetvdb.com/dereferrer/series/${tvdb}`,
      copyValue: String(tvdb),
      copyLabel: 'TVDB ID',
    });
  }
  if (imdb !== null) {
    links.push({
      id: 'imdb',
      label: 'IMDb',
      href: `https://www.imdb.com/title/${imdb}/`,
      copyValue: imdb,
      copyLabel: 'IMDb ID',
    });
  }
  if (tvmaze !== null) {
    links.push({
      id: 'tvmaze',
      label: 'TVmaze',
      href: `https://www.tvmaze.com/shows/${tvmaze}`,
      copyValue: String(tvmaze),
      copyLabel: 'TVmaze ID',
    });
  }
  if (tvdb !== null) {
    links.push({
      id: 'trakt',
      label: 'Trakt',
      href: `https://trakt.tv/search/tvdb/${tvdb}?id_type=show`,
    });
  } else if (tmdb !== null) {
    links.push({
      id: 'trakt',
      label: 'Trakt',
      href: `https://trakt.tv/search/tmdb/${tmdb}?id_type=show`,
    });
  } else if (imdb !== null) {
    links.push({
      id: 'trakt',
      label: 'Trakt',
      href: `https://trakt.tv/search/imdb/${imdb}?id_type=show`,
    });
  }
  if (imdb !== null) {
    links.push({
      id: 'mdblist',
      label: 'MDBList',
      href: `https://mdblist.com/show/${imdb}`,
    });
  } else if (tvdb !== null) {
    links.push({
      id: 'mdblist',
      label: 'MDBList',
      href: `https://mdblist.com/show/?tvdbid=${tvdb}`,
    });
  } else if (tmdb !== null) {
    links.push({
      id: 'mdblist',
      label: 'MDBList',
      href: `https://mdblist.com/show/?tmdbid=${tmdb}`,
    });
  }
  if (tmdb !== null) {
    links.push({
      id: 'tmdb',
      label: 'TMDB',
      href: `https://www.themoviedb.org/tv/${tmdb}`,
      copyValue: String(tmdb),
      copyLabel: 'TMDB ID',
    });
  }
  return links;
}

/** External links for a movie: IMDb, TMDb, Trakt, Letterboxd, MDBList, Blu-ray.com, and YouTube. */
export function movieExternalLinks(
  item: Pick<LibraryItem, 'title' | 'year' | 'tmdb_id' | 'imdb_id'> & {
    youtube_trailer_id?: string | null;
  },
): ExternalLink[] {
  const links: ExternalLink[] = [];
  const imdb = validImdbId(item.imdb_id) ? item.imdb_id : null;
  const tmdb = validPositiveId(item.tmdb_id) ? item.tmdb_id : null;
  const youtube = validYoutubeId(item.youtube_trailer_id) ? item.youtube_trailer_id : null;
  const query = trimmedQuery(item.title, item.year);

  if (imdb !== null) {
    links.push({
      id: 'imdb',
      label: 'IMDb',
      href: `https://www.imdb.com/title/${imdb}/`,
      copyValue: imdb,
      copyLabel: 'IMDb ID',
    });
  }
  if (tmdb !== null) {
    links.push({
      id: 'tmdb',
      label: 'TMDb',
      href: `https://www.themoviedb.org/movie/${tmdb}`,
      copyValue: String(tmdb),
      copyLabel: 'TMDb ID',
    });
  }
  if (tmdb !== null) {
    links.push({
      id: 'trakt',
      label: 'Trakt',
      href: `https://trakt.tv/search/tmdb/${tmdb}?id_type=movie`,
    });
  } else if (imdb !== null) {
    links.push({
      id: 'trakt',
      label: 'Trakt',
      href: `https://trakt.tv/search/imdb/${imdb}?id_type=movie`,
    });
  }
  if (tmdb !== null) {
    links.push({
      id: 'letterboxd',
      label: 'Letterboxd',
      href: `https://letterboxd.com/tmdb/${tmdb}/`,
    });
  } else if (imdb !== null) {
    links.push({
      id: 'letterboxd',
      label: 'Letterboxd',
      href: `https://letterboxd.com/imdb/${imdb}/`,
    });
  }
  if (imdb !== null) {
    links.push({
      id: 'mdblist',
      label: 'MDBList',
      href: `https://mdblist.com/movie/${imdb}`,
    });
  } else if (tmdb !== null) {
    links.push({
      id: 'mdblist',
      label: 'MDBList',
      href: `https://mdblist.com/movie/?tmdbid=${tmdb}`,
    });
  }
  if (query !== null) {
    links.push({
      id: 'bluray',
      label: 'Blu-ray.com',
      href: `https://www.blu-ray.com/search/?quicksearch=1&quicksearch_country=all&quicksearch_keyword=${encodeURIComponent(query)}&section=bluraymovies`,
    });
  }
  if (youtube !== null) {
    links.push({
      id: 'youtube',
      label: 'YouTube',
      href: `https://www.youtube.com/watch?v=${youtube}`,
    });
  } else if (query !== null) {
    links.push({
      id: 'youtube',
      label: 'YouTube',
      href: `https://www.youtube.com/results?search_query=${encodeURIComponent(`${query} trailer`)}`,
    });
  }
  return links;
}

/** Copies text to the clipboard using the Async Clipboard API with a textarea fallback. */
export async function copyTextToClipboard(text: string): Promise<boolean> {
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall through to legacy selection copy when clipboard permission is unavailable.
  }
  if (typeof document === 'undefined') return false;
  const area = document.createElement('textarea');
  area.value = text;
  area.setAttribute('readonly', '');
  area.style.position = 'fixed';
  area.style.top = '-9999px';
  area.style.opacity = '0';
  document.body.appendChild(area);
  area.select();
  let ok = false;
  try {
    ok = document.execCommand('copy');
  } catch {
    ok = false;
  } finally {
    area.remove();
  }
  return ok;
}
