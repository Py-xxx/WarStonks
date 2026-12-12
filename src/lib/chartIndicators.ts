/**
 * Indicator maths for Market › Charts (redesign 2026-12). Pure: no React, no store.
 *
 * Every function takes one value per chart bucket, `null` where the bucket had no trades, and
 * returns arrays aligned to that input (same length, `null` where the indicator has no value).
 *
 * **Gaps are skipped, never filled.** Thin items trade on some buckets only. An indicator runs over
 * the buckets that have a value, in order, and its result is written back at those buckets; a
 * bucket without trades stays `null`. Interpolating would draw a line through prices nobody paid.
 *
 * **Each returns `null` below its minimum** number of traded buckets, so the chart can say "Not
 * enough trades" rather than draw a line from two points. `requiredPoints` reports the minimum
 * so the UI can say how many it has of how many it needs.
 */

export type Series = ReadonlyArray<number | null | undefined>;
export type Line = Array<number | null>;

export const EMA_FAST = 9;
export const EMA_SLOW = 21;
export const BOLLINGER_PERIOD = 20;
export const BOLLINGER_WIDTH = 2;
export const DONCHIAN_PERIOD = 20;
export const RSI_PERIOD = 14;
export const MACD_FAST = 12;
export const MACD_SLOW = 26;
export const MACD_SIGNAL = 9;
export const VOLUME_AVERAGE_PERIOD = 20;
/** VWAP over fewer traded buckets than this is a price, not an average. */
export const VWAP_MIN_POINTS = 2;
export const SPREAD_MIN_POINTS = 2;

export type IndicatorKey =
  | 'emaFast'
  | 'emaSlow'
  | 'bollinger'
  | 'donchian'
  | 'vwap'
  | 'rsi'
  | 'macd'
  | 'spread'
  | 'volumeAverage';

/** Traded buckets each indicator needs before it draws anything. */
export const REQUIRED_POINTS: Record<IndicatorKey, number> = {
  emaFast: EMA_FAST,
  emaSlow: EMA_SLOW,
  bollinger: BOLLINGER_PERIOD,
  donchian: DONCHIAN_PERIOD,
  vwap: VWAP_MIN_POINTS,
  rsi: RSI_PERIOD + 1,
  // The signal line is an EMA of the MACD line, which itself starts at the slow EMA's first value.
  macd: MACD_SLOW + MACD_SIGNAL - 1,
  spread: SPREAD_MIN_POINTS,
  volumeAverage: VOLUME_AVERAGE_PERIOD,
};

function isNumber(value: number | null | undefined): value is number {
  return typeof value === 'number' && Number.isFinite(value);
}

/** Indices that carry a value, and those values, in order. */
function compact(values: Series): { indices: number[]; values: number[] } {
  const indices: number[] = [];
  const out: number[] = [];
  values.forEach((value, index) => {
    if (isNumber(value)) {
      indices.push(index);
      out.push(value);
    }
  });
  return { indices, values: out };
}

/** Writes a compact result back at its source indices. */
function expand(length: number, indices: number[], values: Array<number | null>): Line {
  const out: Line = new Array(length).fill(null);
  indices.forEach((sourceIndex, index) => {
    out[sourceIndex] = values[index] ?? null;
  });
  return out;
}

/** How many buckets in `values` carry a value. */
export function countPoints(values: Series): number {
  let count = 0;
  for (const value of values) {
    if (isNumber(value)) count += 1;
  }
  return count;
}

/** The last value in a line, or null. */
export function latest(values: Series): number | null {
  for (let index = values.length - 1; index >= 0; index -= 1) {
    const value = values[index];
    if (isNumber(value)) return value;
  }
  return null;
}

function smaCompact(values: number[], period: number): Array<number | null> {
  const out: Array<number | null> = new Array(values.length).fill(null);
  let sum = 0;
  for (let index = 0; index < values.length; index += 1) {
    sum += values[index];
    if (index >= period) sum -= values[index - period];
    if (index >= period - 1) out[index] = sum / period;
  }
  return out;
}

