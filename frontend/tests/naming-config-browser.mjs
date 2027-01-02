// Isolated first-install naming defaults, examples and validation.
import assert from 'node:assert/strict';
import { navigate } from './workspace.mjs';
import { launchChromium } from './playwright.mjs';
const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const browser=await launchChromium();
const page=await browser.newPage();
page.setDefaultTimeout(15000);
async function verifyNaming() {
  await navigate(page, 'Naming');
  const panel=page.getByRole('region',{name:'Naming'});
  await panel.getByLabel('Standard episode format').waitFor();
  assert.equal(await panel.getByLabel('Rename on automated import').isChecked(),false);
  assert.equal(await panel.getByLabel('Colon replacement').inputValue(),'smart');
  await panel.getByText('Not configured.',{exact:true}).first().waitFor();
  assert.equal(await panel.getByText('Not configured.',{exact:true}).count(),1,'Migrations 0238 and 0257 seed episode and season templates, leaving only series folders unset');

  const tvTemplate='{Series Title} - S{season:00}E{episode:00} - {Episode Title} - [{Quality Title}]';
  await panel.getByLabel('Standard episode format').fill(tvTemplate);
  await panel.getByText('Example: Halcyon Vale - S03E07 - The Long Dark - [WEBDL-1080p]',{exact:true}).waitFor();
  const tvSaved=page.waitForResponse(r=>r.url().endsWith('/api/v1/tv/config/naming')&&r.request().method()==='PUT');
  await panel.getByRole('button',{name:'Save naming settings',exact:true}).click();
  assert.equal((await tvSaved).status(),200);
  await panel.getByText('Naming settings saved.',{exact:true}).waitFor();
  let stored=await (await page.request.get(`${origin}/api/v1/tv/config/naming`)).json();
  assert.equal(stored.standard_episode_format,tvTemplate);assert.equal(stored.rename_enabled,false);

  await panel.getByRole('button',{name:'Movies',exact:true}).click();
  await panel.getByLabel('Standard movie format').waitFor();
  assert.equal(await panel.getByLabel('Standard episode format').count(),0,'Switching domain must remove TV-only fields');
  const movieTemplate='{Movie Title} ({Release Year}) {Edition Tags} [{Quality Title}]';
  await panel.getByLabel('Standard movie format').fill(movieTemplate);
  await panel.getByText("Example: The Wandering Harbor (2023) Director's Cut [Bluray-1080p]",{exact:true}).waitFor();
  const movieSaved=page.waitForResponse(r=>r.url().endsWith('/api/v1/movies/config/naming')&&r.request().method()==='PUT');
  await panel.getByRole('button',{name:'Save naming settings',exact:true}).click();
  assert.equal((await movieSaved).status(),200);
  await panel.getByText('Naming settings saved.',{exact:true}).waitFor();
  stored=await (await page.request.get(`${origin}/api/v1/movies/config/naming`)).json();
  assert.equal(stored.standard_movie_format,movieTemplate);
  const movieRevision=stored.revision;

  // A real unknown-token rejection must reach both the debounced preview and the save path unmodified.
  const preview=page.waitForResponse(r=>r.url().includes('/api/v1/movies/config/naming/examples'));
  await panel.getByLabel('Standard movie format').fill('{Not A Token}');
  const previewResponse=await preview;assert.equal(previewResponse.status(),400);
  const previewMessage=(await previewResponse.json()).error.message;
  assert.match(previewMessage,/Not A Token/);
  await panel.getByText(`Preview error: ${previewMessage}`,{exact:true}).waitFor();
  const rejected=page.waitForResponse(r=>r.url().endsWith('/api/v1/movies/config/naming')&&r.request().method()==='PUT');
  await panel.getByRole('button',{name:'Save naming settings',exact:true}).click();
  const rejectedResponse=await rejected;assert.equal(rejectedResponse.status(),400);
  const rejectedBody=await rejectedResponse.json();
  assert.equal(rejectedBody.error.code,'unknown_naming_token');
  await panel.getByRole('alert').filter({hasText:rejectedBody.error.message}).waitFor();
  const afterReject=await (await page.request.get(`${origin}/api/v1/movies/config/naming`)).json();
  assert.equal(afterReject.revision,movieRevision,'A rejected save must never bump the stored revision');
  assert.equal(afterReject.standard_movie_format,movieTemplate,'A rejected save must never overwrite the last valid stored template');
}

try {
  await page.goto(origin);
  await verifyNaming();
} finally {
  await browser.close();
}
