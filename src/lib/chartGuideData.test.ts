/**
 * Every claim the chart guide's text makes about its sample, checked with the app's own indicator
 * maths. If one fails, either the maths or the sample changed: fix the sample (or the step's
 * highlight in `chartGuide.ts`), never the assertion alone.
 */
import assert from 'node:assert/strict';
import test from 'node:test';
import { computeIndicators } from './chartModel.ts';
import { GUIDE_BUCKETS, GUIDE_THIN_BUSY, GUIDE_WARMUP, guideLevels, guideSample, guideThinSample } from './chartGuideData.ts';
import { GUIDE_MARKS } from './chartGuide.ts';

const sample = guideSample();
const indicators = computeIndicators(sample.warmup, sample.visible);
const value = <T,>(line: T | null): T => {
  assert.ok(line, 'indicator should draw on the sample');
  return line;
};

test('the sample is deterministic and the right size', () => {
  assert.equal(sample.warmup.length, GUIDE_WARMUP);
  assert.equal(sample.visible.length, GUIDE_BUCKETS);
  assert.deepEqual(guideSample(), sample);
  for (let index = 1; index < sample.visible.length; index += 1) {
    assert.ok(sample.visible[index].t > sample.visible[index - 1].t);
  }
});

test('every indicator draws from the left edge (warm-up is long enough)', () => {
  assert.notEqual(value(indicators.emaSlow.value)[0], null);
  assert.notEqual(value(indicators.bollinger.value).upper[0], null);
  assert.notEqual(value(indicators.donchian.value).upper[0], null);
  assert.notEqual(value(indicators.rsi.value)[0], null);
  assert.notEqual(value(indicators.macd.value).signal[0], null);
  assert.notEqual(value(indicators.volumeAverage.value)[0], null);
  assert.ok(sample.visible.every((bucket) => bucket.sma !== null));
});

test('cheapest sell sits under the median and top buy under the cheapest', () => {
  for (const bucket of sample.visible) {
    assert.ok((bucket.lowest as number) < (bucket.median as number));
    assert.ok((bucket.topBuy as number) < (bucket.lowest as number));
  }
});

test('"The gap between them": the spread widens on the thin stretch', () => {
  const spread = value(indicators.spread.value);
  const { from, to } = GUIDE_MARKS.thin;
  for (let index = from; index <= to; index += 1) assert.ok((spread[index] as number) >= 15, `bucket ${index}`);
  for (let index = 0; index < from - 2; index += 1) assert.ok((spread[index] as number) < 12, `bucket ${index}`);
  for (let index = from; index <= to; index += 1) assert.ok(sample.visible[index].volume <= 5);
});

test('"What a moving average is": the window averages what its label says', () => {
  const { from, to, average } = GUIDE_MARKS.window;
  assert.equal(to - from + 1, 9);
  const medians = sample.visible.slice(from, to + 1).map((bucket) => bucket.median as number);
  const mean = medians.reduce((sum, entry) => sum + entry, 0) / 9;
  assert.equal(Math.round(mean), average);
  assert.equal(Math.round(sample.visible[to].sma as number), average);
});

test('"Crossovers": EMA 9 crosses below 21, then back above, at the marked buckets', () => {
  const fast = value(indicators.emaFast.value) as number[];
  const slow = value(indicators.emaSlow.value) as number[];
  const crosses: Array<{ index: number; dir: 'above' | 'below' }> = [];
  for (let index = 1; index < fast.length; index += 1) {
    const before = fast[index - 1] - slow[index - 1];
    const now = fast[index] - slow[index];
    if (before >= 0 && now < 0) crosses.push({ index, dir: 'below' });
    if (before <= 0 && now > 0) crosses.push({ index, dir: 'above' });
  }
  assert.deepEqual(crosses, [
    { index: GUIDE_MARKS.crossBelow, dir: 'below' },
    { index: GUIDE_MARKS.crossAbove, dir: 'above' },
  ]);
});

test('"The squeeze": the bands are narrowest at its end, then the move comes', () => {
  const bands = value(indicators.bollinger.value);
  const width = bands.upper.map((upper, index) => (upper as number) - (bands.lower[index] as number));
  const narrowest = width.indexOf(Math.min(...width));
  assert.equal(narrowest, GUIDE_MARKS.squeeze.to);
  for (let index = GUIDE_MARKS.squeeze.from; index < GUIDE_MARKS.squeeze.to; index += 1) {
    assert.ok(width[index + 1] <= width[index], `narrowing at ${index}`);
  }
  assert.ok(width[GUIDE_MARKS.squeeze.to] < 1);
  assert.ok(width[GUIDE_MARKS.breakout.to] > 10, 'the bands open after the breakout');
});

