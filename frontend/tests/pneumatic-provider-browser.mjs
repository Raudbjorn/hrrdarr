// UI-only intercepted API browser contract for Pneumatic.
// Uses UI_URL when set, otherwise starts an isolated loopback Vite server.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { runProviderClientJourney } from './provider-client-matrix-harness.mjs';

await runProviderClientJourney(
  {
    implementation: 'pneumatic',
    providerName: 'Pneumatic fixture',
    transferProtocol: 'usenet',
    template: {
      implementation: 'pneumatic',
      supported_media: ['tv', 'movies'],
      priority: 1,
      enabled: false,
      presets: [],
      defaults: {
        kind: 'watch_folder',
        read_only: false,
        save_magnet_files: false,
        grace_seconds: 0,
      },
    },
    rejectDraft(config) {
      if (config.settings.handoff_folder === config.settings.watch_folder) {
        return {
          status: 400,
          code: 'invalid_provider_settings',
          message: 'NZB and Kodi STRM folders must differ.',
        };
      }
      return null;
    },
    buildTestResult(domains) {
      return { domains, grace_seconds: 0 };
    },
    expectedTestText: /Both NZB and STRM category folders are accessible\./,
    async fillAndCheckInvalid({ page, editor, field, state }) {
      await field('Name').fill('Pneumatic fixture');
      await field('NZB folder').fill('/downloads/pneumatic/same');
      await field('Kodi STRM folder').fill('/downloads/pneumatic/same');
      await field('TV download category').fill('tv-pneumatic');
      await field('Movie scope').check();
      await field('Movie download category').fill('movies-pneumatic');

      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: 'NZB and Kodi STRM folders must differ.' }).waitFor();
      assert.equal(state.draftTests.length, 1);

      await field('NZB folder').fill('/downloads/pneumatic/nzb');
      await field('Kodi STRM folder').fill('/downloads/pneumatic/strm');
    },
    async verifyAfterReload({ field }) {
      assert.equal(await field('NZB folder').inputValue(), '/downloads/pneumatic/nzb');
      assert.equal(await field('Kodi STRM folder').inputValue(), '/downloads/pneumatic/strm');
      assert.equal(await field('TV download category').inputValue(), 'tv-pneumatic');
      assert.equal(await field('Movie download category').inputValue(), 'movies-pneumatic');
    },
  },
  { launch: () => launchChromium(), origin: process.env.UI_URL },
);