function emaCompact(values: number[], period: number): Array<number | null> {
  const out: Array<number | null> = new Array(values.length).fill(null);
  if (values.length < period) return out;
  const k = 2 / (period + 1);
  // Seeded with the simple average of the first `period` values, the usual convention.
  let previous = values.slice(0, period).reduce((sum, value) => sum + value, 0) / period;
  out[period - 1] = previous;
  for (let index = period; index < values.length; index += 1) {
    previous = values[index] * k + previous * (1 - k);
    out[index] = previous;
  }
  return out;
}

/** Simple moving average over `period` traded buckets. */
export function sma(values: Series, period: number): Line | null {
  const { indices, values: compactValues } = compact(values);
  if (period < 1 || compactValues.length < period) return null;
  return expand(values.length, indices, smaCompact(compactValues, period));
}

/** Exponential moving average, seeded with the SMA of its first `period` traded buckets. */
export function ema(values: Series, period: number): Line | null {
  const { indices, values: compactValues } = compact(values);
  if (period < 1 || compactValues.length < period) return null;
  return expand(values.length, indices, emaCompact(compactValues, period));
}

export interface BandLines {
  upper: Line;
  middle: Line;
  lower: Line;
}

/** Bollinger bands: SMA ± `width` population standard deviations. */
export function bollinger(
  values: Series,
  period = BOLLINGER_PERIOD,
  width = BOLLINGER_WIDTH,
): BandLines | null {
  const { indices, values: compactValues } = compact(values);
  if (compactValues.length < period) return null;
  const middle = smaCompact(compactValues, period);
  const upper: Array<number | null> = new Array(compactValues.length).fill(null);
  const lower: Array<number | null> = new Array(compactValues.length).fill(null);
  for (let index = period - 1; index < compactValues.length; index += 1) {
    const mean = middle[index] as number;
    let squares = 0;
    for (let offset = index - period + 1; offset <= index; offset += 1) {
      squares += (compactValues[offset] - mean) ** 2;
    }
    const deviation = Math.sqrt(squares / period);
    upper[index] = mean + width * deviation;
    lower[index] = mean - width * deviation;
  }
  return {
    upper: expand(values.length, indices, upper),
    middle: expand(values.length, indices, middle),
    lower: expand(values.length, indices, lower),
  };
}

/**
 * Donchian channel: the highest high and lowest low of the last `period` traded buckets. A bucket
 * counts when it has both; the middle is their midpoint.
 */
export function donchian(highs: Series, lows: Series, period = DONCHIAN_PERIOD): BandLines | null {
  const length = Math.max(highs.length, lows.length);
  const indices: number[] = [];
  const highValues: number[] = [];
  const lowValues: number[] = [];
  for (let index = 0; index < length; index += 1) {
    const high = highs[index];
    const low = lows[index];
    if (isNumber(high) && isNumber(low)) {
      indices.push(index);
      highValues.push(Math.max(high, low));
      lowValues.push(Math.min(high, low));
    }
  }
  if (indices.length < period) return null;
  const upper: Array<number | null> = new Array(indices.length).fill(null);
  const lower: Array<number | null> = new Array(indices.length).fill(null);
  const middle: Array<number | null> = new Array(indices.length).fill(null);
  for (let index = period - 1; index < indices.length; index += 1) {
    const top = Math.max(...highValues.slice(index - period + 1, index + 1));
    const bottom = Math.min(...lowValues.slice(index - period + 1, index + 1));
    upper[index] = top;
    lower[index] = bottom;
    middle[index] = (top + bottom) / 2;
  }
  return {
    upper: expand(length, indices, upper),
    middle: expand(length, indices, middle),
    lower: expand(length, indices, lower),
  };
}

/**
 * Volume-weighted average price, cumulative from the start of the range: the average a trader
 * actually paid so far. Buckets with no volume or no price carry nothing.
 */
