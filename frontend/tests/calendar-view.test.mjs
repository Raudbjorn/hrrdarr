import test from "node:test";
import assert from "node:assert/strict";
import {
	calendarClock,
	episodeAirDate,
	addDays,
	addMonths,
	daysBetween,
	startOfWeek,
	rangeFor,
	weeksOf,
	step,
	rangeTitle,
	dateLabel,
	localMidnight,
	tvQuery,
	movieQuery,
	feedPath,
	subscriptionUrl,
	validateFeedWindow,
	webcalUrl,
	episodeCode,
	tvStatus,
	movieStatus,
	tvItem,
	movieItem,
	groupByDate,
	moveDate,
	parseLocalDate,
	defaultOptions,
	readCalendarDefaults,
	episodeMarker,
	localDateOf,
	inRange,
	focusInRange,
} from "../src/lib/calendar-view.ts";
import {
	collapseDayItems,
	defaultCalendarDisplayOptions,
	groupSemanticStatus,
	readCalendarDisplayOptions,
	semanticStatusOf,
} from "../src/lib/calendar-options.ts";

// Each test pins its own zone; Node re-reads TZ when it changes.
function inZone(zone, fn) {
	const old = process.env.TZ;
	process.env.TZ = zone;
	try {
		return fn();
	} finally {
		if (old === undefined) delete process.env.TZ;
		else process.env.TZ = old;
	}
}
const episode = {
	event_id: "episode-7",
	target: { media_type: "episode", id: 7 },
	series_id: 1,
	series_title: "Harbor",
	series_type: "standard",
	series_monitored: true,
	network: null,
	season: 1,
	season_monitored: true,
	number: 2,
	absolute_episode_number: 14,
	title: "Pilot",
	overview: null,
	finale_type: null,
	monitored: true,
	effective_monitored: true,
	air_date: "2026-10-31",
	starts_at: "2026-11-01T02:30:00Z",
	runtime_minutes: 45,
	runtime_source: "series",
	ends_at: "2026-11-01T03:15:00Z",
	has_file: false,
};
const movie = {
	event_id: "movie-7-digital",
	target: { media_type: "movie", id: 7 },
	metadata_id: 3,
	title: "Harbor",
	year: 2026,
	tmdb_id: 1,
	imdb_id: null,
	release_type: "digital",
	date: "2026-11-01",
	released_at: "2026-11-01T00:00:00Z",
	monitored: true,
	has_file: false,
	status: null,
	studio: null,
	runtime_minutes: null,
};

test("strict local dates and UTC arithmetic across leap days and DST", () => {
	assert.deepEqual(parseLocalDate("2024-02-29"), {
		year: 2024,
		month: 2,
		day: 29,
	});
	for (const bad of [
		"2025-02-29",
		"2026-13-01",
		"2026-1-01",
		"0000-01-01",
		"2026-10-01T00:00",
	])
		assert.equal(parseLocalDate(bad), null, bad);
	assert.equal(addDays("2024-02-28", 1), "2024-02-29");
	assert.equal(addDays("2026-12-31", 1), "2027-01-01");
	// Local DST days are 23/25 hours long; date arithmetic never skips or repeats a day.
	inZone("America/New_York", () => {
		assert.equal(addDays("2026-11-01", 1), "2026-11-02");
		assert.equal(addDays("2026-03-08", 1), "2026-03-09");
	});
	assert.equal(daysBetween("2024-01-01", "2025-01-01"), 366);
	assert.equal(addMonths("2026-01-31", 1), "2026-02-28");
	assert.equal(addMonths("2024-01-31", 1), "2024-02-29");
	assert.equal(addMonths("2026-12-15", 1), "2027-01-15");
	assert.equal(addMonths("2026-01-15", -1), "2025-12-15");
});

