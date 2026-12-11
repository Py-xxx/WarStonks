import assert from 'node:assert/strict';
import test from 'node:test';

import {
  buildPlannerColumns,
  ownedRelicHintsByDrop,
  plannerColumnOf,
  relicHintsFor,
  relicKey,
  setHoldings,
  setParts,
  sortArbitrage,
} from './setCards.ts';
import type {
  ArbitrageScannerComponentEntry,
  ArbitrageScannerSetEntry,
  OwnedRelicEntry,
} from '../types';

function component(slug: string, quantityInSet: number, price: number): ArbitrageScannerComponentEntry {
  return { slug, quantityInSet, recommendedEntryPrice: price, itemKey: null } as unknown as ArbitrageScannerComponentEntry;
}

test('setParts caps held at the requirement and counts the shortfall', () => {
  const owned = new Map([
    ['a', 5],
    ['b', 1],
  ]);
  const parts = setParts([component('a', 1, 10), component('b', 2, 30), component('c', 1, 60)], (slug) =>
    owned.get(slug) ?? 0,
  );
  assert.deepEqual(
    parts.map((part) => [part.component.slug, part.held, part.missing]),
    [
      ['a', 1, 0],
      ['b', 1, 1],
      ['c', 0, 1],
    ],
  );
  const holdings = setHoldings(parts);
  assert.equal(holdings.held, 2);
  assert.equal(holdings.total, 4);
  // (10 + 30) / (10 + 60 + 60)
  assert.ok(Math.abs(holdings.valueRatio - 40 / 130) < 1e-9);
});

test('plannerColumnOf buckets by part count, and only a full set is complete', () => {
  assert.equal(plannerColumnOf(4, 4), 'complete');
  assert.equal(plannerColumnOf(3, 4), 'high');
  assert.equal(plannerColumnOf(99, 100), 'high');
  assert.equal(plannerColumnOf(2, 4), 'mid');
  assert.equal(plannerColumnOf(1, 4), 'low');
  assert.equal(plannerColumnOf(0, 0), 'low');
});

test('buildPlannerColumns orders each column by profit with unknown profit last', () => {
  const entry = (slug: string, held: number, total: number, profit: number | null) => ({
    slug,
    ownedPartsCount: held,
    totalPartsNeeded: total,
    completionProfit: profit,
  });
  const columns = buildPlannerColumns([
    entry('a', 3, 4, 10),
    entry('b', 3, 4, null),
    entry('c', 3, 4, 40),
    entry('d', 4, 4, 5),
  ]);
  assert.deepEqual(columns.high.map((row) => row.slug), ['c', 'a', 'b']);
  assert.deepEqual(columns.complete.map((row) => row.slug), ['d']);
  assert.deepEqual(columns.low, []);
});

test('sortArbitrage sorts descending by the key with nulls last', () => {
  const set = (slug: string, grossMargin: number | null) =>
    ({ slug, grossMargin, roiPct: 0, liquidityScore: 0, arbitrageScore: 0 }) as unknown as ArbitrageScannerSetEntry;
  assert.deepEqual(
    sortArbitrage([set('a', 5), set('b', null), set('c', 20)], 'margin').map((entry) => entry.slug),
    ['c', 'a', 'b'],
  );
});

test('owned relic hints match a part by either id space, most-held first', () => {
  const relic = (tier: string, code: string, total: number, drops: Array<{ itemKey: string | null; slug: string }>) =>
    ({ tier, code, name: `${tier} ${code}`, counts: { total }, drops }) as unknown as OwnedRelicEntry;
  const hints = ownedRelicHintsByDrop([
    relic('Lith', 'P8', 2, [{ itemKey: 'k1', slug: 'x' }]),
    relic('Meso', 'P5', 9, [{ itemKey: null, slug: 'part' }]),
    relic('Neo', 'N1', 0, [{ itemKey: 'k1', slug: 'part' }]),
  ]);
  assert.deepEqual(
    relicHintsFor(hints, { itemKey: 'k1', slug: 'part' }).map((hint) => hint.label),
    ['Lith P8'],
  );
  assert.deepEqual(
    relicHintsFor(hints, { itemKey: null, slug: 'part' }).map((hint) => hint.label),
    ['Meso P5'],
  );
  assert.equal(relicKey('Meso O2 Relic'), 'Meso:O2');
});
