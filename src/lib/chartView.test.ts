import test from 'node:test';
import assert from 'node:assert/strict';
import {
  DEFAULT_HEIGHTS,
  MIN_ZOOM_BUCKETS,
  X_AXIS_HEIGHT,
  chartLayout,
  lateStartIn,
  nudgeHeight,
  pinOf,
  zoomFromDrag,
  zoomIndices,
} from './chartView.ts';
import { HEIGHT_LIMITS } from './chartSettings.ts';

const HOUR = 3_600_000;
const times = (count: number) => Array.from({ length: count }, (_, index) => index * HOUR);

test('layout: panes stack under the price at their defaults, taller than before', () => {
  const layout = chartLayout(true, ['macd', 'rsi'], {});
  assert.equal(layout.price, DEFAULT_HEIGHTS.wide.price);
  assert.deepEqual(layout.panes, [
    { key: 'macd', top: 300, height: 104 },
    { key: 'rsi', top: 404, height: 104 },
  ]);
  assert.equal(layout.total, 300 + 104 * 2 + X_AXIS_HEIGHT);
  const narrow = chartLayout(false, ['volume'], {});
  assert.deepEqual([narrow.price, narrow.panes[0].height], [236, 88]);
});

test('layout: a dragged height is used, clamped, and moves the panes below it', () => {
  const layout = chartLayout(true, ['volume', 'rsi'], { price: 400, volume: 9, rsi: 999 });
  assert.equal(layout.price, 400);
  assert.deepEqual(
    layout.panes.map((pane) => [pane.top, pane.height]),
    [
      [400, HEIGHT_LIMITS.pane.min],
      [400 + HEIGHT_LIMITS.pane.min, HEIGHT_LIMITS.pane.max],
    ],
  );
  // A height for a pane that is not shown changes nothing.
  assert.deepEqual(chartLayout(true, [], { macd: 200 }).total, 300 + X_AXIS_HEIGHT);
});

test('arrow keys step an edge and stop at the limits', () => {
  assert.equal(nudgeHeight('rsi', 104, 'down', false), 112);
  assert.equal(nudgeHeight('rsi', 104, 'up', true), 72);
  assert.equal(nudgeHeight('rsi', 60, 'up', true), HEIGHT_LIMITS.pane.min);
  assert.equal(nudgeHeight('price', 556, 'down', false), HEIGHT_LIMITS.price.max);
});

test('zoom: a drag becomes a span of bucket times, in either direction', () => {
  assert.deepEqual(zoomFromDrag(times(48), 30, 10), { fromT: 10 * HOUR, toT: 30 * HOUR });
  assert.deepEqual(zoomFromDrag(times(48), 10, 30), { fromT: 10 * HOUR, toT: 30 * HOUR });
});

test('zoom: a narrow drag widens to the minimum around its middle, inside the range', () => {
  const span = zoomFromDrag(times(48), 20, 21);
  assert.ok(span);
  assert.equal((span.toT - span.fromT) / HOUR + 1, MIN_ZOOM_BUCKETS);
  assert.ok(span.fromT <= 20 * HOUR && span.toT >= 21 * HOUR);
  // At the right edge it slides left rather than run off the range.
  assert.deepEqual(zoomFromDrag(times(48), 47, 47), { fromT: 42 * HOUR, toT: 47 * HOUR });
  assert.deepEqual(zoomFromDrag(times(48), 0, 0), { fromT: 0, toT: 5 * HOUR });
});

test('zoom: nothing to zoom into on a short range, or when the span is the whole range', () => {
  assert.equal(zoomFromDrag(times(MIN_ZOOM_BUCKETS), 0, 2), null);
  assert.equal(zoomFromDrag(times(30), 0, 29), null);
});

test('zoom indices follow the times, so a refresh does not shift the view', () => {
  const zoom = { fromT: 10 * HOUR, toT: 20 * HOUR };
  assert.deepEqual(zoomIndices(times(48), zoom), { from: 10, to: 20 });
  // The range moved on by two buckets: the same hours are still in view.
  const later = times(48).map((time) => time + 2 * HOUR);
  assert.deepEqual(zoomIndices(later, zoom), { from: 8, to: 18 });
  // Gone from the data: back to the whole range.
  assert.equal(zoomIndices(times(5), zoom), null);
  assert.equal(zoomIndices(times(48), null), null);
});

test('a price off the visible domain pins up or down', () => {
  const domain = { min: 48, max: 60 };
  assert.equal(pinOf(65, domain), 'up');
  assert.equal(pinOf(40, domain), 'down');
  assert.equal(pinOf(54, domain), null);
});

test('lateStartIn: on time, late inside the view, or after the view ends', () => {
  assert.equal(lateStartIn(0, 0, 47), 'onTime');
  assert.equal(lateStartIn(10, 10, 47), 'onTime');
  assert.equal(lateStartIn(20, 0, 47), 'late');
  assert.equal(lateStartIn(47, 0, 47), 'late');
  // Zoomed to buckets 5–15, a line from bucket 27 is not in the view at all.
  assert.equal(lateStartIn(27, 5, 15), 'afterView');
  // Zoomed past its start, it is drawn from the view's edge.
  assert.equal(lateStartIn(27, 30, 40), 'onTime');
  // MACD's line from bucket 12, its signal from 27: zoomed to 5–15, the line shows, so no label.
  assert.equal(lateStartIn(27, 5, 15, 12), 'partial');
  assert.equal(lateStartIn(27, 5, 15, 20), 'afterView');
});
