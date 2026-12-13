/**
 * The chart guide's sample history (design 2026-12-13, `.claude/design/chart-guide-2026-12.md`).
 * Made-up prices, shaped so each step's idea shows on the chart: a climb with RSI over 70, a fall
 * where EMA 9 crosses under 21, a long squeeze with a thin stretch where the spread widens, then a
 * breakout on tall volume. Pure and deterministic: the same buckets on every call.
 *
 * `chartGuideData.test.ts` runs the app's own indicator maths (`computeIndicators`) over this and
 * checks every claim the guide's text makes, so a change to the maths or to this shape fails a test
 * instead of leaving the guide describing a chart that no longer looks that way.
 */
import type { ChartBucket } from './chartModel.ts';

/** Warm-up buckets before the range, so every indicator draws from the left edge. */
export const GUIDE_WARMUP = 34;
/** Buckets in the range. */
export const GUIDE_BUCKETS = 72;
export const GUIDE_BUCKET_MS = 6 * 3_600_000;
/** The first bucket in the range: 25 Nov 2026, 00:00 UTC. */
export const GUIDE_START = Date.UTC(2026, 10, 25);

function noise(index: number, scale = 1, seed = 0): number {
  return scale * (Math.sin(index * 12.9898 + seed) * 0.6 + Math.sin(index * 4.1414 + seed * 2.3) * 0.4);
}

/** Median sell at range index `v` (negative in the warm-up). */
function medianAt(v: number): number {
  if (v < 0) return 45 + (v + GUIDE_WARMUP) * 0.03 + noise(v, 0.5);
  if (v < 8) return 46 + noise(v, 0.5, 1);
  if (v < 20) return 46 + 14 * ((v - 8) / 12) ** 1.4 + noise(v, 0.4, 2);
  if (v < 32) return 60 - 9 * ((v - 20) / 12) + noise(v, 0.6, 3);
  if (v < 52) return 51 + noise(v, 0.3, 4);
  if (v < 56) return [54, 58, 60.5, 61][v - 52];
  return 60.5 + noise(v, 0.8, 5);
}

function volumeAt(v: number): number {
  if (v >= 52 && v < 56) return [46, 38, 29, 21][v - 52];
  if (v >= 38 && v <= 46) return 3 + Math.trunc(Math.abs(noise(v, 1.2, 7)));
  let base = 11 + noise(v, 3, 6);
  if (v >= 10 && v < 20) base += 6;
  return Math.max(2, Math.round(base));
}

/** Top buy sits this share under the cheapest sell. */
function spreadAt(v: number): number {
  if (v >= 38 && v <= 46) return 0.19 + noise(v, 0.02, 8);
  if (v >= 52) return 0.05 + noise(v, 0.01, 9);
  return 0.075 + noise(v, 0.012, 10);
}

export interface GuideSample {
  warmup: ChartBucket[];
  visible: ChartBucket[];
}

/** The main sample: 34 warm-up buckets and 72 in range, 6 h each. */
export function guideSample(): GuideSample {
  const rows: ChartBucket[] = [];
  let previous: number | null = null;
  for (let index = 0; index < GUIDE_WARMUP + GUIDE_BUCKETS; index += 1) {
    const v = index - GUIDE_WARMUP;
    const median = Math.round(medianAt(v) * 2) / 2;
    const lowest = Math.round(median - 1.5 - Math.abs(noise(v, 0.6, 11)));
    const topBuy = Math.round(lowest * (1 - spreadAt(v)));
    let high = median + 1.5 + Math.abs(noise(v, 0.8, 12));
    if (v >= 52 && v < 56) high += 1.5;
    const low = lowest - 0.5 - Math.abs(noise(v, 0.5, 13));
    rows.push({
      t: GUIDE_START + v * GUIDE_BUCKET_MS,
      open: previous ?? median,
      close: median,
      low,
      high,
      lowest,
      median,
      average: median + noise(v, 0.4, 14),
      weighted: median - 0.3 + noise(v, 0.3, 15),
      // On the sample only, SMA is exactly the 9-point average of the median, so "the average of
      // the last 9" is true on the moving-average step. On real items it is Warframe.Market's own.
      sma: null,
      topBuy,
      fairLow: median - 3,
      fairHigh: median + 3,
      entryZone: null,
      exitZone: null,
      volume: volumeAt(v),
    });
    previous = median;
  }
  rows.forEach((row, index) => {
    if (index < 8) return;
    let sum = 0;
    for (let back = index - 8; back <= index; back += 1) sum += rows[back].median as number;
    row.sma = sum / 9;
  });
  return { warmup: rows.slice(0, GUIDE_WARMUP), visible: rows.slice(GUIDE_WARMUP) };
}

/** The ladder's levels, shaped like `PriceChart`'s `ChartLevels`. */
export interface GuideLevels {
  buyAt: number | null;
  sellAt: number | null;
  fairHigh: number | null;
  fairLow: number | null;
  cheapest: number | null;
  listing: number | null;
  watch: number | null;
}

/** The levels ladder for the sample: Cheapest now always; the rest on the levels step only. */
export function guideLevels(sample: GuideSample, all: boolean): GuideLevels {
  const last = sample.visible[sample.visible.length - 1];
  const cheapest = last.lowest;
  return {
    cheapest,
    buyAt: all && cheapest !== null ? cheapest - 3 : null,
    sellAt: all && cheapest !== null ? cheapest + 4 : null,
    fairLow: all ? last.fairLow : null,
    fairHigh: all ? last.fairHigh : null,
    listing: null,
    watch: null,
  };
}

/** The thin sample trades busily for this many range buckets, then thins out. */
export const GUIDE_THIN_BUSY = 14;
/** On the thin stretch, one copy sells every this many buckets. */
export const GUIDE_THIN_EVERY = 6;

/**
 * The item for "When not to trust them". It trades busily through the warm-up and the first
 * `GUIDE_THIN_BUSY` buckets, then dries up: always listed, but one copy sells every
 * `GUIDE_THIN_EVERY` buckets, and the price only moves when one does. Volume shares one scale, so
 * the thin stretch's bars really look tiny next to the busy ones; RSI sits still between sales and
 * jumps 10 to 40 points on each one, across 70 and 30.
 */
export function guideThinSample(): GuideSample {
  // Two sales up, two down: with nothing in between, each one moves RSI a long way.
  const moves = [8, 7, -9, -8];
  const rows: ChartBucket[] = [];
  let level = 40;
  let sales = 0;
  for (let index = 0; index < GUIDE_WARMUP + GUIDE_BUCKETS; index += 1) {
    const v = index - GUIDE_WARMUP;
    const busy = v < GUIDE_THIN_BUSY;
    const sold = busy || (v - GUIDE_THIN_BUSY) % GUIDE_THIN_EVERY === GUIDE_THIN_EVERY - 1;
    if (busy) {
      level = Math.round(40 + noise(v, 1.2, 9));
    } else if (sold) {
      level += moves[sales % moves.length];
      sales += 1;
    }
    rows.push({
      t: GUIDE_START + v * GUIDE_BUCKET_MS,
      open: null,
      close: null,
      low: null,
      high: null,
      lowest: level,
      median: sold ? level : null,
      average: null,
      weighted: null,
      sma: null,
      topBuy: null,
      fairLow: null,
      fairHigh: null,
      entryZone: null,
      exitZone: null,
      volume: busy ? Math.max(6, Math.round(11 + noise(v, 3, 6))) : sold ? 1 : 0,
    });
  }
  return { warmup: rows.slice(0, GUIDE_WARMUP), visible: rows.slice(GUIDE_WARMUP) };
}
