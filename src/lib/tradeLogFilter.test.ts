import test from 'node:test';
import assert from 'node:assert/strict';

import { filterTradeLogEntries, holdStatuses, NO_TRADE_LOG_FILTERS } from './tradeLogFilter.ts';

const row = (id: string, status: string | null, over: Record<string, unknown> = {}) => ({
  id,
  itemName: id,
  slug: id,
  orderType: 'buy' as const,
  source: 'alecaframe' as const,
  closedAt: '2026-12-10T12:00:00',
  status,
  ...over,
});
const ids = (rows: { id: string }[]) => rows.map((entry) => entry.id);
const open = { ...NO_TRADE_LOG_FILTERS, status: 'Open' as const };
const kept = { ...NO_TRADE_LOG_FILTERS, status: 'Kept' as const };

test('a row marked as kept stays in the Open list, in place, with its new status', () => {
  const before = [row('a', 'Open'), row('b', 'Open'), row('c', 'Flip')];
  const held = holdStatuses(before, null);
  const after = [row('a', 'Kept'), row('b', 'Open'), row('c', 'Flip')];

  const shown = filterTradeLogEntries(after, open, held);
  assert.deepEqual(ids(shown), ['a', 'b']);
  assert.equal(shown[0].status, 'Kept');
});

test('a row unmarked stays in the Kept list', () => {
  const held = holdStatuses([row('a', 'Kept'), row('b', 'Kept')], null);
  const after = [row('a', 'Flip'), row('b', 'Kept')];
  assert.deepEqual(ids(filterTradeLogEntries(after, kept, held)), ['a', 'b']);
});

test('marking one row neither drops nor adds the rows it rematches', () => {
  // Keeping `a` hands its sale to `b`.
  const held = holdStatuses([row('a', 'Flip'), row('b', 'Open')], null);
  const after = [row('a', 'Kept'), row('b', 'Flip')];
  const flip = { ...NO_TRADE_LOG_FILTERS, status: 'Flip' as const };
  assert.deepEqual(ids(filterTradeLogEntries(after, flip, held)), ['a']);
  assert.deepEqual(ids(filterTradeLogEntries(after, open, held)), ['b']);
});

test('a second toggle keeps the first statuses and picks up rows logged since', () => {
  const first = holdStatuses([row('a', 'Open')], null);
  const second = holdStatuses([row('new', 'Open'), row('a', 'Kept')], first);
  const after = [row('new', 'Kept'), row('a', 'Open')];
  assert.deepEqual(ids(filterTradeLogEntries(after, open, second)), ['new', 'a']);
});

test('rows logged while marking go by their own status', () => {
  const held = holdStatuses([row('a', 'Open')], null);
  const after = [row('sold', 'Flip'), row('new', 'Open'), row('a', 'Kept')];
  assert.deepEqual(ids(filterTradeLogEntries(after, open, held)), ['new', 'a']);
});

test('with nothing held, the current status decides', () => {
  const rows = [row('a', 'Kept'), row('b', 'Open'), row('sale', null, { orderType: 'sell' })];
  assert.deepEqual(ids(filterTradeLogEntries(rows, open)), ['b']);
  assert.deepEqual(ids(filterTradeLogEntries(rows, { ...open, status: 'none' })), ['sale']);
  assert.deepEqual(ids(filterTradeLogEntries(rows, NO_TRADE_LOG_FILTERS)), ['a', 'b', 'sale']);
});

test('the other filters still apply to held rows', () => {
  const rows = [
    row('a', 'Kept'),
    row('b', 'Kept', { source: 'wfm' }),
    row('c', 'Kept', { closedAt: '2026-12-11T00:00:00' }),
    row('d', 'Kept', { closedAt: '2026-12-09T23:59:59' }),
  ];
  const held = holdStatuses(rows.map((entry) => ({ ...entry, status: 'Open' })), null);
  const day = { ...open, from: '2026-12-10', to: '2026-12-10' };
  assert.deepEqual(ids(filterTradeLogEntries(rows, day, held)), ['a', 'b']);
  assert.deepEqual(ids(filterTradeLogEntries(rows, { ...day, source: 'wfm' }, held)), ['b']);
  assert.deepEqual(ids(filterTradeLogEntries(rows, { ...open, search: ' C ' }, held)), ['c']);
  assert.deepEqual(ids(filterTradeLogEntries(rows, { ...open, orderType: 'sell' }, held)), []);
});
