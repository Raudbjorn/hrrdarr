// Pure Calendar view helpers: local-date arithmetic, visible ranges, query strings, entry
// normalization, status labels and keyboard movement. No DOM or network access; callers render
// every string as text. Local dates are `YYYY-MM-DD` strings computed with UTC arithmetic so
// DST transitions never skip or repeat a day; only TV instants are converted to local time.
import { formatInstant, relativeDays } from './instant.ts';
import type {
	LibraryDisplay,
	MediaDomain,
	MovieCalendarEntry,
	MovieReleaseType,
	TvCalendarEntry,
} from "./api.generated";

export type CalendarView = "day" | "week" | "forecast" | "month" | "agenda";
export type CalendarScope = MediaDomain | "both";
export type LocalDate = string;
export type DateRange = { first: LocalDate; end: LocalDate };
export type CalendarOptions = {
	tags: Record<MediaDomain, number[]>;
	unmonitored: boolean;
	moviesUnmonitored?: boolean;
	premieresOnly?: boolean;
	allDay?: boolean;
	specials: boolean;
	releaseTypes: MovieReleaseType[];
	pastDays?: number;
	futureDays?: number;
};
export type CalendarStatus =
	| "downloaded"
	| "missing"
	| "airing"
	| "unaired"
	| "upcoming"
	| "unmonitored";
export type CalendarItem = {
	key: string;
	domain: MediaDomain;
	date: LocalDate;
	time: string | null;
	sort: number;
	title: string;
	detail: string;
	releaseType: MovieReleaseType | null;
	status: CalendarStatus;
	statusLabel: string;
	targetId: number;
	libraryId: number;
	marker: string | null;
	season: number | null;
	episodeNumber: number | null;
	tvdbId: number | null;
	tmdbId: number | null;
	overview: string | null;
	network: string | null;
	studio: string | null;
	seriesStatus: string | null;
	cutoffUnmet: boolean;
	finaleType: string | null;
	isPremiere: boolean;
	isSpecial: boolean;
};

/** Sunday-first weeks, as in the reference default. */
export const WEEK_START = 0;
export const MAX_RANGE_DAYS = 366;
export const POLL_INTERVAL_MS = 60_000;
export const FEED_PAST_DAYS = 7;
export const FEED_FUTURE_DAYS = 28;
export const RELEASE_TYPES: readonly MovieReleaseType[] = [
	"in_cinemas",
	"digital",
	"physical",
];
export const RELEASE_LABELS: Readonly<Record<MovieReleaseType, string>> = {
	in_cinemas: "In cinemas",
	digital: "Digital release",
	physical: "Physical release",
};
export const STATUS_LABELS: Readonly<Record<CalendarStatus, string>> = {
	downloaded: "Downloaded",
	missing: "Missing",
	airing: "On air",
	unaired: "Not aired yet",
	upcoming: "Not released yet",
	unmonitored: "Unmonitored",
};
export const WEEKDAYS = [
	"Sunday",
	"Monday",
	"Tuesday",
	"Wednesday",
	"Thursday",
	"Friday",
	"Saturday",
] as const;
const MONTHS = [
	"January",
	"February",
	"March",
	"April",
	"May",
	"June",
	"July",
	"August",
	"September",
	"October",
	"November",
	"December",
] as const;
const DAY_MS = 86_400_000;
const pad = (value: number, width = 2) =>
	String(Math.trunc(Math.abs(value))).padStart(width, "0");

export function defaultOptions(): CalendarOptions {
	return {
		tags: { tv: [], movies: [] },
		unmonitored: false,
		specials: true,
		releaseTypes: [...RELEASE_TYPES],
	};
}

export type CalendarDefaults = Omit<CalendarOptions, "tags"> & {
	mode: CalendarView;
	scope: CalendarScope;
};

