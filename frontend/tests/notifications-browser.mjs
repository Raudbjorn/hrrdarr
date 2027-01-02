import { answerConfirm } from './playwright.mjs';
// Real endpoints on the owned library_ui_fixture; a local node receiver stands in for the remote
// webhook so delivery through the real outbox worker is observable.
import assert from "node:assert/strict";
import { navigate } from "./workspace.mjs";
import http from "node:http";
import { mkdir } from "node:fs/promises";
import { lostWrite } from './lost-write.mjs';
import { screenshotDir } from './screenshots.mjs';
const { launchChromium } = await import('./playwright.mjs');
const origin = process.env.UI_URL,
	scratch = process.env.UI_SCRATCH,
	shots = await screenshotDir("notifications");
assert.ok(origin && scratch);
assert.equal(new URL(origin).hostname, "127.0.0.1");
const received = [];
const receiver = http.createServer((req, res) => {
	let body = "";
	req.on("data", (c) => (body += c));
	req.on("end", () => {
		received.push({ url: req.url, body: body ? JSON.parse(body) : null });
		res.end("ok");
	});
});
await new Promise((r) => receiver.listen(0, "127.0.0.1", r));
const hook = `http://127.0.0.1:${receiver.address().port}`;
const browser = await launchChromium();
const page = await browser.newPage();
page.setDefaultTimeout(15000);
const errors = [];
page.on("pageerror", (e) => errors.push(e.message));
const panel = page.getByRole("region", { name: "Notifications", exact: true });
async function api(path) {
	const r = await page.request.get(`${origin}${path}`);
	assert.equal(r.status(), 200);
	return r.json();
}
async function until(check, label) {
	for (let i = 0; i < 60; i++) {
		if (await check()) return;
		await new Promise((r) => setTimeout(r, 500));
	}
	assert.fail(`timed out: ${label}`);
}
try {
	await page.goto(`${origin}/#/settings/connect`);
	await panel.getByText("No notifications are configured.").waitFor();
	// Add a webhook: domain-specific triggers, write-only password.
	const options = await panel
		.getByLabel("Add notification")
		.locator("option")
		.allTextContents();
	// Every new destination must be selectable in Settings. Only the local
	// webhook is exercised here, so the browser never contacts a vendor.
	for (const label of ["Webhook", "Email (SMTP)", "Synology Indexer", "Trakt", "Twitter / X"]) {
		assert.ok(options.includes(label), `missing ${label} in ${options}`);
	}
	await panel.getByLabel("Add notification").selectOption({ label: "Webhook" });
	await panel.getByLabel("Name", { exact: true }).fill("Hook");
	await panel.getByLabel(/^URL/).fill(`${hook}/events`);
	await panel.getByLabel("Username", { exact: true }).fill("user");
	assert.equal(
		await panel.getByLabel("Password", { exact: true }).getAttribute("type"),
		"password",
	);
	await panel.getByLabel("Password", { exact: true }).fill("hunter2-secret");
	const tv = panel.getByRole("group", { name: "TV scope" }),
		movies = panel.getByRole("group", { name: "Movies scope" });
	assert.equal(await tv.getByLabel("On movie added").count(), 0);
	await tv.getByLabel("On series add", { exact: true }).check();
	await tv.getByLabel("On upgrade", { exact: true }).check();
	await panel.getByRole("button", { name: "Save", exact: true }).click();
	await panel.getByRole("alert").waitFor();
	assert.match(
		await panel.getByRole("alert").innerText(),
		/requires its base trigger/,
		"client mirror blocks upgrade without import",
	);
	await tv.getByLabel("On upgrade", { exact: true }).uncheck();
	// Test from the draft before saving.
	await panel.getByRole("button", { name: "Test", exact: true }).click();
	await panel.getByLabel("Test result").waitFor();
	assert.equal(
		await panel.getByLabel("Test result").innerText(),
		"TV: delivered",
	);
	await until(
		() => received.some((r) => r.body?.eventType === "Test"),
		"test delivery",
	);
	await panel.getByRole("button", { name: "Save", exact: true }).click();
	await panel.getByText('Notification "Hook" saved.').waitFor();
	const saved = (await api("/api/v1/notifications")).items;
	assert.equal(saved.length, 1);
	assert.deepEqual(saved[0].secrets_configured, ["password"]);
	assert.ok(!JSON.stringify(saved).includes("hunter2"));
	assert.equal(saved[0].movies, null);
	assert.equal(saved[0].tv.triggers.on_series_add, true);
	// Edit shows the secret as configured, never its value.
	await panel.getByRole("button", { name: "Edit Hook", exact: true }).click();
	assert.equal(
		await panel.getByLabel("Password", { exact: true }).inputValue(),
		"",
	);
	assert.match(
		await panel
			.getByLabel("Password", { exact: true })
			.getAttribute("placeholder"),
		/Configured/,
	);
	await page.screenshot({ path: `${shots}/notifications-edit.png` });
	await panel.getByRole("button", { name: "Cancel", exact: true }).click();
	// A real library add flows through the trigger, outbox and worker to the receiver.
	await mkdir(`${scratch}/notify-tv`, { recursive: true });
	const add = await page.request.post(`${origin}/api/v1/tv/series/lookup`, {
		data: {
			tvdb_id: 202,
			path: `${scratch}/notify-tv`,
			settings: { monitored: true },
		},
	});
	assert.equal(add.status(), 201, await add.text());
	await until(
		() => received.some((r) => r.body?.eventType === "SeriesAdd"),
		"series add delivery",
	);
	const event = received.find((r) => r.body?.eventType === "SeriesAdd").body;
	assert.equal(event.mediaType, "tv");
	assert.ok(event.series.title);
	assert.equal(event.movie, undefined);
	await page.reload();
	await panel.getByText(/add \(tv\): delivered/).waitFor();
	await page.screenshot({ path: `${shots}/notifications-list.png` });
	// Saved-notification test and deletion.
	await panel.getByRole("button", { name: "Test Hook", exact: true }).click();
	await panel.getByText("Hook: TV: delivered").waitFor();
	await panel.getByRole("button", { name: "Delete Hook", exact: true }).click();
	await answerConfirm(page);
	await panel.getByText("No notifications are configured.").waitFor();
	assert.equal((await api("/api/v1/notifications")).items.length, 0);
	// Movie scope: the same flow for a movie-only webhook. Its triggers live in the Movies scope
	// alone, the draft test reports the movie domain, and a real movie add and a membership removal
	// (files kept) reach the receiver as movie events with no series payload.
	await panel.getByLabel("Add notification").selectOption({ label: "Webhook" });
	await panel.getByLabel("Name", { exact: true }).fill("Movie hook");
	await panel.getByLabel(/^URL/).fill(`${hook}/movies`);
	const movieScope = panel.getByRole("group", { name: "Movies scope" }),
		movieTvScope = panel.getByRole("group", { name: "TV scope" });
	// A new draft starts TV-only: this one is switched to the movie domain alone.
	await movieScope.getByLabel("Movies", { exact: true }).check();
	await movieTvScope.getByLabel("TV", { exact: true }).uncheck();
	assert.equal(await movieTvScope.getByLabel("On movie added").count(), 0);
	assert.equal(await movieScope.getByLabel("On series add").count(), 0);
	await movieScope.getByLabel("On movie added", { exact: true }).check();
	await movieScope.getByLabel("On movie delete", { exact: true }).check();
	await panel.getByRole("button", { name: "Test", exact: true }).click();
	await panel.getByLabel("Test result").waitFor();
	assert.equal(await panel.getByLabel("Test result").innerText(), "Movies: delivered");
	await panel.getByRole("button", { name: "Save", exact: true }).click();
	await panel.getByText('Notification "Movie hook" saved.').waitFor();
	const movieHook = (await api("/api/v1/notifications")).items;
	assert.equal(movieHook.length, 1);
	assert.equal(movieHook[0].tv, null);
	assert.equal(movieHook[0].movies.triggers.on_movie_added, true);
	assert.equal(movieHook[0].movies.triggers.on_movie_delete, true);
	const movieEvents = () => received.filter((r) => r.url === "/movies" && r.body?.eventType !== "Test");
	await mkdir(`${scratch}/notify-movie`, { recursive: true });
	const movieAdd = await page.request.post(`${origin}/api/v1/movies/lookup`, {
		data: { tmdb_id: 203, path: `${scratch}/notify-movie`, settings: { monitored: true, minimum_availability: "released" } },
	});
	assert.equal(movieAdd.status(), 201, await movieAdd.text());
	const movieId = (await movieAdd.json()).id;
	await until(() => movieEvents().some((r) => r.body.eventType === "MovieAdded"), "movie add delivery");
	const added = movieEvents().find((r) => r.body.eventType === "MovieAdded").body;
	assert.equal(added.mediaType, "movies");
	assert.ok(added.movie.title);
	assert.equal(added.series, undefined);
	const removed = await page.request.delete(`${origin}/api/v1/movies/${movieId}`, { data: { delete_files: false } });
	assert.equal(removed.status(), 204, await removed.text());
	await until(() => movieEvents().some((r) => r.body.eventType === "MovieDelete"), "movie delete delivery");
	const deleted = movieEvents().find((r) => r.body.eventType === "MovieDelete").body;
	assert.equal(deleted.mediaType, "movies");
	assert.equal(deleted.movie.title, added.movie.title);
	assert.equal(deleted.deletedFiles, false, "a membership removal keeps the files");
	assert.equal(deleted.series, undefined);
	assert.deepEqual(movieEvents().map((r) => r.body.eventType), ["MovieAdded", "MovieDelete"]);
	assert.ok(!received.some((r) => r.url === "/movies" && r.body?.series), "no TV payload reaches the movie hook");
	await page.reload();
	await panel.getByText(/add \(movies\): delivered/).waitFor();
	await panel.getByRole("button", { name: "Test Movie hook", exact: true }).click();
	await panel.getByText("Movie hook: Movies: delivered").waitFor();
	await panel.getByRole("button", { name: "Delete Movie hook", exact: true }).click();
	await answerConfirm(page);
	await panel.getByText("No notifications are configured.").waitFor();
	// A tag created in Settings -> Tags reaches the scope choices without a page reload, and the
	// draft in progress survives that catalog refresh.
	await panel.getByLabel("Add notification").selectOption({ label: "Webhook" });
	await panel.getByLabel("Name", { exact: true }).fill("Draft in progress");
	const tvScope = panel.getByRole("group", { name: "TV scope", exact: true });
	const tvTags = tvScope.getByRole("group", { name: "TV tags", exact: true });
	await tvTags.waitFor();
	assert.equal(
		await tvTags.getByLabel("notify-tag", { exact: true }).count(),
		0,
		"The tag does not exist yet",
	);
	await navigate(page, "Tags");
	const tagSettings = page.getByRole("region", {
		name: "Tags settings",
		exact: true,
	});
	await page.waitForFunction(() => {
		const f = document.querySelector(
			'section[aria-label="Tags settings"] fieldset',
		);
		return f && !f.disabled;
	});
	await tagSettings.getByLabel("Tag label", { exact: true }).fill("notify-tag");
	await tagSettings
		.getByRole("button", { name: "Create tag", exact: true })
		.click();
	await tagSettings.getByText("Tag saved.", { exact: true }).waitFor();
	await navigate(page, "Connect");
	assert.equal(
		await panel.getByLabel("Name", { exact: true }).inputValue(),
		"Draft in progress",
		"The catalog refresh keeps the draft",
	);
	await tvTags.getByLabel("notify-tag", { exact: true }).waitFor();
	await tvTags.getByLabel("notify-tag", { exact: true }).check();
	assert.equal(
		await tvTags.getByLabel("notify-tag", { exact: true }).isChecked(),
		true,
		"The new tag is selectable",
	);
	await panel.getByRole("button", { name: "Cancel", exact: true }).click();
	await panel.getByText("No notifications are configured.").waitFor();
	// Each committed write loses its response, then the first explicit Reload fails.
	const collection = "/api/v1/notifications";
	const probe = (write) => lostWrite(page, panel, collection, write);
	const name = "Lost response probe", renamed = "Updated response probe";
	const url = panel.getByLabel(/^URL/);
	const password = panel.getByLabel("Password", { exact: true });
	const cancel = panel.getByRole("button", { name: "Cancel", exact: true });
	await panel.getByLabel("Add notification").selectOption({ label: "Webhook" });
	await panel.getByLabel("Name", { exact: true }).fill(name);
	await url.fill(`${hook}/lost`);
	await panel.getByLabel("Username", { exact: true }).fill("user");
	await password.fill("create-probe-secret");
	await tv.getByLabel("On series add", { exact: true }).check();
	await probe({
		method: "POST", name, draft: [[url, `${hook}/lost`], [password, "create-probe-secret"]],
		notice: `Notification "${name}" exists.`,
	});
	await cancel.click();
	const created = (await api(collection)).items;
	assert.equal(created.length, 1, "the lost POST committed exactly once");
	assert.equal(created[0].name, name);
	const { id, revision } = created[0];

	await panel.getByRole("button", { name: `Edit ${name}`, exact: true }).click();
	await panel.getByLabel("Name", { exact: true }).fill(renamed);
	await password.fill("updated-probe-secret");
	await probe({
		method: "PUT", id, name: renamed, draft: [[password, "updated-probe-secret"]],
		notice: `Notification "${renamed}" has a newer saved revision.`,
	});
	await cancel.click();
	const updated = (await api(collection)).items;
	assert.deepEqual(updated.map(n => [n.id, n.revision, n.name]), [[id, revision + 1, renamed]]);
	assert.deepEqual(updated[0].secrets_configured, ["password"]);
	await Promise.all([probe({ method: "DELETE", id, name: renamed, notice: `Notification "${renamed}" was deleted.` }), answerConfirm(page)]);
	await panel.getByText("No notifications are configured.").waitFor();
	assert.deepEqual((await api(collection)).items, [], "the deleted notification is absent");

	// X: a save that ends a pending authorization supersedes a start whose answer is still on its
	// way. The start commits on the server, its answer is held until the save has committed, and
	// the late answer must neither replace the section nor open X. Nothing reaches X: the address
	// is built locally and any navigation to it is recorded and aborted.
	const made = await page.request.post(`${origin}${collection}`, {
		data: {
			name: "X late start", implementation: "twitter",
			settings: { delivery: "direct", recipient_id: "42", redirect_uri: "https://hrrdarr.example/" },
			secrets: { client_id: "fixture-x-app" },
			tv: { triggers: { on_series_add: true } },
		},
	});
	assert.equal(made.status(), 201, await made.text());
	const xId = (await made.json()).id;
	const toX = [];
	await page.route("https://x.com/**", (route) => { toX.push(route.request().url()); return route.abort(); });
	let release, startCommitted;
	const held = new Promise((r) => (release = r));
	const committed = new Promise((r) => (startCommitted = r));
	const startPath = `${collection}/${xId}/authorization`;
	await page.route(`**${startPath}`, async (route) => {
		if (route.request().method() !== "POST") return route.fallback();
		const answer = await route.fetch();
		startCommitted();
		await held;
		await route.fulfill({ response: answer });
	});
	await page.route(`**${collection}/${xId}`, async (route) => {
		if (route.request().method() !== "PUT") return route.fallback();
		await route.fulfill({ response: await route.fetch() });
		release();
	});
	await page.reload();
	await panel.getByRole("button", { name: "Authorization X late start", exact: true }).click();
	await panel.getByRole("button", { name: "Connect with X", exact: true }).click();
	await committed;
	await panel.getByRole("button", { name: "Edit X late start", exact: true }).click();
	await panel.getByLabel("Callback URL", { exact: true }).fill("https://other.example/");
	await panel.getByRole("button", { name: "Save", exact: true }).click();
	const xSaved = panel.getByText('Notification "X late start" saved.');
	await until(async () => toX.length > 0 || (await xSaved.isVisible()), "the save settled");
	assert.deepEqual(toX, [], "a superseded start must not open X");
	await until(async () => (await api(startPath)).session === null, "the save ended the pending authorization");
	await panel
		.getByRole("status", { name: "Authorization status X late start", exact: true })
		.filter({ hasText: "Not connected." })
		.waitFor();
	await new Promise((r) => setTimeout(r, 1000));
	assert.deepEqual(toX, [], "a superseded start must not open X");
	assert.equal(new URL(page.url()).origin, new URL(origin).origin);
	assert.equal(
		await panel.getByRole("status", { name: "Authorization progress X late start", exact: true }).count(),
		0,
		"the late answer did not restore the ended authorization",
	);
	await page.unroute("https://x.com/**");
	await page.unroute(`**${startPath}`);
	await page.unroute(`**${collection}/${xId}`);

	// The callback relayed from the address bar (no section open) reports what the server holds
	// after its answer, not the answer: here the answer claims a connection the server does not
	// hold, as when a save ended it while the answer was on its way. The answer is stubbed because
	// completing needs X's token endpoint; the status read after it is the fixture's own.
	const xState = xId.replaceAll("-", "") + "ab".repeat(32);
	const t = Math.floor(Date.now() / 1000);
	await page.route("**/api/v1/notifications/authorization/complete", (route) =>
		route.fulfill({
			json: {
				notification_id: xId, method: "redirect", state: "connected", reason: null,
				connected_at: t, refreshed_at: null, expires_at: t + 7200, refresh_after: t + 3600, server_time: t,
				session: { status: "approved", user_code: "browser", verification_url: "https://x.com/i/oauth2/authorize",
					interval_seconds: 2, expires_at: t + 600, next_poll_at: t, error_code: null, created_at: t },
			},
		}),
	);
	await page.goto(`${origin}/?state=${xState}&code=fixture-code`);
	await panel
		.getByText("The X authorization completed, but the notification was changed since and that connection ended. Connect again.")
		.waitFor();
	assert.equal(await panel.getByText("Connected with X. Deliveries now use this authorization.").count(), 0);
	assert.equal(new URL(page.url()).search, "", "the relayed answer is removed from the address");
	assert.equal((await api(startPath)).state, "none");
	await page.unroute("**/api/v1/notifications/authorization/complete");
	// Saving a path for another process must warn even when there is no backlog yet.
	await panel.getByLabel("Add notification").selectOption({ label: "Custom Script" });
	await panel.getByText(/Restart the server after changing this list/).waitFor();
	await panel.getByLabel("Name", { exact: true }).fill("Held script");
	await panel.getByLabel(/^Script path/).fill("/unlisted/example.sh");
	await tv.getByLabel("On series add", { exact: true }).check();
	await panel.getByRole("button", { name: "Save", exact: true }).click();
	await panel.getByRole("status").filter({hasText:/saved.*HRRDARR_ALLOWED_SCRIPT_PATHS/}).waitFor();
	await panel.getByRole("alert").filter({hasText:/Held script.*restart/}).waitFor();
	await panel.getByText("Held deliveries: 0", {exact:true}).first().waitFor();
	assert.deepEqual(errors, []);
	console.log(
		"Notifications browser passed: add/validate/test/save, write-only secret, tv-only triggers, outbox delivery of a real series add, test saved, delete, movie scope (draft test, real movie add and kept-files removal delivered as movie events), tag catalog refresh with a retained draft, committed create/update/delete with lost responses and failed then successful Reload, a late X start superseded by a save, an address-bar X answer reported from the status read after it.",
	);
} catch (error) {
	await page
		.screenshot({ path: `${shots}/notifications-failure.png` })
		.catch(() => {});
	throw error;
} finally {
	await browser.close();
	receiver.close();
}
