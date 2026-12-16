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
  console.log('Installed setup, reload, sign-out, sign-in, expiry and unmarked startup passed.');
} finally {
  await browser.close();
}
