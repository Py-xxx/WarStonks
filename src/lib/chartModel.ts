/**
 * Market › Charts model (redesign 2026-12): everything the chart page derives from the analytics
 * points, kept out of the components so it can be tested. Pure.
 *
 * Indicator maths is in `chartIndicators.ts`; the saved toggles in `chartSettings.ts`.
 */
import type { AnalyticsChartPoint } from '../types';
import {
  REQUIRED_POINTS,
  bollinger,
  countPoints,
  donchian,
  ema,
  EMA_FAST,
  EMA_SLOW,
  latest,
  macd,
  rsi,
  spreadPercent,
  volumeAverage,
  vwap,
  type BandLines,
  type IndicatorKey,
  type Line,
  type MacdLines,
} from './chartIndicators.ts';

export interface ChartBucket {
  /** Bucket start, epoch ms. */
  t: number;
  open: number | null;
  close: number | null;
  low: number | null;
  high: number | null;
  lowest: number | null;
  median: number | null;
  average: number | null;
  weighted: number | null;
  sma: number | null;
  topBuy: number | null;
  fairLow: number | null;
  fairHigh: number | null;
  entryZone: number | null;
  exitZone: number | null;
  volume: number;
}

export function toBuckets(points: ReadonlyArray<AnalyticsChartPoint>): ChartBucket[] {
  const out: ChartBucket[] = [];
  for (const point of points) {
    const t = Date.parse(point.bucketAt);
    if (Number.isNaN(t)) continue;
    out.push({
      t,
      open: point.openPrice,
      close: point.closedPrice,
      low: point.lowPrice,
      high: point.highPrice,
      lowest: point.lowestSell,
      median: point.medianSell,
      average: point.averagePrice,
      weighted: point.weightedAvg,
      sma: point.movingAvg,
      topBuy: point.highestBuy,
      fairLow: point.fairValueLow,
      fairHigh: point.fairValueHigh,
      entryZone: point.entryZone,
      exitZone: point.exitZone,
      volume: Number.isFinite(point.volume) ? point.volume : 0,
    });
  }
  return out.sort((left, right) => left.t - right.t);
}

/** The price indicators read: the volume-weighted median of closed trades, else the cheapest. */
export function indicatorSource(bucket: ChartBucket): number | null {
  return bucket.median ?? bucket.lowest;
}

/** One indicator for the chart: its lines over the visible range, or why it has none. */
export interface IndicatorResult<T> {
  value: T | null;
  /** Traded buckets it had, warm-up included, and the number it needs. */
  have: number;
  need: number;
}

export interface ChartIndicators {
  emaFast: IndicatorResult<Line>;
  emaSlow: IndicatorResult<Line>;
  bollinger: IndicatorResult<BandLines>;
  donchian: IndicatorResult<BandLines>;
  vwap: IndicatorResult<Line>;
  rsi: IndicatorResult<Line>;
  macd: IndicatorResult<MacdLines>;
  spread: IndicatorResult<Line>;
  volumeAverage: IndicatorResult<Line>;
}

function trimLine(line: Line | null, skip: number): Line | null {
  if (!line) return null;
  const visible = line.slice(skip);
  return visible.some((value) => value !== null) ? visible : null;
}

function trimBands(bands: BandLines | null, skip: number): BandLines | null {
  if (!bands) return null;
  const upper = trimLine(bands.upper, skip);
  const middle = trimLine(bands.middle, skip);
  const lower = trimLine(bands.lower, skip);
  return upper && middle && lower ? { upper, middle, lower } : null;
}

/**
 * Every indicator over `warmup + visible`, cut back to the visible buckets. The warm-up buckets
 * sit before the range (from statistics already cached), so a 20-bucket indicator can draw from
 * the left edge instead of starting 19 buckets late. Without warm-up it starts late; it is never
 * back-filled.
 *
 * VWAP is the exception: it is "the average paid over this range", so it starts at the range.
 */
