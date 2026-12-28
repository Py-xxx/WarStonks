import { strict as assert } from 'node:assert';
import { test } from 'node:test';

import type { ArcanePrice } from '../types';
import {
  DEFAULT_ARCANE_SORT,
  nextArcaneSort,
  sortArcanes,
  vosforPerPlat,
  type ArcaneSort,
} from './arcanePrices.ts';

function arcane(name: string, price: number | null, vosfor: number | null): ArcanePrice {
  return { itemKey: name, slug: name, name, imagePath: null, price, soldWeek: null, vosfor };
}

// As the command returns them: cheapest first, unpriced last.
const LIST = [
  arcane('Dexterity', 7, 420),
  arcane('Brand New', 10, null),
  arcane('Escapist', 25, 1764),
  arcane('Crescendo', 100, 1764),
  arcane('Unsold', null, 504),
];

const names = (sort: ArcaneSort) => sortArcanes(LIST, sort, (row) => row.name).map((row) => row.name);

test('an unknown price or Vosfor gives no ratio', () => {
  assert.deepEqual(LIST.map(vosforPerPlat), [60, null, 70.56, 17.64, null]);
});

test('the default order is cheapest first, unpriced last', () => {
  assert.deepEqual(names(DEFAULT_ARCANE_SORT), LIST.map((row) => row.name));
});

test('unknown figures stay last in both directions and ties stay cheapest first', () => {
  assert.deepEqual(names({ key: 'price', descending: true }), [
    'Crescendo', 'Escapist', 'Brand New', 'Dexterity', 'Unsold',
  ]);
  assert.deepEqual(names({ key: 'vosfor', descending: true }), [
    'Escapist', 'Crescendo', 'Unsold', 'Dexterity', 'Brand New',
  ]);
  assert.deepEqual(names({ key: 'vosforPerPlat', descending: true }), [
    'Escapist', 'Dexterity', 'Crescendo', 'Brand New', 'Unsold',
  ]);
  assert.deepEqual(names({ key: 'vosforPerPlat', descending: false }), [
    'Crescendo', 'Dexterity', 'Escapist', 'Brand New', 'Unsold',
  ]);
});

test('a new column starts at its useful end and a second click turns it around', () => {
  const byRatio = nextArcaneSort(DEFAULT_ARCANE_SORT, 'vosforPerPlat');
  assert.deepEqual(byRatio, { key: 'vosforPerPlat', descending: true });
  assert.deepEqual(nextArcaneSort(byRatio, 'vosforPerPlat'), { key: 'vosforPerPlat', descending: false });
  assert.deepEqual(nextArcaneSort(byRatio, 'price'), DEFAULT_ARCANE_SORT);
});
