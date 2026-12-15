// Minimal loopback metadata, Torznab and qBittorrent peers. No external
// requests, filesystem access outside the caller's scratch tree or real media.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';

const bytes = 1024 * 1024;
const tv = {
  tvdbId: 203,
  title: 'Search series 203',
  seasons: [{ seasonNumber: 1 }],
  episodes: [
    {
      tvdbId: 2030,
      seasonNumber: 1,
      episodeNumber: 1,
      title: 'Search pilot',
      airDateUtc: '2099-01-01T00:00:00Z',
      runtime: 45,
    },
  ],
};
const movie = {
  tmdbId: 203,
  title: 'Search movie 203',
  year: 2030,
  originalLanguage: 'en',
  runtime: 100,
  digitalRelease: '2099-01-01T00:00:00Z',
};
const caps =
  '<caps><limits max="100" default="10"/><searching>' +
  '<search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/>' +
  '<movie-search available="yes" supportedParams="q,tmdbid,imdbid"/></searching>' +
  '<categories><category id="5030"/><category id="5070"/><category id="2000"/></categories></caps>';
function offers(item, offset) {
  const entries = offset
    ? ''
    : [item.category, item.category === 'tv' ? 'movies' : 'tv']
        .map(
          (category) =>
            '<item><title>' +
            item.name.slice(0, -4) +
            '</title><guid>' +
            item.hash +
            '-' +
            category +
            '</guid>' +
            '<pubDate>Thu, 24 Sep 2026 12:00:00 +0000</pubDate><link>magnet:?xt=urn:btih:' +
            item.hash +
            '</link>' +
            '<x:attr name="category" value="' +
            (category === 'tv' ? 5030 : 2000) +
            '"/>' +
            '<x:attr name="size" value="1073741824"/></item>',
        )
        .join('');
  return (
    '<rss xmlns:x="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel>' +
    '<x:response offset="' +
    offset +
    '" total="2"/>' +
    entries +
    '</channel></rss>'
  );
}