test("visible ranges complete Sunday-first weeks and match each view", () => {
	assert.equal(startOfWeek("2026-10-14"), "2026-10-11");
	assert.equal(startOfWeek("2026-10-11"), "2026-10-11");
	// October 2026 starts on a Thursday and ends on a Saturday.
	assert.deepEqual(rangeFor("month", "2026-10-14"), {
		first: "2026-09-27",
		end: "2026-11-01",
	});
	assert.deepEqual(rangeFor("week", "2026-10-14"), {
		first: "2026-10-11",
		end: "2026-10-18",
	});
	assert.deepEqual(rangeFor("agenda", "2026-10-14"), {
		first: "2026-10-01",
		end: "2026-11-01",
	});
	const weeks = weeksOf(rangeFor("month", "2026-10-14"));
	assert.equal(weeks.length, 5);
	assert.deepEqual(
		weeks.map((w) => w.length),
		[7, 7, 7, 7, 7],
	);
	assert.equal(weeks[0][0], "2026-09-27");
	assert.equal(weeks[4][6], "2026-10-31");
	// February 2026 runs Sunday 1st to Saturday 28th: exactly four weeks, no adjacent days.
	assert.equal(weeksOf(rangeFor("month", "2026-02-10")).length, 4);
	assert.deepEqual(rangeFor("month", "2026-02-10"), {
		first: "2026-02-01",
		end: "2026-03-01",
	});
	assert.equal(step("week", "2026-10-14", 1), "2026-10-21");
	assert.equal(step("month", "2026-10-31", -1), "2026-09-30");
	assert.equal(rangeTitle("month", "2026-10-14"), "October 2026");
	assert.equal(
		rangeTitle("week", "2026-12-30"),
		"Week of Dec 27 – Jan 2, 2027",
	);
	assert.equal(dateLabel("2026-10-14"), "Wednesday, October 14, 2026");
	assert.ok(inRange("2026-10-31", { first: "2026-10-01", end: "2026-11-01" }));
	assert.ok(!inRange("2026-11-01", { first: "2026-10-01", end: "2026-11-01" }));
});

test("TV bounds are local midnights with the offset in force on that date", () => {
	inZone("America/New_York", () => {
		assert.equal(localMidnight("2026-10-01"), "2026-10-01T00:00:00-04:00");
		assert.equal(localMidnight("2026-11-02"), "2026-11-02T00:00:00-05:00");
	});
	inZone("Asia/Kolkata", () =>
		assert.equal(localMidnight("2026-10-01"), "2026-10-01T00:00:00+05:30"),
	);
	inZone("America/St_Johns", () =>
		assert.equal(localMidnight("2026-01-01"), "2026-01-01T00:00:00-03:30"),
	);
	inZone("UTC", () =>
		assert.equal(localMidnight("2026-10-01"), "2026-10-01T00:00:00+00:00"),
	);
	inZone("Asia/Kolkata", () => {
		const q = new URLSearchParams(
			tvQuery({ first: "2026-10-01", end: "2026-10-08" }, defaultOptions()),
		);
		assert.deepEqual([...q.keys()], ["start", "end"]);
		assert.equal(q.get("start"), "2026-10-01T00:00:00+05:30");
		// '+' is percent-encoded so the server never decodes it as a space.
		assert.ok(
			tvQuery(
				{ first: "2026-10-01", end: "2026-10-08" },
				defaultOptions(),
			).includes("%2B05%3A30"),
		);
	});
	const q = new URLSearchParams(
		tvQuery(
			{ first: "2026-10-01", end: "2026-10-08" },
			{ ...defaultOptions(), unmonitored: true, specials: false },
		),
	);
	assert.equal(q.get("unmonitored"), "true");
	assert.equal(q.get("specials"), "false");
});

test("movie queries use floating dates and only send a release-type subset", () => {
	assert.equal(
		movieQuery({ first: "2026-10-01", end: "2026-11-01" }, defaultOptions()),
		"start=2026-10-01&end=2026-11-01",
	);
	assert.equal(
		new URLSearchParams(
			movieQuery(
				{ first: "2026-10-01", end: "2026-11-01" },
				{ ...defaultOptions(), releaseTypes: ["physical", "in_cinemas"] },
			),
		).get("release_types"),
		"in_cinemas,physical",
	);
	assert.equal(
		movieQuery(
			{ first: "2026-10-01", end: "2026-11-01" },
			{ ...defaultOptions(), releaseTypes: [] },
		),
		null,
	);
	assert.equal(
		new URLSearchParams(
			movieQuery(
				{ first: "2026-10-01", end: "2026-11-01" },
				{ ...defaultOptions(), unmonitored: true },
			),
		).get("unmonitored"),
		"true",
	);
});

