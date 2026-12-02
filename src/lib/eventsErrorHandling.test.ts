import test from 'node:test';
import assert from 'node:assert/strict';

import { formatEventsErrorMessage, isWorldStateOutage } from './eventsErrorHandling.ts';
import { formatShortLocalDateTime } from './dateTime.ts';

test('falls back to friendly initial load copy for raw failures', () => {
  assert.equal(
    formatEventsErrorMessage('events-fissures', new Error('WFStat fissures request failed with 500')),
    'Couldn’t load fissures right now. Please try again. If it keeps happening, report it in Discord.',
  );
});

test('builds degraded message when cached data exists', () => {
  assert.equal(
    formatEventsErrorMessage(
      'events-void-trader',
      new Error('network timeout'),
      { lastAvailableAt: '2026-03-17T08:15:00.000Z' },
    ),
    `Couldn’t refresh Void Trader data right now. Showing the last available data from ${formatShortLocalDateTime('2026-03-17T08:15:00.000Z')}. If it keeps happening, report it in Discord.`,
  );
});

test('preserves already friendly event messages', () => {
  const raw =
    'Couldn’t refresh market and news data right now. Showing the last available data if possible. If it keeps happening, report it in Discord.';
  assert.equal(
    formatEventsErrorMessage('events-market-news', new Error(raw), { lastAvailableAt: null }),
    raw,
  );
});

test('an upstream 5xx reads as WFStat being down, not as something to report', () => {
  const raw = 'WFStat fissures request failed with status 521';
  assert.equal(
    formatEventsErrorMessage('events-fissures', new Error(raw), { lastAvailableAt: null }),
    'WFStat is down. Try again later.',
  );
});

test('an outage with older data names what is still on screen', () => {
  const message = formatEventsErrorMessage(
    'events-fissures',
    new Error('WFStat fissures request failed with status 522'),
    { lastAvailableAt: '2026-09-06T18:30:00.000Z' },
  );
  assert.ok(message.startsWith('WFStat is down. Showing '));
  assert.ok(!message.includes('report it in Discord'));
});

test('a request that never got an answer is an outage too', () => {
  assert.equal(isWorldStateOutage('failed to request WFStat fissures'), true);
  assert.equal(isWorldStateOutage('operation timed out'), true);
});

test('a payload we could not read is not an outage', () => {
  assert.equal(isWorldStateOutage('WFStat fissures response was not an array.'), false);
  assert.equal(isWorldStateOutage('WFStat fissures request failed with status 404'), false);
});
