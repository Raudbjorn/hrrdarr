// Run after the Vite build. Every browser request is answered in-process from the
// built bundle or a local API fixture. No listener, account or real database.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { launchChromium } from './playwright.mjs';

const root = new URL('../dist/', import.meta.url);
const html = await readFile(new URL('index.html', root), 'utf8');
const origin = 'http://127.0.0.1:8760';
const browser = await launchChromium();
try {
  const page = await browser.newPage({viewport:{width:375,height:790}});
  page.setDefaultTimeout(5000);
  const errors = [], calls = [];
  let revision = 0, lost = false;
  const fixtureKey = 'f'.repeat(32);
  page.on('pageerror', error => errors.push(error.message));
  let installed = true, configured = false, authenticated = false, invalidStatus = true, expireRead = false;
  const status = () => ({
    configured, authenticated, username: authenticated ? 'fixture' : null, csrf_token: authenticated ? 'fixture-csrf' : null,
  });
  await page.route('**/*', async route => {
    const request = route.request(), url = new URL(request.url()), path = url.pathname;
    if (url.origin !== origin) return route.abort();
    if (path === '/') {
      const body = installed ? html.replace('<head>', '<head><meta name="hrrdarr-auth" content="required">') : html;
      return route.fulfill({contentType:'text/html',body});
    }
    if (/^\/assets\/[\w.-]+\.(css|js)$/.test(path)) {
      return route.fulfill({body:await readFile(new URL(path.slice(1),root)),contentType:path.endsWith('.css')?'text/css':'text/javascript'});
    }
    if (!path.startsWith('/api/')) return route.fulfill({status:404});
    calls.push(path);
    const json = (data,code=200) => route.fulfill({status:code,json:data});
    if (authenticated && request.headers()['x-csrf-token'] !== 'fixture-csrf') return json({},401);
    if (path === '/api/v1/auth/status') return json(invalidStatus ? {} : status());
    if (path === '/api/v1/config/host') return json({
      authentication:'forms',configured_bind:'127.0.0.1:8760',bound_address:'127.0.0.1:8760',bind_source:'default',
      allowed_hosts:[],allowed_hosts_source:'default',filtering_enabled:false,trusted_networks:[],trusted_networks_source:'default',forwarding_enabled:false,
      mutability:'deployment',apply_mode:'process_restart',capabilities:{persisted_edits:false,tls:false,url_base:false,trusted_forwarding:true}
    });
    if (path === '/api/v1/auth/keys') return json({items:['native','sonarr','radarr'].map(application=>({
      application, revision:application==='native'?revision:0, configured:application==='native' && revision>0, managed_by_environment:false,
    }))});
    if (path === '/api/v1/auth/keys/native/rotate') {
      if (request.headers()['x-csrf-token'] !== 'fixture-csrf' || request.postDataJSON().expected_revision !== revision) return json({},403);
      ++revision;
      if (lost) return route.abort();
      return json({application:'native',revision,key:fixtureKey});
    }
    if (path.startsWith('/api/v1/auth/')) {
      const headers = request.headers();
      if (request.method() !== 'POST' || headers['content-type'] !== 'application/json' || headers.origin !== origin) return json({},400);
      if (path.endsWith('/logout')) {
        if (headers['x-csrf-token'] !== 'fixture-csrf') return json({},403);
        authenticated = false;
      } else {
        const input = request.postDataJSON();
        if (headers['x-csrf-token'] || input.username !== 'fixture' || input.password !== 'fixture password' ||
           (!configured && input.setup_token !== 'fixture setup')) return json({},401);
        configured = authenticated = true;
      }
      return json(status());
    }
    if (expireRead) {
      expireRead = false;
      authenticated = false;
      return json({},401);
    }
    if (path === '/api/v1/config/ui') {
      const view = {layout:'table',limit:25,sort:'title',descending:false,filters:[]};
      return json({revision:1,library:{default_domain:'tv',tv:view,movies:view}});
    }
    return json({items:[],total:0,limit:25,offset:0});
  });

  const button = name => page.getByRole('button',{name,exact:true});
  const heading = name => page.getByRole('heading',{name,exact:true});
  const field = label => page.getByLabel(label,{exact:true});
  await page.goto(origin);
  await heading('Check access').waitFor();
  assert.deepEqual(calls,['/api/v1/auth/status']);
  invalidStatus = false;
  await button('Check status').click();
  await heading('Set up administrator').waitFor();
  assert.equal(await page.locator('.masthead').count(),0);
  await field('Administrator username').fill(' fixture ');
  await field('Setup token').fill('fixture setup');
  await field('New password').fill('short');
  await button('Create administrator').click();
  await page.getByRole('alert').waitFor();
  assert.equal(calls.length,2);
  await field('New password').fill('fixture password');
  await button('Create administrator').click();
  await button('Sign out').waitFor();
  assert.equal(calls[2],'/api/v1/auth/setup');
  assert.equal(calls[3],'/api/v1/config/ui');
  await page.goto(origin + '/#/settings/general');
  await button('Generate Native key').waitFor();
  // The route already names the page. Section headings should follow at level two.
  assert.equal(await heading('General').count(), 1);
  assert.equal(await page.getByRole('heading',{name:'Authentication',level:2,exact:true}).count(), 1);
  await page.setViewportSize({width:320,height:640});
  const brand = await page.locator('.masthead .brand').boundingBox();
  const logout = await button('Sign out').boundingBox();
  // Search and help can wrap the account to the next row. Both controls must stay on screen.
  assert.ok(brand && logout && logout.x >= 0 && logout.x + logout.width <= 320);
  assert.ok(brand.y >= 0 && logout.y + logout.height <= 640 && (logout.y >= brand.y + brand.height || logout.x >= brand.x + brand.width));
  await page.setViewportSize({width:375,height:790});
  // The phone viewport can end before the confirmation. Focus its message
  // instead of a destructive button or the one-time key value.
  const focused = locator => locator.evaluate(node =>
    document.activeElement === node && node.getBoundingClientRect().top >= 0 &&
    node.getBoundingClientRect().bottom <= innerHeight);
  for (const app of ['Native','Sonarr','Radarr']) {
    const generate = button(`Generate ${app} key`);
    await generate.press('Enter');
    const prompt = page.getByText(`Confirm ${app} key generation?`, {exact:true});
    await prompt.waitFor();
    assert.ok(await focused(prompt));
    await page.keyboard.press('Tab');
    assert.ok(await focused(button('Confirm generation')));
    await page.keyboard.press('Tab');
    await page.keyboard.press('Enter');
    assert.ok(await focused(generate));
  }
  assert.equal(revision,0);
  await button('Generate Native key').press('Enter');
  await button('Confirm generation').press('Enter');
  await field('New Native key').waitFor();
  assert.ok(await focused(page.getByText(/Save this key now/)));
  await page.keyboard.press('Tab');
  assert.ok(await focused(field('New Native key')));
  assert.ok(await field('New Native key').inputValue() === fixtureKey);
  await page.goto(origin + '/#/library/tv');
  await field('New Native key').waitFor({state:'detached'});
  await page.goto(origin + '/#/settings/general');
  await button('Rotate Native key').click();
  lost = true;
  await button('Confirm rotation').click();
  await page.getByText(/change could not be confirmed/).waitFor();
  assert.ok(await focused(page.getByText(/change could not be confirmed/)));
  await button('Reload key status').click();
  await page.getByText(/Active .* revision 2/).waitFor();
  assert.equal(revision,2);
  assert.equal(await field('New Native key').count(),0);
  // A subsequent confirmed rotation can be dismissed without losing the
  // keyboard position or leaving the temporary field on the page.
  lost = false;
  await button('Rotate Native key').press('Enter');
  await button('Confirm rotation').press('Enter');
  await button('Hide key').press('Enter');
  assert.ok(await focused(button('Rotate Native key')));
  assert.equal(await field('New Native key').count(),0);
  assert.equal(await page.evaluate(key=>[JSON.stringify(localStorage),JSON.stringify(sessionStorage)].some(v=>v.includes(key)),fixtureKey),false);
  await page.reload();
  await button('Sign out').click();
  await heading('Sign in').waitFor();
  assert.equal(await page.locator('.masthead').count(),0);
  await field('Username').fill('fixture');
  await field('Password').fill('invalid');
  await button('Sign in').click();
  await page.getByRole('alert').waitFor();
  assert.equal(await field('Password').inputValue(),'');
  expireRead = true;
  await field('Password').fill('fixture password');
  await button('Sign in').click();
  await page.getByText(/Your session ended/).waitFor();
  assert.equal(await page.locator('.masthead').count(),0);
  assert.equal(calls.filter(path => path.endsWith('/login')).length,2);
  assert.equal(await page.evaluate(() => [JSON.stringify(localStorage),JSON.stringify(sessionStorage)].some(v=>v.includes('fixture'))),false);
  installed = false;
  calls.length = 0;
  await page.reload();
  await page.locator('.masthead').waitFor();
  assert.equal(await button('Sign out').count(),0);
  assert.equal(calls[0],'/api/v1/config/ui');
  assert.ok(calls.every(path=>!path.startsWith('/api/v1/auth/')));
  assert.deepEqual(errors,[]);
  await checkOidc();
  await checkMixedEnvKeysAndCrossTabSession();
  console.log('Installed setup, mobile keyboard navigation, reload, sign-out, sign-in, expiry, offline OIDC, env-managed keys, cross-tab session refresh and unmarked startup passed.');
} finally {
  await browser.close();
}