/** Restore display choices only. Dates, searches and server-specific tag IDs stay transient. */
export function readCalendarDefaults(raw: string): CalendarDefaults | null {
	if (raw.length > 512) return null;
	let value: CalendarDefaults;
	try {
		value = JSON.parse(raw);
	} catch {
		return null;
	}
	if (!value || !["day","week","forecast","month","agenda"].includes(value.mode) ||
		!["tv","movies","both"].includes(value.scope) ||
		typeof value.unmonitored !== "boolean" || typeof value.specials !== "boolean" ||
		!Array.isArray(value.releaseTypes) || value.releaseTypes.length > RELEASE_TYPES.length ||
		new Set(value.releaseTypes).size !== value.releaseTypes.length ||
		!value.releaseTypes.every(type => RELEASE_TYPES.includes(type))) return null;
	const {mode, scope, unmonitored, specials, releaseTypes} = value;
	const result: CalendarDefaults = {mode, scope, unmonitored, specials, releaseTypes};
	for (const name of ["moviesUnmonitored","premieresOnly","allDay"] as const) {
		if (value[name] !== undefined) {
			if (typeof value[name] !== "boolean") return null;
			result[name] = value[name];
		}
	}
	if (value.pastDays !== undefined || value.futureDays !== undefined) {
		const past = value.pastDays ?? FEED_PAST_DAYS;
		const future = value.futureDays ?? FEED_FUTURE_DAYS;
		if (validateFeedWindow(past, future) !== null) return null;
		if (value.pastDays !== undefined) result.pastDays = value.pastDays;
		if (value.futureDays !== undefined) result.futureDays = value.futureDays;
	}
	return result;
}

/** Validates iCal feed day window against the backend's 366-date maximum. */
export function validateFeedWindow(pastDays: number, futureDays: number): string | null {
	if (!Number.isInteger(pastDays) || pastDays < 0 || pastDays >= MAX_RANGE_DAYS) {
		return "Past days must be a whole number from 0 to 365.";
	}
	if (!Number.isInteger(futureDays) || futureDays < 0 || futureDays >= MAX_RANGE_DAYS) {
		return "Future days must be a whole number from 0 to 365.";
	}
	if (pastDays + futureDays + 1 > MAX_RANGE_DAYS) {
		return "Past days plus future days cannot exceed 365 days total (366 dates including today).";
	}
	return null;
}

