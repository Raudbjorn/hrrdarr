import assert from 'node:assert/strict';
import { REQUEST_SETTLE_MS } from './playwright.mjs';

// Commit only the intended write against the owned fixture, then lose its response. Only the
// first collection read fails; the second Reload must reconcile with the real saved collection.
export async function lostWrite(page, panel, collection, { method, id, name, notice, draft }) {
  const target = id ? `${collection}/${id}` : collection;
  const matches = url => url.pathname === collection || url.pathname.startsWith(`${collection}/`);
  const writes = [];
  const failure = 'Saved collection temporarily unavailable.';
  let status, reads = 0;
  async function intercept(route) {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (request.method() === 'GET') {
      if (path !== collection || ++reads !== 1) return route.fallback();
      return route.fulfill({ status: 503, json: { error: { code: 'storage_unavailable', message: failure } } });
    }
    writes.push(`${request.method()} ${path}`);
    if (writes.length === 1 && request.method() === method && path === target) {
      status = (await route.fetch()).status();
    }
    await route.abort('failed');
  }

  const button = label => panel.getByRole('button', { name: label, exact: true });
  const reload = panel.getByRole('button', { name: /^Reload (notifications|import lists)$/ });
  const unknown = panel.getByText('Write outcome unknown. Reload before another write.');
  async function checkFields() {
    assert.equal(await panel.getByLabel('Name', { exact: true }).inputValue(), name);
    for (const [field, value] of draft) assert.equal(await field.inputValue(), value);
  }
  async function checkDraft() {
    await checkFields();
    for (const label of ['Save', 'Test']) assert.equal(await button(label).isDisabled(), true, `${label} must stay locked`);
    await button('Save').evaluate(save => save.form.requestSubmit());
  }
  async function checkLocked() {
    await unknown.waitFor();
    if (draft) await checkDraft();
    const locked = draft ? ['Cancel'] : [`Edit ${name}`, `Test ${name}`, `Delete ${name}`];
    for (const label of locked) assert.equal(await button(label).isDisabled(), true, `${label} must stay locked`);
  }

  await page.route(matches, intercept);
  try {
    await button(draft ? 'Save' : `Delete ${name}`).click();
    await checkLocked();
    assert.ok(status >= 200 && status < 300, `${method} ${target}: ${status}`);
    await page.waitForTimeout(REQUEST_SETTLE_MS);
    assert.equal(reads, 0, 'no automatic readback');
    await reload.click();
    await panel.getByText(failure, { exact: true }).waitFor();
    await checkLocked();
    await page.waitForTimeout(REQUEST_SETTLE_MS);
    assert.equal(reads, 1, 'the failed Reload is not retried automatically');
    await reload.click();
    await panel.getByText(notice).waitFor();
    await unknown.waitFor({ state: 'hidden' });
    if (method === 'POST') await checkFields();
    if (method === 'PUT') {
      await panel.getByText('This draft is out of date.').waitFor();
      await checkDraft(); // A changed revision cannot identify the writer. Do not rebase the draft.
    }
    await page.waitForTimeout(REQUEST_SETTLE_MS);
    assert.equal(reads, 2, 'one collection read per explicit Reload');
    assert.deepEqual(writes, [`${method} ${target}`], 'no duplicate write before or after readback');
  } finally {
    await page.unroute(matches, intercept);
  }
}
