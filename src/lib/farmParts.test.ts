import assert from 'node:assert/strict';
import test from 'node:test';

import { buildFarmParts, sortFarmParts, type FarmPlannerSet } from './farmParts.ts';
import type {
  ArbitrageScannerComponentEntry,
  OwnedRelicEntry,
  RelicRoiDropEntry,
  RelicRoiEntry,
} from '../types';

function component(slug: string, itemKey: string | null = null): ArbitrageScannerComponentEntry {
  return {
    slug,
    itemKey,
    name: slug.replace(/_/g, ' '),
    quantityInSet: 1,
    recommendedEntryLow: 2,
    recommendedEntryHigh: 4,
  } as unknown as ArbitrageScannerComponentEntry;
}

function plannerSet(
  slug: string,
  held: number,
  total: number,
  profit: number | null,
  missing: ArbitrageScannerComponentEntry[],
): FarmPlannerSet {
  return {
    entry: { slug, name: slug },
    ownedPartsCount: held,
    totalPartsNeeded: total,
    completionProfit: profit,
    components: missing.map((entry) => ({ component: entry, missingQuantity: 1 })),
  };
}

function drop(slug: string, itemKey: string | null, chances: [number, number, number, number]) {
  return {
    slug,
    itemKey,
    name: slug,
    chanceProfile: {
      intact: chances[0],
      exceptional: chances[1],
      flawless: chances[2],
      radiant: chances[3],
    },
  } as unknown as RelicRoiDropEntry;
}

function relic(name: string, drops: RelicRoiDropEntry[]): RelicRoiEntry {
  return { slug: name.toLowerCase().replace(' ', '_'), name: `${name} Relic`, drops } as unknown as RelicRoiEntry;
}

function owned(
  tier: string,
  code: string,
  counts: { intact?: number; exceptional?: number; flawless?: number; radiant?: number },
): OwnedRelicEntry {
  const full = { intact: 0, exceptional: 0, flawless: 0, radiant: 0, ...counts };
  const total = full.intact + full.exceptional + full.flawless + full.radiant;
  return { tier, code, name: `${tier} ${code}`, counts: { ...full, total }, drops: [] } as unknown as OwnedRelicEntry;
}

test('a missing part joins the owned relics that drop it, matched by either id space', () => {
  const bp = component('paris_prime_blueprint', 'k-bp');
  const parts = buildFarmParts(
    [plannerSet('paris_prime_set', 4, 5, 7, [bp])],
    [
      // Matched by item key only: the slug differs.
      relic('Lith P8', [drop('other_slug', 'k-bp', [2, 4, 6, 10])]),
      // Matched by slug only.
      relic('Meso P5', [drop('paris_prime_blueprint', null, [2, 4, 6, 10])]),
      // Not owned: never listed.
      relic('Neo P1', [drop('paris_prime_blueprint', 'k-bp', [2, 4, 6, 10])]),
    ],
    [owned('Lith', 'P8', { radiant: 9 }), owned('Meso', 'P5', { intact: 3 })],
  );
  assert.equal(parts.length, 1);
  const [part] = parts;
  assert.deepEqual(
    part.relics.map((line) => [line.label, line.count, line.refinement, line.chance]),
    [
      ['Lith P8', 9, 'radiant', 10],
      ['Meso P5', 3, 'intact', 2],
    ],
  );
  // 1 - 0.9^9 · 0.98^3
  assert.ok(Math.abs((part.atLeastOne ?? 0) - (1 - 0.9 ** 9 * 0.98 ** 3)) < 1e-9);
  assert.ok(part.runsForTarget !== null);
});

test('the refinement shown is the best one you hold, not the best one that exists', () => {
  const part = buildFarmParts(
    [plannerSet('s', 1, 2, 10, [component('p')])],
    [relic('Axi A1', [drop('p', null, [2, 4, 6, 10])])],
    [owned('Axi', 'A1', { intact: 1, flawless: 1 })],
  )[0];
  assert.equal(part.relics[0].refinement, 'flawless');
  assert.equal(part.relics[0].chance, 6);
});