/** Strict `YYYY-MM-DD` (years 1–9999, real calendar day). */
export function parseLocalDate(
	value: string,
): { year: number; month: number; day: number } | null {
	const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
	if (!match) return null;
	const [year, month, day] = [
		Number(match[1]),
		Number(match[2]),
		Number(match[3]),
	];
	if (year < 1 || month < 1 || month > 12 || day < 1) return null;
	const probe = new Date(Date.UTC(2000, month - 1, day));
	probe.setUTCFullYear(year);
	if (
		probe.getUTCFullYear() !== year ||
		probe.getUTCMonth() !== month - 1 ||
		probe.getUTCDate() !== day
	)
		return null;
	return { year, month, day };
}
function utcMs(date: LocalDate): number {
	const parts = parseLocalDate(date);
	if (!parts) throw new RangeError(`Invalid local date: ${date}`);
	const probe = new Date(Date.UTC(2000, parts.month - 1, parts.day));
	probe.setUTCFullYear(parts.year);
	return probe.getTime();
}
function fromUtcMs(ms: number): LocalDate {
	const d = new Date(ms);
	return `${pad(d.getUTCFullYear(), 4)}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())}`;
}
export function addDays(date: LocalDate, days: number): LocalDate {
	return fromUtcMs(utcMs(date) + Math.trunc(days) * DAY_MS);
}
export function daysBetween(first: LocalDate, end: LocalDate): number {
	return Math.round((utcMs(end) - utcMs(first)) / DAY_MS);
}
/** Same day of a different month, clamped to that month's last day. */
export function addMonths(date: LocalDate, months: number): LocalDate {
	const p = parseLocalDate(date);
	if (!p) throw new RangeError(`Invalid local date: ${date}`);
	const index = p.year * 12 + (p.month - 1) + Math.trunc(months);
	const year = Math.floor(index / 12),
		month = index - year * 12 + 1;
	const first = `${pad(year, 4)}-${pad(month)}-01`;
	return `${first.slice(0, 8)}${pad(Math.min(p.day, daysBetween(first, nextMonth(first))))}`;
}
function nextMonth(first: LocalDate): LocalDate {
	const year = Number(first.slice(0, 4)),
		month = Number(first.slice(5, 7));
	return month === 12
		? `${pad(year + 1, 4)}-01-01`
		: `${pad(year, 4)}-${pad(month + 1)}-01`;
}
export function weekday(date: LocalDate): number {
	return new Date(utcMs(date)).getUTCDay();
}
export function startOfWeek(date: LocalDate, firstDay = WEEK_START): LocalDate {
	return addDays(date, -((weekday(date) - firstDay + 7) % 7));
}
export function startOfMonth(date: LocalDate): LocalDate {
	return `${date.slice(0, 8)}01`;
}
/** Reuse one set of formatters across all entries on the page. */
export function calendarClock(display: Pick<LibraryDisplay, 'locale' | 'time_zone' | 'date_style' | 'time_style'
	| 'first_day_of_week' | 'week_column_header' | 'show_relative_dates'>) {
	const requested = display.time_zone === "local" ? undefined : display.time_zone;
	let timeZone = requested;
	// A newer editor may have a newer time-zone database. Keep the original setting editable.
	try { new Intl.DateTimeFormat("en", {timeZone}); }
	catch (error) {
		if (!(error instanceof RangeError)) throw error;
		timeZone = "UTC";
	}
	const day = new Intl.DateTimeFormat("en-CA", {
		timeZone, year:"numeric", month:"2-digit", day:"2-digit", calendar:"gregory",
	});
	const time = new Intl.DateTimeFormat(display.locale, {
		timeZone, hour:"2-digit", minute:"2-digit",
		hourCycle: display.time_style === "locale" ? undefined : display.time_style === "twelve" ? "h12" : "h23",
	});
	const date = new Intl.DateTimeFormat(display.locale, {
		timeZone:"UTC", dateStyle:display.date_style, calendar:"gregory",
	});
	const month = new Intl.DateTimeFormat(display.locale, {timeZone:"UTC", month:"long", year:"numeric"});
	const weekday = new Intl.DateTimeFormat(display.locale, {timeZone:"UTC", weekday:"long"});
	const relative = display.show_relative_dates ? relativeDays(display.locale, timeZone) : undefined;
	const firstDay = display.first_day_of_week ?? WEEK_START;
	const style = display.week_column_header;
	const header = new Intl.DateTimeFormat(display.locale, {
		timeZone: "UTC", calendar: "gregory",
		weekday: style === "date" ? undefined : style === "long" ? "long" : "short",
		...(style === "date" || style === "short_date" ? { month: "short", day: "numeric" } : {}),
	});
	const civil = (at: Date) => {
		const parts = Object.fromEntries(day.formatToParts(at).map(p => [p.type, p.value]));
		return parts.year.padStart(4, "0") + "-" + parts.month + "-" + parts.day;
	};
	return {
		civil,
		fallback: timeZone !== requested,
		time: (at: Date) => time.format(at),
		label: (d: LocalDate, now?: number) => relative?.(d, now) ?? date.format(utcMs(d)),
		firstDay,
		header: (d: LocalDate) => header.format(utcMs(d)),
		month: (d: LocalDate) => month.format(utcMs(d)),
		weekdays: WEEKDAYS.map((_, i) => weekday.format(Date.UTC(2023, 0, 1 + firstDay + i))),
		midnight(d: LocalDate) {
			if (!timeZone) return localMidnight(d);
			// Find the first instant on the requested civil day, including midnight gaps.
			let lo = utcMs(d) / 1000 - 86400, hi = lo + 2 * 86400;
			while (lo < hi) {
				const middle = Math.floor((lo + hi) / 2);
				if (civil(new Date(middle * 1000)) < d) lo = middle + 1;
				else hi = middle;
			}
			const instant = new Date(lo * 1000);
			const offset = new Intl.DateTimeFormat("en-US", {timeZone, timeZoneName:"longOffset"})
				.formatToParts(instant).find(p => p.type === "timeZoneName")!.value.slice(3) || "+00:00";
			const minutes = (Number(offset.slice(1,3)) * 60 + Number(offset.slice(4,6))) * (offset[0] === "-" ? -1 : 1);
			return new Date((lo + minutes * 60) * 1000).toISOString().slice(0,19) + offset;
		},
	};
}
type CalendarClock = ReturnType<typeof calendarClock>;

