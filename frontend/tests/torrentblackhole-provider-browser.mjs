// UI-only intercepted API browser contract for TorrentBlackhole.
// Uses UI_URL when set, otherwise starts an isolated loopback Vite server.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { runProviderClientJourney } from './provider-client-matrix-harness.mjs';

await runProviderClientJourney(
  {
    implementation: 'torrentblackhole',
    providerName: 'Torrent Blackhole fixture',
    transferProtocol: 'torrent',
    template: {
      implementation: 'torrentblackhole',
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
      await field('Name').fill('Torrent Blackhole fixture');
      await field('Handoff folder').fill('/downloads/torrents/same');
      await field('Watch folder').fill('/downloads/torrents/same');
      await field('Save magnet links as .magnet files').check();
      await field('TV download category').fill('tv-blackhole');
      await field('Movie scope').check();
      await field('Movie download category').fill('movies-blackhole');

      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: 'Handoff and watch folders must differ.' }).waitFor();
      assert.equal(state.draftTests.length, 1);

      await field('Handoff folder').fill('/downloads/torrents/in');
      await field('Watch folder').fill('/downloads/torrents/out');
    },
    async verifyAfterReload({ field }) {
      assert.equal(await field('Handoff folder').inputValue(), '/downloads/torrents/in');
      assert.equal(await field('Watch folder').inputValue(), '/downloads/torrents/out');
      assert.equal(await field('Save magnet links as .magnet files').isChecked(), true);
      assert.equal(await field('TV download category').inputValue(), 'tv-blackhole');
      assert.equal(await field('Movie download category').inputValue(), 'movies-blackhole');
    },
  },
  { launch: () => launchChromium(), origin: process.env.UI_URL },
);
