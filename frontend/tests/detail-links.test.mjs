import assert from 'node:assert/strict';
import test from 'node:test';
import {
  movieExternalLinks,
  seriesExternalLinks,
  validImdbId,
  validPositiveId,
  validYoutubeId,
} from '../src/lib/detail-links.ts';
import {
  buildSeasonGroups,
  chunkIds,
  EPISODE_PAGE_LIMITS,
  fetchAdaptiveEpisodePage,
  fetchSeasonContinuation,
  fetchSeriesEpisodePages,
  mergeSeasonEpisodes,
  refreshSeriesEpisodeCoverage,
  seasonHeading,
} from '../src/lib/series-seasons.ts';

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

test('chunkIds splits large episode selections into 100-ID monitor batches', () => {
  assert.deepEqual(chunkIds([], 100), []);
  const ids = Array.from({ length: 205 }, (_, i) => i + 1);
  const batches = chunkIds(ids, 100);
  assert.deepEqual(
    batches.map(b => b.length),
    [100, 100, 5],
  );
  assert.deepEqual(batches.flat(), ids);
});

test('fetchAdaptiveEpisodePage and fetchSeriesEpisodePages recover from 409 pagination_required', async () => {
  const all = Array.from({ length: 45 }, (_, i) => ({
    id: i + 1,
    series_id: 1,
    season: i < 20 ? 1 : 2,
    number: i < 20 ? i + 1 : i - 19,
    title: `Ep ${i + 1}`,
    monitored: true,
    episode_file_id: null,
    has_file: false,
  }));
  const requests = [];
  const fetchPage = async (offset, limit) => {
    requests.push({ offset, limit });
    // Simulate 8 MiB byte budget rejecting pages > 25 rows at offset 0 and > 10 rows at offset 25.
    if (offset === 0 && limit > 25) {
      return { ok: false, status: 409, code: 'pagination_required', error: 'Response exceeds 8 MiB' };
    }
    if (offset >= 25 && limit > 10) {
      return { ok: false, status: 409, code: 'pagination_required', error: 'Response exceeds 8 MiB' };
    }
    return {
      ok: true,
      data: { items: all.slice(offset, offset + limit), total: all.length, offset, limit },
    };
  };

  const res = await fetchSeriesEpisodePages({ fetchPage, isCurrent: () => true });
  assert.equal(res.ok, true);
  assert.equal(res.items.length, 45);
  assert.equal(res.total, 45);
  assert.equal(EPISODE_PAGE_LIMITS[res.limitIndex], 10);
  assert.deepEqual(
    requests.map(r => [r.offset, r.limit]),
    [
      [0, 500],
      [0, 200],
      [0, 100],
      [0, 50],
      [0, 25],
      [25, 25],
      [25, 10],
      [35, 10],
    ],
  );

  // Adaptive single-page recovery fails cleanly if even limit=1 hits 409.
  const alwaysTooBig = await fetchAdaptiveEpisodePage(
    async () => ({ ok: false, status: 409, code: 'pagination_required', error: 'Too large' }),
    0,
    EPISODE_PAGE_LIMITS.length - 1,
    () => true,
  );
  assert.equal(alwaysTooBig.ok, false);
});