export function computeIndicators(warmup: ChartBucket[], visible: ChartBucket[]): ChartIndicators {
  const all = [...warmup, ...visible];
  const skip = warmup.length;
  const source = all.map(indicatorSource);
  const have = countPoints(source);
  const result = <T,>(key: IndicatorKey, value: T | null, count = have): IndicatorResult<T> => ({
    value,
    have: count,
    need: REQUIRED_POINTS[key],
  });
  const highs = all.map((bucket) => bucket.high ?? bucket.lowest);
  const lows = all.map((bucket) => bucket.low ?? bucket.lowest);
  const macdLines = macd(source);
  const visibleSource = visible.map(indicatorSource);
  const sells = all.map((bucket) => bucket.lowest);
  const buys = all.map((bucket) => bucket.topBuy);

  return {
    emaFast: result('emaFast', trimLine(ema(source, EMA_FAST), skip)),
    emaSlow: result('emaSlow', trimLine(ema(source, EMA_SLOW), skip)),
    bollinger: result('bollinger', trimBands(bollinger(source), skip)),
    donchian: result('donchian', trimBands(donchian(highs, lows), skip)),
    vwap: result(
      'vwap',
      vwap(visibleSource, visible.map((bucket) => bucket.volume)),
      countPoints(visibleSource),
    ),
    rsi: result('rsi', trimLine(rsi(source), skip)),
    macd: result(
      'macd',
      macdLines
        ? (() => {
            const lines = {
              macd: trimLine(macdLines.macd, skip),
              signal: trimLine(macdLines.signal, skip),
              histogram: trimLine(macdLines.histogram, skip),
            };
            return lines.macd && lines.signal && lines.histogram
              ? (lines as MacdLines)
              : null;
          })()
        : null,
    ),
    spread: result(
      'spread',
      trimLine(spreadPercent(sells, buys), skip),
      all.filter((bucket) => bucket.lowest !== null && bucket.topBuy !== null).length,
    ),
    volumeAverage: result(
      'volumeAverage',
      trimLine(volumeAverage(all.map((bucket) => bucket.volume)), skip),
      all.length,
    ),
  };
}

// ---------------------------------------------------------------------------------------------
// Range summary strip

export type VolatilityBand = 'low' | 'medium' | 'high';

export interface RangeStability {
  /** 10–100, higher is steadier. */
  stability: number;
  /** Standard deviation of bucket-to-bucket moves, in percent. */
  volatility: number;
  /** 0–95, higher is noisier. */
  noise: number;
  band: VolatilityBand;
}

/** Same formula as the backend's `compute_stability`, over the visible range. */
export function rangeStability(values: ReadonlyArray<number | null>): RangeStability | null {
  const series = values.filter((value): value is number => value !== null && value > 0);
  if (series.length < 3) return null;
  const returns: number[] = [];
  for (let index = 1; index < series.length; index += 1) {
    returns.push((series[index] - series[index - 1]) / series[index - 1]);
  }
  const mean = returns.reduce((sum, value) => sum + value, 0) / returns.length;
  const variance = returns.reduce((sum, value) => sum + (value - mean) ** 2, 0) / returns.length;
  const volatility = Math.sqrt(variance) * 100;
  return {
    stability: Math.min(100, Math.max(10, 100 - volatility * 8)),
    volatility,
    noise: 100 - Math.min(100, Math.max(5, 100 - volatility * 10)),
    band: volatilityBand(volatility),
  };
}

export function volatilityBand(volatility: number): VolatilityBand {
  if (volatility < 2.5) return 'low';
  if (volatility < 6) return 'medium';
  return 'high';
}

export interface RangeSummary {
  /** Percent from the first to the last traded bucket. */
  changePct: number | null;
  high: { value: number; t: number } | null;
  low: { value: number; t: number } | null;
  /** Where `now` sits between low (0) and high (100). */
  nowInRange: number | null;
  trades: number;
  stability: RangeStability | null;
}

/** The strip above the chart. Prices are the cheapest sell, the line the chart leads with. */
export function summarizeRange(buckets: ChartBucket[], now: number | null): RangeSummary {
  const priced = buckets.filter((bucket) => (bucket.lowest ?? bucket.median) !== null);
  const price = (bucket: ChartBucket) => (bucket.lowest ?? bucket.median) as number;
  let high: RangeSummary['high'] = null;
  let low: RangeSummary['low'] = null;
  for (const bucket of priced) {
    const value = price(bucket);
    if (!high || value > high.value) high = { value, t: bucket.t };
    if (!low || value < low.value) low = { value, t: bucket.t };
  }
  const first = priced[0] ? price(priced[0]) : null;
  const last = priced.length ? price(priced[priced.length - 1]) : null;
  const reference = now ?? last;
  return {
    changePct: first !== null && last !== null && priced.length > 1 && first > 0 ? ((last - first) / first) * 100 : null,
    high,
    low,
    nowInRange:
      high && low && reference !== null && high.value > low.value
        ? Math.min(100, Math.max(0, ((reference - low.value) / (high.value - low.value)) * 100))
        : null,
    trades: buckets.reduce((sum, bucket) => sum + bucket.volume, 0),
    stability: rangeStability(buckets.map((bucket) => bucket.lowest ?? bucket.median)),
  };
}

