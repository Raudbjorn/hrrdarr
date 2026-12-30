import { createSubscriber } from 'svelte/reactivity';
import type { LibraryDisplay } from './api.generated';

type TimeDisplay = Pick<LibraryDisplay, 'locale' | 'time_zone' | 'date_style' | 'time_style' | 'show_relative_dates'>;

const UNSAVED: TimeDisplay = { locale: '', time_zone: 'local', date_style: 'medium', time_style: 'locale' };
let shown: TimeDisplay = UNSAVED;
let formatters = build(shown);
let changed = () => {};
// Anything that shows a time is drawn again when the preference changes.
const subscribe = createSubscriber(update => {
  changed = update;
  return () => { changed = () => {}; };
});

/** Compare civil dates, not elapsed hours: a day can span 23 or 25 hours. */
export function relativeDays(locale: string | undefined, timeZone: string | undefined) {
  const civil = new Intl.DateTimeFormat('sv-SE', { timeZone, calendar: 'gregory' });
  const words = new Intl.RelativeTimeFormat(locale, { numeric: 'auto' });
  return (value: Date | string, now = Date.now()) => {
    const day = typeof value === 'string' ? value : civil.format(value);
    const delta = (Date.parse(day) - Date.parse(civil.format(now))) / 86_400_000;
    return Math.abs(delta) <= 1 ? words.format(delta, 'day') : undefined;
  };
}

function build({ locale, time_zone, date_style, time_style, show_relative_dates }: TimeDisplay) {
  const language = locale || undefined;
  const browserZone = new Intl.DateTimeFormat().resolvedOptions().timeZone;
  let timeZone = time_zone === 'local' ? undefined : time_zone;
  // An older browser may not know a zone that a newer one saved.
  try { new Intl.DateTimeFormat('en', { timeZone }); }
  catch { timeZone = 'UTC'; }
  const dateStyle = date_style === 'short' ? 'short' : 'medium';
  const hourCycle = time_style === 'locale' ? undefined : time_style === 'twelve' ? 'h12' : 'h23';
  return {
    // Full weekday and month names suit the calendar, not the rows of a table.
    instant: new Intl.DateTimeFormat(language, {
      timeZone, dateStyle, timeStyle: 'medium',
      hourCycle,
    }),
    relative: show_relative_dates ? relativeDays(language, timeZone) : undefined,
    time: show_relative_dates ? new Intl.DateTimeFormat(language, { timeZone, timeStyle: 'medium', hourCycle }) : undefined,
    zone: timeZone && timeZone !== browserZone
      ? new Intl.DateTimeFormat(language, { timeZone, timeZoneName: 'short' }) : null,
    day: new Intl.DateTimeFormat(language, { timeZone: 'UTC', dateStyle }),
    dayOf: new Intl.DateTimeFormat(language, { timeZone, dateStyle }),
  };
}

/** Apply the saved locale, time zone and clock to every time the app shows. */
export function showTimesIn(display: TimeDisplay | undefined) {
  const next = display ?? UNSAVED;
  if (next.locale === shown.locale && next.time_zone === shown.time_zone &&
      next.date_style === shown.date_style && next.time_style === shown.time_style &&
      next.show_relative_dates === shown.show_relative_dates) return;
  shown = next;
  formatters = build(next);
  changed();
}

/** The preference that times are shown in now. */
export const timeDisplay = (): TimeDisplay => shown;

function parse(value: number | string | Date): Date {
  // SQLite writes UTC without saying so. A browser would read it as local time.
  if (typeof value === 'string' && /^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}/.test(value) && !/(Z|[+-]\d{2}:?\d{2})$/i.test(value)) {
    return new Date(value.replace(' ', 'T') + 'Z');
  }
  return new Date(value);
}

/**
 * One point in time, in the saved locale, time zone and clock. The zone is named when it is not the
 * browser's own. Takes milliseconds, a date or an RFC 3339 string; unreadable text comes back as it is.
 */
export function formatInstant(value: number | string | Date): string {
  subscribe();
  const at = parse(value);
  if (Number.isNaN(at.getTime())) return typeof value === 'string' ? value : 'Unknown';
  const zone = formatters.zone?.formatToParts(at).find(part => part.type === 'timeZoneName')?.value;
  const relative = formatters.relative?.(at);
  const text = relative && formatters.time ? relative + ' ' + formatters.time.format(at) : formatters.instant.format(at);
  return text + (zone ? ' ' + zone : '');
}

/** The same for the seconds since the epoch that the API sends. */
export const formatSeconds = (seconds: number): string => formatInstant(seconds * 1000);

/** Only the date. One without a time, such as `2026-12-23`, never moves to another day. */
export function formatDay(value: string): string {
  subscribe();
  const civil = /^\d{4}-\d{2}-\d{2}$/.test(value);
  const at = parse(value);
  if (Number.isNaN(at.getTime())) return value;
  return formatters.relative?.(civil ? value : at) ?? (civil ? formatters.day : formatters.dayOf).format(at);
}
