import assert from 'node:assert/strict';
import test from 'node:test';
import { formatDay, formatInstant, formatSeconds, showTimesIn } from '../src/lib/instant.ts';

process.env.TZ = 'America/New_York';
const instant = '2026-12-23T23:18:25Z';
const display = { locale: 'sv-SE', time_zone: 'UTC', date_style: 'full', time_style: 'twenty_four' };
const plain = text => text.replaceAll('\u202f', ' ');

test('times follow the saved locale, zone and clock', () => {
  showTimesIn(display);
  assert.equal(formatInstant(instant), '23 dec. 2026 23:18:25 UTC');
  assert.equal(formatSeconds(Date.parse(instant) / 1000), formatInstant(instant));
  showTimesIn({ ...display, locale: 'en-US', time_style: 'twelve' });
  assert.equal(plain(formatInstant(instant)), 'Dec 23, 2026, 11:18:25 PM UTC');
  showTimesIn({ ...display, locale: 'en-GB', time_zone: 'Asia/Tokyo', date_style: 'short' });
  assert.match(formatInstant(instant), /^24\/12\/2026, 08:18:25 (GMT\+9|JST)$/);
});

test('the browser zone is used without a label unless another one is chosen', () => {
  showTimesIn({ ...display, locale: 'en-GB', time_zone: 'local' });
  assert.equal(formatInstant(instant), '23 Dec 2026, 18:18:25');
  showTimesIn(undefined);
  assert.match(formatInstant(instant), /2026/);
  // A zone this browser does not know.
  showTimesIn({ ...display, locale: 'en-GB', time_zone: 'Mars/Olympus' });
  assert.equal(formatInstant(instant), '23 Dec 2026, 23:18:25 UTC');
});

test('stored text without a zone is UTC, and a date alone never moves', () => {
  showTimesIn({ ...display, locale: 'en-GB', time_zone: 'local' });
  assert.equal(formatInstant('2026-12-23T23:18:25'), formatInstant(instant));
  assert.equal(formatInstant('2026-12-23 23:18:25'), formatInstant(instant));
  assert.equal(formatInstant('2026-12-23T18:18:25-05:00'), formatInstant(instant));
  assert.equal(formatDay('2026-12-23'), '23 Dec 2026');
  assert.equal(formatDay('2026-12-23T02:00:00Z'), '22 Dec 2026');
  assert.equal(formatInstant('soon'), 'soon');
  assert.equal(formatDay('soon'), 'soon');
});
