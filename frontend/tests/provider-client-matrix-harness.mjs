import { watchConfirms } from './playwright.mjs';
// Shared loopback Vite + stateful mock API harness for per-client ProviderPanel browser tests.
// Supports both external `UI_URL` (fixture/harness) and standalone self-started loopback Vite.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { navigate } from './workspace.mjs';

const frontendDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const VITE_START_MS = 30_000;
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function startVite() {
  const env = { ...process.env };
  delete env.HRRDARR_API_ORIGIN;
  const child = spawn(
    process.execPath,
    [path.join(frontendDir, 'node_modules/vite/bin/vite.js'), '--host', '127.0.0.1', '--port', '0', '--bypass-lock'],
    { cwd: frontendDir, stdio: ['ignore', 'pipe', 'pipe'], env },
  );
  return new Promise((resolve, reject) => {
    let out = '';
    const timer = setTimeout(() => {
      child.kill('SIGTERM');
      reject(new Error(`Vite did not start in time:\n${out}`));
    }, VITE_START_MS);
    const onData = (chunk) => {
      out += chunk.toString().replace(/\x1b\[[0-9;]*m/g, '');
      const match = out.match(/http:\/\/127\.0\.0\.1:(\d+)\//);
      if (match) {
        clearTimeout(timer);
        resolve({ child, url: `http://127.0.0.1:${match[1]}` });
      }
    };
    child.stdout.on('data', onData);
    child.stderr.on('data', onData);
    child.on('exit', (code) => {
      clearTimeout(timer);
      reject(new Error(`Vite exited early (${code}):\n${out}`));
    });
  });
}

const INDEXER_DEFAULTS = {
  kind: 'indexer',
  tv: {
    categories: [5000],
    anime_categories: [],
    anime_standard_format_search: false,
    enable_rss: true,
    enable_automatic_search: true,
    enable_interactive_search: true,
    download_client_id: null,
  },
  movies: {
    categories: [2000],
    remove_year: false,
    enable_rss: true,
    enable_automatic_search: true,
    enable_interactive_search: true,
    download_client_id: null,
  },
};

function indexerTemplate(protocol) {
  return {
    implementation: protocol === 'usenet' ? 'newznab' : 'torznab',
    supported_media: ['tv', 'movies'],
    priority: 1,
    enabled: false,
    presets: [],
    defaults: INDEXER_DEFAULTS,
  };
}

const UI_DEFAULTS = { layout: 'table', sort: 'title', descending: false, limit: 25, filters: [] };

export async function runProviderClientJourney(spec, { launch, origin: externalOrigin }) {
  let vite = null;
  let origin = externalOrigin;
  if (origin) {
    assert.equal(new URL(origin).hostname, '127.0.0.1');
  } else {
    const started = await startVite();
    vite = started.child;
    origin = started.url;
  }

  let browser;
  try {
    browser = await launch();
    const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
    page.setDefaultTimeout(12_000);
    const errors = [];
    const leaks = [];
    page.on('pageerror', (err) => errors.push(err.message));
    void watchConfirms(page, message => {
      if (message.includes('Discard unsaved provider changes')) {
        return true;
      }
      errors.push(`Unexpected dialog: ${message}`);
      return false;
    });

    const secrets = spec.secrets ?? [];
    const state = {
      providers: [],
      draftTests: [],
      creates: [],
      updates: [],
      savedTests: [],
      nextFaultPut: null,
      seq: 1,
    };

    const providerUuid = (n) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
    const cdh = (media_type) => ({
      media_type,
      enabled: true,
      defined: false,
      locally_edited: false,
      revision: 1,
      effective_scopes: 0,
      observation_disabled_scopes: 0,
      reconciliation_pending: false,
      reconciliation_reason: null,
    });
    const policy = (provider_id, media_type) => ({
      provider_id,
      media_type,
      revision: 1,
      provider_revision: 1,
      enabled: false,
      mode: 'copy',
      intent: 'inherited',
      requested_enabled: false,
      observation_suppressed: false,
    });

    await page.route('**/api/**', async (route) => {
      const req = route.request();
      const url = new URL(req.url());
      const p = url.pathname;
      const m = req.method();
      const send = (body, status = 200) => {
        const text = status === 204 ? '' : JSON.stringify(body);
        if (secrets.some((s) => text.includes(s))) leaks.push(`${m} ${p}`);
        return route.fulfill({
          status,
          contentType: status === 204 ? undefined : 'application/json',
          body: text,
        });
      };

      if (p === '/api/v1/config/ui') {
        return send({ revision: 1, library: { default_domain: 'tv', tv: UI_DEFAULTS, movies: UI_DEFAULTS } });
      }
      if (p === '/api/v1/providers/schema') {
        const kind = url.searchParams.get('kind');
        return send({
          templates: kind === 'download_client' ? [spec.template] : [indexerTemplate(spec.transferProtocol)],
        });
      }
      if (p === '/api/v1/tv/tags' || p === '/api/v1/movies/tags') return send([]);
      if (p === '/api/v1/tv/series' || p === '/api/v1/movies') {
        return send({ items: [], total: 0, offset: 0, limit: 25 });
      }
      if (p === '/api/v1/tv/completed-download-handling') return send(cdh('tv'));
      if (p === '/api/v1/movies/completed-download-handling') return send(cdh('movies'));
      if (p === '/api/v1/download-refresh/schedules') return send([]);
      if (p === '/api/v1/rss/schedules') return send([]);
      const policyMatch = p.match(/^\/api\/v1\/download-processing\/policies\/([0-9a-f-]{36})\/(tv|movies)$/);
      if (policyMatch) return send(policy(policyMatch[1], policyMatch[2]));

      if (p === '/api/v1/providers/test-draft' && m === 'POST') {
        const body = req.postDataJSON();
        state.draftTests.push(body);
        const failure = spec.rejectDraft?.(body.config);
        if (failure) {
          return send({ error: { code: failure.code, message: failure.message } }, failure.status);
        }
        const domains = ['tv', 'movies'].filter((d) => body.config.settings[d]);
        return send({
          source: body.source ?? null,
          unresolved_folders: [],
          result: spec.buildTestResult(domains),
        });
      }

      if (p === '/api/v1/providers' && m === 'GET') {
        return send({ items: state.providers, total: state.providers.length, offset: 0, limit: 25 });
      }
      if (p === '/api/v1/providers' && m === 'POST') {
        const body = req.postDataJSON();
        state.creates.push(body);
        const failure = spec.rejectDraft?.(body);
        if (failure) {
          return send({ error: { code: failure.code, message: failure.message } }, failure.status);
        }
        const hasCreds = body.credentials !== undefined && body.credentials !== null;
        const created = {
          id: providerUuid(state.seq++),
          name: body.name,
          enabled: body.enabled,
          priority: body.priority,
          revision: 1,
          has_credentials: hasCreds,
          test_supported: true,
          test_status: 'never_tested',
          last_test: null,
          settings: body.settings,
        };
        state.providers.push(created);
        return send(created, 201);
      }

      const waitMatch = p.match(/^\/api\/v1\/providers\/([0-9a-f-]{36})\/waiting-downloads$/);
      if (waitMatch && m === 'GET') return send({ count: 0 });

      const testMatch = p.match(/^\/api\/v1\/providers\/([0-9a-f-]{36})\/test$/);
      if (testMatch && m === 'POST') {
        const current = state.providers.find((item) => item.id === testMatch[1]);
        if (!current) return send({ error: { code: 'not_found', message: 'Not found' } }, 404);
        state.savedTests.push({ id: current.id, revision: current.revision });
        const domains = ['tv', 'movies'].filter((d) => current.settings[d]);
        current.test_status = 'success';
        current.last_test = { tested_at: 1700000000, revision: current.revision, error_code: null };
        return send({
          provider_id: current.id,
          revision: current.revision,
          unresolved_folders: [],
          result: spec.buildTestResult(domains),
        });
      }

      const itemMatch = p.match(/^\/api\/v1\/providers\/([0-9a-f-]{36})$/);
      if (itemMatch) {
        const current = state.providers.find((item) => item.id === itemMatch[1]);
        if (!current) return send({ error: { code: 'not_found', message: 'Not found' } }, 404);
        if (m === 'GET') return send(current);
        if (m === 'PUT') {
          const body = req.postDataJSON();
          state.updates.push(body);
          if (body.revision !== current.revision) {
            return send(
              { error: { code: 'provider_revision_conflict', message: 'Revision conflict.' } },
              409,
            );
          }
          current.name = body.name;
          current.enabled = body.enabled;
          current.priority = body.priority;
          current.settings = body.settings;
          current.revision += 1;
          if (Object.hasOwn(body, 'credentials')) {
            current.has_credentials = body.credentials !== null;
          }
          if (state.nextFaultPut === 'commit-then-502') {
            state.nextFaultPut = null;
            return send({ error: { code: 'bad_gateway', message: 'Bad gateway after commit' } }, 502);
          }
          return send(current);
        }
      }

      return send({ error: { code: 'not_found', message: `Unmocked ${m} ${p}` } }, 404);
    });

    await page.goto(`${origin}/#/settings/providers`);
    const editor = page.getByRole('article', { name: 'Provider editor' });
    const list = page.getByRole('complementary', { name: 'Saved providers' });
    const SELECT_PREFIXES = new Set([
      'Provider type',
      'Credential action',
      'TV placement',
      'Movie placement',
      'TV recent priority',
      'TV older priority',
      'Movie recent priority',
      'Movie older priority',
      'TV bound download client',
      'Movie bound download client',
    ]);
    const field = (label) =>
      SELECT_PREFIXES.has(label)
        ? editor.getByLabel(new RegExp(`^${label}`))
        : editor.getByLabel(label, { exact: true });

    // 1. Open New provider -> select client -> starts disabled by default.
    await page.getByRole('button', { name: 'New provider', exact: true }).click();
    await field('Provider type').selectOption(spec.implementation);
    await editor.getByText('New provider: disabled until saved and enabled.', { exact: true }).waitFor();

    // 2. Fill initial valid + invalid checks (client-side & server-side rejections).
    await spec.fillAndCheckInvalid({ page, editor, field, state });
    assert.equal(state.providers.length, 0, 'Invalid drafts must never persist');
    for (const secret of secrets) {
      assert.equal((await page.content()).includes(secret), false, 'Secret must not render in DOM');
    }

    // 3. Disabled -> Draft test.
    await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
    await page.getByText('Draft test passed. No settings were saved or enabled.', { exact: true }).waitFor();
    await page.getByText(spec.expectedTestText).waitFor();
    const lastDraft = state.draftTests.at(-1);
    assert.equal(lastDraft.config.enabled, false, 'Draft test must stay disabled');
    assert.equal(lastDraft.config.settings.implementation, spec.implementation);
    assert.equal(state.providers.length, 0, 'Draft test must not create a provider');

    const waitIdle = async () => {
      await editor.getByText('Working on provider…', { exact: true }).waitFor({ state: 'hidden' });
    };

    // 4. Save disabled.
    await editor.getByRole('button', { name: 'Save disabled', exact: true }).click();
    await editor.getByText('Saved status: Disabled.', { exact: true }).waitFor();
    await editor.getByText(/^Saved revision 1\./).waitFor();
    await waitIdle();
    assert.equal(state.creates.length, 1);
    assert.equal(state.creates[0].enabled, false);
    const savedId = state.providers[0].id;

    // 5. Reload round-trip + masked secret retention.
    await page.reload();
    await list.getByRole('button', { name: new RegExp(`^${spec.providerName}\\b`) }).click();
    await editor.getByRole('heading', { name: spec.providerName, exact: true }).waitFor();
    await editor.getByText('Saved status: Disabled.', { exact: true }).waitFor();
    await waitIdle();
    await spec.verifyAfterReload({ page, editor, field });
    if (spec.secretFieldLabel) {
      assert.equal(await field('Credential action').inputValue(), 'preserve');
      assert.equal(await editor.getByLabel(spec.secretFieldLabel, { exact: true }).count(), 0);
      await editor.getByText(/Credentials: stored \(write-only\)\./).waitFor();
      const html = await page.content();
      for (const secret of secrets) {
        assert.equal(html.includes(secret), false, 'Stored secret must never appear in DOM');
      }
    } else {
      assert.equal(await editor.getByLabel(/^Credential action/).count(), 0);
      await editor.getByText(/Credentials: none stored\./).waitFor();
    }

    // 6. Explicit enable + saved test + masked secret omission on PUT.
    await editor.getByRole('button', { name: 'Save and enable', exact: true }).click();
    await editor.getByText('Saved status: Enabled.', { exact: true }).waitFor();
    await editor.getByText(/^Saved revision 2\./).waitFor();
    await waitIdle();
    assert.equal(state.updates.length, 1);
    assert.equal(state.updates[0].enabled, true);
    assert.equal(Object.hasOwn(state.updates[0], 'credentials'), false, 'Preserved credentials must be omitted on PUT');

    await editor.getByRole('button', { name: 'Test saved provider', exact: true }).click();
    await page.getByText('Saved connection test completed.', { exact: true }).waitFor();
    await page.getByText(spec.expectedTestText).waitFor();
    await waitIdle();
    assert.equal(state.savedTests.length, 1);

    // 7. Wrong domain isolation check.
    if (spec.tvOnly) {
      assert.equal(await field('Movie scope').isDisabled(), true, 'TV-only client must disable Movie scope');
      assert.equal(await field('Movie scope').isChecked(), false, 'TV-only client must leave Movie scope unchecked');
      assert.equal(state.providers[0].settings.movies, null);
    } else {
      await field('Movie scope').uncheck();
      await editor.getByRole('button', { name: 'Save and enable', exact: true }).click();
      await editor.getByText(/^Saved revision 3\./).waitFor();
      await waitIdle();
      assert.equal(state.providers[0].settings.movies, null, 'Disabling Movie scope must clear movies settings');
    }
    const eligibility = editor.getByRole('definition');
    assert.ok((await eligibility.allTextContents()).some((t) => t.trim() === 'Not configured'));

    // Verify wrong-domain exclusion in an indexer's bound download client picker.
    await page.getByRole('button', { name: 'New provider', exact: true }).click();
    await field('Provider type').selectOption(spec.transferProtocol === 'usenet' ? 'newznab' : 'torznab');
    await field('Movie scope').check();
    const tvBinding = field('TV bound download client');
    const movieBinding = field('Movie bound download client');
    assert.equal(await tvBinding.locator(`option[value="${savedId}"]`).count(), 1, 'Enabled TV client should appear for TV scope');
    assert.equal(await movieBinding.locator(`option[value="${savedId}"]`).count(), 0, 'TV-only client must not appear for Movie scope');

    // 8. Reload recovery after an uncertain write (502 after commit) + App-level unresolved write UUID banner.
    await list.getByRole('button', { name: new RegExp(`^${spec.providerName}\\b`) }).click();
    await editor.getByRole('heading', { name: spec.providerName, exact: true }).waitFor();
    const expectedRevision = state.providers[0].revision;
    const updatesBeforeFault = state.updates.length;
    await field('Priority').fill('2');
    state.nextFaultPut = 'commit-then-502';
    await editor.getByRole('button', { name: 'Save and enable', exact: true }).click();
    await page.getByRole('alert').filter({ hasText: /may have committed/i }).waitFor();

    const banner = page.getByTestId('unresolved-write-banner');
    await banner.waitFor();
    const bannerItem = banner.locator('[data-unresolved-key="settings:providers"]');
    await bannerItem.waitFor();
    const requestUuid = await bannerItem.getAttribute('data-request-id');
    assert.match(requestUuid ?? '', UUID_RE, 'App banner must display a valid request UUID');

    // Survives route transition to Settings and reconciles back to Providers.
    await navigate(page, 'Settings');
    await bannerItem.waitFor();
    assert.equal(await bannerItem.getAttribute('data-request-id'), requestUuid);
    await bannerItem.getByRole('button', { name: 'Reconcile', exact: true }).click();
    await editor.getByRole('button', { name: 'Reload saved provider', exact: true }).click();
    await editor.getByText(new RegExp(`^Saved revision ${expectedRevision + 1}\\.`)).waitFor();
    assert.equal(await field('Priority').inputValue(), '2');
    await banner.waitFor({ state: 'hidden' });
    assert.equal(state.updates.length, updatesBeforeFault + 1, 'Uncertain write must never auto-retry');

    assert.deepEqual(leaks, [], `Secrets leaked in API responses: ${leaks.join(', ')}`);
    assert.deepEqual(errors, [], `Page errors: ${errors.join('; ')}`);
    console.log(
      `PASS ${spec.implementation} provider browser: disabled->draft test->save->reload->explicit enable, invalid settings, masked secret retention, wrong domain isolation, and uncertain-write reload recovery.`,
    );
  } finally {
    await browser?.close();
    vite?.kill('SIGTERM');
  }
}
