import assert from 'node:assert/strict';
import test from 'node:test';
import { accountChange, accountProblem, accountRefusal } from '../src/lib/account.ts';

const draft = { username: 'owner', name: 'owner', current: 'old password', next: '', repeated: '' };

test('an account change names what is missing before it is sent', () => {
  assert.match(accountProblem(draft), /new username or a new password/);
  assert.match(accountProblem({ ...draft, name: '' }), /username of 1 to 64/);
  assert.match(accountProblem({ ...draft, name: 'é'.repeat(33) }), /username of 1 to 64/);
  assert.match(accountProblem({ ...draft, name: 'admin', current: '' }), /current password/);
  assert.match(accountProblem({ ...draft, next: 'a new password', repeated: 'another one' }), /do not match/);
  assert.match(accountProblem({ ...draft, next: 'short', repeated: 'short' }), /12 to 256/);
  assert.equal(accountProblem({ ...draft, name: 'admin' }), '');
  assert.equal(accountProblem({ ...draft, next: 'a new password', repeated: 'a new password' }), '');
});

test('an account change sends only what was edited', () => {
  assert.deepEqual(accountChange({ ...draft, next: 'a new password' }), { current_password: 'old password', new_password: 'a new password' });
  assert.deepEqual(accountChange({ ...draft, name: 'admin' }), { current_password: 'old password', username: 'admin' });
});

test('an account refusal says whether anything changed', () => {
  assert.match(accountRefusal(403, ''), /Nothing was changed/);
  assert.match(accountRefusal(429, ''), /Wait a minute/);
  assert.match(accountRefusal(503, '', 'account_busy'), /Nothing was changed/);
  assert.match(accountRefusal(503, ''), /could not be confirmed/);
  assert.match(accountRefusal(undefined, ''), /could not be confirmed/);
});
