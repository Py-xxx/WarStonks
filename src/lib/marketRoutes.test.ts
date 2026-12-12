import assert from 'node:assert/strict';
import test from 'node:test';

import { buildFarmRoute, buildSetVsParts, shortPartName } from './marketRoutes.ts';
import type {
  ArbitrageScannerSetEntry,
  ItemSupplyContext,
  OwnedRelicEntry,
  RelicRoiDropEntry,
  RelicRoiEntry,
} from '../types';

function supply(parts: Array<[string, number, number | null]>): ItemSupplyContext {
  return {
    mode: 'set-components',
    components: parts.map(([slug, quantityInSet, price]) => ({
      itemKey: null,
      slug,
      name: slug,
      imagePath: null,
      quantityInSet,
      currentLowestPrice: price,
      recommendedEntryPrice: price === null ? null : price - 1,
      variantKey: 'base',
      variantLabel: 'Base',
    })),
    dropSources: [],
    confidenceSummary: { level: 'high', label: '', reasons: [], isDegraded: false },
  };
}

test('set vs parts: totals, what you still need, and unknowns stay unknown', () => {
  const context = supply([
    ['bp', 1, 6],
    ['neuro', 1, 14],
    ['chassis', 1, 12],
    ['systems', 2, 24],
  ]);
  const result = buildSetVsParts(context, new Map([['bp', 1], ['chassis', 3], ['systems', 1]]), 62);
  assert.ok(result);
  assert.equal(result.partsTotal, 6 + 14 + 12 + 48);
  // Missing: neuro ×1 (14) + systems ×1 (24). Extra chassis copies don't count.
  assert.equal(result.toFinish, 38);
  assert.equal(result.missingCount, 2);
  assert.deepEqual(result.parts.map((line) => line.missing), [0, 1, 0, 1]);

  // Inventory not known: no "to finish", and owned is unknown rather than 0.
  const unknown = buildSetVsParts(context, null, 62);
  assert.equal(unknown?.toFinish, null);
  assert.equal(unknown?.parts[0].owned, null);

  // A missing part with no price makes the totals unknown, never a smaller number.
  const gap = buildSetVsParts(supply([['bp', 1, 6], ['neuro', 1, null]]), new Map([['bp', 1]]), 30);
  assert.equal(gap?.partsTotal, null);
  assert.equal(gap?.toFinish, null);

  assert.equal(buildSetVsParts({ ...context, mode: 'drop-sources' }, null, 62), null);
  assert.equal(buildSetVsParts(null, null, 62), null);
});

function drop(slug: string, radiant: number): RelicRoiDropEntry {
  return {
    slug,
    itemKey: null,
    name: slug,
    chanceProfile: { intact: radiant / 4, exceptional: radiant / 3, flawless: radiant / 2, radiant },
  } as unknown as RelicRoiDropEntry;
}

function relic(name: string, drops: RelicRoiDropEntry[], isUnvaulted = false): RelicRoiEntry {
  return { slug: name.toLowerCase().replace(' ', '_'), name: `${name} Relic`, isUnvaulted, drops } as unknown as RelicRoiEntry;
}

function owned(tier: string, code: string, radiant: number): OwnedRelicEntry {
  return {
    tier,
    code,
    name: `${tier} ${code}`,
    counts: { intact: 0, exceptional: 0, flawless: 0, radiant, total: radiant },
    drops: [],
  } as unknown as OwnedRelicEntry;
}

const wisp = {
  slug: 'wisp_prime_set',
  name: 'Wisp Prime Set',
  components: ['bp', 'neuro', 'systems'].map((slug) => ({ slug, itemKey: null, name: slug, quantityInSet: 1 })),
} as unknown as ArbitrageScannerSetEntry;

const relics = [
  relic('Lith W3', [drop('systems', 10)]),
  relic('Meso W2', [drop('neuro', 11), drop('bp', 25)]),
  relic('Neo W9', [drop('forma_blueprint', 20)], true),
];

test('farm route for a set: only the parts you are missing, farmable ones first', () => {
  const route = buildFarmRoute({
    slug: 'wisp_prime_set',
    name: 'Wisp Prime Set',
    imagePath: null,
    scanSets: [wisp],
    relics,
    ownedRelics: [owned('Lith', 'W3', 4)],
    ownedBySlug: new Map([['bp', 1]]),
  });
  assert.equal(route?.kind, 'set');
  // bp is owned, so it is not listed; systems (relics held) leads neuro (none held).
  assert.deepEqual(route?.parts.map((part) => part.component.slug), ['systems', 'neuro']);
  assert.equal(route?.parts[0].relics[0].label, 'Lith W3');
  assert.equal(route?.parts[1].relics.length, 0);
  assert.equal(route?.parts[1].dropsFrom[0].label, 'Meso W2');
});

test('farm route: a complete set has none; a part and a set-less item have themselves', () => {
  const complete = buildFarmRoute({
    slug: 'wisp_prime_set',
    name: 'Wisp Prime Set',
    imagePath: null,
    scanSets: [wisp],
    relics,
    ownedRelics: [],
    ownedBySlug: new Map([['bp', 1], ['neuro', 1], ['systems', 1]]),
  });
  assert.equal(complete, null);

  // Owning the part does not hide it: you opened it to farm it.
  const part = buildFarmRoute({
    slug: 'systems',
    name: 'systems',
    imagePath: null,
    scanSets: [wisp],
    relics,
    ownedRelics: [],
    ownedBySlug: new Map([['systems', 2]]),
  });
  assert.equal(part?.kind, 'part');
  assert.deepEqual(part?.parts.map((entry) => entry.component.slug), ['systems']);

  const forma = buildFarmRoute({
    slug: 'forma_blueprint',
    name: 'Forma Blueprint',
    imagePath: null,
    scanSets: [wisp],
    relics,
    ownedRelics: [owned('Neo', 'W9', 1)],
    ownedBySlug: null,
  });
  assert.equal(forma?.parts[0].relics[0].label, 'Neo W9');

  const arcane = buildFarmRoute({
    slug: 'arcane_energize',
    name: 'Arcane Energize',
    imagePath: null,
    scanSets: [wisp],
    relics,
    ownedRelics: [],
    ownedBySlug: null,
  });
  assert.equal(arcane, null);
});

test('a part name drops its set name, and nothing else', () => {
  assert.equal(shortPartName('Wisp Prime Neuroptics Blueprint', 'Wisp Prime Set'), 'Neuroptics Blueprint');
  assert.equal(shortPartName('Wisp Prime Blueprint', 'Wisp Prime Set'), 'Blueprint');
  assert.equal(shortPartName('Forma Blueprint', 'Wisp Prime Set'), 'Forma Blueprint');
  assert.equal(shortPartName('Wisp Prime', 'Wisp Prime Set'), 'Wisp Prime');
});
