// UI-only intercepted API browser contract for Hadouken.
// Uses UI_URL when set, otherwise starts an isolated loopback Vite server.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { runProviderClientJourney } from './provider-client-matrix-harness.mjs';

const BAD_PASSWORD = 'hadouken-expired-secret-01';
const GOOD_PASSWORD = 'hadouken-valid-secret-9c41';

await runProviderClientJourney(
  {
    implementation: 'hadouken',
    providerName: 'Hadouken fixture',
    transferProtocol: 'torrent',
    secretFieldLabel: 'Password',
    secrets: [BAD_PASSWORD, GOOD_PASSWORD],
    template: {
      implementation: 'hadouken',
      supported_media: ['tv', 'movies'],
      priority: 1,
      enabled: false,
      presets: [],
      defaults: {
        kind: 'label_torrent_client',
        recent_priority: 'last',
        older_priority: 'last',
        add_paused: false,
        tags: [],
        endpoint_hint: 'http://hadouken.example:7070',
        tv_category: 'sonarr-tv',
        movie_category: 'radarr',
      },
    },
    rejectDraft(config) {
      if (config.credentials?.password === BAD_PASSWORD) {
        return {
          status: 502,
          code: 'authentication',
          message: 'Provider rejected authentication',
        };
      }
      return null;
    },
    buildTestResult(domains) {
      return { client_version: '5.1.0', domains, warnings: [] };
    },
    expectedTestText: /Hadouken 5\.1\.0\. Torrent lists are readable for each configured label\./,
    async fillAndCheckInvalid({ page, editor, field, state }) {
      await field('Name').fill('Hadouken fixture');
      await field('Endpoint').fill('http://hadouken.example:7070');
      await field('TV download category').fill('tv-hd');
      await field('Movie scope').check();
      await field('Movie download category').fill('tv-hd');
      await field('Username').fill('hadouken-user');
      assert.equal(await field('Password').getAttribute('type'), 'password');
      await field('Password').fill(BAD_PASSWORD);

      // Client-side invalid check: shared TV/Movie label must not contact the server.
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: /TV and movie labels must differ/ }).waitFor();
      assert.equal(state.draftTests.length, 0);

      // Fix label, trigger server-side auth rejection, confirm secret never leaks.
      await field('Movie download category').fill('movies-hd');
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: 'Provider rejected authentication' }).waitFor();
      assert.equal(state.draftTests.length, 1);

      await field('Password').fill(GOOD_PASSWORD);
    },
    async verifyAfterReload({ field }) {
      assert.equal(await field('Endpoint').inputValue(), 'http://hadouken.example:7070');
      assert.equal(await field('TV download category').inputValue(), 'tv-hd');
      assert.equal(await field('Movie download category').inputValue(), 'movies-hd');
    },
  },
  { launch: () => launchChromium(), origin: process.env.UI_URL },
);
