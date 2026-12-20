import test from 'node:test';
import assert from 'node:assert/strict';
import {
  cancelSystemTask, enableInstalledSession, getSystemTask, getSystemTaskRun,
  listSystemTasks, runSystemTask,
} from '../src/lib/api.ts';

const run = {
  id: '10ac8120-6a43-4d58-974f-43228a2a87db', status: 'running',
  priority: 'high', progress: null, started_at: 1800000000, completed_at: null, detail: 'In progress', cancellable: true,
};
const task = {
  key: 'metadata-tv', name: 'Refresh series', media_type: 'tv', interval_seconds: 3600,
  next_run_at: null, last_run_at: 1799990000, result: 'Completed', command: run,
  can_run: true, revision: 'a'.repeat(64),
};
const page = { limit: 50, offset: 0, total: 1, items: [task] };
const prefix = '/api/v1/system/tasks';

test('system tasks validate paths, permissions, paging and the exact command before acting', async t => {
  const calls = [];
  let reply = page;
  const fetch = t.mock.method(globalThis, 'fetch', async (path, init) => {
    calls.push([path, init.method ?? 'GET', init.body, new Headers(init.headers).get('x-csrf-token')]);
    return Response.json(reply);
  });
  const rejected = async promise => assert.equal((await promise).ok, false);
  // A read-only client must not accidentally inherit authority from task flags.
  await rejected(runSystemTask(task));
  await rejected(cancelSystemTask(task.key, run));
  let expired = 0;
  enableInstalledSession('tab-proof', () => ++expired);
  for (const key of ['', '..', 'tv/1', 'tv%2F1', 'tv?', 'x'.repeat(129)]) {
    await rejected(getSystemTask(key));
    await rejected(getSystemTaskRun(key, run.id));
    await rejected(runSystemTask({ ...task, key }));
    await rejected(cancelSystemTask(key, run));
  }
  // The catalog bounds offset even below JavaScript's safe integer ceiling.
  for (const offset of [-1, 1.5, 1_000_001, Number.MAX_SAFE_INTEGER + 1]) await rejected(listSystemTasks(offset));
  await rejected(getSystemTaskRun(task.key, run.id + '/cancel'));
  await rejected(runSystemTask({ ...task, can_run: false }));
  await rejected(runSystemTask({ ...task, revision: 'invalid' }));
  await rejected(cancelSystemTask(task.key, { ...run, cancellable: false }));
  await rejected(cancelSystemTask(task.key, { ...run, completed_at: run.started_at }));
  assert.equal(calls.length, 0);

  assert.deepEqual((await listSystemTasks()).data, page);
  reply = task;
  assert.deepEqual((await getSystemTask(task.key)).data, task);
  reply = run;
  assert.deepEqual((await runSystemTask(task)).data, run);
  assert.deepEqual((await getSystemTaskRun(task.key, run.id)).data, run);
  assert.deepEqual((await cancelSystemTask(task.key, run)).data, run);
  const item = prefix + '/' + task.key;
  assert.deepEqual(calls, [
    [prefix + '?limit=50&offset=0', 'GET', undefined, 'tab-proof'],
    [item, 'GET', undefined, 'tab-proof'],
    [item + '/run', 'POST', JSON.stringify({ revision: task.revision }), 'tab-proof'],
    [item + '/runs/' + run.id, 'GET', undefined, 'tab-proof'],
    [item + '/runs/' + run.id + '/cancel', 'POST', '{}', 'tab-proof'],
  ]);

  for (const invalid of [{ priority: 'urgent' }, { progress: 101 }, { progress: -1 }, { progress: 0.5 }, { status: 'unknown' }]) {
    reply = { ...run, ...invalid };
    await rejected(getSystemTaskRun(task.key, run.id));
  }
  reply = { ...page, items: [{ ...task, can_run: 'true' }] };
  await rejected(listSystemTasks());
  reply = page;
  await rejected(listSystemTasks(50));
  reply = { ...task, key: 'metadata-movies' };
  await rejected(getSystemTask(task.key));
  // A newer command from the same task cannot settle a previous receipt.
  reply = { ...run, id: 'bb76416c-c7a0-47b8-a405-e90ef622cb96' };
  await rejected(getSystemTaskRun(task.key, run.id));
  await rejected(cancelSystemTask(task.key, run));

  fetch.mock.mockImplementationOnce(async () => Response.json({ error: { message: 'Schedule changed.' } }, { status: 409 }));
  assert.equal((await runSystemTask(task)).status, 409);
  fetch.mock.mockImplementationOnce(async () => Response.json({}, { status: 401 }));
  assert.equal((await getSystemTaskRun(task.key, run.id)).status, 401);
  assert.equal(expired, 1);
  const count = fetch.mock.callCount();
  await rejected(runSystemTask(task));
  await rejected(cancelSystemTask(task.key, run));
  assert.equal(fetch.mock.callCount(), count);
});
