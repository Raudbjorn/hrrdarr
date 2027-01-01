// UI-only intercepted API browser contract for NZBVortex.
// Uses UI_URL when set, otherwise starts an isolated loopback Vite server.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { runProviderClientJourney } from './provider-client-matrix-harness.mjs';

const BAD_KEY = 'nzbvortex-bad-key-00';
const GOOD_KEY = 'nzbvortex-good-key-7b2e';

await runProviderClientJourney(
  {
    implementation: 'nzbvortex',
    providerName: 'NZBVortex fixture',
    transferProtocol: 'usenet',
    secretFieldLabel: 'API key',
    secrets: [BAD_KEY, GOOD_KEY],
    template: {
      implementation: 'nzbvortex',
      supported_media: ['tv', 'movies'],
      priority: 1,
      enabled: false,
      presets: [],
      defaults: {
        kind: 'usenet_client',
        recent_priority: 'normal',
        older_priority: 'normal',
        tags: [],
      },
    },
    rejectDraft(config) {
      if (config.credentials?.api_key === BAD_KEY) {
        return {
          status: 502,
          code: 'authentication',
          message: 'Provider rejected authentication',
        };
      }
      return null;
    },
    buildTestResult(domains) {
      return { nzbvortex_version: '3.4.3', api_level: '2.3', domains };
    },
    expectedTestText: /NZBVortex 3\.4\.3, API 2\.3\. The configured groups are available\./,
    async fillAndCheckInvalid({ page, editor, field, state }) {
      await field('Name').fill('NZBVortex fixture');
      await field('Endpoint').fill('https://vortex.example:4321');
      await field('TV download category').fill('tv-vortex');
      await field('Movie scope').check();
      await field('Movie download category').fill('TV-VORTEX');
      assert.equal(await field('API key').getAttribute('type'), 'password');
      await field('API key').fill(BAD_KEY);

      // Client-side invalid check: case-insensitive shared category rejected before fetch.
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: /TV and movie categories must differ/ }).waitFor();
      assert.equal(state.draftTests.length, 0);

      await field('Movie download category').fill('movies-vortex');
      await field('TV recent priority').selectOption('high');
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: 'Provider rejected authentication' }).waitFor();
      assert.equal(state.draftTests.length, 1);

      await field('API key').fill(GOOD_KEY);
    },
    async verifyAfterReload({ field }) {
      assert.equal(await field('Endpoint').inputValue(), 'https://vortex.example:4321');
      assert.equal(await field('TV download category').inputValue(), 'tv-vortex');
      assert.equal(await field('Movie download category').inputValue(), 'movies-vortex');
      assert.equal(await field('TV recent priority').inputValue(), 'high');
    },
  },
  { launch: () => launchChromium(), origin: process.env.UI_URL },
);
