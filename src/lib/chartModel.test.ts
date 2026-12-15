import test from 'node:test';
import assert from 'node:assert/strict';
import type { AnalyticsChartPoint } from '../types';
import {
  chartSignals,
  computeIndicators,
  distinctLines,
  emaCross,
  eventMarkers,
  lastReversal,
  lateStart,
  earliestStart,
  layoutLevels,
  lineRuns,
  niceTicks,
  priceDomain,
  rangeStability,
  spreadStats,
  summarizeRange,
  toBuckets,
  tradeMarkers,
  trendReading,
  type ChartBucket,
} from './chartModel.ts';

const DAY = 86_400_000;
const T0 = Date.parse('2026-11-12T00:00:00Z');

function point(day: number, median: number | null, extra: Partial<AnalyticsChartPoint> = {}): AnalyticsChartPoint {
  return {
    bucketAt: new Date(T0 + day * DAY).toISOString(),
    openPrice: median,
    closedPrice: median,
    lowPrice: median,
    highPrice: median,
    lowestSell: median,
    medianSell: median,
    movingAvg: null,
    weightedAvg: null,
    averagePrice: null,
    highestBuy: null,
    fairValueLow: null,
    fairValueHigh: null,
    entryZone: null,
    exitZone: null,
    volume: median === null ? 0 : 10,
    ...extra,
  };
}

function buckets(values: Array<number | null>, from = 0): ChartBucket[] {
  return toBuckets(values.map((value, index) => point(from + index, value)));
}

test('toBuckets parses, sorts and drops unreadable timestamps', () => {
  const parsed = toBuckets([point(2, 5), { ...point(0, 1), bucketAt: 'nope' }, point(1, 3)]);
  assert.deepEqual(parsed.map((bucket) => bucket.median), [3, 5]);
});

test('warm-up lets a 20-bucket indicator draw from the first visible bucket', () => {
  const warmup = buckets(Array.from({ length: 25 }, (_, index) => 50 + (index % 3)), -25);
  const visible = buckets(Array.from({ length: 10 }, () => 52));
  const withWarmup = computeIndicators(warmup, visible);
  assert.ok(withWarmup.bollinger.value);
  assert.equal(withWarmup.bollinger.value.middle.length, 10);
  assert.notEqual(withWarmup.bollinger.value.middle[0], null);
  // Without it, ten buckets are not enough: it says so instead of drawing.
  const without = computeIndicators([], visible);
  assert.equal(without.bollinger.value, null);
  assert.deepEqual([without.bollinger.have, without.bollinger.need], [10, 20]);
  // VWAP is the range's own average and ignores the warm-up.
  assert.equal(withWarmup.vwap.have, 10);
});

test('the range summary reads the cheapest line', () => {
  const summary = summarizeRange(buckets([60, 79, null, 48, 62]), 62);
  assert.equal(summary.high?.value, 79);
  assert.equal(summary.low?.value, 48);
  assert.equal(summary.low?.t, T0 + 3 * DAY);
  assert.ok(Math.abs((summary.changePct ?? 0) - (2 / 60) * 100) < 1e-9);
  assert.ok(Math.abs((summary.nowInRange ?? 0) - (14 / 31) * 100) < 1e-9);
  assert.equal(summary.trades, 40);
});

test('stability matches the backend formula and bands volatility', () => {
  assert.equal(rangeStability([50, 50]), null);
  const calm = rangeStability([50, 50, 50, 50]);
  assert.deepEqual(calm, { stability: 100, volatility: 0, noise: 0, band: 'low' });
  const swinging = rangeStability([50, 55, 50, 55, 50]);
  assert.ok(swinging);
  assert.equal(swinging.band, 'high');
});

test('nice ticks and a domain never thinner than 4 pt', () => {
  assert.deepEqual(niceTicks(45, 80, 7), [45, 50, 55, 60, 65, 70, 75, 80]);
  // Never a 2.5 step: whole platinum only.
  assert.deepEqual(niceTicks(49, 66, 7), [50, 55, 60, 65]);
  assert.ok(niceTicks(50.2, 53.8, 7).every(Number.isInteger));
  const domain = priceDomain([42, 43, null]);
  assert.ok(domain);
  assert.ok(domain.max - domain.min >= 4);
  assert.equal(priceDomain([null, undefined]), null);
});

