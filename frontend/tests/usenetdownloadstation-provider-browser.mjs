// UI-only intercepted API browser contract for UsenetDownloadStation.
// Uses UI_URL when set, otherwise starts an isolated loopback Vite server.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { runProviderClientJourney } from './provider-client-matrix-harness.mjs';

const BAD_PASSWORD = 'dsm-nzb-bad-password-00';
const GOOD_PASSWORD = 'dsm-nzb-good-password-4e0f';

await runProviderClientJourney(
  {
    implementation: 'usenetdownloadstation',
    providerName: 'Usenet Download Station fixture',
    transferProtocol: 'usenet',
    secretFieldLabel: 'Password',
    secrets: [BAD_PASSWORD, GOOD_PASSWORD],
    template: {
      implementation: 'usenetdownloadstation',
      supported_media: ['tv', 'movies'],
      priority: 1,
      enabled: false,
      presets: [],
      defaults: {
        kind: 'usenet_client',
        recent_priority: 'default',
        older_priority: 'default',
        tags: [],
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
      return { client_version: '3.8.16-3825', domains, warnings: [] };
    },
    expectedTestText: /Download Station 3\.8\.16-3825\. NZB task lists are readable for each configured category\./,
    async fillAndCheckInvalid({ page, editor, field, state }) {
      await field('Name').fill('Usenet Download Station fixture');
      await field('Endpoint').fill('https://nas.example:5001');
      await field('TV download directory').fill('/downloads/nzb/tv');
      await field('TV download category').fill('tv-dsm-nzb');
      await field('Movie scope').check();
      await field('Movie download directory').fill('/downloads/nzb/movies');
      await field('Movie download category').fill('TV-DSM-NZB');
      await field('Username').fill('dsm-nzb-user');
      assert.equal(await field('Password').getAttribute('type'), 'password');
      await field('Password').fill(BAD_PASSWORD);

      // Client-side invalid check: shared TV/Movie categories rejected before fetch.
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: /TV and movie categories must differ/ }).waitFor();
      assert.equal(state.draftTests.length, 0);

      await field('Movie download category').fill('movies-dsm-nzb');
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: 'Provider rejected authentication' }).waitFor();
      assert.equal(state.draftTests.length, 1);

      await field('Password').fill(GOOD_PASSWORD);
    },
    async verifyAfterReload({ field }) {
      assert.equal(await field('Endpoint').inputValue(), 'https://nas.example:5001');
      assert.equal(await field('TV download directory').inputValue(), '/downloads/nzb/tv');
      assert.equal(await field('TV download category').inputValue(), 'tv-dsm-nzb');
      assert.equal(await field('Movie download directory').inputValue(), '/downloads/nzb/movies');
      assert.equal(await field('Movie download category').inputValue(), 'movies-dsm-nzb');
    },
  },
  { launch: () => launchChromium(), origin: process.env.UI_URL },
);