/** SQLite timestamps without an offset are UTC. Date-only episodes keep their civil date. */
export function episodeAirDate(utc: string | null, date: string | null, clock?: CalendarClock, now = Date.now()) {
	const instant = utc && /[T ]\d{2}:\d{2}/.test(utc)
		? new Date(utc.replace(" ", "T") + (/(Z|[+-]\d{2}:?\d{2})$/i.test(utc) ? "" : "Z"))
		: null;
	if (instant && Number.isFinite(instant.getTime())) {
		const label = clock ? clock.label(clock.civil(instant), now) + " " + clock.time(instant) : formatInstant(instant);
		return { label, future: instant.getTime() > now };
	}
	const day = date || utc;
	if (!day || !parseLocalDate(day)) return null;
	const today = new Date(now);
	return { label: clock?.label(day, now) ?? day, future: day > (clock?.civil(today) ?? localDateOf(today)) };
}

/** The viewer's local civil date for an instant. */
export function localDateOf(instant: Date): LocalDate {
	return `${pad(instant.getFullYear(), 4)}-${pad(instant.getMonth() + 1)}-${pad(instant.getDate())}`;
}

/** Visible dates `[first, end)`: month grids include adjacent days to complete their weeks. */
export function rangeFor(view: CalendarView, anchor: LocalDate, firstDay = WEEK_START): DateRange {
	if (view === "day") {
		return { first: anchor, end: addDays(anchor, 1) };
	}
	if (view === "week") {
		const first = startOfWeek(anchor, firstDay);
		return { first, end: addDays(first, 7) };
	}
	if (view === "forecast") {
		const first = addDays(anchor, -1);
		return { first, end: addDays(first, 7) };
	}
	const monthStart = startOfMonth(anchor),
		next = nextMonth(monthStart);
	if (view === "agenda") return { first: monthStart, end: next };
	const first = startOfWeek(monthStart, firstDay),
		lastWeek = startOfWeek(addDays(next, -1), firstDay);
	return { first, end: addDays(lastWeek, 7) };
}
export function weeksOf(range: DateRange): LocalDate[][] {
	const weeks: LocalDate[][] = [];
	for (
		let day = range.first;
		daysBetween(day, range.end) > 0;
		day = addDays(day, 7)
	) {
		weeks.push(Array.from({ length: 7 }, (_, i) => addDays(day, i)));
	}
	return weeks;
}
/** Previous/next step for the view: one day for day view, one week for week/forecast, or one month for month/agenda. */
export function step(
	view: CalendarView,
	anchor: LocalDate,
	direction: -1 | 1,
): LocalDate {
	if (view === "day") return addDays(anchor, direction);
	return view === "week" || view === "forecast"
		? addDays(anchor, 7 * direction)
		: addMonths(anchor, direction);
}
export function monthName(date: LocalDate): string {
	return `${MONTHS[Number(date.slice(5, 7)) - 1]} ${Number(date.slice(0, 4))}`;
}
export function dateLabel(date: LocalDate): string {
	return `${WEEKDAYS[weekday(date)]}, ${MONTHS[Number(date.slice(5, 7)) - 1]} ${Number(date.slice(8))}, ${Number(date.slice(0, 4))}`;
}
export function rangeTitle(view: CalendarView, anchor: LocalDate): string {
	if (view === "day") return dateLabel(anchor);
	if (view !== "week" && view !== "forecast") return monthName(anchor);
	const { first, end } = rangeFor(view, anchor),
		last = addDays(end, -1);
	const short = (d: LocalDate) =>
		`${MONTHS[Number(d.slice(5, 7)) - 1].slice(0, 3)} ${Number(d.slice(8))}`;
	return `${view === "forecast" ? "Forecast" : "Week of"} ${short(first)} – ${short(last)}, ${Number(last.slice(0, 4))}`;
}

