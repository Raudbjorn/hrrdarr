// Lightweight self-contained Playwright harness mounting the real Svelte app via an owned Vite
// server with a unique temp cacheDir (never colliding with node_modules/.vite) and an in-process
// route handler for /api/**.
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

const root = fileURLToPath(new URL('../', import.meta.url));

export const defaultUiConfig = (extra = {}) => {
  const view = { layout: 'table', sort: 'title', descending: false, limit: 25, filters: [] };
  return {
    revision: 1,
    color_impaired_domains: [],
    library: {
      default_domain: 'tv',
      tv: { ...view, ...(extra.tv ?? {}) },
      movies: { ...view, ...(extra.movies ?? {}) },
    },
  };
};

export const emptyPage = (limit = 25, offset = 0) => ({ items: [], total: 0, limit, offset });

export const fulfillJson = (route, data, status = 200) =>
  status === 204
    ? route.fulfill({ status: 204, body: '' })
    : route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(data) });

export async function withMockApp(prefix, launch, handleApi, run, options = {}) {
  const cacheDir = await mkdtemp(join(tmpdir(), `hrr-${prefix}-`));
  const server = await createServer({
    root,
    cacheDir,
    configFile: false,
    logLevel: 'error',
    plugins: [svelte()],
    server: { host: '127.0.0.1', port: 0, hmr: false },
  });
  let browser;
  try {
    await server.listen();
    const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
    browser = await launch();
    const page = await browser.newPage({
      serviceWorkers: 'block',
      viewport: options.viewport ?? { width: 1280, height: 900 },
    });
    page.setDefaultTimeout(options.timeout ?? 20_000);
    const errors = [];
    page.on('pageerror', err => errors.push(`pageerror: ${err.stack || err.message}`));
    await page.route(url => url.pathname.startsWith('/api/'), async route => {
      const req = route.request();
      const url = new URL(req.url());
      const handled = await handleApi({ route, req, url, pathname: url.pathname, method: req.method() });
      if (handled === false && url.pathname==='/api/v1/workspace-counts')return fulfillJson(route,{downloads:0,health_issues:0});
      if (handled === false) {
        console.error('[mock-app unhandled]', req.method(), url.pathname + url.search);
        return fulfillJson(route, { error: { code: 'unhandled_mock_route', message: `${req.method()} ${url.pathname}` } }, 404);
      }
    });
    await run({ page, origin, errors });
  } finally {
    await browser?.close();
    await server.close();
    await rm(cacheDir, { recursive: true, force: true });
  }
}