test("feed links carry the chosen filters and only become webcal for http(s)", () => {
	assert.equal(
		feedPath("tv", defaultOptions()),
		"/feed/v1/calendar/tv.ics?past_days=7&future_days=28",
	);
	assert.equal(
		feedPath("tv", { ...defaultOptions(), specials: false, unmonitored: true }),
		"/feed/v1/calendar/tv.ics?past_days=7&future_days=28&unmonitored=true&specials=false",
	);
	assert.equal(
		feedPath("movies", { ...defaultOptions(), releaseTypes: ["digital"] }),
		"/feed/v1/calendar/movies.ics?past_days=7&future_days=28&release_types=digital",
	);
	assert.equal(
		feedPath("movies", { ...defaultOptions(), releaseTypes: [] }),
		null,
	);
	assert.ok(
		!feedPath("movies", { ...defaultOptions(), specials: false }).includes(
			"specials",
		),
	);
	assert.equal(
		webcalUrl("http://127.0.0.1:8760/feed/v1/calendar/tv.ics"),
		"webcal://127.0.0.1:8760/feed/v1/calendar/tv.ics",
	);
	assert.equal(
		webcalUrl("https://x.example/f.ics"),
		"webcal://x.example/f.ics",
	);
	assert.equal(webcalUrl("javascript:alert(1)"), null);
});

test("TV entries land on the viewer-local day; movie dates never shift", () => {
	inZone("America/New_York", () => {
		const item = tvItem(episode, Date.parse("2026-10-01T00:00:00Z"));
		assert.deepEqual(
			[item.date, item.time, item.key, item.status],
			["2026-10-31", "22:30", "tv:episode-7", "unaired"],
		);
		assert.equal(localDateOf(new Date("2026-11-01T04:30:00Z")), "2026-11-01");
		assert.equal(movieItem(movie, "2026-10-01").date, "2026-11-01");
	});
	inZone("Asia/Tokyo", () => {
		assert.deepEqual(
			[tvItem(episode, 0).date, tvItem(episode, 0).time],
			["2026-11-01", "11:30"],
		);
		assert.equal(movieItem(movie, "2026-10-01").date, "2026-11-01");
	});
});

test("status labels combine file, monitoring and time; never color alone", () => {
	const at = Date.parse("2026-11-01T02:30:00Z");
	assert.equal(tvStatus(episode, at - 1), "unaired");
	assert.equal(tvStatus(episode, at + 60_000), "airing");
	assert.equal(
		tvStatus(episode, Date.parse("2026-11-01T03:15:00Z")),
		"missing",
	);
	assert.equal(tvStatus({ ...episode, ends_at: null }, at), "missing");
	assert.equal(
		tvStatus({ ...episode, has_file: true, effective_monitored: false }, at),
		"downloaded",
	);
	assert.equal(
		tvStatus({ ...episode, effective_monitored: false }, at),
		"unmonitored",
	);
	assert.equal(movieStatus(movie, "2026-10-31"), "upcoming");
	assert.equal(movieStatus(movie, "2026-11-01"), "missing");
	assert.equal(movieItem(movie, "2026-11-02").statusLabel, "Released, no file");
	assert.equal(
		movieStatus({ ...movie, monitored: false }, "2026-12-01"),
		"unmonitored",
	);
	assert.equal(
		movieStatus({ ...movie, has_file: true }, "2026-10-01"),
		"downloaded",
	);
});

test("episode codes preserve specials, daily and anime numbering", () => {
	assert.equal(episodeCode(episode), "S01E02");
	assert.equal(episodeCode({ ...episode, season: 0, number: 3 }), "Special 3");
	assert.equal(episodeCode({ ...episode, series_type: "daily" }), "2026-10-31");
	assert.equal(
		episodeCode({ ...episode, series_type: "anime" }),
		"S01E02 (14)",
	);
});