/**
 * The bucket where the last of an indicator's lines begins, when that is past the first bucket: the
 * indicator needs history the range does not have, so it starts late. Null when every line starts
 * at the first bucket or nothing is drawn.
 */
export function lateStart(lines: Array<ReadonlyArray<number | null> | null | undefined>): number | null {
  let start = -1;
  for (const line of lines) {
    if (!line) continue;
    const first = line.findIndex((value) => value !== null && Number.isFinite(value));
    if (first > start) start = first;
  }
  return start > 0 ? start : null;
}

/**
 * The bucket where the first of an indicator's lines begins: with `lateStart`, it tells a study
 * that is partly drawn in a zoom (MACD before its signal line) from one that is not drawn at all.
 * Null when nothing is drawn.
 */
export function earliestStart(lines: Array<ReadonlyArray<number | null> | null | undefined>): number | null {
  let start: number | null = null;
  for (const line of lines) {
    if (!line) continue;
    const first = line.findIndex((value) => value !== null && Number.isFinite(value));
    if (first >= 0 && (start === null || first < start)) start = first;
  }
  return start;
}

// ---------------------------------------------------------------------------------------------
// Scales

/**
 * Round tick values covering [min, max], about `target` of them. Prices are whole platinum, so the
 * step is whole too (1, 2, 5, 10, 20…): a 2.5 step would print 62.5 as "63" and look uneven.
 */
export function niceTicks(min: number, max: number, target = 6): number[] {
  if (!Number.isFinite(min) || !Number.isFinite(max)) return [];
  if (max <= min) return [Math.round(min)];
  const rough = Math.max(1, (max - min) / Math.max(1, target));
  const magnitude = 10 ** Math.floor(Math.log10(rough));
  const step = [1, 2, 5, 10].map((factor) => factor * magnitude).find((value) => value >= rough) ?? magnitude * 10;
  const ticks: number[] = [];
  for (let value = Math.ceil(min / step) * step; value <= max + step * 1e-9; value += step) {
    ticks.push(Math.round(value * 1e6) / 1e6);
  }
  return ticks;
}

/** The price pane's domain: every drawn value plus a little air, never thinner than 4 pt. */
export function priceDomain(values: Iterable<number | null | undefined>): { min: number; max: number } | null {
  let min = Infinity;
  let max = -Infinity;
  for (const value of values) {
    if (typeof value !== 'number' || !Number.isFinite(value)) continue;
    min = Math.min(min, value);
    max = Math.max(max, value);
  }
  if (min === Infinity) return null;
  const span = Math.max(max - min, 4);
  const pad = span * 0.08;
  const mid = (max + min) / 2;
  return { min: Math.max(0, Math.min(min, mid - span / 2) - pad), max: Math.max(max, mid + span / 2) + pad };
}

/** Index of the bucket nearest `t`. */
export function nearestBucket(buckets: ChartBucket[], t: number): number | null {
  if (buckets.length === 0) return null;
  let best = 0;
  for (let index = 1; index < buckets.length; index += 1) {
    if (Math.abs(buckets[index].t - t) < Math.abs(buckets[best].t - t)) best = index;
  }
  return best;
}

/**
 * How a line crosses gaps: solid runs over consecutive traded buckets, a dashed bridge from one
 * run to the next, and a dot where a run is a single bucket. Nothing is drawn as if traded.
 */
export interface LineRuns {
  runs: number[][];
  bridges: Array<[number, number]>;
  dots: number[];
}

