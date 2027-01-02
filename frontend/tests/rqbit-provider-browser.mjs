// UI-only intercepted API browser contract for RQBit.
// Uses UI_URL when set, otherwise starts an isolated loopback Vite server.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { runProviderClientJourney } from './provider-client-matrix-harness.mjs';

const BAD_PASSWORD = 'rqbit-bad-password-11';
const GOOD_PASSWORD = 'rqbit-good-password-5f3c';

await runProviderClientJourney(
  {
    implementation: 'rqbit',
    providerName: 'RQBit fixture',
    transferProtocol: 'torrent',
    secretFieldLabel: 'Password',
    secrets: [BAD_PASSWORD, GOOD_PASSWORD],
    template: {
      implementation: 'rqbit',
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
        endpoint_hint: 'http://rqbit.example:3030',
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
      return { client_version: '8.0.0', domains, warnings: [] };
    },
    expectedTestText: /RQBit 8\.0\.0\. Torrent lists are readable for each configured category folder\./,
    async fillAndCheckInvalid({ page, editor, field, state }) {
      await field('Name').fill('RQBit fixture');
      await field('Endpoint').fill('http://rqbit.example:3030');
      await field('Download root (optional)').fill('relative/rqbit/');
      await field('TV download category').fill('tv-rqbit');
      await field('Movie scope').check();
      await field('Movie download category').fill('movies-rqbit');
      await field('Credential action').selectOption('replace');
      await field('Username').fill('rqbit-user');
      assert.equal(await field('Password').getAttribute('type'), 'password');
      await field('Password').fill(BAD_PASSWORD);

      // Client-side invalid check: non-absolute download root blocked before fetch.
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: /absolute RQBit download root/ }).waitFor();
      assert.equal(state.draftTests.length, 0);

      await field('Download root (optional)').fill('/downloads/rqbit');
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: 'Provider rejected authentication' }).waitFor();
      assert.equal(state.draftTests.length, 1);

      await field('Password').fill(GOOD_PASSWORD);
    },
    async verifyAfterReload({ field }) {
      assert.equal(await field('Endpoint').inputValue(), 'http://rqbit.example:3030');
      assert.equal(await field('Download root (optional)').inputValue(), '/downloads/rqbit');
      assert.equal(await field('TV download category').inputValue(), 'tv-rqbit');
      assert.equal(await field('Movie download category').inputValue(), 'movies-rqbit');
    },
  },
  { launch: () => launchChromium(), origin: process.env.UI_URL },
);
