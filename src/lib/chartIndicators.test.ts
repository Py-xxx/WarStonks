import test from 'node:test';
import assert from 'node:assert/strict';
import {
  REQUIRED_POINTS,
  bollinger,
  countPoints,
  donchian,
  ema,
  latest,
  macd,
  rsi,
  sma,
  spreadPercent,
  volumeAverage,
  vwap,
} from './chartIndicators.ts';

const close = (actual: number | null, expected: number) => {
  assert.ok(actual !== null, `expected ${expected}, got null`);
  assert.ok(Math.abs((actual as number) - expected) < 1e-9, `expected ${expected}, got ${actual}`);
};

test('sma averages traded buckets and skips the gaps', () => {
  assert.deepEqual(sma([1, 2, 3, 4, 5], 3), [null, null, 2, 3, 4]);
  // The gap stays a gap; the average runs over the traded buckets either side of it.
  assert.deepEqual(sma([1, null, 2, 3], 2), [null, null, 1.5, 2.5]);
  assert.equal(sma([1, null, 2], 3), null);
});

test('ema is seeded with the sma of its first period', () => {
  const line = ema([1, 2, 3, 4, 5, 6], 3);
  assert.ok(line);
  assert.deepEqual(line.slice(0, 2), [null, null]);
  // A straight line lags by (period − 1) / 2 once seeded.
  [2, 3, 4, 5].forEach((index) => close(line[index], index));
  assert.equal(ema([1, 2], 3), null);
});

test('bollinger bands sit two population deviations from the mean', () => {
  const bands = bollinger([2, 4, 4, 4, 5, 5, 7, 9], 8, 2);
  assert.ok(bands);
  close(bands.middle[7], 5);
  close(bands.upper[7], 9);
  close(bands.lower[7], 1);
  assert.equal(bands.middle[6], null);
  assert.equal(bollinger([1, 2, 3], 20), null);
});

test('donchian tracks the highest high and lowest low', () => {
  const channel = donchian([5, 6, 4], [1, 2, 3], 2);
  assert.ok(channel);
  assert.deepEqual(channel.upper, [null, 6, 6]);
  assert.deepEqual(channel.lower, [null, 1, 2]);
  assert.deepEqual(channel.middle, [null, 3.5, 4]);
  assert.equal(donchian([5, null], [1, 2], 2), null);
});

test('vwap weights each bucket by its volume and needs two traded buckets', () => {
  assert.deepEqual(vwap([10, 20, null], [1, 3, 5]), [10, 17.5, null]);
  assert.equal(vwap([10, 20], [1, 0]), null);
});

test('rsi is 100 on a rise, 50 on an even swing, null below period + 1', () => {
  const rising = rsi(Array.from({ length: 15 }, (_, index) => index + 1));
  assert.ok(rising);
  close(rising[14], 100);
  assert.equal(rising[13], null);
  const swing = rsi(Array.from({ length: 15 }, (_, index) => (index % 2 === 0 ? 1 : 2)));
  assert.ok(swing);
  close(swing[14], 50);
  assert.equal(rsi(Array.from({ length: 14 }, (_, index) => index)), null);
});

test('macd of a straight line is the gap between the two lags', () => {
  const lines = macd(Array.from({ length: 40 }, (_, index) => index));
  assert.ok(lines);
  // (26 − 1) / 2 − (12 − 1) / 2 = 7; the signal of a constant is the constant.
  close(lines.macd[39], 7);
  close(lines.signal[39], 7);
  close(lines.histogram[39], 0);
  assert.equal(lines.signal[32], null);
  close(lines.signal[33], 7);
  assert.equal(macd(Array.from({ length: REQUIRED_POINTS.macd - 1 }, (_, index) => index)), null);
});

test('spread percent needs both sides and a buy under the sell', () => {
  assert.deepEqual(spreadPercent([100, 50, 40], [90, 45, null]), [10, 10, null]);
  assert.equal(spreadPercent([100, 50], [90, 60]), null);
});

test('volume average counts quiet buckets as zero', () => {
  assert.deepEqual(volumeAverage([1, null, 3], 2), [null, 0.5, 1.5]);
  assert.equal(volumeAverage([1], 2), null);
});

test('latest and countPoints ignore gaps', () => {
  assert.equal(latest([1, 2, null]), 2);
  assert.equal(latest([null, null]), null);
  assert.equal(countPoints([1, null, 3, undefined]), 2);
});