test("grouping keeps three same-day releases distinct and all-day entries first", () => {
	inZone("UTC", () => {
		const items = [
			tvItem(
				{ ...episode, starts_at: "2026-11-01T00:30:00Z", ends_at: null },
				0,
			),
			...["physical", "in_cinemas", "digital"].map((t) =>
				movieItem(
					{ ...movie, event_id: `movie-7-${t}`, release_type: t },
					"2026-10-01",
				),
			),
			tvItem(
				{
					...episode,
					event_id: "episode-9",
					target: { media_type: "episode", id: 9 },
					starts_at: "2026-12-01T00:00:00Z",
				},
				0,
			),
		];
		const groups = groupByDate(items, {
			first: "2026-11-01",
			end: "2026-12-01",
		});
		assert.deepEqual([...groups.keys()], ["2026-11-01"]);
		assert.deepEqual(
			groups.get("2026-11-01").map((i) => i.key),
			[
				"movies:movie-7-in_cinemas",
				"movies:movie-7-digital",
				"movies:movie-7-physical",
				"tv:episode-7",
			],
		);
		// Equal numeric IDs in both domains keep distinct keys.
		assert.equal(new Set(items.map((i) => i.key)).size, items.length);
	});
});

test("keyboard movement follows the date-grid pattern", () => {
	assert.equal(moveDate("2026-10-14", "ArrowLeft"), "2026-10-13");
	assert.equal(moveDate("2026-10-31", "ArrowRight"), "2026-11-01");
	assert.equal(moveDate("2026-10-14", "ArrowUp"), "2026-10-07");
	assert.equal(moveDate("2026-10-14", "ArrowDown"), "2026-10-21");
	assert.equal(moveDate("2026-10-14", "Home"), "2026-10-11");
	assert.equal(moveDate("2026-10-14", "End"), "2026-10-17");
	assert.equal(moveDate("2026-03-31", "PageUp"), "2026-02-28");
	assert.equal(moveDate("2026-10-14", "PageDown"), "2026-11-14");
	assert.equal(moveDate("2026-10-14", "Enter"), null);
});

test("a view switch keeps the focused day inside the newly rendered range", () => {
	// Arrowing inside the October grid reaches a day of the previous month, outside the week the
	// week view renders: the focus moves into the new range instead of leaving the grid untabbable.
	assert.equal(focusInRange("week", "2026-10-14", "2026-09-30"), "2026-10-14");
	// A focus day inside the rendered range is untouched.
	assert.equal(focusInRange("week", "2026-10-14", "2026-10-16"), "2026-10-16");
	assert.equal(focusInRange("month", "2026-10-14", "2026-09-30"), "2026-09-30");
	// Every grid view renders its anchor, so the moved focus is always one of the rendered days.
	for (const view of ["month", "week"]) {
		const range = rangeFor(view, "2026-10-14"),
			days = weeksOf(range).flat();
		for (const focus of [
			"2026-01-01",
			"2026-09-30",
			"2026-10-14",
			"2026-12-31",
		]) {
			const kept = focusInRange(view, "2026-10-14", focus);
			assert.ok(inRange(kept, range), `${view} ${focus} -> ${kept}`);
			assert.ok(
				days.includes(kept),
				`${view} ${focus} -> ${kept} is not rendered`,
			);
		}
	}
});

test("tag selections stay scoped in both the visible range and feed", () => {
  const options = { ...defaultOptions(), tags: { tv: [7, 9], movies: [7, 8] } };
  const range = { first: "2026-10-01", end: "2026-10-08" };
  for (const [domain, query, ids] of [["tv", tvQuery(range, options), "7,9"], ["movies", movieQuery(range, options), "7,8"]]) {
    assert.equal(new URLSearchParams(query).get("tags"), ids);
    assert.equal(new URL(feedPath(domain, options), "http://localhost").searchParams.get("tags"), ids);
  }
});

test("remembered choices ignore queries and tag IDs, reject unknown filters and preserve an empty selection", () => {
  const view = {mode:"week",scope:"both",unmonitored:true,specials:false,releaseTypes:[]};
  assert.deepEqual(readCalendarDefaults(JSON.stringify({...view,tags:{tv:[12]},search:"not retained"})),view);
  for(const patch of [{mode:"daily"},{scope:"all"},{unmonitored:0},{specials:null},{releaseTypes:["invalid"]},{releaseTypes:["digital","digital"]}])
    assert.equal(readCalendarDefaults(JSON.stringify({...view,...patch})),null);
  for(const raw of ["{","null","[]","a".repeat(513)])assert.equal(readCalendarDefaults(raw),null);
});