async function checkMixedEnvKeysAndCrossTabSession() {
  const page = await browser.newPage({viewport:{width:375,height:790}});
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  let hasSession = false;
  let activeProof = 'bypass-proof';
  await page.route('**/*', async route => {
    const request = route.request(), url = new URL(request.url()), path = url.pathname;
    if (url.origin !== origin) return route.abort();
    if (path === '/') {
      return route.fulfill({contentType:'text/html',body:html.replace('<head>', '<head><meta name="hrrdarr-auth" content="required">')});
    }
    if (/^\/assets\/[\w.-]+\.(css|js)$/.test(path)) {
      return route.fulfill({body:await readFile(new URL(path.slice(1),root)),contentType:path.endsWith('.css')?'text/css':'text/javascript'});
    }
    if (!path.startsWith('/api/')) return route.fulfill({status:404});
    const json = (data,code=200) => route.fulfill({status:code,json:data});
    if (path === '/api/v1/auth/status') {
      return json({
        basic:false, oidc:false, configured:true, authenticated:true,
        session:hasSession, username:'owner', csrf_token:activeProof,
      });
    }
    if (path === '/api/v1/config/host') return json({
      authentication:'forms',configured_bind:'127.0.0.1:8760',bound_address:'127.0.0.1:8760',bind_source:'default',
      allowed_hosts:[],allowed_hosts_source:'default',filtering_enabled:false,trusted_networks:[],trusted_networks_source:'default',forwarding_enabled:false,
      mutability:'deployment',apply_mode:'process_restart',capabilities:{persisted_edits:false,tls:false,url_base:false,trusted_forwarding:true}
    });
    if (path === '/api/v1/auth/keys') return json({items:[
      {application:'native',revision:0,configured:false,managed_by_environment:false},
      {application:'sonarr',revision:0,configured:true,managed_by_environment:true},
      {application:'radarr',revision:1,configured:true,managed_by_environment:false},
    ]});
    if (path === '/api/v1/config/ui') {
      const view = {layout:'table',limit:25,sort:'title',descending:false,filters:[]};
      return json({revision:1,library:{default_domain:'tv',tv:view,movies:view}});
    }
    return json({items:[],total:0,limit:25,offset:0});
  });

  await page.goto(origin + '/#/settings/general');
  // Under local-address bypass (session: false), Sign out is hidden and env-managed Sonarr
  // revision-0 renders cleanly alongside manageable Native and Radarr rows.
  await page.getByText('Active (managed by deployment environment)').waitFor();
  assert.equal(await page.getByRole('button',{name:'Sign out',exact:true}).count(), 0);
  assert.equal(await page.getByRole('button',{name:'Sign in',exact:true}).count(), 1);
  assert.equal(await page.getByRole('button',{name:'Rotate Sonarr key',exact:true}).count(), 0);
  assert.equal(await page.getByRole('button',{name:'Revoke Sonarr key',exact:true}).count(), 0);
  assert.equal(await page.getByRole('button',{name:'Generate Native key',exact:true}).count(), 1);
  assert.equal(await page.getByRole('button',{name:'Rotate Radarr key',exact:true}).count(), 1);

  // Open an in-progress UI state, then simulate another tab signing in with password and
  // publishing a new proof to localStorage; hasSession refreshes without discarding UI state.
  await page.getByRole('button',{name:'Generate Native key',exact:true}).click();
  await page.getByText('Confirm Native key generation?',{exact:true}).waitFor();
  hasSession = true;
  activeProof = 'session-proof-2';
  await page.evaluate(nextProof => {
    const key = Object.keys(localStorage).find(k => k.includes('hrrdarr') || k.includes('proof') || k.includes('session'))
      ?? Object.keys(localStorage)[0];
    localStorage.setItem(key, nextProof);
    window.dispatchEvent(new StorageEvent('storage', { key, newValue: nextProof, storageArea: localStorage }));
  }, activeProof);
  await page.getByRole('button',{name:'Sign out',exact:true}).waitFor();
  await page.getByRole('button',{name:'Sign out everywhere',exact:true}).waitFor();
  assert.equal(await page.getByRole('button',{name:'Sign in',exact:true}).count(), 0);
  assert.equal(await page.getByText('Confirm Native key generation?',{exact:true}).count(), 1);
  assert.deepEqual(errors, []);
  await page.close();
}

