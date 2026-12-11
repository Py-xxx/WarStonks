import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  breakSetLoss,
  buildBuyDucatRows,
  buildOwnedDucatRows,
  completeSetCount,
  depthFactor,
  ducatBand,
  goodOwnedTotals,
  setShareEach,
} from './ducats.ts';
import type { DucatBoard, DucatBoardPart, DucatBoardSet } from '../types/index.ts';

function part(overrides: Partial<DucatBoardPart> & { itemKey: string }): DucatBoardPart {
  return {
    slug: overrides.itemKey,
    name: overrides.itemKey,
    imagePath: null,
    quantityInSet: 1,
    ducats: 45,
    buyPrice: null,
    sellPrice: null,
    livePrice: false,
    tradesPerDay: 6,
    owned: 0,
    ...overrides,
  };
}

/** The handoff's own example: a 60p set whose parts sum to 40p, chassis 3p for 45 ducats. */
function frameSet(owned: Partial<Record<'bp' | 'chassis' | 'neuro' | 'systems', number>> = {}): DucatBoardSet {
  return {
    itemKey: 'frame-set',
    slug: 'frame_prime_set',
    name: 'Frame Prime Set',
    imagePath: null,
    buyPrice: 55,
    sellPrice: 60,
    livePrice: false,
    tradesPerDay: 6,
    parts: [
      part({ itemKey: 'bp', ducats: 100, buyPrice: 28, sellPrice: 30, owned: owned.bp ?? 0 }),
      part({ itemKey: 'chassis', ducats: 45, buyPrice: 3, sellPrice: 3, owned: owned.chassis ?? 0 }),
      part({ itemKey: 'neuro', ducats: 45, buyPrice: 4, sellPrice: 4, owned: owned.neuro ?? 0 }),
      part({ itemKey: 'systems', ducats: 15, buyPrice: 3, sellPrice: 3, owned: owned.systems ?? 0 }),
    ],
  };
}

function board(...sets: DucatBoardSet[]): DucatBoard {
  return { computedAt: '2026-12-11T00:00:00Z', sets };
}

test('bands split at 10 and 6 ducats per plat', () => {
  assert.equal(ducatBand(15), 'good');
  assert.equal(ducatBand(10), 'good');
  assert.equal(ducatBand(7.5), 'fair');
  assert.equal(ducatBand(5.9), 'poor');
  assert.equal(ducatBand(null), null);
});

test('complete sets are limited by the scarcest part, quantity-weighted', () => {
  assert.equal(completeSetCount(frameSet({ bp: 2, chassis: 5, neuro: 2, systems: 1 })), 1);
  assert.equal(completeSetCount(frameSet({ chassis: 5 })), 0);
  const blades = frameSet({ bp: 1, chassis: 3, neuro: 1, systems: 1 });
  blades.parts[1].quantityInSet = 2;
  assert.equal(completeSetCount(blades), 1);
});

test('breaking a set costs the set sale minus the leftovers sold loose', () => {
  const set = frameSet();
  const chassis = set.parts[1];
  // 60 − (30 + 4 + 3) = 23
  assert.equal(breakSetLoss(set, chassis), 23);
});

test('set share spreads the set premium across parts by buy cost', () => {
  const set = frameSet();
  // buy costs 28 + 3 + 4 + 3 = 38; chassis share 60 × 3 / 38
  assert.ok(Math.abs((setShareEach(set, set.parts[1]) ?? 0) - (60 * 3) / 38) < 1e-9);
});

test('set share is unknown when any part is unpriced', () => {
  const set = frameSet();
  set.parts[2] = { ...set.parts[2], buyPrice: null, sellPrice: null };
  assert.equal(setShareEach(set, set.parts[1]), null);
});

test('a chassis that completes your own set is valued at what breaking the set costs', () => {
  const rows = buildOwnedDucatRows(board(frameSet({ bp: 1, chassis: 1, neuro: 1, systems: 1 })));
  const chassis = rows.find((row) => row.part.itemKey === 'chassis');
  assert.ok(chassis);
  assert.equal(chassis.inFullSet, true);
  assert.equal(chassis.basis, 'breaksSet');
  assert.equal(chassis.valueEach, 23);
  assert.equal(chassis.band, 'poor');
});