/** Local midnight of `date` as an RFC 3339 instant with the viewer's offset at that moment. */
export function localMidnight(date: LocalDate): string {
	const p = parseLocalDate(date);
	if (!p) throw new RangeError(`Invalid local date: ${date}`);
	const at = new Date(2000, p.month - 1, p.day);
	at.setFullYear(p.year);
	const offset = -at.getTimezoneOffset();
	const sign = offset < 0 ? "-" : "+";
	// A zone whose midnight does not exist (DST gap) yields the first existing local time.
	return `${pad(at.getFullYear(), 4)}-${pad(at.getMonth() + 1)}-${pad(at.getDate())}T${pad(at.getHours())}:${pad(at.getMinutes())}:${pad(at.getSeconds())}${sign}${pad(offset / 60)}:${pad(offset % 60)}`;
}
/** TV: local-midnight instants, so each air time lands on the viewer's local day. */
export function tvQuery(range: DateRange, options: CalendarOptions, clock?: CalendarClock): string {
	const params = new URLSearchParams({
		start: (clock?.midnight ?? localMidnight)(range.first),
		end: (clock?.midnight ?? localMidnight)(range.end),
	});
	const tags = options.tags["tv"];
	if (tags.length) params.set("tags", tags.join(","));
	if (options.unmonitored) params.set("unmonitored", "true");
	if (!options.specials) params.set("specials", "false");
	if (options.premieresOnly) params.set("premieres_only", "true");
	return params.toString();
}
/** Movies: plain dates, because release dates are floating all-day dates. `null` when no
 * release type is selected (the server refuses an empty set). */
export function movieQuery(
	range: DateRange,
	options: CalendarOptions,
): string | null {
	const types = RELEASE_TYPES.filter((type) =>
		options.releaseTypes.includes(type),
	);
	if (!types.length) return null;
	const params = new URLSearchParams({ start: range.first, end: range.end });
	const tags = options.tags["movies"];
	if (tags.length) params.set("tags", tags.join(","));
	if (options.moviesUnmonitored ?? options.unmonitored) params.set("unmonitored", "true");
	if (types.length < RELEASE_TYPES.length)
		params.set("release_types", types.join(","));
	return params.toString();
}
export function feedPath(
	domain: MediaDomain,
	options: CalendarOptions,
): string | null {
	const pastDays = options.pastDays ?? FEED_PAST_DAYS;
	const futureDays = options.futureDays ?? FEED_FUTURE_DAYS;
	if (validateFeedWindow(pastDays, futureDays) !== null) return null;
	const params = new URLSearchParams({
		past_days: String(pastDays),
		future_days: String(futureDays),
	});
	const tags = options.tags[domain];
	if (tags.length) params.set("tags", tags.join(","));
	if (domain === "movies" ? options.moviesUnmonitored ?? options.unmonitored : options.unmonitored)
		params.set("unmonitored", "true");
	if (domain === "tv" && !options.specials) params.set("specials", "false");
	if (domain === "tv" && options.premieresOnly) params.set("premieres_only", "true");
	if (domain === "tv" && options.allDay) params.set("all_day", "true");
	if (domain === "movies") {
		const types = RELEASE_TYPES.filter((type) =>
			options.releaseTypes.includes(type),
		);
		if (!types.length) return null;
		if (types.length < RELEASE_TYPES.length)
			params.set("release_types", types.join(","));
	}
	return `/feed/v1/calendar/${domain}.ics?${params.toString()}`;
}
const APPLICATION_FEEDS: Record<MediaDomain, string> = {
	tv: "/sonarr/feed/v3/calendar/Sonarr.ics",
	movies: "/radarr/feed/v3/calendar/Radarr.ics",
};
const APPLICATION_RELEASES: Record<MovieReleaseType, string> = {
	in_cinemas: "cinemaRelease",
	digital: "digitalRelease",
	physical: "physicalRelease",
};
/**
 * The live feed a calendar app can read without signing in: its application key travels in the
 * URL. `base` is this app's own address without a trailing slash. Null when no release type is on
 * or the configured day window is invalid.
 */