test('refreshSeriesEpisodeCoverage preserves and refreshes continued season rows across polls', async () => {
  const initial = Array.from({ length: 10 }, (_, i) => ({
    id: i + 1,
    series_id: 1,
    season: 1,
    number: i + 1,
    title: `S1E${i + 1}`,
    monitored: true,
    episode_file_id: null,
    has_file: false,
  }));
  const season2All = Array.from({ length: 6 }, (_, i) => ({
    id: 100 + i,
    series_id: 1,
    season: 2,
    number: i + 1,
    title: `S2E${i + 1} updated`,
    monitored: false,
    episode_file_id: 500 + i,
    has_file: true,
  }));

  const cont = await fetchSeasonContinuation({
    fetchSeasonPage: async (offset, limit) => ({
      ok: true,
      data: { items: season2All.slice(offset, offset + limit), total: season2All.length, offset, limit },
    }),
    initialOffset: 0,
    isCurrent: () => true,
  });
  assert.equal(cont.ok, true);
  assert.equal(cont.items.length, 6);

  const continuedSeasons = new Map([[2, 6]]);
  const refreshed = await refreshSeriesEpisodeCoverage({
    initialItems: initial,
    initialTotal: 16,
    limitIndex: 0,
    continuedSeasons,
    fetchSeasonPage: async (season, offset, limit) => {
      assert.equal(season, 2);
      if (limit > 5) {
        return { ok: false, status: 409, code: 'pagination_required', error: 'Too large' };
      }
      return {
        ok: true,
        data: { items: season2All.slice(offset, offset + limit), total: season2All.length, offset, limit },
      };
    },
    isCurrent: () => true,
  });
  assert.equal(refreshed.ok, true);
  assert.equal(refreshed.items.length, 16);
  assert.equal(refreshed.items.filter(ep => ep.season === 2).length, 6);
  assert.equal(refreshed.items.find(ep => ep.id === 105)?.has_file, true);

  // When bounded replay hits its page cap before desiredCount, previously loaded tail rows stay
  // intact, while episodes deleted inside the refreshed prefix are NOT restored (ascending).
  const prior = [...initial, ...season2All.map(ep => ({ ...ep, title: `${ep.title} prior` }))];
  const season2AfterPrefixDelete = season2All.filter(ep => ep.id !== 101); // S2E2 deleted on server
  const boundedAsc = await refreshSeriesEpisodeCoverage({
    initialItems: initial,
    initialTotal: 15,
    limitIndex: 0,
    continuedSeasons: new Map([[2, 6]]),
    previousItems: prior,
    descending: false,
    maxSeasonRequests: 2,
    fetchSeasonPage: async (_season, offset, limit) => {
      if (limit > 2) {
        return { ok: false, status: 409, code: 'pagination_required', error: 'Too large' };
      }
      return {
        ok: true,
        data: {
          items: season2AfterPrefixDelete.slice(offset, offset + limit),
          total: season2AfterPrefixDelete.length,
          offset,
          limit,
        },
      };
    },
    isCurrent: () => true,
  });
  assert.equal(boundedAsc.ok, true);
  // Server returned [S2E1 (100), S2E3 (102)] -> boundary is S2E3; S2E2 (101) was deleted in prefix,
  // while unreached tail [S2E4..S2E6] (103, 104, 105) is preserved without inflating count.
  const ascSeason2 = boundedAsc.items.filter(ep => ep.season === 2).sort((a, b) => a.number - b.number);
  assert.deepEqual(ascSeason2.map(ep => ep.id), [100, 102, 103, 104, 105]);
  assert.equal(ascSeason2.find(ep => ep.id === 100)?.title, 'S2E1 updated', 'Refreshed prefix must update');
  assert.equal(ascSeason2.find(ep => ep.id === 105)?.title, 'S2E6 updated prior', 'Unreached tail must remain');

  // Same guarantee in descending order: S2E6 (id 105) deleted inside descending prefix,
  // S2E1 (id 100) renumbered to S2E7 (already in refreshed prefix), and server total shrunk to 4.
  const season2Desc = [...season2All]
    .filter(ep => ep.id !== 105) // S2E6 deleted inside descending prefix
    .map(ep => (ep.id === 100 ? { ...ep, number: 7, title: 'S2E7 renumbered' } : ep))
    .sort((a, b) => b.number - a.number || b.id - a.id);
  const boundedDesc = await refreshSeriesEpisodeCoverage({
    initialItems: initial,
    initialTotal: 14,
    limitIndex: 0,
    continuedSeasons: new Map([[2, 6]]),
    previousItems: prior,
    descending: true,
    maxSeasonRequests: 2,
    fetchSeasonPage: async (_season, offset, limit) => {
      if (limit > 2) {
        return { ok: false, status: 409, code: 'pagination_required', error: 'Too large' };
      }
      return {
        ok: true,
        data: {
          items: season2Desc.slice(offset, offset + limit),
          total: 4, // 2 refreshed [S2E7(100), S2E5(104)] + cap retained unreached tail to 2 [S2E4(103), S2E3(102)]
          offset,
          limit,
        },
      };
    },
    isCurrent: () => true,
  });
  assert.equal(boundedDesc.ok, true);
  const descSeason2 = boundedDesc.items.filter(ep => ep.season === 2).sort((a, b) => b.number - a.number);
  assert.deepEqual(
    descSeason2.map(ep => ep.id),
    [100, 104, 103, 102],
    'Deleted prefix ep (105) must not be restored, renumbered ep (100) must not duplicate, and tail must respect continuation.total',
  );
  assert.equal(descSeason2.find(ep => ep.id === 100)?.title, 'S2E7 renumbered');
});
