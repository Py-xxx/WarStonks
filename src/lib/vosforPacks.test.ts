import { strict as assert } from 'node:assert';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import type { ArcanePack, PackArcane } from '../types';
import { drawPacks, planPurchase, rankReached, spreadProfits, tradeTax, valuePack } from './vosforPacks.ts';

function arcane(slug: string, facts: Partial<PackArcane> = {}): PackArcane {
  return {
    itemKey: slug, slug, name: slug, imagePath: null, rarity: 'rare', maxRank: 5, copies: 21, vosfor: 20,
    cost: 10, sell: 10, soldWeek: 100, unrankedSell: null, unrankedSoldWeek: 0, ...facts,
  };
}
const bySlug = (list: PackArcane[]) => new Map(list.map((entry) => [entry.slug, entry]));
const near = (actual: number, expected: number, slack: number) =>
  assert.ok(Math.abs(actual - expected) <= slack, `${actual} is not within ${slack} of ${expected}`);

test('trade tax follows rank for legendary arcanes only', () => {
  assert.equal(tradeTax(arcane('a', { rarity: 'legendary' })), 2_100_000);
  assert.equal(tradeTax(arcane('a', { rarity: 'rare' })), 8_000);
  assert.equal(tradeTax(arcane('a', { rarity: 'common', copies: 10 })), 2_000);
});

const ESCAPIST = arcane('escapist', { rarity: 'legendary', vosfor: 84, cost: 24 });
const DEXTERITY = arcane('dexterity', { cost: 7, soldWeek: 40 });
const DEAR = arcane('dear', { cost: 50 });

test('buys the most Vosfor per platinum, up to a quarter of a week of sales', () => {
  const plan = planPurchase([DEAR, DEXTERITY, ESCAPIST], 100, false)!;
  // 20,000 Vosfor at 1,764 each.
  assert.deepEqual(plan.rows.map((row) => [row.arcane.slug, row.count]), [['escapist', 12], ['dexterity', 0], ['dear', 0]]);
  assert.deepEqual([plan.packs, plan.cost, plan.tax], [100, 288, 25_200_000]);

  // Without it, 10 Dexterity is all a quarter of 40 allows; the rest costs more.
  const cheapTax = planPurchase([DEAR, DEXTERITY, ESCAPIST], 50, true)!;
  assert.deepEqual(cheapTax.rows.map((row) => [row.arcane.slug, row.count]), [['dexterity', 10], ['dear', 14]]);
});

test('says how many packs it can pay for when too little is for sale', () => {
  assert.equal(planPurchase([DEXTERITY], 100, false)!.packs, 21);
  assert.equal(planPurchase([arcane('rarely', { soldWeek: 6 })], 100, false), null);
  assert.equal(planPurchase([arcane('unsold', { cost: null, soldWeek: 0 })], 100, false), null);
});

const EVEN: ArcanePack = { id: 'even', drops: ['a', 'b', 'c', 'd'].map((slug) => ({ slug, chance: 0.25 })) };

test('draws follow the odds, use every slot and repeat exactly', () => {
  const pack: ArcanePack = { id: 'p', drops: [{ slug: 'a', chance: 0.05 }, { slug: 'b', chance: 0.95 }] };
  const { runs, counts } = drawPacks(pack, 100);
  let rare = 0;
  for (let run = 0; run < runs; run += 1) {
    rare += counts[run * 2];
    assert.equal(counts[run * 2] + counts[run * 2 + 1], 300);
  }
  near(rare / runs, 15, 0.5);
  assert.deepEqual(drawPacks(pack, 100).counts, counts);
});

test('a drop the catalog does not know takes its chance with it', () => {
  const { runs, counts } = drawPacks({ id: 'p', drops: [{ slug: 'a', chance: 0.5 }] }, 100);
  near(counts.reduce((sum, count) => sum + count, 0) / runs, 150, 2);
});