export function subscriptionUrl(
	domain: MediaDomain,
	options: CalendarOptions,
	base: string,
	key: string,
): string | null {
	const pastDays = options.pastDays ?? FEED_PAST_DAYS;
	const futureDays = options.futureDays ?? FEED_FUTURE_DAYS;
	if (validateFeedWindow(pastDays, futureDays) !== null) return null;
	const params = new URLSearchParams({
		pastDays: String(pastDays),
		futureDays: String(futureDays),
	});
	const tags = options.tags[domain];
	if (tags.length) params.set("tags", tags.join(","));
	if (domain === "movies" ? options.moviesUnmonitored ?? options.unmonitored : options.unmonitored)
		params.set("unmonitored", "true");
	if (domain === "tv") {
		if (options.premieresOnly) params.set("premieresOnly", "true");
		if (options.allDay) params.set("asAllDay", "true");
	} else {
		const types = RELEASE_TYPES.filter((type) => options.releaseTypes.includes(type));
		if (!types.length) return null;
		if (types.length < RELEASE_TYPES.length)
			for (const type of types) params.append("releaseTypes", APPLICATION_RELEASES[type]);
	}
	params.set("apikey", key);
	return `${base}${APPLICATION_FEEDS[domain]}?${params.toString()}`;
}
/** `webcal:` subscription form of an HTTP(S) feed URL; other schemes are refused. */
export function webcalUrl(httpUrl: string): string | null {
	return /^https?:\/\//.test(httpUrl)
		? httpUrl.replace(/^https?:/, "webcal:")
		: null;
}

export function episodeCode(entry: TvCalendarEntry): string {
	if (entry.series_type === "daily") return entry.air_date ?? "Daily";
	if (entry.season === 0) return `Special ${entry.number}`;
	const code = `S${pad(entry.season)}E${pad(entry.number)}`;
	return entry.series_type === "anime" && entry.absolute_episode_number !== null
		? `${code} (${entry.absolute_episode_number})`
		: code;
}
export function tvStatus(entry: TvCalendarEntry, now: number): CalendarStatus {
	if (entry.has_file) return "downloaded";
	if (!entry.effective_monitored) return "unmonitored";
	const start = Date.parse(entry.starts_at),
		end = entry.ends_at ? Date.parse(entry.ends_at) : start;
	if (start > now) return "unaired";
	if (now < end) return "airing";
	return "missing";
}
export function movieStatus(
	entry: MovieCalendarEntry,
	today: LocalDate,
): CalendarStatus {
	if (entry.has_file) return "downloaded";
	if (!entry.monitored) return "unmonitored";
	return daysBetween(today, entry.date) > 0 ? "upcoming" : "missing";
}
/** Episode numbering is a hint only. Do not infer air order or a finale from the last known episode. */
export function episodeMarker(entry: TvCalendarEntry): string | null {
	const labels: string[] = [];
	if (entry.season > 0 && entry.number === 1) labels.push("Season opener by number");
	switch (entry.finale_type?.trim().toLowerCase()) {
		case "season": labels.push("Season finale"); break;
		case "series": labels.push("Series finale"); break;
		case "midseason": labels.push("Midseason finale"); break;
	}
	return labels.join(" · ") || null;
}

