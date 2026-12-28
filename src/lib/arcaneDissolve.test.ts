import { strict as assert } from 'node:assert';
import { test } from 'node:test';

import type { AlecaframeItem, PackArcane } from '../types';
import { ownedArcanes } from './arcaneDissolve.ts';

function arcane(slug: string, facts: Partial<PackArcane> = {}): PackArcane {
  return {
    itemKey: slug, slug, name: slug, imagePath: null, rarity: 'rare', maxRank: 5, copies: 21, vosfor: 20,
    cost: 50, sell: 50, soldWeek: 100, ...facts,
  };
}
const held = (itemKey: string, count: number, rank: number | null = 0, category: AlecaframeItem['category'] = 'arcane') =>
  ({ itemKey, count, rank, category });

// Vosfor costs 25p for 1,764, so 420 of it costs 6p and an arcane is worth selling from 12p.
const ARCANES = [
  arcane('escapist', { rarity: 'legendary', vosfor: 84, cost: 25, sell: 24 }),
  arcane('dexterity', { cost: 7, sell: 7 }),
  arcane('deadhead', { cost: 10, sell: 10 }),
  arcane('merciless', { cost: 13, sell: 13 }),
  arcane('energize', { sell: 119, soldWeek: 2 }),
  arcane('pax', { sell: 40, maxRank: 3, copies: 10 }),
  arcane('unsold', { cost: null, sell: null, soldWeek: 0 }),
];
const row = (rows: ReturnType<typeof ownedArcanes>, key: string) => rows.find((entry) => entry.key === key)!;

test('cheap arcanes are dissolved, best Vosfor per platinum first, and the rest sold', () => {
  const rows = ownedArcanes(
    [held('unsold', 5), held('energize', 5), held('merciless', 30), held('deadhead', 9), held('dexterity', 2), held('escapist', 1)],
    ARCANES,
  );
  assert.deepEqual(
    rows.map((entry) => [entry.arcane.slug, entry.dissolve]),
    [['escapist', true], ['dexterity', true], ['deadhead', true], ['merciless', false], ['energize', false], ['unsold', false]],
  );
  assert.deepEqual([rows[1].vosfor, rows[1].vosforPerPlat], [40, 60]);
  assert.equal(row(rows, 'unsold:0').vosforPerPlat, null);
});

test('counts what a stack makes at full rank and what it still needs', () => {
  const rows = ownedArcanes(
    [held('merciless', 45), held('merciless', 2, 5), held('merciless', 2, 3), held('energize', 5), held('pax', 10)],
    ARCANES,
  );
  const facts = (key: string) => {
    const { full, spare, missing } = row(rows, key);
    return [full, spare, missing];
  };
  assert.deepEqual(facts('merciless:0'), [2, 3, 0]);
  assert.deepEqual(facts('merciless:5'), [2, 0, 0]);
  // Two at rank 3 do not combine: each still needs 11 more copies.
  assert.deepEqual(facts('merciless:3'), [0, 0, 11]);
  assert.deepEqual(facts('energize:0'), [0, 5, 16]);
  assert.deepEqual(facts('pax:0'), [1, 0, 0]);
});

test('a ranked arcane gives the Vosfor of every copy in it', () => {
  const rows = ownedArcanes([held('dexterity', 2, 5), held('dexterity', 1, 3)], ARCANES);
  assert.equal(row(rows, 'dexterity:5').vosfor, 2 * 21 * 20);
  assert.equal(row(rows, 'dexterity:3').vosfor, 10 * 20);
});

test('leaves out what is not an arcane or has no known Vosfor', () => {
  assert.deepEqual(ownedArcanes([held('brand_new', 3), held('dexterity', 3, 0, 'mod'), held('dexterity', 0)], ARCANES), []);
});
