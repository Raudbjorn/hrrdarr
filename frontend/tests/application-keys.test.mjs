import assert from 'node:assert/strict';
import test from 'node:test';
import { parseApplicationKeyList } from '../src/lib/application-keys.ts';

test('accepts mixed environment-managed revision 0 rows alongside unmanaged rows', () => {
  const rows = parseApplicationKeyList([
    { application: 'radarr', revision: 2, configured: true, managed_by_environment: false, extra: 'ignored' },
    { application: 'sonarr', revision: 0, configured: true, managed_by_environment: true },
    { application: 'native', revision: 0, configured: false, managed_by_environment: false },
  ]);
  assert.deepEqual(rows, [
    { application: 'native', revision: 0, configured: false, managed_by_environment: false },
    { application: 'sonarr', revision: 0, configured: true, managed_by_environment: true },
    { application: 'radarr', revision: 2, configured: true, managed_by_environment: false },
  ]);
});

test('rejects invalid configured/revision or managed_by_environment combinations', () => {
  // Unmanaged configured row still requires revision > 0.
  assert.equal(
    parseApplicationKeyList([
      { application: 'native', revision: 0, configured: true, managed_by_environment: false },
      { application: 'sonarr', revision: 0, configured: false, managed_by_environment: false },
      { application: 'radarr', revision: 0, configured: false, managed_by_environment: false },
    ]),
    null,
  );
  // Environment-managed row cannot report configured: false.
  assert.equal(
    parseApplicationKeyList([
      { application: 'native', revision: 0, configured: false, managed_by_environment: false },
      { application: 'sonarr', revision: 0, configured: false, managed_by_environment: true },
      { application: 'radarr', revision: 0, configured: false, managed_by_environment: false },
    ]),
    null,
  );
  // Missing managed_by_environment boolean is rejected.
  assert.equal(
    parseApplicationKeyList([
      { application: 'native', revision: 0, configured: false },
      { application: 'sonarr', revision: 0, configured: false },
      { application: 'radarr', revision: 0, configured: false },
    ]),
    null,
  );
});