export function tvItem(entry: TvCalendarEntry, now: number, clock?: CalendarClock): CalendarItem {
	const at = new Date(entry.starts_at),
		status = tvStatus(entry, now);
	const finale = entry.finale_type?.trim().toLowerCase() || null;
	const finaleType = finale === "season" || finale === "series" || finale === "midseason" ? finale : null;
	return {
		key: `tv:${entry.event_id}`,
		domain: "tv",
		libraryId: entry.series_id,
		marker: episodeMarker(entry),
		date: clock ? clock.civil(at) : localDateOf(at),
		time: clock ? clock.time(at) : `${pad(at.getHours())}:${pad(at.getMinutes())}`,
		sort: at.getTime(),
		title: entry.series_title,
		detail: `${episodeCode(entry)} · ${entry.title}`,
		releaseType: null,
		status,
		statusLabel: STATUS_LABELS[status],
		targetId: entry.target.id,
		season: entry.season,
		episodeNumber: entry.number,
		tvdbId: entry.tvdb_id ?? null,
		tmdbId: null,
		overview: entry.overview ?? null,
		network: entry.network ?? null,
		studio: null,
		seriesStatus: entry.series_status ?? null,
		cutoffUnmet: Boolean(entry.cutoff_unmet),
		finaleType,
		isPremiere: entry.season > 0 && entry.number === 1,
		isSpecial: entry.season === 0,
	};
}
export function movieItem(
	entry: MovieCalendarEntry,
	today: LocalDate,
): CalendarItem {
	const status = movieStatus(entry, today);
	return {
		key: `movies:${entry.event_id}`,
		domain: "movies",
		libraryId: entry.target.id,
		marker: null,
		date: entry.date,
		time: null,
		// All-day releases sort before timed entries on the same day, in release-type order.
		sort:
			utcMs(entry.date) - DAY_MS + RELEASE_TYPES.indexOf(entry.release_type),
		title: entry.year ? `${entry.title} (${entry.year})` : entry.title,
		detail: RELEASE_LABELS[entry.release_type],
		releaseType: entry.release_type,
		status,
		statusLabel:
			status === "missing" ? "Released, no file" : STATUS_LABELS[status],
		targetId: entry.target.id,
		season: null,
		episodeNumber: null,
		tvdbId: null,
		tmdbId: entry.tmdb_id ?? null,
		overview: entry.overview ?? null,
		network: null,
		studio: entry.studio ?? null,
		seriesStatus: null,
		cutoffUnmet: Boolean(entry.cutoff_unmet),
		finaleType: null,
		isPremiere: false,
		isSpecial: false,
	};
}
/** Items grouped by local date, each day sorted by time then key; only dates in range. */
export function groupByDate(
	items: readonly CalendarItem[],
	range: DateRange,
): Map<LocalDate, CalendarItem[]> {
	const out = new Map<LocalDate, CalendarItem[]>();
	for (const item of [...items].sort(
		(a, b) =>
			a.date.localeCompare(b.date) ||
			a.sort - b.sort ||
			a.key.localeCompare(b.key),
	)) {
		if (item.date < range.first || item.date >= range.end) continue;
		const day = out.get(item.date);
		if (day) day.push(item);
		else out.set(item.date, [item]);
	}
	return out;
}
/** Grid keyboard movement (APG date-grid pattern); `null` for keys the grid does not own. */
export function moveDate(date: LocalDate, key: string, firstDay = WEEK_START): LocalDate | null {
	switch (key) {
		case "ArrowLeft":
			return addDays(date, -1);
		case "ArrowRight":
			return addDays(date, 1);
		case "ArrowUp":
			return addDays(date, -7);
		case "ArrowDown":
			return addDays(date, 7);
		case "Home":
			return startOfWeek(date, firstDay);
		case "End":
			return addDays(startOfWeek(date, firstDay), 6);
		case "PageUp":
			return addMonths(date, -1);
		case "PageDown":
			return addMonths(date, 1);
		default:
			return null;
	}
}
export function inRange(date: LocalDate, range: DateRange): boolean {
	return date >= range.first && date < range.end;
}
/** The focused day of a grid: the focus when it is inside the rendered range, otherwise the
 * anchor, which every view's range contains. A view switch therefore keeps one tabbable day. */
export function focusInRange(
	view: CalendarView,
	anchor: LocalDate,
	focus: LocalDate,
	firstDay = WEEK_START,
): LocalDate {
	return inRange(focus, rangeFor(view, anchor, firstDay)) ? focus : anchor;
}
export function countLabel(count: number): string {
	return count === 0
		? "nothing scheduled"
		: `${count} ${count === 1 ? "entry" : "entries"}`;
}
