import test from 'node:test';
import assert from 'node:assert/strict';

import { classifySignInError, describeSignInError } from './tradesErrorHandling.ts';

const WRONG_PASSWORD =
  'request WFM sign-in failed with status 400: {"error": {"password": ["app.account.password_invalid"]}}';

test('a rejected password reads as wrong credentials, not as the raw response', () => {
  assert.deepEqual(classifySignInError(new Error(WRONG_PASSWORD)), { kind: 'credentials' });
  assert.equal(describeSignInError(new Error(WRONG_PASSWORD)).message, 'Wrong email or password. Try again.');
});

test('a rejected email is the same failure as a rejected password', () => {
  const raw = 'request WFM sign-in failed with status 400: {"error":{"email":["app.account.email_invalid"]}}';
  assert.deepEqual(classifySignInError(new Error(raw)), { kind: 'credentials' });
});

test('the raw status line and translation key never reach the message', () => {
  const { message } = describeSignInError(new Error(WRONG_PASSWORD));
  assert.ok(!message.includes('400'));
  assert.ok(!message.includes('app.account'));
  assert.ok(!message.includes('request WFM'));
});

test('a local cooldown carries its seconds so the UI can count down', () => {
  const raw =
    'Warframe.Market is rate-limiting sign-in (Cloudflare 1015). Wait about 42s before trying again.';
  assert.deepEqual(classifySignInError(new Error(raw)), { kind: 'wait', seconds: 42 });
  const described = describeSignInError(new Error(raw));
  assert.equal(described.retryAfterSeconds, 42);
  assert.equal(described.message, 'Too many attempts. Try again in 42s.');
});

test('the cooldown is checked before the generic rate-limit wording it also contains', () => {
  // The cooldown message includes "rate-limiting" and "1015"; matching those first would drop
  // the seconds and leave the button with nothing to count down.
  const raw = 'Warframe.Market is rate-limiting sign-in (Cloudflare 1015). Wait about 7s before trying again.';
  assert.equal(classifySignInError(raw).kind, 'wait');
});

test('a Cloudflare block without a wait time is a rate limit with no countdown', () => {
  const raw = 'Warframe.Market is temporarily rate-limiting sign-in requests (Cloudflare "error code: 1015").';
  assert.deepEqual(classifySignInError(new Error(raw)), { kind: 'rateLimited' });
  assert.equal(describeSignInError(new Error(raw)).retryAfterSeconds, null);
  assert.deepEqual(classifySignInError(new Error('request WFM sign-in failed with status 429')), {
    kind: 'rateLimited',
  });
});

test('a paused automatic sign-in asks for a manual one', () => {
  const raw = 'Automatic sign-in is paused after repeated failures. Please sign in to Warframe Market again.';
  assert.deepEqual(classifySignInError(new Error(raw)), { kind: 'paused' });
});

test('a request that never got a response is a connection problem', () => {
  assert.deepEqual(classifySignInError(new Error('failed to request WFM sign-in')), { kind: 'network' });
});

test('anything else falls back to a plain retry, never the raw text', () => {
  const described = describeSignInError(new Error('something the parser has never seen: {"x":1}'));
  assert.equal(described.message, 'Sign-in failed. Try again.');
  assert.equal(described.retryAfterSeconds, null);
  assert.equal(describeSignInError(undefined).message, 'Sign-in failed. Try again.');
});

test('a non-Error rejection (Tauri rejects with a bare string) is read the same way', () => {
  assert.deepEqual(classifySignInError(WRONG_PASSWORD), { kind: 'credentials' });
});