export async function startPeers(root) {
  const incoming = join(root, 'incoming');
  await mkdir(incoming);
  const password = randomBytes(18).toString('hex');
  const session = randomBytes(18).toString('hex');
  const items = [
    { category: 'tv', hash: '6'.repeat(40), name: 'Search.series.203.S01E01.1080p.WEB-DL.mkv', show: tv },
    {
      category: 'movies',
      hash: '8'.repeat(40),
      name: 'Search.movie.203.2030.1080p.WEB-DL.English.mkv',
      show: movie,
    },
  ];
  for (const item of items) {
    item.root = join(root, item.category);
    await mkdir(item.root);
    item.source = join(incoming, item.name);
    item.bytes = Buffer.alloc(bytes, item.category === 'tv' ? 6 : 8);
    item.submissions = 0;
  }
  const archived = {
    tv: { ...tv, tvdbId: 204, title: 'Archive series', episodes: [{ ...tv.episodes[0], tvdbId: 2040 }] },
    movies: { ...movie, tmdbId: 204, title: 'Archive movie', year: 2020 },
  };
  const available = new Set();
  const downloads = [];
  let failure = false;
  async function serve(req, res) {
    const { pathname, searchParams: q } = new URL(req.url, 'http://127.0.0.1');
    const json = (data) => {
      res.setHeader('content-type', 'application/json');
      res.end(JSON.stringify(data));
    };
    const body = [];
    let length = 0;
    for await (const chunk of req) {
      length += chunk.length;
      assert.ok(length < 64 * 1024);
      body.push(chunk);
    }
    if (pathname === '/search/en') return json([tv, archived.tv]);
    if (pathname === '/search') return json([movie, archived.movies]);
    if (pathname === '/shows/en/204' || pathname === '/movie/204') {
      const domain = pathname === '/movie/204' ? 'movies' : 'tv';
      // Hold the detail off the catalogue until the UI reports the failed row.
      if (!available.has(domain)) {
        res.writeHead(404);
        return res.end();
      }
      return json(archived[domain]);
    }
    if (pathname === '/shows/en/203') return json(tv);
    if (pathname === '/movie/203') return json(movie);
    if (pathname === '/torznab') {
      res.setHeader('content-type', 'application/xml');
      if (q.get('t') === 'caps') return res.end(caps);
      assert.equal(q.get('apikey'), password);
      if (q.get('limit') === '1')
        return res.end(
          '<rss xmlns:x="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel><x:response offset="0" total="0"/></channel></rss>',
        );
      const item = q.get('cat')?.startsWith('5') ? items[0] : items[1];
      return res.end(offers(item, Number(q.get('offset')) || 0));
    }
    const fields = new URLSearchParams(Buffer.concat(body).toString());
    switch (pathname) {
      case '/api/v2/auth/login':
        assert.equal(fields.get('password'), password);
        res.setHeader('set-cookie', 'SID=' + session + '; HttpOnly; Path=/');
        return res.end('Ok.');
      case '/api/v2/app/version':
        return res.end('v4.6.0');
      case '/api/v2/app/webapiVersion':
        return res.end('2.8.3');
      case '/api/v2/app/preferences':
        return json({
          save_path: incoming,
          queueing_enabled: true,
          dht: true,
          max_ratio_enabled: false,
          max_ratio: -1,
          max_seeding_time_enabled: false,
          max_seeding_time: -1,
          max_ratio_act: 0,
        });
      case '/api/v2/torrents/categories':
        return json({ tv: { savePath: incoming }, movies: { savePath: incoming } });
      case '/api/v2/torrents/add': {
        const item = items.find((i) => i.category === fields.get('category'));
        assert.ok(item);
        assert.equal(new URL(fields.get('urls')).searchParams.get('xt'), 'urn:btih:' + item.hash);
        assert.equal(++item.submissions, 1);
        downloads.push({
          hash: item.hash,
          category: item.category,
          name: item.name,
          state: 'downloading',
          progress: 0.5,
          size: bytes,
          amount_left: bytes / 2,
          dlspeed: 0,
          upspeed: 0,
          ratio: 0,
          seeding_time: 0,
          ratio_limit: -2,
          seeding_time_limit: -2,
          inactive_seeding_time_limit: -1,
          seq_dl: false,
          f_l_piece_prio: false,
          auto_tmm: false,
          force_start: false,
          priority: 5,
          tags: '',
          save_path: incoming,
          content_path: item.source,
        });
        return res.end('Ok.');
      }
      case '/api/v2/torrents/info':
        return json(
          downloads.filter(
            (d) =>
              (!q.has('category') || q.get('category') === d.category) &&
              (!q.has('hashes') || q.get('hashes').split('|').includes(d.hash)),
          ),
        );
      case '/api/v2/torrents/files': {
        const item = downloads.find((d) => d.hash === q.get('hash'));
        assert.ok(item);
        return json([{ index: 0, name: item.name, size: bytes, progress: item.progress, priority: 1 }]);
      }
      case '/api/v2/torrents/properties':
        return json({
          save_path: incoming,
          total_size: bytes,
          addition_date: 1,
          completion_date: 2,
          seeding_time: 0,
        });
      default:
        res.writeHead(404);
        res.end();
    }
  }
  const server = createServer({ requestTimeout: 10000, headersTimeout: 5000 }, (req, res) => {
    serve(req, res).catch(() => {
      failure = true;
      res.destroy();
    });
  });
  server.maxConnections = 32;
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return {
    url: 'http://127.0.0.1:' + server.address().port,
    password,
    session,
    items,
    allowLookup(domain) {
      available.add(domain);
    },
    async complete() {
      assert.equal(downloads.length, 2);
      for (const item of items) {
        assert.equal(item.submissions, 1);
        await writeFile(item.source, item.bytes, { flag: 'wx' });
        Object.assign(
          downloads.find((d) => d.hash === item.hash),
          { progress: 1, amount_left: 0, state: 'uploading' },
        );
      }
    },
    async close() {
      const closed = once(server, 'close');
      server.close();
      server.closeAllConnections();
      await closed;
      assert.ok(!failure, 'Unexpected request to owned peers');
    },
  };
}