test("episode numbering markers, explicit finales and library destinations stay distinct", () => {
  assert.equal(episodeMarker({season:0,number:1,finale_type:null}),null);
  assert.equal(episodeMarker({season:2,number:1,finale_type:"season"}),"Season opener by number · Season finale");
  assert.equal(episodeMarker({season:1,number:2,finale_type:"unknown"}),null);
  const tv = tvItem({...episode,series_id:42,target:{media_type:"episode",id:7}},0);
  const film = movieItem({...movie,target:{media_type:"movie",id:7}},"2026-11-01");
  assert.deepEqual([tv.libraryId,tv.targetId,film.libraryId],[42,7,7]);
});

test('Monday weeks align date columns, queries and keyboard focus across a year', () => {
  const sunday = '2027-01-03';
  assert.deepEqual(rangeFor('week', sunday, 1), {first:'2026-12-28', end:'2027-01-04'});
  assert.deepEqual(rangeFor('month', sunday, 1), {first:'2026-12-28', end:'2027-02-01'});
  assert.equal(moveDate(sunday, 'Home', 1), '2026-12-28');
  assert.equal(moveDate(sunday, 'End', 1), sunday);
  assert.equal(focusInRange('week', sunday, '2027-01-04', 1), sunday);
  const clock = calendarClock({locale:'en-US', time_zone:'America/New_York', date_style:'short',
    time_style:'twelve', first_day_of_week:1, week_column_header:'short_date', show_relative_dates:true});
  assert.equal(clock.weekdays[0], 'Monday');
  assert.equal(clock.header('2026-12-28'), 'Mon, Dec 28');
  const now = Date.parse('2027-01-04T02:00:00Z');
  assert.equal(episodeAirDate(null, sunday, clock, now).label, 'today');
  assert.equal(episodeAirDate(null, '2027-01-04', clock, now).label, 'tomorrow');
  assert.equal(episodeAirDate(null, '2027-01-01', clock, now).label, '1/1/27');
});

test('a selected zone uses both DST offsets while movie dates stay literal', () => {
  const clock=calendarClock({locale:'en-US',time_zone:'America/New_York',date_style:'short',time_style:'twelve'});
  assert.equal(clock.midnight('2026-11-01'),'2026-11-01T00:00:00-04:00');
  assert.equal(clock.midnight('2026-11-02'),'2026-11-02T00:00:00-05:00');
  const instant=new Date('2026-11-01T02:30:00Z');
  assert.equal(clock.civil(instant),'2026-10-31');
  assert.match(clock.time(instant),/10:30.*PM/);
  assert.equal(clock.label('2026-11-01'),'11/1/26');
  const range={first:'2026-11-01',end:'2026-11-02'};
  const options={...defaultOptions(),moviesUnmonitored:true,premieresOnly:true,allDay:true};
  assert.equal(new URLSearchParams(tvQuery(range,options,clock)).get('start'),clock.midnight(range.first));
  assert.equal(movieQuery(range,options),'start=2026-11-01&end=2026-11-02&unmonitored=true');
  assert.equal(new URLSearchParams(tvQuery(range,options)).has('unmonitored'),false);
  assert.ok(feedPath('tv',options).endsWith('premieres_only=true&all_day=true'));
  assert.ok(!feedPath('movies',options).includes('all_day'));
});

test('a zone missing from this browser falls back to UTC without changing the saved choice', () => {
  const display = {locale:'en-GB',time_zone:'Unknown/Future',date_style:'short',time_style:'twelve'};
  const clock = calendarClock(display);
  assert.equal(clock.fallback,true);
  assert.equal(clock.midnight('2026-11-01'),'2026-11-01T00:00:00+00:00');
  assert.equal(display.time_zone,'Unknown/Future');
});

