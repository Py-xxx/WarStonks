import assert from 'node:assert/strict';
import test from 'node:test';

import {
  buildFarmParts,
  farmSearchSets,
  sortFarmParts,
  unstartedFarmSet,
  type FarmPlannerSet,
} from './farmParts.ts';
import type {
  ArbitrageScannerComponentEntry,
  ArbitrageScannerSetEntry,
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

function relic(name: string, drops: RelicRoiDropEntry[], isUnvaulted = true): RelicRoiEntry {
  return {
    slug: name.toLowerCase().replace(' ', '_'),
    name: `${name} Relic`,
    isUnvaulted,
    drops,
  } as unknown as RelicRoiEntry;
}

function scanSet(
  slug: string,
  exit: number | null,
  parts: Array<{ entry: ArbitrageScannerComponentEntry; price: number | null; quantity?: number }>,
): ArbitrageScannerSetEntry {
  return {
    slug,
    name: slug,
    recommendedSetExitPrice: exit,
    components: parts.map(({ entry, price, quantity }) => ({
      ...entry,
      quantityInSet: quantity ?? 1,
      recommendedEntryPrice: price,
    })),
  } as unknown as ArbitrageScannerSetEntry;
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

test('plat and ducats per run rank relics: every drop, averaged over the copies you hold', () => {
  const a = component('a');
  const b = component('b');
  const c = component('c');
  const sellsFor = (entry: RelicRoiDropEntry, price: number) =>
    ({ ...entry, recommendedExitPrice: price }) as RelicRoiDropEntry;
  const parts = buildFarmParts(
    [plannerSet('s1', 1, 4, 10, [a, b, c])],
    [
      // Lith A1 drops a (10p) and x (2p), a part no card asks for: x still counts.
      // Intact run: 10% × 10 + 50% × 2 = 2p. Exceptional: 20% × 10 + 40% × 2 = 2.8p.
      relic('Lith A1', [
        sellsFor(drop('a', null, [10, 20, 30, 40]), 10),
        sellsFor(drop('x', null, [50, 40, 30, 20]), 2),
      ]),
      // Lith B1: 10% × 40p = 4p a run.
      relic('Lith B1', [sellsFor(drop('b', null, [10, 10, 10, 10]), 40)]),
    ],
    // 3 Intact + 1 Exceptional: (3 × 2 + 2.8) / 4 = 2.2p, not the Exceptional copy's 2.8p.
    [owned('Lith', 'A1', { intact: 3, exceptional: 1 }), owned('Lith', 'B1', { intact: 1 })],
    new Map([['a', 45], ['x', 15], ['b', 100]]),
  );
  const bySlug = new Map(parts.map((part) => [part.component.slug, part]));
  assert.equal(bySlug.get('a')?.platPerRun, 2.2);
  assert.equal(bySlug.get('b')?.platPerRun, 4);
  // Ducats: Intact 10% × 45 + 50% × 15 = 12, Exceptional 20% × 45 + 40% × 15 = 15,
  // (3 × 12 + 15) / 4 = 12.75 → 12.8. b: 10% × 100 = 10. The two sorts disagree.
  assert.equal(bySlug.get('a')?.ducatsPerRun, 12.8);
  assert.equal(bySlug.get('b')?.ducatsPerRun, 10);
  // No relic you hold drops c: nothing to run, so nothing per run and no catalog ducats.
  assert.equal(bySlug.get('c')?.platPerRun, null);
  assert.equal(bySlug.get('c')?.ducatsPerRun, null);
  assert.equal(bySlug.get('c')?.ducats, null);

  assert.deepEqual(sortFarmParts(parts, 'plat').map((p) => p.component.slug), ['b', 'a', 'c']);
  assert.deepEqual(sortFarmParts(parts, 'ducats').map((p) => p.component.slug), ['a', 'b', 'c']);
});

test('a relic held at two refinements lists each, never the total at the best one', () => {
  const bp = component('bp');
  const [part] = buildFarmParts(
    [plannerSet('s1', 1, 2, 10, [bp])],
    [relic('Lith P8', [drop('bp', null, [2, 4, 6, 10])])],
    [owned('Lith', 'P8', { intact: 17, exceptional: 1 })],
  );
  const [line] = part.relics;
  assert.equal(line.count, 18);
  assert.deepEqual(line.held, [
    { refinement: 'exceptional', count: 1, chance: 4 },
    { refinement: 'intact', count: 17, chance: 2 },
  ]);
  // The odds use what you hold: 17 runs at 2% and 1 at 4%, not 18 at 4%.
  const expected = 1 - 0.98 ** 17 * 0.96;
  assert.ok(Math.abs((part.atLeastOne ?? 0) - expected) < 1e-9, `got ${part.atLeastOne}`);
});

test('an unstarted set holds 0, misses every part, and profits the exit less buying every part', () => {
  const set = scanSet('yareli_prime_set', 120, [
    { entry: component('yareli_prime_systems'), price: 20 },
    { entry: component('yareli_prime_chassis'), price: 15, quantity: 2 },
  ]);
  const farm = unstartedFarmSet(set);
  assert.equal(farm.ownedPartsCount, 0);
  assert.equal(farm.totalPartsNeeded, 3);
  assert.equal(farm.completionProfit, 120 - (20 + 2 * 15));
  assert.deepEqual(
    farm.components.map((state) => state.missingQuantity),
    [1, 2],
  );

  const gap = unstartedFarmSet(
    scanSet('gap_set', 100, [{ entry: component('a'), price: null }, { entry: component('b'), price: 5 }]),
  );
  assert.equal(gap.completionProfit, null);
});

test('search sets keep your started sets as the planner has them and add the rest at 0 held', () => {
  const started = plannerSet('saryn_prime_set', 2, 4, 30, [component('saryn_prime_systems')]);
  const sets = farmSearchSets(
    [
      scanSet('saryn_prime_set', 100, [{ entry: component('saryn_prime_systems'), price: 10 }]),
      scanSet('yareli_prime_set', 100, [{ entry: component('yareli_prime_systems'), price: 10 }]),
    ],
    [started],
  );
  assert.equal(sets[0], started);
  assert.equal(sets[1].ownedPartsCount, 0);
});

test('search scope: a set you hold none of still lists its farmable parts and the relics that drop them', () => {
  const systems = component('yareli_prime_systems', 'k-sys');
  const chassis = component('yareli_prime_chassis', 'k-cha');
  const noDrop = component('yareli_prime_set_extra');
  const sets = [unstartedFarmSet(scanSet('yareli_prime_set', 100, [
    { entry: systems, price: 10 },
    { entry: chassis, price: 10 },
    { entry: noDrop, price: 10 },
  ]))];
  const relics = [
    relic('Neo Y1', [drop('yareli_prime_systems', 'k-sys', [11, 13, 17, 20])], false),
    relic('Axi Y3', [drop('yareli_prime_systems', 'k-sys', [2, 4, 6, 10])], true),
    relic('Lith Y2', [drop('yareli_prime_chassis', 'k-cha', [25, 23, 20, 17])], true),
  ];
  const parts = buildFarmParts(sets, relics, [owned('Lith', 'Y2', { intact: 3 })], new Map(), 'all');

  const bySlug = new Map(parts.map((part) => [part.component.slug, part]));
  // A part no relic drops is not farmable, so a search does not list it.
  assert.equal(bySlug.has('yareli_prime_set_extra'), false);

  const sys = bySlug.get('yareli_prime_systems');
  assert.ok(sys);
  assert.equal(sys.relics.length, 0);
  assert.equal(sys.atLeastOne, null);
  assert.equal(sys.set.held, 0);
  // Unvaulted first, even with a lower chance; Intact and Radiant chances carried.
  assert.deepEqual(
    sys.dropsFrom.map((line) => [line.label, line.isUnvaulted, line.chanceIntact, line.chanceRadiant, line.owned]),
    [
      ['Axi Y3', true, 2, 10, 0],
      ['Neo Y1', false, 11, 20, 0],
    ],
  );

  const cha = bySlug.get('yareli_prime_chassis');
  assert.ok(cha);
  assert.equal(cha.relics.length, 1);
  assert.equal(cha.dropsFrom[0].owned, 3);
  assert.ok(cha.atLeastOne !== null && cha.atLeastOne > 0);
});

test('search scope lists parts you already hold; the default scope does not', () => {
  const held = component('saryn_prime_neuroptics');
  const set: FarmPlannerSet = {
    entry: { slug: 'saryn_prime_set', name: 'saryn_prime_set' },
    ownedPartsCount: 1,
    totalPartsNeeded: 1,
    completionProfit: 10,
    components: [{ component: held, missingQuantity: 0 }],
  };
  const relics = [relic('Meso S1', [drop('saryn_prime_neuroptics', null, [10, 10, 10, 10])])];
  assert.equal(buildFarmParts([set], relics, []).length, 0);
  const searched = buildFarmParts([set], relics, [], new Map(), 'all');
  assert.equal(searched.length, 1);
  assert.equal(searched[0].missingQuantity, 0);
});

test('the default scope also fills dropsFrom, so a part with no owned relic can name them', () => {
  const part = component('nova_prime_blueprint');
  const parts = buildFarmParts(
    [plannerSet('nova_prime_set', 2, 4, 30, [part])],
    [relic('Lith N5', [drop('nova_prime_blueprint', null, [25, 23, 20, 17])], false)],
    [],
  );
  assert.equal(parts[0].relics.length, 0);
  assert.deepEqual(parts[0].dropsFrom.map((line) => line.label), ['Lith N5']);
});
