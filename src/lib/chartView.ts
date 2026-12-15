/**
 * Market › Charts' view maths (2026-12): how tall each pane is, and which span of the range is in
 * view after a drag to zoom. Pure, node:test covered; `PriceChart` only draws what this returns.
 *
 * **Zoom is view only.** Indicators stay computed on the whole range, so a line does not restart
 * when you zoom; the summary strip keeps describing the whole range. A zoom is held as times, not
 * indices, so a refresh that adds or drops a bucket does not shift what you are looking at.
 */
import { clampChartHeight, type ChartHeightKey, type ChartPaneKey } from './chartSettings.ts';

/** Default heights, px: a wide card (≥ 1060 px) and a narrow one. Lower panes were 74 / 60. */
export const DEFAULT_HEIGHTS = {
  wide: { price: 300, pane: 104 },
  narrow: { price: 236, pane: 88 },
} as const;

/** The time axis under the last pane. */
export const X_AXIS_HEIGHT = 22;
/** Arrow keys on a focused edge move it this far; with Shift, four times as far. */
export const HEIGHT_STEP = 8;
/** A drag narrower than this many buckets is widened to it, around its middle. */
export const MIN_ZOOM_BUCKETS = 6;

export interface PaneBox {
  key: ChartPaneKey;
  top: number;
  height: number;
}

export interface ChartLayout {
  price: number;
  panes: PaneBox[];
  /** Price pane, lower panes and the time axis. */
  total: number;
}

export function defaultHeight(key: ChartHeightKey, wide: boolean): number {
  const base = wide ? DEFAULT_HEIGHTS.wide : DEFAULT_HEIGHTS.narrow;
  return key === 'price' ? base.price : base.pane;
}

/** Stacks the price pane and the lower panes, each at the height you dragged it to or its default. */
export function chartLayout(
  wide: boolean,
  panes: ReadonlyArray<ChartPaneKey>,
  heights: Partial<Record<ChartHeightKey, number>>,
): ChartLayout {
  const heightOf = (key: ChartHeightKey) => {
    const saved = heights[key];
    return saved === undefined ? defaultHeight(key, wide) : clampChartHeight(key, saved);
  };
  const price = heightOf('price');
  let top = price;
  const boxes = panes.map((key) => {
    const box = { key, top, height: heightOf(key) };
    top += box.height;
    return box;
  });
  return { price, panes: boxes, total: top + X_AXIS_HEIGHT };
}

/** The height after an arrow key on a focused edge: up shrinks the pane above it, down grows it. */
export function nudgeHeight(key: ChartHeightKey, current: number, direction: 'up' | 'down', large: boolean): number {
  const step = HEIGHT_STEP * (large ? 4 : 1);
  return clampChartHeight(key, current + (direction === 'down' ? step : -step));
}

// ---------------------------------------------------------------------------------------------
// Zoom

/**
 * Where a study whose lines all begin by bucket `index` (the first of them at `first`) stands against
 * the view `from`–`to`: complete from the view's first bucket (`onTime`), completing inside it
 * (`late`, "starts 20 h in"), or completing after its last bucket. Then it is either not drawn at
 * all (`afterView`, "not in view": zoomed in before it begins, "starts 27 h in" would count past
 * the span's end) or partly drawn (`partial`, say nothing: MACD's line shows, its signal does not).
 */
export function lateStartIn(
  index: number,
  from: number,
  to: number,
  first: number = index,
): 'onTime' | 'late' | 'afterView' | 'partial' {
  if (index <= from) return 'onTime';
  if (index <= to) return 'late';
  return first > to ? 'afterView' : 'partial';
}

/** The span in view, as the times of its first and last bucket. */
export interface ChartZoom {
  fromT: number;
  toT: number;
}

/**
 * The zoom a drag from bucket `a` to bucket `b` (either order) asks for. A span under
 * `MIN_ZOOM_BUCKETS` is widened around its middle, kept inside the range. Null when the range is
 * too short to zoom into, or the span would be the whole range anyway.
 */
export function zoomFromDrag(times: ReadonlyArray<number>, a: number, b: number): ChartZoom | null {
  const count = times.length;
  if (count <= MIN_ZOOM_BUCKETS) return null;
  let from = Math.max(0, Math.min(a, b));
  let to = Math.min(count - 1, Math.max(a, b));
  if (to - from + 1 < MIN_ZOOM_BUCKETS) {
    const middle = (from + to) / 2;
    from = Math.round(middle - (MIN_ZOOM_BUCKETS - 1) / 2);
    from = Math.max(0, Math.min(from, count - MIN_ZOOM_BUCKETS));
    to = from + MIN_ZOOM_BUCKETS - 1;
  }
  if (from === 0 && to === count - 1) return null;
  return { fromT: times[from], toT: times[to] };
}

/**
 * The bucket indices a zoom covers in today's buckets: the first at or after `fromT` to the last
 * at or before `toT`. Null (show the whole range) when there is no zoom or fewer than two buckets
 * remain inside it.
 */
export function zoomIndices(times: ReadonlyArray<number>, zoom: ChartZoom | null): { from: number; to: number } | null {
  if (!zoom) return null;
  const from = times.findIndex((time) => time >= zoom.fromT);
  let to = -1;
  for (let index = times.length - 1; index >= 0; index -= 1) {
    if (times[index] <= zoom.toT) {
      to = index;
      break;
    }
  }
  if (from < 0 || to < 0 || to - from < 1) return null;
  if (from === 0 && to === times.length - 1) return null;
  return { from, to };
}

/** Where a price sits against the visible domain: inside it, or off its top or bottom edge. */
export function pinOf(price: number, domain: { min: number; max: number }): 'up' | 'down' | null {
  if (price > domain.max) return 'up';
  if (price < domain.min) return 'down';
  return null;
}

// ---------------------------------------------------------------------------------------------
// Highlights (the chart guide, 2026-12-13)

/**
 * A stretch or a point the chart guide points at, drawn by `PriceChart` in white (on this chart
 * violet means you and amber an event). Indices are into the buckets in range.
 */
export type ChartHighlight =
  | {
      kind: 'span';
      from: number;
      to: number;
      label: string | null;
      /** Where the label sits: over the price pane's top, or just above the time axis. */
      labelAt: 'top' | 'bottom';
    }
  | {
      kind: 'point';
      index: number;
      /** The price the ring sits on. */
      value: number;
      label: string | null;
    };