test('"Donchian channel" and "Breakout": the top line steps up at the breakout, on the tallest bars', () => {
  const upper = value(indicators.donchian.value).upper as number[];
  const at = GUIDE_MARKS.breakout.from;
  for (let index = 1; index < at; index += 1) {
    if (index >= 30) assert.ok(upper[index] <= upper[index - 1], `flat or falling before the breakout, at ${index}`);
  }
  for (let index = at; index <= GUIDE_MARKS.breakout.to; index += 1) assert.ok(upper[index] > upper[index - 1], `steps up at ${index}`);
  const volumes = sample.visible.map((bucket) => bucket.volume);
  assert.equal(volumes.indexOf(Math.max(...volumes)), at);
  const average = value(indicators.volumeAverage.value) as number[];
  for (let index = at; index <= GUIDE_MARKS.breakout.to; index += 1) assert.ok(volumes[index] > average[index]);
});

test('"RSI": over 70 for the whole climb, and the price falls right after', () => {
  const line = value(indicators.rsi.value) as number[];
  const { from, to } = GUIDE_MARKS.overbought;
  assert.ok(line[from - 1] <= 70);
  for (let index = from; index <= to; index += 1) assert.ok(line[index] > 70, `bucket ${index}`);
  assert.ok(line[to + 1] <= 70);
  const price = sample.visible.map((bucket) => bucket.lowest as number);
  assert.ok(price[to + 8] < price[to - 4], 'the price cools off after');
  assert.ok(line.every((entry) => entry > 30), 'never oversold on the main sample');
});

test('"MACD": above zero on the climb, crosses its signal after the top', () => {
  const lines = value(indicators.macd.value);
  const macd = lines.macd as number[];
  const signal = lines.signal as number[];
  for (let index = 12; index <= 24; index += 1) assert.ok(macd[index] > 0);
  const turn = macd.findIndex((entry, index) => index > 20 && entry < signal[index]);
  assert.ok(turn > GUIDE_MARKS.overbought.to - 2 && turn < GUIDE_MARKS.crossBelow, `turned at ${turn}`);
});

test('"VWAP": the average paid sits between the range low and high', () => {
  const vwap = value(indicators.vwap.value) as number[];
  const last = vwap[vwap.length - 1];
  assert.ok(last > 50 && last < 60);
});

test('the levels step has a full ladder; the others only Cheapest now', () => {
  const plain = guideLevels(sample, false);
  assert.equal(plain.cheapest, sample.visible[sample.visible.length - 1].lowest);
  assert.equal(plain.buyAt, null);
  const full = guideLevels(sample, true);
  assert.ok((full.buyAt as number) < (full.cheapest as number));
  assert.ok((full.sellAt as number) > (full.cheapest as number));
});

test('"When not to trust them": most volume bars are tiny, and RSI swings on single trades', () => {
  const thin = guideThinSample();
  assert.deepEqual(guideThinSample(), thin);
  const thinIndicators = computeIndicators(thin.warmup, thin.visible);
  const volumes = thin.visible.map((bucket) => bucket.volume);
  // One volume scale for the whole pane: the busy start makes the thin bars look as small as they are.
  const busiest = Math.max(...volumes);
  assert.ok(volumes.slice(0, GUIDE_THIN_BUSY).every((volume) => volume >= 6), 'a busy start');
  assert.ok(volumes.slice(GUIDE_THIN_BUSY).every((volume) => volume <= 1), 'then at most one sale a bucket');
  assert.ok(volumes.filter((volume) => volume <= busiest / 6).length > GUIDE_BUCKETS / 2, 'most bars are tiny');
  const rsi = value(thinIndicators.rsi.value);
  assert.ok(rsi.every((entry) => entry !== null), 'RSI draws from the left edge');
  const busy = rsi.slice(0, GUIDE_THIN_BUSY) as number[];
  const thinStretch = rsi.slice(GUIDE_THIN_BUSY) as number[];
  assert.ok(Math.max(...busy) - Math.min(...busy) < 15, 'calm while it trades');
  assert.ok(Math.max(...thinStretch) > 70 && Math.min(...thinStretch) < 30, `thin RSI from ${Math.min(...thinStretch)} to ${Math.max(...thinStretch)}`);
  // On the thin stretch RSI only moves when a copy sells, and then by a lot.
  let jumps = 0;
  for (let index = GUIDE_THIN_BUSY + 1; index < GUIDE_BUCKETS; index += 1) {
    const change = Math.abs((rsi[index] as number) - (rsi[index - 1] as number));
    if (thin.visible[index].volume === 0) assert.ok(change < 0.01, `still at ${index}`);
    else {
      assert.ok(change > 8, `bucket ${index} moves ${change}`);
      jumps += 1;
    }
  }
  assert.ok(jumps >= 8, `${jumps} jumps`);
});