test('a part with no owned relic has no lines and no odds', () => {
  const part = buildFarmParts([plannerSet('s', 1, 2, 10, [component('p')])], [], [])[0];
  assert.deepEqual(part.relics, []);
  assert.equal(part.atLeastOne, null);
});

test('a part missing from two sets speaks for the closer one and sums the shortfall', () => {
  const shared = component('shared_part');
  const part = buildFarmParts(
    [plannerSet('far', 1, 4, 100, [shared]), plannerSet('close', 3, 4, 5, [shared])],
    [],
    [],
  )[0];
  assert.equal(part.set.slug, 'close');
  assert.equal(part.missingQuantity, 2);
});

test('sorts: closest by set progress, odds descending with unknown last, profit with null last', () => {
  const a = component('a');
  const b = component('b');
  const c = component('c');
  const parts = buildFarmParts(
    [plannerSet('half', 2, 4, 50, [a]), plannerSet('most', 3, 4, null, [b]), plannerSet('low', 1, 4, 20, [c])],
    [relic('Lith A1', [drop('a', null, [10, 10, 10, 10])]), relic('Lith C1', [drop('c', null, [50, 50, 50, 50])])],
    [owned('Lith', 'A1', { intact: 1 }), owned('Lith', 'C1', { intact: 1 })],
  );
  assert.deepEqual(sortFarmParts(parts, 'closest').map((p) => p.component.slug), ['b', 'a', 'c']);
  assert.deepEqual(sortFarmParts(parts, 'odds').map((p) => p.component.slug), ['c', 'a', 'b']);
  assert.deepEqual(sortFarmParts(parts, 'profit').map((p) => p.component.slug), ['a', 'c', 'b']);
});

test('plat and ducats per run are your best relic chance times the part sell price and its ducats', () => {
  const a = { ...component('a'), currentStatsPrice: 10 } as ArbitrageScannerComponentEntry;
  const b = { ...component('b'), currentStatsPrice: 40 } as ArbitrageScannerComponentEntry;
  const c = component('c');
  const sellsFor = (entry: RelicRoiDropEntry, price: number) =>
    ({ ...entry, recommendedExitPrice: price }) as RelicRoiDropEntry;
  const parts = buildFarmParts(
    [plannerSet('s1', 1, 4, 10, [a, b, c])],
    [
      // a: 50% at 10p (the drop's exit price beats the scanner price) → 5p a run.
      relic('Lith A1', [sellsFor(drop('a', null, [50, 50, 50, 50]), 10)]),
      // b: 10% with no exit price on the drop → falls back to the scanner's 40p → 4p a run.
      relic('Lith B1', [drop('b', null, [10, 10, 10, 10])]),
    ],
    [owned('Lith', 'A1', { intact: 1 }), owned('Lith', 'B1', { intact: 1 })],
    new Map([['a', 15], ['b', 100]]),
  );
  const bySlug = new Map(parts.map((part) => [part.component.slug, part]));
  assert.equal(bySlug.get('a')?.platPerRun, 5);
  assert.equal(bySlug.get('b')?.platPerRun, 4);
  // a: 50% × 15 ducats = 7.5 a run; b: 10% × 100 ducats = 10 a run. b has the fewer plat but
  // the more ducats per run, so the two sorts disagree.
  assert.equal(bySlug.get('a')?.ducatsPerRun, 7.5);
  assert.equal(bySlug.get('b')?.ducatsPerRun, 10);
  // No relic you hold drops c: nothing to run, so nothing per run and no catalog ducats.
  assert.equal(bySlug.get('c')?.platPerRun, null);
  assert.equal(bySlug.get('c')?.ducatsPerRun, null);
  assert.equal(bySlug.get('c')?.ducats, null);

  assert.deepEqual(sortFarmParts(parts, 'plat').map((p) => p.component.slug), ['a', 'b', 'c']);
  assert.deepEqual(sortFarmParts(parts, 'ducats').map((p) => p.component.slug), ['b', 'a', 'c']);
});
