import test from 'node:test';
import assert from 'node:assert/strict';

import {
  clampRefreshAt,
  hasPendingTurnover,
  isWorldStateDataStale,
  MAX_WORLDSTATE_REFRESH_MS,
  turnoverRefreshAt,
  WORLDSTATE_EXPIRY_GRACE_MS,
  WORLDSTATE_TURNOVER_RETRY_MS,
  WORLDSTATE_TURNOVER_WINDOW_MS,
} from './worldStateRefreshWindow.ts';

/**
 * The ceiling is the whole point. Every `selectWorldState*RefreshAt` derives the next poll from
 * what is on screen now — an entity's expiry, or the earliest expiry in an array — which says
 * nothing about when the NEXT thing arrives. Unclamped, the archon hunt refreshed weekly and Baro
 * when he left, so a new alert, a new fissure or a completed invasion stayed invisible for days.
 */

const NOW = Date.parse('2026-08-20T12:00:00.000Z');
const at = (ms: number) => new Date(NOW + ms).toISOString();
const msOut = (iso: string) => Date.parse(iso) - NOW;

test('a far-future expiry is clamped to the ceiling', () => {
  // An archon hunt runs a week; Baro parks for two days.
  assert.equal(msOut(clampRefreshAt(at(7 * 24 * 3_600_000), NOW)), MAX_WORLDSTATE_REFRESH_MS);
  assert.equal(msOut(clampRefreshAt(at(2 * 24 * 3_600_000), NOW)), MAX_WORLDSTATE_REFRESH_MS);
});

test('an expiry sooner than the ceiling is returned untouched', () => {
  // A ceiling, not a fixed interval — a panel must still refresh the moment its content lapses.
  const soon = at(120_000);
  assert.equal(clampRefreshAt(soon, NOW), soon);
});

test('an expiry exactly at the ceiling is kept', () => {
  const edge = at(MAX_WORLDSTATE_REFRESH_MS);
  assert.equal(clampRefreshAt(edge, NOW), edge);
});

test('an unparseable timestamp falls back to the ceiling rather than propagating NaN', () => {
  // Date.parse('') is NaN; without the guard that became an Invalid Date and the timer never
  // armed at all — silence, which is the failure mode hardest to notice.
  assert.equal(msOut(clampRefreshAt('not a date', NOW)), MAX_WORLDSTATE_REFRESH_MS);
});

test('an expiry already in the past is left alone for the caller to handle', () => {
  const past = at(-60_000);
  assert.equal(clampRefreshAt(past, NOW), past);
});

test('data older than the outage window is stale, data inside it is not', () => {
  const now = Date.parse('2026-09-19T12:00:00.000Z');
  assert.equal(isWorldStateDataStale('2026-09-19T11:45:00.000Z', now), false);
  assert.equal(isWorldStateDataStale('2026-09-19T11:20:00.000Z', now), true);
  assert.equal(isWorldStateDataStale('2026-09-06T18:30:00.000Z', now), true);
});

test('no timestamp and an unparseable one are never called stale', () => {
  const now = Date.now();
  assert.equal(isWorldStateDataStale(null, now), false);
  assert.equal(isWorldStateDataStale('not a date', now), false);
});

// --- Turnover: re-reading a few seconds after something runs out ---

test('the next read lands a few seconds after the soonest expiry, not on it', () => {
  // warframestat.us lags the game; a read at the exact expiry answers with the same fissure.
  const refreshAt = turnoverRefreshAt([at(90_000), at(30_000), null], NOW);
  assert.equal(msOut(refreshAt!), 30_000 + WORLDSTATE_EXPIRY_GRACE_MS);
});

test('a read still holding something that just ran out retries shortly, never immediately', () => {
  // The cycles used to schedule their next read at the past expiry itself — "now" — and re-read
  // back to back until the API caught up.
  const refreshAt = turnoverRefreshAt([at(-6_000), at(600_000)], NOW, false);
  assert.equal(msOut(refreshAt!), WORLDSTATE_TURNOVER_RETRY_MS);
  assert.equal(hasPendingTurnover([at(-6_000)], NOW), true);
});

test('an expiry long past is a stale entry, not a pending turnover', () => {
  const old = at(-WORLDSTATE_TURNOVER_WINDOW_MS - 1_000);
  assert.equal(hasPendingTurnover([old], NOW), false);
  assert.equal(msOut(turnoverRefreshAt([old, at(60_000)], NOW)!), 60_000 + WORLDSTATE_EXPIRY_GRACE_MS);
});

test('the ceiling applies unless the caller opts out', () => {
  const farOff = at(3 * 3_600_000);
  assert.equal(msOut(turnoverRefreshAt([farOff], NOW)!), MAX_WORLDSTATE_REFRESH_MS);
  assert.equal(msOut(turnoverRefreshAt([farOff], NOW, false)!), 3 * 3_600_000 + WORLDSTATE_EXPIRY_GRACE_MS);
});

test('nothing that ends gives no refresh time', () => {
  assert.equal(turnoverRefreshAt([null, 'not a date'], NOW), null);
});