test('sells what beats its Vosfor and sells often, and puts the rest back', () => {
  const plan = planPurchase([ESCAPIST], 100, false)!; // 420 Vosfor is worth 5.7p
  const drops = [
    arcane('a', { sell: 165 }),
    arcane('b', { sell: 5 }),
    arcane('c', { sell: 90, soldWeek: 6 }),
    arcane('d', { sell: null, soldWeek: 0, unrankedSell: 3, unrankedSoldWeek: 60 }),
  ];
  const draws = drawPacks(EVEN, 100);
  const uses = (extras: boolean) =>
    Object.fromEntries(valuePack(EVEN, bySlug(drops), draws, plan, extras).drops.map((drop) => [drop.arcane.slug, drop.use]));
  assert.deepEqual(uses(false), { a: 'rankUp', b: 'reinvest', c: 'reinvest', d: 'reinvest' });
  assert.deepEqual(uses(true), { a: 'rankUp', b: 'reinvest', c: 'reinvest', d: 'sellUnranked' });
});

test('the figures of a certain pack work out by hand', () => {
  // One arcane, always: 100 packs hold 300 copies, 14 full ranks and 6 loose.
  const pack: ArcanePack = { id: 'p', drops: [{ slug: 'a', chance: 1 }] };
  const list = [arcane('a', { sell: 30, unrankedSell: 2, unrankedSoldWeek: 50 })];
  const plan = planPurchase([ESCAPIST], 100, false)!;
  const draws = drawPacks(pack, 100, 10);

  const dissolved = valuePack(pack, bySlug(list), draws, plan, false);
  const leftover = plan.vosfor - 20_000 + 6 * 20;
  assert.equal(dissolved.sales, 420);
  assert.equal(dissolved.leftoverVosfor, leftover);
  near(dissolved.profit, 420 - 288 + leftover * plan.platPerVosfor, 1e-9);
  assert.equal(dissolved.credits, 5_000_000 + 25_200_000 + 420 * 500);

  const sold = valuePack(pack, bySlug(list), draws, plan, true);
  assert.deepEqual([sold.extraSales, sold.extraTrades, sold.winShare], [12, 6, 1]);
  near(sold.profit, 432 - 288 + (plan.vosfor - 20_000) * plan.platPerVosfor, 1e-9);
});

test('copies make ranks the way the game counts them', () => {
  assert.deepEqual([0, 1, 2, 3, 8, 10, 20, 21, 64].map((copies) => rankReached(copies, 5)), [-1, 0, 0, 1, 2, 3, 4, 5, 5]);
  assert.equal(rankReached(56, 3), 3);
});

test('the spread keeps 0 in view and colours losses by side', () => {
  const gains = spreadProfits(Float64Array.from({ length: 100 }, (_, index) => 50 + index), 10);
  assert.equal(gains.low, 0);
  assert.ok(gains.bars.every((bar) => !bar.loss));
  const mixed = spreadProfits(Float64Array.from({ length: 101 }, (_, index) => index - 50), 10);
  assert.deepEqual(mixed.bars.map((bar) => bar.loss), [...Array(5).fill(true), ...Array(5).fill(false)]);
  // Every run the same, and at zero: still one bar, no division by zero.
  assert.equal(spreadProfits(new Float64Array(5), 10).bars[0].count, 5);
});

test('every pack the backend sends has a name and a picture', () => {
  const ids = [...readFileSync('src-tauri/src/arcane_packs.rs', 'utf8').matchAll(/^ {4}\("([\w-]+)", &\[$/gm)].map((match) => match[1]);
  assert.equal(ids.length, 10);
  const images = readFileSync('src/assets/packImages/index.ts', 'utf8');
  for (const id of ids) {
    assert.ok(images.includes(`/${id}.webp'`), `${id} has no picture`);
    for (const locale of ['en', 'de', 'es', 'fr', 'pt', 'zh-hans']) {
      assert.ok(readFileSync(`src/i18n/${locale}.ts`, 'utf8').includes(`'packs.name.${id}'`), `${id} has no ${locale} name`);
    }
  }
});