export function lineRuns(values: ReadonlyArray<number | null | undefined>): LineRuns {
  const runs: number[][] = [];
  let current: number[] = [];
  values.forEach((value, index) => {
    if (typeof value === 'number' && Number.isFinite(value)) {
      current.push(index);
    } else if (current.length) {
      runs.push(current);
      current = [];
    }
  });
  if (current.length) runs.push(current);
  const bridges: Array<[number, number]> = [];
  for (let index = 1; index < runs.length; index += 1) {
    bridges.push([runs[index - 1][runs[index - 1].length - 1], runs[index][0]]);
  }
  return { runs, bridges, dots: runs.filter((run) => run.length === 1).map((run) => run[0]) };
}

// ---------------------------------------------------------------------------------------------
// Levels: the chart's right axis

export type LevelKey = 'fairHigh' | 'sellAt' | 'listing' | 'cheapest' | 'buyAt' | 'fairLow' | 'watch';

export interface LevelInput {
  key: LevelKey;
  price: number;
}

export interface LaidOutLevel {
  /**
   * Levels at the same whole price share one row ("Sell at · your listing"), in input order. Cheapest
   * now never shares: it is the live anchor row, so a target at its price gets a row of its own.
   */
  keys: LevelKey[];
  price: number;
  /** The level's true height. */
  anchorY: number;
  /** Where its label sits after close ones are fanned out. */
  labelY: number;
  /**
   * Set when the level is off the visible price domain (zoomed in): its row is pinned to the
   * ladder's top (`up`) or bottom (`down`) edge with an arrow, and it draws no line or leader.
   */
  pinned: 'up' | 'down' | null;
}

/**
 * Places each level's label at its real height, merging equal prices into one row and fanning out
 * labels closer than `rowHeight`, kept inside [top, bottom]. A leader line joins anchor to label.
 * With `bounds` (the visible price domain while zoomed), a level outside it anchors at the edge
 * it is beyond and is marked `pinned`; the nearest pinned level sits closest to the plot.
 */
export function layoutLevels(
  levels: LevelInput[],
  yOf: (price: number) => number,
  rowHeight: number,
  top: number,
  bottom: number,
  bounds?: { min: number; max: number } | null,
): LaidOutLevel[] {
  const merged: LaidOutLevel[] = [];
  for (const level of levels) {
    if (!Number.isFinite(level.price)) continue;
    const price = Math.round(level.price);
    const isAnchor = level.key === 'cheapest';
    const row = merged.find((entry) => entry.price === price && entry.keys.includes('cheapest') === isAnchor);
    if (row) {
      if (!row.keys.includes(level.key)) row.keys.push(level.key);
    } else {
      const pinned = bounds ? (price > bounds.max ? 'up' : price < bounds.min ? 'down' : null) : null;
      const y = pinned === 'up' ? top : pinned === 'down' ? bottom : yOf(price);
      merged.push({ keys: [level.key], price, anchorY: y, labelY: y, pinned });
    }
  }
  // Higher prices first, so rows pinned to one edge keep price order.
  merged.sort((left, right) => left.anchorY - right.anchorY || right.price - left.price);
  const half = rowHeight / 2;
  // Push down from the top, then pull back up from the bottom: the classic two-pass fan.
  for (let index = 0; index < merged.length; index += 1) {
    const min = index === 0 ? top + half : merged[index - 1].labelY + rowHeight;
    merged[index].labelY = Math.max(merged[index].labelY, min);
  }
  for (let index = merged.length - 1; index >= 0; index -= 1) {
    const max = index === merged.length - 1 ? bottom - half : merged[index + 1].labelY - rowHeight;
    merged[index].labelY = Math.min(merged[index].labelY, max);
  }
  return merged;
}

/**
 * Horizontal lines for the price pane: one per whole price. A marker on a level's price (your
 * listing at Sell at) draws once; the first in `lines` wins, so pass levels before markers.
 */
