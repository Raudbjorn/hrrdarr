// UI-only intercepted API browser contract for UsenetBlackhole.
// Uses UI_URL when set, otherwise starts an isolated loopback Vite server.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { runProviderClientJourney } from './provider-client-matrix-harness.mjs';

await runProviderClientJourney(
  {
    implementation: 'usenetblackhole',
    providerName: 'Usenet Blackhole fixture',
    transferProtocol: 'usenet',
    template: {
      implementation: 'usenetblackhole',
      supported_media: ['tv', 'movies'],
      priority: 1,
      enabled: false,
      presets: [],
      defaults: {
        kind: 'watch_folder',
        read_only: true,
        save_magnet_files: false,
        grace_seconds: 120,
      },
    },
    rejectDraft(config) {
      if (config.settings.handoff_folder === config.settings.watch_folder) {
        return {
          status: 400,
          code: 'invalid_provider_settings',
          message: 'Handoff and watch folders must differ.',
        };
      }
      return null;
    },
    buildTestResult(domains) {
      return { domains, grace_seconds: 120 };
    },
    expectedTestText: /Category folders are accessible\. Watch folders are read-only\. Output grace period is 120 seconds\./,
    async fillAndCheckInvalid({ page, editor, field, state }) {
      assert.equal(await editor.getByLabel('Save magnet links as .magnet files').count(), 0);
      await field('Name').fill('Usenet Blackhole fixture');
      await field('Handoff folder').fill('/downloads/usenet/shared');
      await field('Watch folder').fill('/downloads/usenet/shared');
      await field('TV download category').fill('tv-nzb-blackhole');
      await field('Movie scope').check();
      await field('Movie download category').fill('movies-nzb-blackhole');

      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: 'Handoff and watch folders must differ.' }).waitFor();
      assert.equal(state.draftTests.length, 1);

      await field('Handoff folder').fill('/downloads/usenet/in');
      await field('Watch folder').fill('/downloads/usenet/out');
    },
    async verifyAfterReload({ field }) {
      assert.equal(await field('Handoff folder').inputValue(), '/downloads/usenet/in');
      assert.equal(await field('Watch folder').inputValue(), '/downloads/usenet/out');
      assert.equal(await field('TV download category').inputValue(), 'tv-nzb-blackhole');
      assert.equal(await field('Movie download category').inputValue(), 'movies-nzb-blackhole');
    },
  },
  { launch: () => launchChromium(), origin: process.env.UI_URL },
);