test('subscription links use the application feed, its own filter names and the key last', () => {
  const link = (domain, options = {}) => subscriptionUrl(domain, { ...defaultOptions(), ...options }, 'https://tv.example/media', 'k1');
  assert.equal(link('tv'), 'https://tv.example/media/sonarr/feed/v3/calendar/Sonarr.ics?pastDays=7&futureDays=28&apikey=k1');
  assert.equal(link('movies'), 'https://tv.example/media/radarr/feed/v3/calendar/Radarr.ics?pastDays=7&futureDays=28&apikey=k1');
  const tv = new URL(link('tv', { unmonitored: true, premieresOnly: true, allDay: true, specials: false, tags: { tv: [3, 5], movies: [9] } })).searchParams;
  assert.deepEqual(Object.fromEntries(tv), { pastDays: '7', futureDays: '28', tags: '3,5', unmonitored: 'true', premieresOnly: 'true', asAllDay: 'true', apikey: 'k1' });
  const movies = new URL(link('movies', { unmonitored: true, moviesUnmonitored: false, allDay: true, releaseTypes: ['digital', 'physical'] })).searchParams;
  assert.deepEqual(movies.getAll('releaseTypes'), ['digitalRelease', 'physicalRelease']);
  assert.equal(movies.has('unmonitored') || movies.has('asAllDay'), false);
  assert.equal(link('movies', { releaseTypes: [] }), null);
});

test("episode instants follow display settings while air dates stay civil", () => {
  const clock=calendarClock({locale:"en-US",time_zone:"America/New_York",date_style:"short",time_style:"twelve"});
  const now=Date.parse("2026-03-01T00:00:00Z");
  for (const utc of ["2026-03-01 01:00:00","2026-03-01T01:00:00Z"]) {
    assert.deepEqual(episodeAirDate(utc,null,clock,now),{label:"2/28/26 08:00 PM",future:true});
  }
  assert.deepEqual(episodeAirDate(null,"2026-03-01",clock,now),{label:"3/1/26",future:true});
  assert.equal(episodeAirDate("invalid",null,clock,now),null);
});

test("day and forecast views compute exact ranges, steps, titles, focus and remembered modes", () => {
  assert.deepEqual(rangeFor("day", "2026-10-14"), { first: "2026-10-14", end: "2026-10-15" });
  assert.deepEqual(rangeFor("forecast", "2026-10-14"), { first: "2026-10-13", end: "2026-10-20" });
  assert.equal(weeksOf(rangeFor("forecast", "2026-10-14")).length, 1);
  assert.equal(weeksOf(rangeFor("forecast", "2026-10-14"))[0].length, 7);
  assert.equal(step("day", "2026-10-14", 1), "2026-10-15");
  assert.equal(step("day", "2026-10-14", -1), "2026-10-13");
  assert.equal(step("forecast", "2026-10-14", 1), "2026-10-21");
  assert.equal(step("forecast", "2026-10-14", -1), "2026-10-07");
  assert.equal(rangeTitle("day", "2026-10-14"), "Wednesday, October 14, 2026");
  assert.equal(rangeTitle("forecast", "2026-10-14"), "Forecast Oct 13 – Oct 19, 2026");
  assert.equal(focusInRange("day", "2026-10-14", "2026-10-15"), "2026-10-14");
  assert.equal(focusInRange("forecast", "2026-10-14", "2026-10-13"), "2026-10-13");
  assert.equal(focusInRange("forecast", "2026-10-14", "2026-10-25"), "2026-10-14");
  for (const mode of ["day", "forecast"]) {
    const saved = { mode, scope: "both", unmonitored: false, specials: true, releaseTypes: ["digital"] };
    assert.deepEqual(readCalendarDefaults(JSON.stringify(saved)), saved);
  }
});

test("configurable iCal feed pastDays and futureDays validate bounds and populate URLs", () => {
  assert.equal(validateFeedWindow(7, 28), null);
  assert.equal(validateFeedWindow(0, 0), null);
  assert.equal(validateFeedWindow(200, 165), null);
  assert.notEqual(validateFeedWindow(200, 166), null);
  assert.notEqual(validateFeedWindow(-1, 10), null);
  assert.notEqual(validateFeedWindow(10, 366), null);
  assert.notEqual(validateFeedWindow(1.5, 10), null);
  const custom = { ...defaultOptions(), pastDays: 14, futureDays: 60 };
  assert.equal(feedPath("tv", custom), "/feed/v1/calendar/tv.ics?past_days=14&future_days=60");
  assert.equal(
    subscriptionUrl("movies", custom, "https://arr.example", "secret"),
    "https://arr.example/radarr/feed/v3/calendar/Radarr.ics?pastDays=14&futureDays=60&apikey=secret",
  );
  assert.equal(feedPath("tv", { ...defaultOptions(), pastDays: 200, futureDays: 200 }), null);
  assert.equal(subscriptionUrl("tv", { ...defaultOptions(), pastDays: 200, futureDays: 200 }, "https://arr.example", "k"), null);
});

