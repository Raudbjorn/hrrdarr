// UI-only intercepted API browser contract for Vuze (Transmission RPC).
// Uses UI_URL when set, otherwise starts an isolated loopback Vite server.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { runProviderClientJourney } from './provider-client-matrix-harness.mjs';

const BAD_PASSWORD = 'vuze-bad-password-22';
const GOOD_PASSWORD = 'vuze-good-password-3d8a';

await runProviderClientJourney(
  {
    implementation: 'vuze',
    providerName: 'Vuze fixture',
    transferProtocol: 'torrent',
    secretFieldLabel: 'Password',
    secrets: [BAD_PASSWORD, GOOD_PASSWORD],
    template: {
      implementation: 'vuze',
      supported_media: ['tv', 'movies'],
      priority: 1,
      enabled: false,
      presets: [],
      defaults: {
        kind: 'transmission_client',
        recent_priority: 'last',
        older_priority: 'last',
        add_paused: false,
        tags: [],
        endpoint_hint: 'http://vuze.example:9091/transmission',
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
      return {
        transmission_version: '5.7.6',
        rpc_version: 15,
        labels_supported: false,
        domains,
        warnings: ['labels_unsupported'],
      };
    },
    expectedTestText: /Vuze 5\.7\.6; RPC 15\./,
    async fillAndCheckInvalid({ page, editor, field, state }) {
      await field('Name').fill('Vuze fixture');
      await field('Host').fill('vuze.example');
      await field('Port').fill('9091');
      await field('URL base').fill('/transmission');
      await field('TV download category').fill('tv-vuze');
      await field('Movie scope').check();
      await field('Movie download category').fill('tv-vuze');
      await field('Credential action').selectOption('replace');
      await field('Username').fill('vuze-user');
      assert.equal(await field('Password').getAttribute('type'), 'password');
      await field('Password').fill(BAD_PASSWORD);

      // Client-side invalid check: shared categories rejected before fetch.
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: /TV and movie categories must differ/ }).waitFor();
      assert.equal(state.draftTests.length, 0);

      // Also verify nested directories are rejected client-side.
      await field('TV placement').selectOption('directory');
      await field('Movie placement').selectOption('directory');
      await field('TV download directory').fill('/downloads/vuze');
      await field('Movie download directory').fill('/downloads/vuze/movies');
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: /must not be the same or nested/ }).waitFor();
      assert.equal(state.draftTests.length, 0);

      // Switch back to valid distinct categories and test server-side auth error.
      await field('TV placement').selectOption('category');
      await field('Movie placement').selectOption('category');
      await field('TV download category').fill('tv-vuze');
      await field('Movie download category').fill('movies-vuze');
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: 'Provider rejected authentication' }).waitFor();
      assert.equal(state.draftTests.length, 1);

      await field('Password').fill(GOOD_PASSWORD);
    },
    async verifyAfterReload({ field }) {
      assert.equal(await field('Host').inputValue(), 'vuze.example');
      assert.equal(await field('Port').inputValue(), '9091');
      assert.equal(await field('URL base').inputValue(), '/transmission');
      assert.equal(await field('TV download category').inputValue(), 'tv-vuze');
      assert.equal(await field('Movie download category').inputValue(), 'movies-vuze');
    },
  },
  { launch: () => launchChromium(), origin: process.env.UI_URL },
);