// Intercept every request, including both navigation steps. This checks the
// installed UI's tab handoff without contacting a provider or a live account.
async function checkOidc() {
  const library = 'https://library.test';
  const authorize = 'https://issuer.test/authorize';
  const proof = 'fixture-tab-proof';
  const page = await browser.newPage({viewport:{width:375,height:790},serviceWorkers:'block'});
  page.setDefaultTimeout(8_000);
  let starts = 0, completed = false, resumed = false, leaked = false;
  await page.route('**/*', async route => {
    const request = route.request(), url = new URL(request.url()), path = url.pathname;
    const tabProof = request.headers()['x-csrf-token'];
    if (url.href.includes(proof) || (url.origin !== library && tabProof)) leaked = true;
    if (url.href === authorize) {
      return route.fulfill({contentType:'text/html',body:`<a href="${library}/api/v1/auth/oidc/callback">Return to library</a>`});
    }
    if (url.origin !== library) return route.abort();
    if (path === '/') {
      return route.fulfill({contentType:'text/html',body:html.replace('<head>', '<head><meta name="hrrdarr-auth" content="required">')});
    }
    if (/^\/assets\/[\w.-]+\.(css|js)$/.test(path)) {
      return route.fulfill({body:await readFile(new URL(path.slice(1),root)),contentType:path.endsWith('.css')?'text/css':'text/javascript'});
    }
    if (path === '/api/v1/auth/status') {
      resumed = completed && tabProof === proof;
      return route.fulfill({json:{configured:true, authenticated:resumed, oidc:true, basic:false,
        username:resumed ? 'fixture' : null, csrf_token:resumed ? proof : null}});
    }
    if (path === '/api/v1/auth/oidc' && request.method() === 'POST' && request.headers().origin === library) {
      if (++starts === 1) return route.fulfill({status:503,json:{}});
      return route.fulfill({json:{authorization_url:authorize, csrf_token:proof}});
    }
    if (path === '/api/v1/auth/oidc/callback') {
      // The server answers 303 (tests/system_suite/standalone_ui.rs). With Playwright 1.66 and
      // Chromium 160 a 303 fulfilled for this navigation is not followed, so land on the same
      // target through an immediate refresh instead.
      const back = target => route.fulfill({contentType:'text/html',
        body:`<meta http-equiv="refresh" content="0;url=${target}">`});
      if (starts === 3) return back(library + '/?signin=oidc-failed');
      completed = true;
      return back(library + '/');
    }
    if (path === '/api/v1/config/ui') {
      const view = {layout:'table',limit:25,sort:'title',descending:false,filters:[]};
      return route.fulfill({json:{revision:1,library:{default_domain:'tv',tv:view,movies:view}}});
    }
    return route.fulfill({json:{items:[],total:0,limit:25,offset:0}});
  });
  await page.goto(library);
  const signIn = page.getByRole('button', {name:'Sign in with OpenID Connect'});
  await signIn.click();
  await page.getByRole('alert').waitFor();
  assert.equal(await page.getByRole('button',{name:'Sign in',exact:true}).isEnabled(),true);
  await signIn.click();
  await page.waitForURL(authorize);
  await page.goBack();
  const local = page.getByRole('button', {name:'Sign in', exact:true});
  await local.waitFor();
  assert.ok(await local.isEnabled(), 'returning from the provider leaves local sign-in usable');
  await signIn.click();
  await page.getByRole('link',{name:'Return to library'}).click();
  await page.getByRole('alert').waitFor();
  assert.match(await page.getByRole('alert').textContent(), /local account/);
  assert.equal(page.url(), library + '/');
  assert.ok(await local.isEnabled());
  assert.ok(await page.getByLabel('Password').isEnabled());
  assert.ok(await page.getByRole('button',{name:'Use a recovery token'}).isEnabled());
  await signIn.click();
  await page.getByRole('link',{name:'Return to library'}).click();
  await page.getByRole('button',{name:'Sign out'}).waitFor();
  assert.ok(resumed && !leaked && starts === 4);
  await page.close();
}