test("semantic status, display options and same-day multi-episode collapsing behave deterministically", () => {
  inZone("UTC", () => {
    const baseNow = Date.parse("2026-10-01T00:00:00Z");
    const ep1 = tvItem({ ...episode, event_id: "episode-1", target: { media_type: "episode", id: 1 }, number: 1, series_status: "continuing", cutoff_unmet: false }, baseNow);
    const ep2 = tvItem({ ...episode, event_id: "episode-2", target: { media_type: "episode", id: 2 }, number: 2, has_file: true, cutoff_unmet: true }, baseNow);
    const ep3 = tvItem({ ...episode, event_id: "episode-3", target: { media_type: "episode", id: 3 }, number: 3, starts_at: "2026-11-01T02:30:00Z", ends_at: "2026-11-01T03:15:00Z" }, Date.parse("2026-11-01T04:00:00Z"));
    const special = tvItem({ ...episode, event_id: "episode-4", target: { media_type: "episode", id: 4 }, season: 0, number: 1 }, baseNow);
    const mv = movieItem({ ...movie, cutoff_unmet: true, has_file: true }, "2026-10-01");

    assert.equal(semanticStatusOf(ep1, true), "queued");
    assert.equal(semanticStatusOf(ep1, false), "continuing");
    assert.equal(semanticStatusOf(ep2, false), "downloaded");
    assert.equal(semanticStatusOf(ep3, false), "missing");
    assert.equal(ep2.cutoffUnmet, true);
    assert.equal(mv.cutoffUnmet, true);
    assert.equal(special.isSpecial, true);

    const uncollapsed = collapseDayItems([ep1, ep2, special, mv], false);
    assert.equal(uncollapsed.length, 4);
    assert.ok(uncollapsed.every((e) => e.kind === "single"));

    const collapsed = collapseDayItems([ep1, ep2, special, mv], true);
    assert.equal(collapsed.length, 3);
    assert.equal(collapsed[0].kind, "collapsed");
    assert.equal(collapsed[0].rangeLabel, "S01E01–E02 (2 episodes)");
    assert.equal(collapsed[1].kind, "single");
    assert.equal(collapsed[2].kind, "single");
    assert.equal(groupSemanticStatus([ep1, ep2, ep3], []), "missing");
    assert.equal(groupSemanticStatus([ep1, ep2], [1]), "queued");
    assert.equal(groupSemanticStatus([ep2], []), "downloaded");
    const unmonPast = tvItem({ ...episode, event_id: "episode-5", target: { media_type: "episode", id: 5 }, monitored: false, effective_monitored: false, has_file: false, starts_at: "2026-10-01T00:00:00Z", ends_at: "2026-10-01T01:00:00Z" }, Date.parse("2026-10-02T00:00:00Z"));
    const unairedEnded = tvItem({ ...episode, event_id: "episode-6", target: { media_type: "episode", id: 6 }, series_status: "ended", has_file: false }, baseNow);
    assert.equal(groupSemanticStatus([ep2, unmonPast], []), "downloaded");
    assert.equal(groupSemanticStatus([unmonPast, unmonPast], []), "unmonitored");
    assert.equal(groupSemanticStatus([ep2, unairedEnded], []), "unaired");
    assert.equal(groupSemanticStatus([ep1, ep2], []), "continuing");
  });

  const opts = { ...defaultCalendarDisplayOptions(), collapseMultipleEpisodes: true, showCoverArt: true, fullColorEvents: true };
  assert.deepEqual(readCalendarDisplayOptions(JSON.stringify(opts)), opts);
  assert.equal(readCalendarDisplayOptions(JSON.stringify({ showCoverArt: "yes" })), null);
  assert.equal(readCalendarDisplayOptions("[]"), null);
});
