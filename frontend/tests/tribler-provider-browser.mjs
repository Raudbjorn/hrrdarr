// UI-only intercepted API browser contract for Tribler (TV-only client).
// Uses UI_URL when set, otherwise starts an isolated loopback Vite server.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { runProviderClientJourney } from './provider-client-matrix-harness.mjs';

const BAD_KEY = 'tribler-bad-key-99';
const GOOD_KEY = 'tribler-good-key-8d1a';

await runProviderClientJourney(
  {
    implementation: 'tribler',
    providerName: 'Tribler fixture',
    transferProtocol: 'torrent',
    tvOnly: true,
    secretFieldLabel: 'API key',
    secrets: [BAD_KEY, GOOD_KEY],
    template: {
      implementation: 'tribler',
      supported_media: ['tv'],
      priority: 1,
      enabled: false,
      presets: [],
      defaults: {
        kind: 'label_torrent_client',
        recent_priority: 'last',
        older_priority: 'last',
        add_paused: false,
        tags: [],
        endpoint_hint: 'http://tribler.example:20100',
        anonymity_level: 1,
        safe_seeding: true,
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
      assert.deepEqual(domains, ['tv']);
      return { client_version: '7.14.0', domains: ['tv'], warnings: [] };
    },
    expectedTestText: /Tribler 7\.14\.0\. Torrent lists are readable for each configured category folder\./,
    async fillAndCheckInvalid({ page, editor, field, state }) {
      assert.equal(await field('Movie scope').isDisabled(), true, 'Tribler must disable Movie scope');
      assert.equal(await field('Movie scope').isChecked(), false);
      await field('Name').fill('Tribler fixture');
      await field('Endpoint').fill('http://tribler.example:20100');
      await field('Anonymity hops').fill('2');
      await field('TV download category').fill('.');
      assert.equal(await field('API key').getAttribute('type'), 'password');
      await field('API key').fill(BAD_KEY);

      // Client-side invalid check: dot segment category rejected before fetch.
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: /cannot be a dot segment/ }).waitFor();
      assert.equal(state.draftTests.length, 0);

      await field('TV download category').fill('tv-tribler');
      await editor.getByRole('button', { name: 'Test draft', exact: true }).click();
      await page.getByRole('alert').filter({ hasText: 'Provider rejected authentication' }).waitFor();
      assert.equal(state.draftTests.length, 1);

      await field('API key').fill(GOOD_KEY);
    },
    async verifyAfterReload({ field }) {
      assert.equal(await field('Endpoint').inputValue(), 'http://tribler.example:20100');
      assert.equal(await field('Anonymity hops').inputValue(), '2');
      assert.equal(await field('Safe seeding').isChecked(), true);
      assert.equal(await field('TV download category').inputValue(), 'tv-tribler');
      assert.equal(await field('Movie scope').isDisabled(), true);
    },
  },
  { launch: () => launchChromium(), origin: process.env.UI_URL },
);