test('spare copies beyond your sets are split off and valued without the set break', () => {
  const rows = buildOwnedDucatRows(board(frameSet({ bp: 1, chassis: 4, neuro: 1, systems: 1 })));
  const chassisRows = rows.filter((row) => row.part.itemKey === 'chassis');
  assert.equal(chassisRows.length, 2);
  const spare = chassisRows.find((row) => !row.inFullSet);
  const inSet = chassisRows.find((row) => row.inFullSet);
  assert.equal(spare?.quantity, 3);
  assert.equal(inSet?.quantity, 1);
  assert.equal(spare?.basis, 'setShare');
  // 3p alone reads 15 ducats/plat; its share of the 60p set (≈4.7p) reads ≈9.5, so yellow.
  assert.equal(spare?.band, 'fair');
  // Spares rank above the copy that would break a set.
  assert.ok(rows.indexOf(spare!) < rows.indexOf(inSet!));
});

test('a set that sells below its parts does not split your copies into two rows', () => {
  const set = frameSet({ bp: 1, chassis: 4, neuro: 1, systems: 1 });
  set.sellPrice = 30; // parts sell for 40: breaking the set costs nothing
  const chassisRows = buildOwnedDucatRows(board(set)).filter((row) => row.part.itemKey === 'chassis');
  assert.equal(chassisRows.length, 1);
  assert.equal(chassisRows[0].quantity, 4);
  assert.equal(chassisRows[0].inFullSet, false);
});

test('a lone part is never valued below its own sell price', () => {
  const set = frameSet({ bp: 1 });
  set.sellPrice = 20; // set trades below its blueprint: the share reading is lower
  const [bp] = buildOwnedDucatRows(board(set));
  assert.equal(bp.basis, 'alone');
  assert.equal(bp.valueEach, 30);
});

test('owned rows without any price sort last and carry no band', () => {
  const set = frameSet({ chassis: 1, systems: 1 });
  set.sellPrice = null;
  set.parts[3] = { ...set.parts[3], sellPrice: null, buyPrice: null };
  const rows = buildOwnedDucatRows(board(set));
  const last = rows[rows.length - 1];
  assert.equal(last?.part.itemKey, 'systems');
  assert.equal(last?.band, null);
});

test('green totals count only good rows, by quantity', () => {
  const rows = buildOwnedDucatRows(board(frameSet({ bp: 1, chassis: 4, neuro: 1, systems: 1 })));
  const totals = goodOwnedTotals(rows);
  const good = rows.filter((row) => row.band === 'good');
  assert.equal(totals.ducats, good.reduce((sum, row) => sum + row.ducatsEach * row.quantity, 0));
});

test('depth scales from 0.6 with no trades to 1 at six a day', () => {
  assert.equal(depthFactor(null), 0.6);
  assert.equal(depthFactor(0), 0.6);
  assert.equal(depthFactor(3), 0.8);
  assert.equal(depthFactor(40), 1);
});

test('a cheap 100-ducat part outranks a pricier set with more ducats', () => {
  const cheapPart = part({ itemKey: 'cheap', ducats: 100, buyPrice: 3, tradesPerDay: 6 });
  const set: DucatBoardSet = {
    ...frameSet(),
    itemKey: 'small-set',
    buyPrice: 12,
    parts: [part({ itemKey: 'a', ducats: 60, buyPrice: 6 }), part({ itemKey: 'b', ducats: 60, buyPrice: 6 })],
  };
  const other: DucatBoardSet = { ...frameSet(), itemKey: 'other', buyPrice: null, parts: [cheapPart] };
  const rows = buildBuyDucatRows(board(set, other));
  assert.equal(rows[0].itemKey, 'cheap');
  const setRow = rows.find((row) => row.key === 'set:small-set');
  assert.equal(setRow?.ducats, 120);
  assert.equal(setRow?.ratio, 10);
});

test('a part nobody trades ranks below an equally priced liquid one, but keeps its colour', () => {
  const liquid = part({ itemKey: 'liquid', ducats: 45, buyPrice: 3, tradesPerDay: 10 });
  const thin = part({ itemKey: 'thin', ducats: 45, buyPrice: 3, tradesPerDay: 0 });
  const set: DucatBoardSet = { ...frameSet(), buyPrice: null, parts: [thin, liquid] };
  const rows = buildBuyDucatRows(board(set));
  assert.deepEqual(
    rows.map((row) => row.itemKey),
    ['liquid', 'thin'],
  );
  assert.equal(rows[1].band, 'good');
});

test('parts shared by two sets appear once in the buy list', () => {
  const shared = part({ itemKey: 'shared', buyPrice: 3 });
  const a: DucatBoardSet = { ...frameSet(), itemKey: 'a', buyPrice: null, parts: [shared] };
  const b: DucatBoardSet = { ...frameSet(), itemKey: 'b', buyPrice: null, parts: [shared] };
  assert.equal(buildBuyDucatRows(board(a, b)).length, 1);
});