export function distinctLines<T extends { price: number }>(lines: T[]): T[] {
  const seen = new Set<number>();
  return lines.filter((line) => {
    if (!Number.isFinite(line.price)) return false;
    const key = Math.round(line.price);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

// ---------------------------------------------------------------------------------------------
// Markers

export interface ChartTradeInput {
  closedAt: string;
  platinum: number;
  quantity: number;
  orderType: 'buy' | 'sell';
  slug: string;
  rank: number | null;
}

export interface TradeMarker {
  t: number;
  price: number;
  side: 'buy' | 'sell';
  quantity: number;
}

/** Your trades of this item (and rank, when the item has ranks) inside [from, to], at unit price. */
export function tradeMarkers(
  trades: ReadonlyArray<ChartTradeInput>,
  slug: string,
  rank: number | null,
  from: number,
  to: number,
): TradeMarker[] {
  return trades
    .filter((trade) => trade.slug === slug && (rank === null || trade.rank === null || trade.rank === rank))
    .map((trade) => ({
      t: Date.parse(trade.closedAt),
      // The trade log stores the unit price (`trades.rs` reads it as `unit_price`).
      price: trade.platinum,
      side: trade.orderType,
      quantity: trade.quantity,
    }))
    .filter((marker) => Number.isFinite(marker.t) && marker.t >= from && marker.t <= to)
    .sort((left, right) => left.t - right.t);
}

export type ChartEventKind = 'baro' | 'primeResurgence' | 'primeAccess' | 'released' | 'vaulted' | 'other';

export interface ChartEventInput {
  kind: ChartEventKind;
  start: string;
  end: string | null;
}

export interface EventMarker {
  kind: ChartEventKind;
  /** Clamped to the range. */
  from: number;
  to: number;
  /** The real start, for the label. */
  start: number;
  /** A one-day fact (Released, Vaulted) draws as a line, not a shaded span. */
  instant: boolean;
}

/** Events overlapping [from, to], clamped to it. An event with no end is still running. */
export function eventMarkers(
  events: ReadonlyArray<ChartEventInput>,
  from: number,
  to: number,
  now: number,
): EventMarker[] {
  const out: EventMarker[] = [];
  for (const event of events) {
    const start = Date.parse(event.start);
    if (!Number.isFinite(start)) continue;
    const instant = event.kind === 'released' || event.kind === 'vaulted';
    const parsedEnd = event.end ? Date.parse(event.end) : NaN;
    const end = instant ? start : Number.isFinite(parsedEnd) ? parsedEnd : now;
    if (end < from || start > to) continue;
    out.push({ kind: event.kind, from: Math.max(start, from), to: Math.min(end, to), start, instant });
  }
  return out.sort((left, right) => left.from - right.from);
}

// ---------------------------------------------------------------------------------------------
// What the chart says

export type TrendReading = 'rising' | 'falling' | 'recovering' | 'cooling' | 'flat';

/** Same thresholds as the backend's trend summary (0.4% over 3h), plus the two turns. */
export function trendReading(slope3h: number | null, slope6h: number | null): TrendReading | null {
  if (slope3h === null && slope6h === null) return null;
  const short = slope3h ?? 0;
  const medium = slope6h ?? 0;
  if (short > 0.4) return medium >= 0 ? 'rising' : 'recovering';
  if (short < -0.4) return medium <= 0 ? 'falling' : 'cooling';
  return 'flat';
}

export interface CrossReading {
  /** Fast over slow (`up`), under (`down`), with the last crossing in range if any. */
  side: 'up' | 'down';
  gap: number;
  crossedAt: number | null;
}

export function emaCross(fast: Line | null, slow: Line | null, buckets: ChartBucket[]): CrossReading | null {
  if (!fast || !slow) return null;
  let lastSide: 'up' | 'down' | null = null;
  let crossedAt: number | null = null;
  let gap = 0;
  for (let index = 0; index < Math.min(fast.length, slow.length); index += 1) {
    const f = fast[index];
    const s = slow[index];
    if (f === null || s === null) continue;
    const side = f >= s ? 'up' : 'down';
    if (lastSide && side !== lastSide) crossedAt = buckets[index]?.t ?? null;
    lastSide = side;
    gap = f - s;
  }
  return lastSide ? { side: lastSide, gap, crossedAt } : null;
}

export interface ReversalReading {
  direction: 'up' | 'down';
  t: number;
}

/**
 * The last turn in the line: a bucket lower (or higher) than the two traded buckets either side
 * of it. Two each side keeps one noisy bucket from counting as a reversal.
 */
export function lastReversal(values: ReadonlyArray<number | null>, buckets: ChartBucket[]): ReversalReading | null {
  const points = values
    .map((value, index) => ({ value, index }))
    .filter((point): point is { value: number; index: number } => point.value !== null);
  for (let index = points.length - 3; index >= 2; index -= 1) {
    const value = points[index].value;
    const around = [points[index - 2], points[index - 1], points[index + 1], points[index + 2]].map((point) => point.value);
    if (around.every((other) => other > value)) return { direction: 'up', t: buckets[points[index].index].t };
    if (around.every((other) => other < value)) return { direction: 'down', t: buckets[points[index].index].t };
  }
  return null;
}

export type SignalKey =
  | 'higherLows'
  | 'lowerHighs'
  | 'aboveVwap'
  | 'belowVwap'
  | 'rsiRising'
  | 'rsiFalling'
  | 'overbought'
  | 'oversold'
  | 'volumeAboveAverage'
  | 'volumeUnderAverage';

export interface SignalChip {
  key: SignalKey;
  tone: 'positive' | 'negative' | 'warning' | 'neutral';
}

/** The chips under the trend reading, each read straight off a line on the chart. */
export function chartSignals(buckets: ChartBucket[], indicators: ChartIndicators): SignalChip[] {
  const chips: SignalChip[] = [];
  const source = buckets.map(indicatorSource).filter((value): value is number => value !== null);
  if (source.length >= 9) {
    const third = Math.floor(source.length / 3);
    const middle = source.slice(third, third * 2);
    const recent = source.slice(third * 2);
    if (Math.min(...recent) > Math.min(...middle)) chips.push({ key: 'higherLows', tone: 'positive' });
    else if (Math.max(...recent) < Math.max(...middle)) chips.push({ key: 'lowerHighs', tone: 'negative' });
  }
  const price = latest(buckets.map(indicatorSource));
  const average = indicators.vwap.value ? latest(indicators.vwap.value) : null;
  if (price !== null && average !== null && Math.round(price) !== Math.round(average)) {
    chips.push(price > average ? { key: 'aboveVwap', tone: 'positive' } : { key: 'belowVwap', tone: 'negative' });
  }
  const rsiLine = indicators.rsi.value?.filter((value): value is number => value !== null) ?? [];
  if (rsiLine.length >= 4) {
    const now = rsiLine[rsiLine.length - 1];
    if (now >= 70) chips.push({ key: 'overbought', tone: 'warning' });
    else if (now <= 30) chips.push({ key: 'oversold', tone: 'warning' });
    else if (now > rsiLine[rsiLine.length - 4]) chips.push({ key: 'rsiRising', tone: 'positive' });
    else if (now < rsiLine[rsiLine.length - 4]) chips.push({ key: 'rsiFalling', tone: 'negative' });
  }
  const volumeNow = buckets.length ? buckets[buckets.length - 1].volume : null;
  const volumeAvg = indicators.volumeAverage.value ? latest(indicators.volumeAverage.value) : null;
  if (volumeNow !== null && volumeAvg !== null && volumeAvg > 0) {
    chips.push({ key: volumeNow >= volumeAvg ? 'volumeAboveAverage' : 'volumeUnderAverage', tone: 'neutral' });
  }
  return chips;
}

// ---------------------------------------------------------------------------------------------
// Order book over time

export interface SpreadStats {
  now: { points: number; pct: number } | null;
  median: number | null;
  tightest: { points: number; t: number } | null;
}

export function spreadStats(buckets: ChartBucket[]): SpreadStats {
  const spreads = buckets
    .filter((bucket) => bucket.lowest !== null && bucket.topBuy !== null && (bucket.topBuy as number) <= (bucket.lowest as number))
    .map((bucket) => ({ points: (bucket.lowest as number) - (bucket.topBuy as number), sell: bucket.lowest as number, t: bucket.t }));
  if (spreads.length === 0) return { now: null, median: null, tightest: null };
  const sorted = [...spreads].sort((left, right) => left.points - right.points);
  const middle = Math.floor(sorted.length / 2);
  const median = sorted.length % 2 ? sorted[middle].points : (sorted[middle - 1].points + sorted[middle].points) / 2;
  const last = spreads[spreads.length - 1];
  return {
    now: { points: last.points, pct: last.sell > 0 ? (last.points / last.sell) * 100 : 0 },
    median,
    tightest: { points: sorted[0].points, t: sorted[0].t },
  };
}
