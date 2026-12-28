import assert from 'node:assert/strict';
import test from 'node:test';
import {
  fileBlob, authStatus, createNotification, deleteNotification, enableInstalledSession, forgetSessionProof, getUiSettings,
  saveUiSettings, setupOwner, sharedProof, shareSessionProof, signIn, signOut, uploadRestore,
} from '../src/lib/api.ts';

test('installed session protects native writes without changing unmarked clients or replaying expired requests', async t => {
  const calls = [];
  const reply = () => Response.json({configured:true,authenticated:false,username:null,csrf_token:null});
  const stub = t.mock.method(globalThis, 'fetch', async (path, init) => {
    calls.push({path,init});
    return reply();
  });
  await createNotification({});
  assert.equal(new Headers(calls[0].init.headers).has('X-CSRF-Token'), false);
  assert.equal(calls[0].init.mode, undefined);

  let expired = 0;
  const onExpire = () => ++expired;
  enableInstalledSession(null, onExpire);
  assert.equal((await createNotification({})).status, 401);
  assert.equal(calls.length, 1);
  await authStatus();
  await setupOwner({username:'fixture',password:'example-only',setup_token:'example'});
  await signIn({username:'fixture',password:'example-only'});
  for (const {init} of calls.slice(1)) {
    assert.equal(init.mode, 'same-origin');
    assert.equal(init.credentials, 'same-origin');
    assert.equal(init.redirect, 'error');
    assert.equal(init.headers.has('X-CSRF-Token'), false);
    if (init.method) assert.equal(init.headers.get('content-type'), 'application/json');
  }

  enableInstalledSession('first', onExpire);
  await createNotification({});
  await saveUiSettings({});
  await deleteNotification('11111111-1111-4111-8111-111111111111');
  await uploadRestore(new Blob(['zip']));
  await signOut();
  assert.deepEqual(calls.slice(4).map(({init}) => init.method), ['POST','PUT','DELETE','POST','POST']);
  assert.equal(calls.at(-2).init.headers.get('content-type'), 'application/zip');
  assert.ok(calls.slice(4).every(({init}) => init.headers.get('X-CSRF-Token') === 'first'));

  // A second credential is required on reads, status and file transfers too.
  await authStatus();
  await getUiSettings();
  assert.ok(await fileBlob('/api/v1/movies/1/cover'));
  assert.ok(calls.slice(-3).every(({init}) => init.headers.get('X-CSRF-Token') === 'first'));
  const count = calls.length;
  assert.equal(await fileBlob('https://example.invalid/cover'), null);
  assert.equal(calls.length, count);

  let release;
  stub.mock.mockImplementationOnce(() => new Promise(resolve => { release = resolve; }));
  const old = getUiSettings();
  enableInstalledSession('second', onExpire);
  release(new Response(null, {status:401}));
  await old;
  assert.equal(expired, 0, 'an older unauthorized response cannot expire a newer session');

  const before = stub.mock.callCount();
  stub.mock.mockImplementationOnce(async () => new Response(null, {status:401}));
  assert.equal((await createNotification({})).status, 401);
  assert.equal(expired, 1);
  assert.equal((await createNotification({})).status, 401);
  assert.equal(stub.mock.callCount(), before + 1, 'no write replay or new request while signed out');
});

test('tabs share the proof of the newest session', async t => {
  const store = new Map();
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
    getItem: key => store.get(key) ?? null, setItem: (key, value) => store.set(key, value), removeItem: key => store.delete(key),
  } });
  t.after(() => previous ? Object.defineProperty(globalThis, 'localStorage', previous) : delete globalThis.localStorage);
  let status = 200;
  let onRequest = () => {};
  const sent = [];
  t.mock.method(globalThis, 'fetch', async (_path, init) => {
    sent.push(init.headers.get('X-CSRF-Token'));
    onRequest();
    return status === 200 ? Response.json({}) : new Response(null, { status });
  });
  let expired = 0;
  enableInstalledSession('first', () => ++expired);
  shareSessionProof('first');
  // Another tab signed in, and this one has not heard of it yet.
  shareSessionProof('second');
  await createNotification({});
  assert.deepEqual(sent, ['second']);
  // It signs in while a request is on its way: refused, but this tab stays signed in.
  status = 401;
  onRequest = () => shareSessionProof('third');
  const refused = await createNotification({});
  assert.equal(refused.status, 401);
  assert.match(refused.error, /another tab/);
  assert.equal(expired, 0);
  assert.equal(sharedProof(), 'third');
  // The shared session itself ended: every tab has to know.
  onRequest = () => {};
  await createNotification({});
  assert.equal(expired, 1);
  assert.equal(sharedProof(), null);
  assert.equal(sent.length, 3, 'a refused write is never replayed');
  // An old tab signing out does not remove the proof of a newer session.
  shareSessionProof('fourth');
  forgetSessionProof('third');
  assert.equal(sharedProof(), 'fourth');
});