export function vwap(prices: Series, volumes: Series): Line | null {
  const length = prices.length;
  const out: Line = new Array(length).fill(null);
  let weighted = 0;
  let total = 0;
  let traded = 0;
  for (let index = 0; index < length; index += 1) {
    const price = prices[index];
    const volume = volumes[index];
    if (isNumber(price) && isNumber(volume) && volume > 0) {
      weighted += price * volume;
      total += volume;
      traded += 1;
      out[index] = weighted / total;
    }
  }
  return traded < VWAP_MIN_POINTS ? null : out;
}

/** Relative strength index, Wilder's smoothing. 0–100. */
export function rsi(values: Series, period = RSI_PERIOD): Line | null {
  const { indices, values: compactValues } = compact(values);
  if (compactValues.length < period + 1) return null;
  const out: Array<number | null> = new Array(compactValues.length).fill(null);
  let gain = 0;
  let loss = 0;
  for (let index = 1; index <= period; index += 1) {
    const change = compactValues[index] - compactValues[index - 1];
    if (change >= 0) gain += change;
    else loss -= change;
  }
  gain /= period;
  loss /= period;
  const toRsi = (up: number, down: number) => (down === 0 ? (up === 0 ? 50 : 100) : 100 - 100 / (1 + up / down));
  out[period] = toRsi(gain, loss);
  for (let index = period + 1; index < compactValues.length; index += 1) {
    const change = compactValues[index] - compactValues[index - 1];
    gain = (gain * (period - 1) + Math.max(change, 0)) / period;
    loss = (loss * (period - 1) + Math.max(-change, 0)) / period;
    out[index] = toRsi(gain, loss);
  }
  return expand(values.length, indices, out);
}

export interface MacdLines {
  macd: Line;
  signal: Line;
  histogram: Line;
}

/** MACD: fast EMA − slow EMA, its signal EMA, and the gap between them. */
export function macd(
  values: Series,
  fast = MACD_FAST,
  slow = MACD_SLOW,
  signalPeriod = MACD_SIGNAL,
): MacdLines | null {
  const { indices, values: compactValues } = compact(values);
  if (compactValues.length < slow + signalPeriod - 1) return null;
  const fastLine = emaCompact(compactValues, fast);
  const slowLine = emaCompact(compactValues, slow);
  const macdLine: Array<number | null> = compactValues.map((_, index) =>
    fastLine[index] !== null && slowLine[index] !== null ? (fastLine[index] as number) - (slowLine[index] as number) : null,
  );
  const firstMacd = slow - 1;
  const signalTail = emaCompact(macdLine.slice(firstMacd) as number[], signalPeriod);
  const signalLine: Array<number | null> = [...new Array(firstMacd).fill(null), ...signalTail];
  const histogram = macdLine.map((value, index) =>
    value !== null && signalLine[index] !== null ? value - (signalLine[index] as number) : null,
  );
  return {
    macd: expand(values.length, indices, macdLine),
    signal: expand(values.length, indices, signalLine),
    histogram: expand(values.length, indices, histogram),
  };
}

/**
 * Spread between the cheapest sell and the top buy, as a percentage of the sell: how tight the
 * market is. A bucket counts only when it has both and the buy sits at or under the sell.
 */
export function spreadPercent(sells: Series, buys: Series): Line | null {
  const length = Math.max(sells.length, buys.length);
  const out: Line = new Array(length).fill(null);
  let count = 0;
  for (let index = 0; index < length; index += 1) {
    const sell = sells[index];
    const buy = buys[index];
    if (isNumber(sell) && isNumber(buy) && sell > 0 && buy <= sell) {
      out[index] = ((sell - buy) / sell) * 100;
      count += 1;
    }
  }
  return count < SPREAD_MIN_POINTS ? null : out;
}

/**
 * Average volume over the last `period` buckets. Unlike prices, a quiet bucket is a real zero, so
 * every bucket counts.
 */
export function volumeAverage(volumes: Series, period = VOLUME_AVERAGE_PERIOD): Line | null {
  const filled = volumes.map((value) => (isNumber(value) ? Math.max(0, value) : 0));
  if (filled.length < period) return null;
  return smaCompact(filled, period);
}