test('gaps become bridges, lone buckets become dots', () => {
  assert.deepEqual(lineRuns([1, 2, null, 3, null, null, 4, 5]), {
    runs: [[0, 1], [3], [6, 7]],
    bridges: [[1, 3], [3, 6]],
    dots: [3],
  });
});

test('levels: equal prices merge, close ones fan out inside the axis', () => {
  const yOf = (price: number) => 300 - price * 3;
  const laid = layoutLevels(
    [
      { key: 'sellAt', price: 65 },
      { key: 'listing', price: 65.2 },
      { key: 'cheapest', price: 62 },
      { key: 'buyAt', price: 61 },
      { key: 'fairHigh', price: 99 },
    ],
    yOf,
    20,
    0,
    300,
  );
  assert.deepEqual(laid.map((level) => level.keys), [['fairHigh'], ['sellAt', 'listing'], ['cheapest'], ['buyAt']]);
  // Clamped to the top edge.
  assert.equal(laid[0].labelY, 10);
  for (let index = 1; index < laid.length; index += 1) {
    assert.ok(laid[index].labelY - laid[index - 1].labelY >= 20 - 1e-9);
  }
  assert.equal(laid[1].anchorY, yOf(65));
});

test('cheapest now keeps its own row when a target sits at its price', () => {
  const laid = layoutLevels(
    [
      { key: 'buyAt', price: 54 },
      { key: 'cheapest', price: 54 },
      { key: 'listing', price: 54.3 },
    ],
    (price) => 300 - price,
    20,
    0,
    300,
  );
  assert.deepEqual(laid.map((level) => level.keys).sort(), [['buyAt', 'listing'], ['cheapest']]);
  assert.ok(Math.abs(laid[0].labelY - laid[1].labelY) >= 20 - 1e-9);
});

test('zoomed: levels off the visible domain pin to the ladder edges, in price order', () => {
  const yOf = (price: number) => 300 - (price - 48) * 20;
  const laid = layoutLevels(
    [
      { key: 'fairHigh', price: 70 },
      { key: 'sellAt', price: 65 },
      { key: 'cheapest', price: 54 },
      { key: 'fairLow', price: 30 },
    ],
    yOf,
    20,
    4,
    296,
    { min: 48, max: 62 },
  );
  assert.deepEqual(
    laid.map((level) => [level.keys[0], level.pinned]),
    [
      ['fairHigh', 'up'],
      ['sellAt', 'up'],
      ['cheapest', null],
      ['fairLow', 'down'],
    ],
  );
  assert.equal(laid[0].labelY, 14);
  assert.equal(laid[1].labelY, 34);
  assert.equal(laid[2].anchorY, yOf(54));
  assert.equal(laid[3].labelY, 286);
  // Without bounds nothing is pinned.
  assert.ok(layoutLevels([{ key: 'sellAt', price: 65 }], yOf, 20, 4, 296).every((level) => level.pinned === null));
});

test('a marker on a level price draws once, the level wins', () => {
  assert.deepEqual(
    distinctLines([
      { key: 'sellAt', price: 65 },
      { key: 'listing', price: 64.6 },
      { key: 'watch', price: 55 },
    ]).map((line) => line.key),
    ['sellAt', 'watch'],
  );
});

test('trade markers: this item, this rank, inside the range, at unit price', () => {
  const trades = [
    { closedAt: new Date(T0 + DAY).toISOString(), platinum: 60, quantity: 2, orderType: 'buy' as const, slug: 'a', rank: null },
    { closedAt: new Date(T0 + 2 * DAY).toISOString(), platinum: 70, quantity: 1, orderType: 'sell' as const, slug: 'b', rank: null },
    { closedAt: new Date(T0 + 40 * DAY).toISOString(), platinum: 70, quantity: 1, orderType: 'sell' as const, slug: 'a', rank: null },
    { closedAt: new Date(T0 + 3 * DAY).toISOString(), platinum: 70, quantity: 1, orderType: 'sell' as const, slug: 'a', rank: 3 },
  ];
  assert.deepEqual(tradeMarkers(trades, 'a', 0, T0, T0 + 30 * DAY), [
    { t: T0 + DAY, price: 60, side: 'buy', quantity: 2 },
  ]);
});

