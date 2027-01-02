import assert from 'node:assert/strict';
import test from 'node:test';
import {
  movieExternalLinks,
  seriesExternalLinks,
  validImdbId,
  validPositiveId,
  validYoutubeId,
} from '../src/lib/detail-links.ts';
import { buildSeasonGroups, mergeSeasonEpisodes, seasonHeading } from '../src/lib/series-seasons.ts';

test('ID validators reject malformed and unsafe inputs', () => {
  assert.equal(validPositiveId(1), true);
  assert.equal(validPositiveId(81189), true);
  for (const bad of [0, -1, 1.5, NaN, Infinity, null, undefined]) {
    assert.equal(validPositiveId(bad), false);
  }
  assert.equal(validImdbId('tt0903747'), true);
  for (const bad of ['', '0903747', 'tt', 'tt12345/evil', 'javascript:alert(1)', null, undefined]) {
    assert.equal(validImdbId(bad), false);
  }
  assert.equal(validYoutubeId('dQw4w9WgXcQ'), true);
  for (const bad of ['', 'short', 'too-long-video-id', 'bad/char!12', null, undefined]) {
    assert.equal(validYoutubeId(bad), false);
  }
});

test('seriesExternalLinks produces TVDB, IMDb, TVmaze, Trakt, MDBList, and TMDB with copy values', () => {
  const links = seriesExternalLinks({
    tvdb_id: 81189,
    imdb_id: 'tt0903747',
    tvmaze_id: 169,
    tmdb_id: 1396,
  });
  assert.deepEqual(
    links.map(l => l.label),
    ['TVDB', 'IMDb', 'TVmaze', 'Trakt', 'MDBList', 'TMDB'],
  );
  assert.equal(links[0].href, 'https://thetvdb.com/dereferrer/series/81189');
  assert.equal(links[0].copyValue, '81189');
  assert.equal(links[1].href, 'https://www.imdb.com/title/tt0903747/');
  assert.equal(links[1].copyValue, 'tt0903747');
  assert.equal(links[2].href, 'https://www.tvmaze.com/shows/169');
  assert.equal(links[2].copyValue, '169');
  assert.equal(links[3].href, 'https://trakt.tv/search/tvdb/81189?id_type=show');
  assert.equal(links[4].href, 'https://mdblist.com/show/tt0903747');
  assert.equal(links[5].href, 'https://www.themoviedb.org/tv/1396');
  assert.equal(links[5].copyValue, '1396');

  // Fallback Trakt/MDBList routing when only TMDB is present
  const tmdbOnly = seriesExternalLinks({ tvdb_id: null, imdb_id: null, tvmaze_id: undefined, tmdb_id: 1396 });
  assert.deepEqual(
    tmdbOnly.map(l => [l.label, l.href]),
    [
      ['Trakt', 'https://trakt.tv/search/tmdb/1396?id_type=show'],
      ['MDBList', 'https://mdblist.com/show/?tmdbid=1396'],
      ['TMDB', 'https://www.themoviedb.org/tv/1396'],
    ],
  );
});

test('movieExternalLinks produces IMDb, TMDb, Trakt, Letterboxd, MDBList, Blu-ray.com, and YouTube', () => {
  const links = movieExternalLinks({
    title: 'Arrival',
    year: 2016,
    tmdb_id: 329865,
    imdb_id: 'tt2543164',
  });
  assert.deepEqual(
    links.map(l => l.label),
    ['IMDb', 'TMDb', 'Trakt', 'Letterboxd', 'MDBList', 'Blu-ray.com', 'YouTube'],
  );
  assert.equal(links[0].href, 'https://www.imdb.com/title/tt2543164/');
  assert.equal(links[0].copyValue, 'tt2543164');
  assert.equal(links[1].href, 'https://www.themoviedb.org/movie/329865');
  assert.equal(links[1].copyValue, '329865');
  assert.equal(links[2].href, 'https://trakt.tv/search/tmdb/329865?id_type=movie');
  assert.equal(links[3].href, 'https://letterboxd.com/tmdb/329865/');
  assert.equal(links[4].href, 'https://mdblist.com/movie/tt2543164');
  assert.match(links[5].href, /^https:\/\/www\.blu-ray\.com\/search\/\?.*Arrival%202016/);
  assert.match(links[6].href, /^https:\/\/www\.youtube\.com\/results\?search_query=Arrival%202016%20trailer$/);

  const withTrailer = movieExternalLinks({
    title: 'Arrival',
    year: 2016,
    tmdb_id: 329865,
    imdb_id: null,
    youtube_trailer_id: 'tFMo3UJ4B4g',
  });
  assert.equal(withTrailer.find(l => l.id === 'youtube')?.href, 'https://www.youtube.com/watch?v=tFMo3UJ4B4g');
  assert.equal(withTrailer.find(l => l.id === 'mdblist')?.href, 'https://mdblist.com/movie/?tmdbid=329865');
});

test('buildSeasonGroups groups complete multi-season + specials without mid-season splitting', () => {
  assert.equal(seasonHeading(0), 'Specials');
  assert.equal(seasonHeading(2), 'Season 2');

  const seasons = [
    { number: 0, monitored: false, statistics: { total_episode_count: 2, episode_count: 2, episode_file_count: 1, file_count: 1, known_size_file_count: 1, size_on_disk: 100, season_count: null } },
    { number: 1, monitored: true, statistics: { total_episode_count: 30, episode_count: 30, episode_file_count: 12, file_count: 12, known_size_file_count: 12, size_on_disk: 1200, season_count: null } },
    { number: 2, monitored: false, statistics: { total_episode_count: 0, episode_count: 0, episode_file_count: 0, file_count: 0, known_size_file_count: 0, size_on_disk: 0, season_count: null } },
  ];
  const episodes = [
    { id: 1, series_id: 1, season: 0, number: 1, title: 'Sp 1', monitored: false, episode_file_id: 10, has_file: true },
    { id: 2, series_id: 1, season: 0, number: 2, title: 'Sp 2', monitored: false, episode_file_id: null, has_file: false },
    ...Array.from({ length: 30 }, (_, idx) => ({
      id: 100 + idx,
      series_id: 1,
      season: 1,
      number: idx + 1,
      title: `Episode ${idx + 1}`,
      monitored: true,
      episode_file_id: idx < 12 ? 200 + idx : null,
      has_file: idx < 12,
    })),
  ];

  const asc = buildSeasonGroups(seasons, episodes, false);
  assert.deepEqual(asc.map(g => g.heading), ['Specials', 'Season 1', 'Season 2']);
  assert.equal(asc[0].episodes.length, 2);
  assert.equal(asc[1].episodes.length, 30, 'Season 1 must not be sliced at 25 episodes');
  assert.equal(asc[1].fileCount, 12);
  assert.equal(asc[1].totalCount, 30);
  assert.equal(asc[1].hasUnloaded, false);
  assert.equal(asc[2].episodes.length, 0);
  assert.equal(asc[2].totalCount, 0);

  const desc = buildSeasonGroups(seasons, episodes, true);
  assert.deepEqual(desc.map(g => g.heading), ['Season 2', 'Season 1', 'Specials']);
  assert.equal(desc[1].episodes[0].number, 30);
  assert.equal(desc[1].episodes[29].number, 1);

  const merged = mergeSeasonEpisodes(episodes.slice(0, 5), [episodes[4], { id: 999, series_id: 1, season: 2, number: 1, title: 'New', monitored: true, episode_file_id: null, has_file: false }]);
  assert.equal(merged.length, 6);
  assert.ok(merged.some(e => e.id === 999));
});
