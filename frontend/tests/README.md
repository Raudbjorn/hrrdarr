# Frontend test strata

The existing flat directory is intentionally preserved during the first migration step because
browser scripts import shared fixtures by relative path. The naming contract is now explicit:

- `*.test.mjs` — fast Node unit/API/state tests; run with `npm run test:unit`.
- `*-browser.mjs` — opt-in Playwright/browser workflows; run the smoke workflow with
  `npm run test:e2e` or invoke a named browser script after starting its fixture.
- `playwright.mjs`, `automation-fixture.mjs`, `installed-*.mjs`, `screenshots.mjs` and
  `workspace.mjs` — harness infrastructure; the harness self-checks run with
  `npm run test:harness`.

Future moves into `unit/`, `e2e/` and `harness/` must update imports in one change and keep
these scripts as compatibility entry points until CI and local workflows have migrated.