test('events are clamped to the range; Released is an instant; a running event ends now', () => {
  const markers = eventMarkers(
    [
      { kind: 'primeResurgence', start: new Date(T0 + 20 * DAY).toISOString(), end: null },
      { kind: 'baro', start: new Date(T0 - 5 * DAY).toISOString(), end: new Date(T0 - 3 * DAY).toISOString() },
      { kind: 'released', start: new Date(T0 + 2 * DAY).toISOString(), end: null },
    ],
    T0,
    T0 + 30 * DAY,
    T0 + 29 * DAY,
  );
  assert.deepEqual(markers, [
    { kind: 'released', from: T0 + 2 * DAY, to: T0 + 2 * DAY, start: T0 + 2 * DAY, instant: true },
    { kind: 'primeResurgence', from: T0 + 20 * DAY, to: T0 + 29 * DAY, start: T0 + 20 * DAY, instant: false },
  ]);
});

test('trend reading follows the backend thresholds and names the turns', () => {
  assert.equal(trendReading(1, 0.5), 'rising');
  assert.equal(trendReading(1, -2), 'recovering');
  assert.equal(trendReading(-1, 2), 'cooling');
  assert.equal(trendReading(-1, -1), 'falling');
  assert.equal(trendReading(0.1, null), 'flat');
  assert.equal(trendReading(null, null), null);
});

test('cross and reversal read the lines', () => {
  const list = buckets([5, 4, 3, 2, 3, 4, 5]);
  assert.deepEqual(emaCross([1, 1, 3], [2, 2, 2], list), { side: 'up', gap: 1, crossedAt: T0 + 2 * DAY });
  assert.deepEqual(lastReversal([5, 4, 3, 2, 3, 4, 5], list), { direction: 'up', t: T0 + 3 * DAY });
  assert.equal(lastReversal([1, 2, 3, 4], list), null);
});

test('signals: higher lows, above vwap, volume under average', () => {
  const list = buckets([50, 48, 47, 46, 45, 47, 48, 50, 52, 54, 56, 58]);
  const lastIndex = list.length - 1;
  list[lastIndex] = { ...list[lastIndex], volume: 1 };
  const chips = chartSignals(list, computeIndicators([], list)).map((chip) => chip.key);
  assert.ok(chips.includes('higherLows'));
  assert.ok(chips.includes('aboveVwap'));
});

test('spread stats: now, median, tightest', () => {
  const list = toBuckets([
    point(0, 60, { highestBuy: 52 }),
    point(1, 50, { highestBuy: 46 }),
    point(2, 62, { highestBuy: 55 }),
    point(3, 40, { highestBuy: 45 }), // a buy above the sell is not a spread
  ]);
  assert.deepEqual(spreadStats(list), {
    now: { points: 7, pct: (7 / 62) * 100 },
    median: 7,
    tightest: { points: 4, t: T0 + DAY },
  });
});

test('late start is where the last line begins, past the first bucket', () => {
  assert.equal(lateStart([[null, null, 1, 2], [null, 3, 4, 5]]), 2);
  assert.equal(lateStart([[1, 2], null]), null);
  assert.equal(lateStart([[null, null], undefined]), null);
  assert.equal(lateStart([]), null);
});

test('earliest start is where the first line begins', () => {
  assert.equal(earliestStart([[null, null, 1, 2], [null, 3, 4, 5]]), 1);
  assert.equal(earliestStart([[1, 2], null]), 0);
  assert.equal(earliestStart([[null, null], undefined]), null);
  assert.equal(earliestStart([]), null);
});
