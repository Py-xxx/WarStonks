/**
 * Market › Charts' hero (redesign 2026-12): the price pane, up to three lower panes, your markers
 * and world events, a crosshair card, and the levels ladder as the chart's right axis.
 *
 * Drawn in real pixels at the measured width (`useElementWidth`), not a stretched viewBox, so dots
 * stay round and labels stay crisp. Every colour is a `--color-chart-*` token.
 *
 * Nothing here animates: the chart is redrawn when data arrives, never transitioned. The crosshair
 * card is the `Tooltip` primitive anchored to a virtual point at the hovered bucket, so the library
 * flips it at the edges; nothing is hand-positioned.
 *
 * Panes (2026-12): every pane's bottom edge is a `separator` you drag (or arrow-key) to resize it;
 * double-click puts it back. Heights persist in `chartSettings.heights`, outside presets.
 * Zoom: drag across the plot to view a span (`chartView.ts`). The x scale maps the span, the price
 * axis refits to what is in view, and a level off it pins to the ladder's edge with ↑ or ↓.
 * Reset zoom, Esc, or a new item, range or bucket (`viewKey`) ends it. Content is clipped to the
 * plot so the rest of the range draws nowhere.
 * Highlights (the chart guide, 2026-12-13): a white band over a stretch or a ring on a point, each
 * with an optional label pill. White, because violet means you and amber an event on this chart.
 */
import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from 'react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { SKELETON_PULSE } from '@/components/ui/skeleton';
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip';
import { useTranslation } from '../../../i18n';
import { useElementWidth } from '../../../hooks/useElementWidth';
import {
  distinctLines,
  lateStart,
  earliestStart,
  layoutLevels,
  lineRuns,
  nearestBucket,
  niceTicks,
  priceDomain,
  type ChartBucket,
  type ChartIndicators,
  type EventMarker,
  type LevelKey,
  type TradeMarker,
} from '../../../lib/chartModel';
import { latest, type Line } from '../../../lib/chartIndicators';
import { HEIGHT_LIMITS, clampChartHeight, type ChartHeightKey, type ChartPaneKey, type ChartSettings } from '../../../lib/chartSettings';
import {
  MIN_ZOOM_BUCKETS,
  X_AXIS_HEIGHT as X_AXIS,
  chartLayout,
  lateStartIn,
  nudgeHeight,
  pinOf,
  zoomFromDrag,
  zoomIndices,
  type ChartHighlight,
  type ChartZoom,
  type PaneBox,
} from '../../../lib/chartView';
import { DASH, EVENT_LABEL, LEVEL_META, LINE_META, OVERLAY_META, PANE_META } from './chartLabels';

export type ChartPhase = 'idle' | 'loading' | 'ready';

export interface ChartLevels {
  buyAt: number | null;
  sellAt: number | null;
  fairHigh: number | null;
  fairLow: number | null;
  cheapest: number | null;
  listing: number | null;
  watch: number | null;
}

/** Below this card width the ladder narrows to 176 px and drops the distance column (1280 board). */
const WIDE_CHART_MIN = 1060;
const LADDER_WIDE = 224;
const LADDER_NARROW = 176;
/** The ladder's own tick column, left of its rows. */
const LADDER_TICKS = 38;
const ROW_HEIGHT = 21;
const PRICE_TOP = 22;
/** A pointer that moves less than this between press and release clicked; it did not drag. */
const DRAG_THRESHOLD = 4;
/** A time-axis label this close to a drag's end pill gives way to it. */
const PILL_CLEARANCE = 100;

function fmt(value: number | null | undefined, digits = 0): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return '—';
  return digits ? value.toFixed(digits) : String(Math.round(value));
}

function Swatch({ color, style = 'solid' }: { color: string; style?: 'solid' | 'dashed' | 'dotted' | 'dot' | 'box' }) {
  if (style === 'dot') return <span className="mx-0.5 size-2 shrink-0 rounded-full" style={{ background: color }} aria-hidden="true" />;
  if (style === 'box') return <span className="size-2.5 shrink-0 rounded-[3px]" style={{ background: color }} aria-hidden="true" />;
  return <span className="w-3 shrink-0 border-t-2" style={{ borderColor: color, borderTopStyle: style }} aria-hidden="true" />;
}

/**
 * "starts 20 h in", after a line's name when it begins past the range's first bucket, or "not in
 * view" when a zoom ends before it begins. The tooltip says why: the indicator needs `need` buckets
 * first, and the range has no history before it (48h and 90d) or too few trades in what it has.
 */
function StartsLate({
  buckets,
  index,
  need,
  hasHistory,
  from = 0,
  to = Number.POSITIVE_INFINITY,
  firstLine,
}: {
  buckets: ChartBucket[];
  index: number;
  need: number | null;
  hasHistory: boolean;
  /** The first bucket in view: zoomed in, a line is late only if it starts after it. */
  from?: number;
  /** The last bucket in view: a study that starts after it is not in view at all. */
  to?: number;
  /** Where the study's first line begins (`earliestStart`); defaults to `index`. */
  firstLine?: number | null;
}) {
  const { t } = useTranslation();
  const where = lateStartIn(index, from, to, firstLine ?? index);
  if (where === 'onTime' || where === 'partial') return null;
  const first = buckets[from]?.t;
  const start = buckets[index]?.t;
  if (first === undefined || start === undefined) return null;
  const hours = Math.max(1, Math.round((start - first) / 3_600_000));
  const span = hours < 48 ? t('chart.spanHours', { count: hours }) : t('chart.spanDays', { count: Math.round(hours / 24) });
  return (
    <Tooltip>
      <TooltipTrigger render={<span tabIndex={0} className="cursor-default text-2xs font-normal text-ink-faint tabular-nums focus-visible:outline-none" />}>
        · {where === 'afterView' ? t('chart.notInView') : t('chart.startsLate', { span })}
      </TooltipTrigger>
      <TooltipContent className="max-w-64">
        {need !== null ? `${t('chart.startsLateNeed', { count: need })} ` : ''}
        {hasHistory ? t('chart.startsLateThin') : t('chart.startsLateNoHistory')}
      </TooltipContent>
    </Tooltip>
  );
}

export function ChartSkeleton({ height }: { height: number }) {
  return (
    <div className={`w-full ${SKELETON_PULSE}`} style={{ height }} aria-hidden="true">
      <svg viewBox="0 0 100 40" preserveAspectRatio="none" className="size-full">
        {[8, 16, 24, 32].map((y) => (
          <line key={y} x1="0" y1={y} x2="100" y2={y} stroke="var(--color-line)" strokeWidth={0.3} />
        ))}
        <path d="M0 30 L12 26 L24 28 L36 18 L48 21 L60 12 L72 15 L84 8 L100 11 L100 40 L0 40 Z" fill="var(--color-bg-elevated)" />
        <path
          d="M0 30 L12 26 L24 28 L36 18 L48 21 L60 12 L72 15 L84 8 L100 11"
          fill="none"
          stroke="var(--color-line-strong)"
          strokeWidth={0.6}
          vectorEffect="non-scaling-stroke"
        />
      </svg>
    </div>
  );
}

/** Solid runs, dashed bridges over gaps, a dot for a lone bucket. */
function SeriesPath({
  values,
  x,
  y,
  color,
  width = 1.5,
  dash,
  opacity = 1,
}: {
  values: ReadonlyArray<number | null>;
  x: (index: number) => number;
  y: (value: number) => number;
  color: string;
  width?: number;
  dash?: string;
  opacity?: number;
}) {
  const runs = lineRuns(values);
  const solid = runs.runs
    .map((run) => run.map((index, step) => `${step ? 'L' : 'M'}${x(index).toFixed(1)} ${y(values[index] as number).toFixed(1)}`).join(' '))
    .join(' ');
  const bridges = runs.bridges
    .map(([from, to]) => `M${x(from).toFixed(1)} ${y(values[from] as number).toFixed(1)} L${x(to).toFixed(1)} ${y(values[to] as number).toFixed(1)}`)
    .join(' ');
  return (
    <g opacity={opacity}>
      {bridges ? <path d={bridges} fill="none" stroke={color} strokeOpacity={0.4} strokeWidth={width} strokeDasharray={DASH.bridge} /> : null}
      {solid ? <path d={solid} fill="none" stroke={color} strokeWidth={width} strokeDasharray={dash} strokeLinejoin="round" /> : null}
      {runs.dots.map((index) => (
        <circle key={index} cx={x(index)} cy={y(values[index] as number)} r={3} fill={color} />
      ))}
    </g>
  );
}

function bandPolygon(upper: Line, lower: Line, x: (index: number) => number, y: (value: number) => number): string {
  const top: string[] = [];
  const bottom: string[] = [];
  upper.forEach((value, index) => {
    const low = lower[index];
    if (value !== null && low !== null) {
      top.push(`${x(index).toFixed(1)},${y(value).toFixed(1)}`);
      bottom.unshift(`${x(index).toFixed(1)},${y(low).toFixed(1)}`);
    }
  });
  return [...top, ...bottom].join(' ');
}

type PaneGeometry = PaneBox;

/**
 * A pane's bottom edge: drag it, arrow-key it, or double-click it back to its default. The line and
 * grip show on hover, focus and while dragging. Not a `components/ui` element: it lives on the
 * chart's own coordinates, and shadcn's `resizable` splits a fixed height where this one grows.
 */
function PaneEdge({
  label,
  hint,
  y,
  height,
  min,
  max,
  active,
  onDragStart,
  onDragMove,
  onDragEnd,
  onNudge,
  onReset,
}: {
  label: string;
  /** Hover hint: the only place outside the chart guide that says double-click resets. */
  hint: string;
  y: number;
  height: number;
  min: number;
  max: number;
  active: boolean;
  onDragStart: (clientY: number) => void;
  onDragMove: (clientY: number) => void;
  onDragEnd: (commit: boolean) => void;
  onNudge: (direction: 'up' | 'down', large: boolean) => void;
  onReset: () => void;
}) {
  return (
    <div
      role="separator"
      aria-orientation="horizontal"
      aria-label={label}
      title={hint}
      aria-valuenow={height}
      aria-valuemin={min}
      aria-valuemax={max}
      tabIndex={0}
      className="group absolute inset-x-0 h-2.5 -translate-y-1/2 cursor-row-resize touch-none focus-visible:outline-none"
      style={{ top: y }}
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        event.preventDefault();
        event.currentTarget.setPointerCapture(event.pointerId);
        onDragStart(event.clientY);
      }}
      onPointerMove={(event) => {
        if (event.currentTarget.hasPointerCapture(event.pointerId)) onDragMove(event.clientY);
      }}
      onPointerUp={(event) => {
        if (event.currentTarget.hasPointerCapture(event.pointerId)) onDragEnd(true);
      }}
      onPointerCancel={() => onDragEnd(false)}
      onDoubleClick={onReset}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
        event.preventDefault();
        onNudge(event.key === 'ArrowUp' ? 'up' : 'down', event.shiftKey);
      }}
    >
      <span
        className={`pointer-events-none absolute inset-x-0 top-1/2 h-0.5 -translate-y-1/2 bg-ink-faint transition-opacity duration-150 group-hover:opacity-100 group-focus-visible:bg-primary group-focus-visible:opacity-100 ${
          active ? 'opacity-100' : 'opacity-0'
        }`}
        aria-hidden="true"
      />
      <span
        className={`pointer-events-none absolute top-1/2 left-1/2 h-1 w-7 -translate-1/2 rounded-full bg-ink-dim transition-opacity duration-150 group-hover:opacity-100 group-focus-visible:bg-primary group-focus-visible:opacity-100 ${
          active ? 'opacity-100' : 'opacity-0'
        }`}
        aria-hidden="true"
      />
    </div>
  );
}

export function PriceChart({
  buckets,
  indicators,
  settings,
  bucketMs,
  levels,
  levelHints,
  trades,
  events,
  phase,
  ariaLabel,
  formatTick,
  formatHover,
  onRemovePane,
  onShowLonger,
  legend,
  hasHistory,
  onHeightChange,
  viewKey,
  highlights = [],
}: {
  buckets: ChartBucket[];
  indicators: ChartIndicators;
  settings: ChartSettings;
  bucketMs: number;
  levels: ChartLevels;
  /** Why a level sits where it does (entry/exit rationale), shown on hover in the ladder. */
  levelHints: Partial<Record<LevelKey, string>>;
  trades: TradeMarker[];
  events: EventMarker[];
  phase: ChartPhase;
  ariaLabel: string;
  /** A time-axis label; `spanMs` is the time in view, so a zoom can add the hour. */
  formatTick: (t: number, spanMs: number) => string;
  formatHover: (t: number) => string;
  onRemovePane: (pane: ChartPaneKey) => void;
  /** Offered when an indicator lacks trades and a longer range exists. */
  onShowLonger: (() => void) | null;
  /**
   * Today's values, in a row over the plot; "Levels" heads the ladder beside it. Given the first
   * bucket in view, so a line's "starts … in" reads from where the zoom begins.
   */
  legend: (viewFrom: number, viewTo: number) => ReactNode;
  /** Whether warm-up buckets from before the range came with the data (7d and 30d). */
  hasHistory: boolean;
  /** A pane's new height, or `null` to put it back to its default. */
  onHeightChange: (key: ChartHeightKey, px: number | null) => void;
  /** Item, rank, range and bucket: when it changes, the zoom ends. */
  viewKey: string;
  /** Stretches and points to point at (the chart guide); none on the Charts tab. */
  highlights?: ChartHighlight[];
}) {
  const { t } = useTranslation();
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const clipId = useId().replace(/[^a-zA-Z0-9_-]/g, '');
  const width = useElementWidth(wrapRef);
  const [hover, setHover] = useState<number | null>(null);
  const { study, markers, type } = settings;
  const wide = width >= WIDE_CHART_MIN;
  const ladderWidth = wide ? LADDER_WIDE : LADDER_NARROW;
  const plotWidth = Math.max(0, width - ladderWidth);

  // ---- Pane heights: saved, or the edge being dragged right now ----
  // State draws it; the ref is what handlers read, so a move and a release in one task agree.
  type ResizeDraft = { key: ChartHeightKey; startY: number; start: number; height: number };
  const [resize, setResizeState] = useState<ResizeDraft | null>(null);
  const resizeRef = useRef<ResizeDraft | null>(null);
  const setResize = (next: ResizeDraft | null) => {
    resizeRef.current = next;
    setResizeState(next);
  };
  const layout = chartLayout(
    wide,
    study.panes,
    resize ? { ...settings.heights, [resize.key]: resize.height } : settings.heights,
  );
  const heights = layout;
  const priceBottom = heights.price - 8;
  const panes: PaneGeometry[] = layout.panes;

  // ---- Zoom: held as times, ended by a new item, range or bucket ----
  const [zoom, setZoom] = useState<ChartZoom | null>(null);
  const [zoomFor, setZoomFor] = useState(viewKey);
  if (zoomFor !== viewKey) {
    setZoomFor(viewKey);
    setZoom(null);
  }
  const times = useMemo(() => buckets.map((bucket) => bucket.t), [buckets]);
  const view = zoomIndices(times, zoom);
  const zoomed = view !== null;
  const vFrom = view?.from ?? 0;
  const vTo = view?.to ?? Math.max(0, buckets.length - 1);
  const visibleCount = Math.max(1, vTo - vFrom + 1);
  type DragDraft = { startPx: number; endPx: number; start: number; end: number };
  const [drag, setDragState] = useState<DragDraft | null>(null);
  const dragRef = useRef<DragDraft | null>(null);
  const setDrag = (next: DragDraft | null) => {
    dragRef.current = next;
    setDragState(next);
  };

  useEffect(() => {
    if (!zoomed) return undefined;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      const target = event.target instanceof Element ? event.target : null;
      // Esc belongs to an open menu, dialog or field first.
      if (target?.closest('[role="dialog"],[role="menu"],[role="listbox"],input,textarea,[contenteditable="true"]')) return;
      setZoom(null);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [zoomed]);

  // ---- What the price pane draws, so its scale covers all of it ----
  const visibleLevels = useMemo(() => {
    const list: Array<{ key: LevelKey; price: number }> = [];
    const push = (key: LevelKey, price: number | null, on = true) => {
      if (on && price !== null && Number.isFinite(price)) list.push({ key, price });
    };
    push('fairHigh', levels.fairHigh);
    push('sellAt', levels.sellAt);
    push('listing', levels.listing, markers.listing);
    push('cheapest', levels.cheapest);
    push('buyAt', levels.buyAt);
    push('fairLow', levels.fairLow);
    push('watch', levels.watch, markers.watch);
    return list;
  }, [levels, markers.listing, markers.watch]);

  const domain = useMemo(() => {
    const values: Array<number | null> = [];
    const inView = <T,>(list: ReadonlyArray<T>) => list.slice(vFrom, vTo + 1);
    for (const bucket of inView(buckets)) {
      if (type === 'candles') values.push(bucket.low, bucket.high);
      if (study.lines.lowest) values.push(bucket.lowest);
      if (study.lines.median) values.push(bucket.median);
      if (study.lines.average) values.push(bucket.average);
      if (study.lines.weighted) values.push(bucket.weighted);
      if (study.lines.topBuy) values.push(bucket.topBuy);
      if (study.overlays.sma) values.push(bucket.sma);
      if (study.levels.fairBand) values.push(bucket.fairLow, bucket.fairHigh);
    }
    if (study.overlays.bollinger && indicators.bollinger.value) values.push(...inView(indicators.bollinger.value.upper), ...inView(indicators.bollinger.value.lower));
    if (study.overlays.donchian && indicators.donchian.value) values.push(...inView(indicators.donchian.value.upper), ...inView(indicators.donchian.value.lower));
    // Zoomed in, the axis fits what is in view; levels off it pin to the ladder's edge instead.
    if (!zoomed) visibleLevels.forEach((level) => values.push(level.price));
    const viewStart = buckets[vFrom]?.t ?? 0;
    const viewEnd = (buckets[vTo]?.t ?? 0) + bucketMs;
    if (markers.trades) trades.forEach((trade) => (!zoomed || (trade.t >= viewStart && trade.t < viewEnd)) && values.push(trade.price));
    return priceDomain(values) ?? (zoomed ? priceDomain(visibleLevels.map((level) => level.price)) : null);
  }, [buckets, type, study, indicators, visibleLevels, markers.trades, trades, vFrom, vTo, zoomed, bucketMs]);

  const fullMin = buckets[0]?.t ?? 0;
  const fullMax = buckets[buckets.length - 1]?.t ?? 1;
  const tMin = buckets[vFrom]?.t ?? 0;
  const tMax = buckets[vTo]?.t ?? 1;
  const padX = visibleCount > 1 ? Math.max(8, Math.min(16, plotWidth / (visibleCount * 2))) : plotWidth / 2;
  const xOfT = (time: number) =>
    visibleCount > 1 ? padX + ((time - tMin) / Math.max(1, tMax - tMin)) * (plotWidth - padX * 2) : plotWidth / 2;
  const x = (index: number) => xOfT(buckets[index]?.t ?? tMin);
  const barWidth = Math.max(2, Math.min(18, ((plotWidth - padX * 2) / visibleCount) * 0.6));
  const yOf = (value: number) =>
    domain ? PRICE_TOP + ((domain.max - value) / (domain.max - domain.min)) * (priceBottom - PRICE_TOP) : 0;

  const ready = phase === 'ready' && width > 0;
  const hasData = buckets.length > 0 && domain !== null;
  const priceTicks = domain ? niceTicks(domain.min, domain.max, wide ? 7 : 6).filter((tick) => yOf(tick) > PRICE_TOP - 6 && yOf(tick) < priceBottom) : [];
  const timeTicks = hasData ? Array.from({ length: 5 }, (_, index) => tMin + ((tMax - tMin) * index) / 4) : [];
  const laidLevels = domain ? layoutLevels(visibleLevels, yOf, ROW_HEIGHT, 4, heights.price - 4, zoomed ? domain : null) : [];
  const onView = (price: number) => !zoomed || !domain || pinOf(price, domain) === null;
  const horizontalLines = distinctLines(
    [
      study.levels.buySell && levels.sellAt !== null ? { key: 'sellAt' as const, price: levels.sellAt, color: 'var(--color-chart-exit)', dash: DASH.level } : null,
      study.levels.buySell && levels.buyAt !== null ? { key: 'buyAt' as const, price: levels.buyAt, color: 'var(--color-chart-entry)', dash: DASH.level } : null,
      markers.listing && levels.listing !== null ? { key: 'listing' as const, price: levels.listing, color: 'var(--color-chart-you)', dash: DASH.you } : null,
      markers.watch && levels.watch !== null ? { key: 'watch' as const, price: levels.watch, color: 'var(--color-chart-you)', dash: DASH.you } : null,
    ].filter((line): line is NonNullable<typeof line> => line !== null),
  ).filter((line) => onView(line.price));
  const shownEvents = markers.events ? events : [];
  const shownTrades = markers.trades ? trades : [];

  const pick = (key: 'lowest' | 'median' | 'average' | 'weighted' | 'topBuy' | 'sma') => buckets.map((bucket) => bucket[key]);

  /** The bucket in view nearest a pointer, and the pointer's x in the plot. */
  function pointAt(clientX: number): { px: number; index: number } | null {
    const rect = svgRef.current?.getBoundingClientRect();
    if (!rect || !hasData) return null;
    const px = Math.min(plotWidth, Math.max(0, clientX - rect.left));
    const time = tMin + ((px - padX) / Math.max(1, plotWidth - padX * 2)) * (tMax - tMin);
    const index = nearestBucket(buckets, time);
    if (index === null) return null;
    return { px, index: Math.min(vTo, Math.max(vFrom, index)) };
  }

  function onPointerDown(event: React.PointerEvent<SVGRectElement>) {
    if (event.button !== 0) return;
    const point = pointAt(event.clientX);
    if (!point) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    setDrag({ startPx: point.px, endPx: point.px, start: point.index, end: point.index });
  }

  function onPointerMove(event: React.PointerEvent<SVGRectElement>) {
    const point = pointAt(event.clientX);
    if (!point) return;
    const current = dragRef.current;
    if (current) {
      setDrag({ ...current, endPx: point.px, end: point.index });
      if (Math.abs(point.px - current.startPx) >= DRAG_THRESHOLD) setHover(null);
      return;
    }
    setHover((current) => (current === point.index ? current : point.index));
  }

  function onPointerUp() {
    const done = dragRef.current;
    if (done && Math.abs(done.endPx - done.startPx) >= DRAG_THRESHOLD) {
      const next = zoomFromDrag(times, done.start, done.end);
      if (next) {
        setZoom(next);
        setHover(null);
      }
    }
    setDrag(null);
  }

  const dragging = drag !== null && Math.abs(drag.endPx - drag.startPx) >= DRAG_THRESHOLD;
  const dragPills = dragging && drag
    ? [
        { px: x(Math.min(drag.start, drag.end)), t: buckets[Math.min(drag.start, drag.end)].t },
        { px: x(Math.max(drag.start, drag.end)), t: buckets[Math.max(drag.start, drag.end)].t },
      ]
    : [];

  // ---- Edges ----
  function edgeProps(key: ChartHeightKey, name: string, current: number) {
    const limits = HEIGHT_LIMITS[key === 'price' ? 'price' : 'pane'];
    return {
      label: t('chart.resizePane', { name }),
      hint: t('chart.resizePaneHint'),
      height: current,
      min: limits.min,
      max: limits.max,
      active: resize?.key === key,
      onDragStart: (clientY: number) => {
        setHover(null);
        setResize({ key, startY: clientY, start: current, height: current });
      },
      onDragMove: (clientY: number) => {
        const draft = resizeRef.current;
        if (draft && draft.key === key) setResize({ ...draft, height: clampChartHeight(key, draft.start + clientY - draft.startY) });
      },
      onDragEnd: (commit: boolean) => {
        const draft = resizeRef.current;
        if (commit && draft && draft.key === key && draft.height !== draft.start) onHeightChange(key, draft.height);
        setResize(null);
      },
      onNudge: (direction: 'up' | 'down', large: boolean) => onHeightChange(key, nudgeHeight(key, current, direction, large)),
      onReset: () => onHeightChange(key, null),
    };
  }

  // ---- Crosshair card rows: every visible value at the hovered bucket ----
  const hoverRows: Array<{ key: string; label: string; value: string; swatch: ReactNode }> = [];
  if (hover !== null && buckets[hover]) {
    const bucket = buckets[hover];
    (['lowest', 'median', 'average', 'weighted', 'topBuy'] as const).forEach((key) => {
      if (study.lines[key] && !(key === 'lowest' && type === 'candles')) {
        hoverRows.push({ key, label: t(LINE_META[key].short), value: `${fmt(bucket[key])} pt`, swatch: <Swatch color={LINE_META[key].color} /> });
      }
    });
    if (type === 'candles' && bucket.open !== null && bucket.close !== null) {
      hoverRows.push({ key: 'ohlc', label: 'O · H · L · C', value: `${fmt(bucket.open)} · ${fmt(bucket.high)} · ${fmt(bucket.low)} · ${fmt(bucket.close)}`, swatch: <Swatch color="var(--color-ink-dim)" /> });
    }
    if (study.overlays.ema) {
      hoverRows.push({ key: 'emaFast', label: t('chart.overlay.emaFast'), value: fmt(indicators.emaFast.value?.[hover]), swatch: <Swatch color="var(--color-chart-ema-fast)" /> });
      hoverRows.push({ key: 'emaSlow', label: t('chart.overlay.emaSlow'), value: fmt(indicators.emaSlow.value?.[hover]), swatch: <Swatch color="var(--color-chart-ema-slow)" /> });
    }
    if (study.overlays.sma) hoverRows.push({ key: 'sma', label: t('chart.overlay.sma'), value: fmt(bucket.sma), swatch: <Swatch color={OVERLAY_META.sma.color} /> });
    if (study.overlays.bollinger) {
      const band = indicators.bollinger.value;
      hoverRows.push({ key: 'bollinger', label: t('chart.overlay.bollingerShort'), value: band ? `${fmt(band.lower[hover])}–${fmt(band.upper[hover])}` : '—', swatch: <Swatch color={OVERLAY_META.bollinger.color} /> });
    }
    if (study.overlays.donchian) {
      const band = indicators.donchian.value;
      hoverRows.push({ key: 'donchian', label: t('chart.overlay.donchian'), value: band ? `${fmt(band.lower[hover])}–${fmt(band.upper[hover])}` : '—', swatch: <Swatch color={OVERLAY_META.donchian.color} /> });
    }
    if (study.overlays.vwap) hoverRows.push({ key: 'vwap', label: t('chart.overlay.vwap'), value: `${fmt(indicators.vwap.value?.[hover])} pt`, swatch: <Swatch color={OVERLAY_META.vwap.color} style="dashed" /> });
    if (study.levels.fairBand) hoverRows.push({ key: 'fair', label: t('chart.level.fairBand'), value: `${fmt(bucket.fairLow)}–${fmt(bucket.fairHigh)}`, swatch: <Swatch color="var(--color-chart-fair)" style="box" /> });
    study.panes.forEach((pane) => {
      if (pane === 'volume') {
        const average = indicators.volumeAverage.value?.[hover];
        hoverRows.push({
          key: 'volume',
          label: t('chart.pane.volume'),
          value: study.volumeAverage && average !== null && average !== undefined ? t('chart.volumeWithAverage', { n: fmt(bucket.volume), avg: fmt(average) }) : fmt(bucket.volume),
          swatch: <Swatch color={PANE_META.volume.color} />,
        });
      }
      if (pane === 'rsi') hoverRows.push({ key: 'rsi', label: 'RSI', value: fmt(indicators.rsi.value?.[hover]), swatch: <Swatch color={PANE_META.rsi.color} /> });
      if (pane === 'macd') hoverRows.push({ key: 'macd', label: 'MACD', value: fmt(indicators.macd.value?.macd[hover], 1), swatch: <Swatch color={PANE_META.macd.color} /> });
      if (pane === 'spread') hoverRows.push({ key: 'spread', label: t('chart.pane.spread'), value: `${fmt(indicators.spread.value?.[hover])}%`, swatch: <Swatch color={PANE_META.spread.color} /> });
    });
  }
  const hoverBucket = hover !== null ? buckets[hover] : null;
  const hoverEvents = hoverBucket ? shownEvents.filter((event) => hoverBucket.t + bucketMs > event.from && hoverBucket.t <= event.to) : [];
  const hoverTrades = hoverBucket ? shownTrades.filter((trade) => trade.t >= hoverBucket.t && trade.t < hoverBucket.t + bucketMs) : [];
  const hoverY = hoverBucket ? yOf(hoverBucket.lowest ?? hoverBucket.median ?? domain?.max ?? 0) : 0;
  const crosshairAnchor = useMemo(
    () => ({
      getBoundingClientRect: () => {
        const rect = svgRef.current?.getBoundingClientRect();
        const left = (rect?.left ?? 0) + (hover !== null ? x(hover) : 0);
        const top = (rect?.top ?? 0) + Math.max(PRICE_TOP, hoverY - 40);
        return DOMRect.fromRect({ x: left, y: top, width: 0, height: 0 });
      },
    }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [hover, hoverY, plotWidth, tMin, tMax],
  );

  // ---- Lower panes ----
  function notEnough(have: number, need: number) {
    return (
      <span className="flex items-center gap-2.5 text-xs">
        <span className="font-medium text-ink-soft">{t('chart.notEnough')}</span>
        <span className="text-ink-dim tabular-nums">{t('chart.notEnoughCount', { have, need })}</span>
        {onShowLonger ? (
          <Button variant="secondary" size="sm" shape="pill" className="h-6 px-2.5" onClick={onShowLonger}>
            {t('chart.show90d')}
          </Button>
        ) : null}
      </span>
    );
  }

  function paneStatus(pane: ChartPaneKey): { have: number; need: number } | null {
    const result = pane === 'rsi' ? indicators.rsi : pane === 'macd' ? indicators.macd : pane === 'spread' ? indicators.spread : null;
    return result && result.value === null ? { have: result.have, need: result.need } : null;
  }

  function paneLabel(pane: ChartPaneKey): ReactNode {
    if (pane === 'volume') {
      const last = buckets[buckets.length - 1]?.volume ?? null;
      const average = indicators.volumeAverage.value ? latest(indicators.volumeAverage.value) : null;
      return (
        <>
          {t('chart.pane.volume')} <b className="font-semibold text-ink tabular-nums">{fmt(last)}</b>
          {study.volumeAverage && average !== null ? (
            <>
              {' · avg '}
              <b className="font-semibold text-ink tabular-nums">{fmt(average)}</b>
            </>
          ) : null}
        </>
      );
    }
    const status = paneStatus(pane);
    const value =
      pane === 'rsi'
        ? fmt(indicators.rsi.value ? latest(indicators.rsi.value) : null)
        : pane === 'macd'
          ? fmt(indicators.macd.value ? latest(indicators.macd.value.macd) : null, 1)
          : `${fmt(indicators.spread.value ? latest(indicators.spread.value) : null)}%`;
    const lines =
      pane === 'rsi'
        ? [indicators.rsi.value]
        : pane === 'macd'
          ? [indicators.macd.value?.macd, indicators.macd.value?.signal]
          : [indicators.spread.value];
    const late = status ? null : lateStart(lines);
    const need = pane === 'rsi' ? indicators.rsi.need : pane === 'macd' ? indicators.macd.need : indicators.spread.need;
    return (
      <>
        {t(PANE_META[pane].label)}
        {status ? null : (
          <b className="font-semibold tabular-nums" style={{ color: PANE_META[pane].color }}>
            {value}
          </b>
        )}
        {late !== null ? <StartsLate buckets={buckets} index={late} need={need} hasHistory={hasHistory} from={vFrom} to={vTo} firstLine={earliestStart(lines)} /> : null}
      </>
    );
  }

  /** Scales of the lower panes fit what is in view, like the price axis. */
  const inViewOf = <T,>(list: ReadonlyArray<T>): T[] => list.slice(vFrom, vTo + 1);
  const volumeMax = Math.max(1, ...inViewOf(buckets).map((bucket) => bucket.volume));
  const spreadMax = indicators.spread.value ? Math.max(1, ...inViewOf(indicators.spread.value).map((value) => value ?? 0)) : 1;

  function renderPane(pane: PaneGeometry) {
    const top = pane.top + 18;
    const bottom = pane.top + pane.height - 6;
    const height = bottom - top;
    if (pane.key === 'volume') {
      const max = Math.max(volumeMax, ...inViewOf(indicators.volumeAverage.value ?? []).map((value) => value ?? 0));
      const yv = (value: number) => bottom - (value / max) * height;
      return (
        <g key={pane.key}>
          {buckets.map((bucket, index) =>
            bucket.volume > 0 ? (
              <rect
                key={bucket.t}
                x={x(index) - barWidth / 2}
                y={yv(bucket.volume)}
                width={barWidth}
                height={bottom - yv(bucket.volume)}
                rx={1.5}
                fill={index === hover ? 'var(--color-chart-volume-active)' : 'var(--color-chart-volume)'}
              />
            ) : null,
          )}
          {study.volumeAverage && indicators.volumeAverage.value ? (
            <SeriesPath values={indicators.volumeAverage.value} x={x} y={yv} color="var(--color-chart-volume-average)" width={1} />
          ) : null}
        </g>
      );
    }
    if (paneStatus(pane.key)) return null;
    if (pane.key === 'rsi' && indicators.rsi.value) {
      const yr = (value: number) => bottom - (value / 100) * height;
      return (
        <g key={pane.key}>
          <rect x={0} y={yr(70)} width={plotWidth} height={yr(30) - yr(70)} fill="var(--color-fill)" opacity={0.5} />
          <line x1={0} x2={plotWidth} y1={yr(70)} y2={yr(70)} stroke="var(--color-line-hover)" strokeDasharray="3 4" />
          <line x1={0} x2={plotWidth} y1={yr(30)} y2={yr(30)} stroke="var(--color-line-hover)" strokeDasharray="3 4" />
          <SeriesPath values={indicators.rsi.value} x={x} y={yr} color="var(--color-chart-rsi)" />
        </g>
      );
    }
    if (pane.key === 'macd' && indicators.macd.value) {
      const lines = indicators.macd.value;
      const extent = Math.max(0.5, ...[...inViewOf(lines.macd), ...inViewOf(lines.signal), ...inViewOf(lines.histogram)].map((value) => Math.abs(value ?? 0)));
      const mid = top + height / 2;
      const ym = (value: number) => mid - (value / extent) * (height / 2);
      return (
        <g key={pane.key}>
          <line x1={0} x2={plotWidth} y1={mid} y2={mid} stroke="var(--color-line-hover)" strokeDasharray="3 4" />
          {lines.histogram.map((value, index) =>
            value === null ? null : (
              <rect key={index} x={x(index) - barWidth / 2} y={Math.min(ym(value), mid)} width={barWidth} height={Math.abs(ym(value) - mid)} rx={1} fill="var(--color-chart-volume)" />
            ),
          )}
          <SeriesPath values={lines.macd} x={x} y={ym} color="var(--color-chart-macd)" />
          <SeriesPath values={lines.signal} x={x} y={ym} color="var(--color-chart-macd-signal)" width={1} />
        </g>
      );
    }
    if (pane.key === 'spread' && indicators.spread.value) {
      const ys = (value: number) => bottom - (value / spreadMax) * height;
      return (
        <g key={pane.key}>
          <SeriesPath values={indicators.spread.value} x={x} y={ys} color="var(--color-chart-top-buy)" />
        </g>
      );
    }
    return null;
  }

  function paneTicks(pane: PaneGeometry): Array<{ y: number; label: string }> {
    const top = pane.top + 18;
    const bottom = pane.top + pane.height - 6;
    if (pane.key === 'volume') return [{ y: top, label: fmt(volumeMax) }];
    if (pane.key === 'rsi' && indicators.rsi.value) {
      return [
        { y: bottom - 0.7 * (bottom - top), label: '70' },
        { y: bottom - 0.3 * (bottom - top), label: '30' },
      ];
    }
    if (pane.key === 'macd' && indicators.macd.value) return [{ y: (top + bottom) / 2, label: '0' }];
    if (pane.key === 'spread' && indicators.spread.value) {
      return [{ y: top, label: `${fmt(spreadMax)}%` }];
    }
    return [];
  }

  const lowestValues = pick('lowest');

  return (
    <div ref={wrapRef} className="flex min-w-0 flex-col gap-3">
      <div className="flex min-h-6 items-center">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-4 gap-y-1">{legend(vFrom, vTo)}</div>
        {zoomed && hasData ? (
          <span className="flex shrink-0 items-center gap-1 pl-3">
            <Badge className="text-ink">
              {formatHover(tMin)} – {formatHover(tMax)}
            </Badge>
            <Button variant="ghost" size="sm" className="h-6 px-2" onClick={() => setZoom(null)}>
              {t('chart.zoom.reset')}
            </Button>
          </span>
        ) : null}
        <span className="shrink-0 pl-2 text-xs font-medium text-ink-dim" style={{ width: ladderWidth - LADDER_TICKS + 8 }}>
          {t('chart.levels')}
        </span>
      </div>
      <div className="flex" style={{ height: heights.total }}>
        {!ready || !hasData ? (
          <div className="relative min-w-0 flex-1">
            {phase !== 'ready' ? (
              <ChartSkeleton height={heights.total} />
            ) : (
              <div className="grid h-full place-items-center text-sm text-ink-dim">{t('chart.empty')}</div>
            )}
          </div>
        ) : (
          <>
            <div className="relative shrink-0" style={{ width: plotWidth, height: heights.total }}>
              <svg
                ref={svgRef}
                width={plotWidth}
                height={heights.total - X_AXIS}
                className="absolute inset-0 overflow-visible"
                role="img"
                aria-label={ariaLabel}
              >
                <defs>
                  <clipPath id={`${clipId}-plot`}>
                    <rect x={0} y={0} width={plotWidth} height={heights.total - X_AXIS} />
                  </clipPath>
                  <clipPath id={`${clipId}-price`}>
                    <rect x={0} y={0} width={plotWidth} height={heights.price} />
                  </clipPath>
                  <clipPath id={`${clipId}-panes`}>
                    <rect x={0} y={heights.price} width={plotWidth} height={Math.max(0, heights.total - X_AXIS - heights.price)} />
                  </clipPath>
                </defs>
                <g clipPath={`url(#${clipId}-plot)`}>
                  {/* Events: a shaded span, or a dashed line for a one-day fact. */}
                  {shownEvents.map((event) =>
                    event.instant ? (
                      <line key={`${event.kind}:${event.start}`} x1={xOfT(event.from)} x2={xOfT(event.from)} y1={0} y2={heights.total - X_AXIS} stroke="var(--color-chart-event)" strokeOpacity={0.45} strokeDasharray={DASH.event} />
                    ) : (
                      <g key={`${event.kind}:${event.start}`}>
                        <rect x={xOfT(event.from)} y={0} width={Math.max(2, xOfT(event.to) - xOfT(event.from))} height={heights.total - X_AXIS} fill="var(--color-chart-event)" opacity={0.05} />
                        {event.start >= tMin ? (
                          <line x1={xOfT(event.from)} x2={xOfT(event.from)} y1={0} y2={heights.total - X_AXIS} stroke="var(--color-chart-event)" strokeOpacity={0.45} strokeDasharray={DASH.event} />
                        ) : null}
                      </g>
                    ),
                  )}
                  {priceTicks.map((tick) => (
                    <line key={tick} x1={0} x2={plotWidth} y1={yOf(tick)} y2={yOf(tick)} stroke="var(--color-chart-grid)" />
                  ))}
                  {timeTicks.map((tick) => (
                    <line key={tick} x1={xOfT(tick)} x2={xOfT(tick)} y1={0} y2={heights.total - X_AXIS} stroke="var(--color-chart-grid)" strokeOpacity={0.7} />
                  ))}
                  {panes.map((pane) => (
                    <line key={pane.key} x1={0} x2={plotWidth} y1={pane.top} y2={pane.top} stroke="var(--color-line-strong)" />
                  ))}
                </g>

                <g clipPath={`url(#${clipId}-price)`}>
                  {/* Bands first, so lines sit on top of them. */}
                  {study.levels.fairBand ? (
                    <polygon points={bandPolygon(pick('lowest').map((_, index) => buckets[index].fairHigh), buckets.map((bucket) => bucket.fairLow), x, yOf)} fill="var(--color-fill)" />
                  ) : null}
                  {study.levels.zones ? (
                    <>
                      <SeriesPath values={buckets.map((bucket) => bucket.entryZone)} x={x} y={yOf} color="var(--color-chart-entry)" width={3} opacity={0.35} />
                      <SeriesPath values={buckets.map((bucket) => bucket.exitZone)} x={x} y={yOf} color="var(--color-chart-exit)" width={3} opacity={0.35} />
                    </>
                  ) : null}
                  {study.overlays.bollinger && indicators.bollinger.value ? (
                    <g>
                      <polygon points={bandPolygon(indicators.bollinger.value.upper, indicators.bollinger.value.lower, x, yOf)} fill="var(--color-chart-bollinger)" opacity={0.07} />
                      <SeriesPath values={indicators.bollinger.value.upper} x={x} y={yOf} color="var(--color-chart-bollinger)" width={1} opacity={0.6} />
                      <SeriesPath values={indicators.bollinger.value.lower} x={x} y={yOf} color="var(--color-chart-bollinger)" width={1} opacity={0.6} />
                    </g>
                  ) : null}
                  {study.overlays.donchian && indicators.donchian.value ? (
                    <g>
                      <polygon points={bandPolygon(indicators.donchian.value.upper, indicators.donchian.value.lower, x, yOf)} fill="var(--color-chart-donchian)" opacity={0.05} />
                      <SeriesPath values={indicators.donchian.value.upper} x={x} y={yOf} color="var(--color-chart-donchian)" width={1} />
                      <SeriesPath values={indicators.donchian.value.lower} x={x} y={yOf} color="var(--color-chart-donchian)" width={1} />
                    </g>
                  ) : null}

                  {horizontalLines.map((line) => (
                    <line key={line.key} x1={0} x2={plotWidth} y1={yOf(line.price)} y2={yOf(line.price)} stroke={line.color} strokeWidth={1.5} strokeDasharray={line.dash} />
                  ))}

                  {study.overlays.sma ? <SeriesPath values={pick('sma')} x={x} y={yOf} color="var(--color-chart-sma)" /> : null}
                  {study.overlays.ema && indicators.emaSlow.value ? <SeriesPath values={indicators.emaSlow.value} x={x} y={yOf} color="var(--color-chart-ema-slow)" /> : null}
                  {study.overlays.ema && indicators.emaFast.value ? <SeriesPath values={indicators.emaFast.value} x={x} y={yOf} color="var(--color-chart-ema-fast)" /> : null}
                  {study.overlays.vwap && indicators.vwap.value ? <SeriesPath values={indicators.vwap.value} x={x} y={yOf} color="var(--color-chart-vwap)" dash={DASH.vwap} /> : null}
                  {study.lines.average ? <SeriesPath values={pick('average')} x={x} y={yOf} color="var(--color-chart-average)" /> : null}
                  {study.lines.weighted ? <SeriesPath values={pick('weighted')} x={x} y={yOf} color="var(--color-chart-weighted)" /> : null}
                  {study.lines.topBuy ? <SeriesPath values={pick('topBuy')} x={x} y={yOf} color="var(--color-chart-top-buy)" /> : null}
                  {study.lines.median ? <SeriesPath values={pick('median')} x={x} y={yOf} color="var(--color-chart-median)" /> : null}

                  {type === 'candles'
                    ? buckets.map((bucket, index) => {
                        if (bucket.open === null || bucket.close === null) return null;
                        const up = bucket.close >= bucket.open;
                        const color = up ? 'var(--color-accent-green)' : 'var(--color-accent-red)';
                        const bodyTop = yOf(Math.max(bucket.open, bucket.close));
                        const bodyBottom = yOf(Math.min(bucket.open, bucket.close));
                        return (
                          <g key={bucket.t}>
                            <line x1={x(index)} x2={x(index)} y1={yOf(bucket.high ?? Math.max(bucket.open, bucket.close))} y2={yOf(bucket.low ?? Math.min(bucket.open, bucket.close))} stroke={color} />
                            <rect x={x(index) - barWidth / 2} y={bodyTop} width={barWidth} height={Math.max(1.5, bodyBottom - bodyTop)} rx={1} fill={color} />
                          </g>
                        );
                      })
                    : study.lines.lowest
                      ? (
                        <g>
                          {type === 'area'
                            ? lineRuns(lowestValues).runs.filter((run) => run.length > 1).map((run) => (
                                <polygon
                                  key={run[0]}
                                  points={[
                                    `${x(run[0]).toFixed(1)},${priceBottom}`,
                                    ...run.map((index) => `${x(index).toFixed(1)},${yOf(lowestValues[index] as number).toFixed(1)}`),
                                    `${x(run[run.length - 1]).toFixed(1)},${priceBottom}`,
                                  ].join(' ')}
                                  fill="var(--color-chart-lowest)"
                                  opacity={0.09}
                                />
                              ))
                            : null}
                          <SeriesPath values={lowestValues} x={x} y={yOf} color="var(--color-chart-lowest)" width={2} />
                        </g>
                      )
                      : null}

                  {/* The end dot: where the cheapest line stands now. */}
                  {type !== 'candles' && study.lines.lowest
                    ? (() => {
                        const index = lowestValues.map((value, position) => (value === null ? -1 : position)).filter((position) => position >= 0).pop();
                        if (index === undefined) return null;
                        return (
                          <g>
                            <circle cx={x(index)} cy={yOf(lowestValues[index] as number)} r={7} fill="var(--color-chart-lowest)" opacity={0.2} />
                            <circle cx={x(index)} cy={yOf(lowestValues[index] as number)} r={3.5} fill="var(--color-chart-lowest)" />
                          </g>
                        );
                      })()
                    : null}

                  {/* Your trades: ▲ bought, ▼ sold, at the unit price. */}
                  {shownTrades.map((trade, index) => {
                    const cx = xOfT(Math.min(Math.max(trade.t, fullMin), fullMax));
                    const cy = yOf(trade.price);
                    const points = trade.side === 'buy' ? `${cx - 5},${cy + 4} ${cx + 5},${cy + 4} ${cx},${cy - 4}` : `${cx - 5},${cy - 4} ${cx + 5},${cy - 4} ${cx},${cy + 4}`;
                    return <polygon key={`${trade.t}:${index}`} points={points} fill="var(--color-chart-you)" stroke="var(--color-bg-surface)" strokeWidth={1.5} />;
                  })}
                </g>

                <g clipPath={`url(#${clipId}-panes)`}>{panes.map(renderPane)}</g>

                {/* Highlights: a band across every pane, or a ring on a line. */}
                <g clipPath={`url(#${clipId}-plot)`} pointerEvents="none">
                  {highlights.map((mark) => {
                    if (mark.kind === 'span') {
                      const half = visibleCount > 1 ? (plotWidth - padX * 2) / (visibleCount - 1) / 2 : 8;
                      const left = x(mark.from) - half;
                      const right = x(mark.to) + half;
                      return (
                        <g key={`span:${mark.from}:${mark.to}`}>
                          <rect x={left} y={0} width={Math.max(1, right - left)} height={heights.total - X_AXIS} fill="var(--color-fill)" />
                          <line x1={left} x2={left} y1={0} y2={heights.total - X_AXIS} stroke="var(--color-ink-faint)" strokeDasharray="3 3" />
                          <line x1={right} x2={right} y1={0} y2={heights.total - X_AXIS} stroke="var(--color-ink-faint)" strokeDasharray="3 3" />
                        </g>
                      );
                    }
                    return <circle key={`point:${mark.index}`} cx={x(mark.index)} cy={yOf(mark.value)} r={7} fill="none" stroke="var(--color-ink)" strokeWidth={1.5} />;
                  })}
                </g>

                {/* A drag to zoom: the span shades, its ends get a line. */}
                {dragging && dragPills.length === 2 ? (
                  <g pointerEvents="none">
                    <rect x={dragPills[0].px} y={0} width={Math.max(1, dragPills[1].px - dragPills[0].px)} height={heights.total - X_AXIS} fill="var(--color-fill)" />
                    <line x1={dragPills[0].px} x2={dragPills[0].px} y1={0} y2={heights.total - X_AXIS} stroke="var(--color-ink-faint)" />
                    <line x1={dragPills[1].px} x2={dragPills[1].px} y1={0} y2={heights.total - X_AXIS} stroke="var(--color-ink-faint)" />
                  </g>
                ) : null}

                {/* Crosshair */}
                {hover !== null && hoverBucket ? (
                  <g pointerEvents="none">
                    <line x1={x(hover)} x2={x(hover)} y1={0} y2={heights.total - X_AXIS} stroke="var(--color-line-hover)" strokeWidth={1} />
                    {(['lowest', 'median', 'average', 'weighted', 'topBuy'] as const).map((key) =>
                      study.lines[key] && hoverBucket[key] !== null && !(key === 'lowest' && type === 'candles') ? (
                        <circle key={key} cx={x(hover)} cy={yOf(hoverBucket[key] as number)} r={3.5} fill={LINE_META[key].color} stroke="var(--color-bg-surface)" strokeWidth={1.5} />
                      ) : null,
                    )}
                    {study.overlays.vwap && indicators.vwap.value?.[hover] != null ? (
                      <circle cx={x(hover)} cy={yOf(indicators.vwap.value[hover] as number)} r={3.5} fill="var(--color-chart-vwap)" stroke="var(--color-bg-surface)" strokeWidth={1.5} />
                    ) : null}
                  </g>
                ) : null}

                <rect
                  x={0}
                  y={0}
                  width={plotWidth}
                  height={heights.total - X_AXIS}
                  fill="transparent"
                  // The crosshair cursor is the only sign the plot can be dragged to zoom.
                  className={`touch-none ${times.length > MIN_ZOOM_BUCKETS ? 'cursor-crosshair' : ''}`}
                  onPointerDown={onPointerDown}
                  onPointerMove={onPointerMove}
                  onPointerUp={onPointerUp}
                  onPointerCancel={() => setDrag(null)}
                  onPointerLeave={() => (dragRef.current ? undefined : setHover(null))}
                />
              </svg>

              {/* Event names, where each event enters the range (its start, or the left edge). */}
              {shownEvents.map((event, index) =>
                xOfT(event.to) < 0 || xOfT(event.from) > plotWidth - 24 ? null : (
                  <span
                    key={`${event.kind}:${event.start}`}
                    className="pointer-events-none absolute flex items-center gap-1.5 text-2xs leading-4 font-semibold whitespace-nowrap text-accent-amber"
                    style={{ left: Math.max(0, xOfT(event.from)) + 6, top: 4 + (index % 2) * 16 }}
                  >
                    <i className="ti ti-flag text-xs" aria-hidden="true" />
                    {t(EVENT_LABEL[event.kind])}
                  </span>
                ),
              )}

              {highlights.map((mark) => {
                if (!mark.label) return null;
                const center = mark.kind === 'span' ? (x(mark.from) + x(mark.to)) / 2 : x(mark.index);
                if (center < 0 || center > plotWidth) return null;
                const ringY = mark.kind === 'point' ? yOf(mark.value) : 0;
                const top =
                  mark.kind === 'span'
                    ? mark.labelAt === 'bottom'
                      ? heights.total - X_AXIS - 26
                      : 4
                    : ringY < PRICE_TOP + 40
                      ? ringY + 12
                      : ringY - 34;
                return (
                  <span
                    key={`label:${mark.kind}:${mark.kind === 'span' ? mark.from : mark.index}`}
                    className="pointer-events-none absolute -translate-x-1/2 rounded-sm border border-line-hover bg-bg-elevated px-2 py-0.5 text-xs font-medium whitespace-nowrap text-ink tabular-nums shadow-float"
                    style={{ left: Math.min(Math.max(center, 90), plotWidth - 90), top }}
                  >
                    {mark.label}
                  </span>
                );
              })}

              {/* Every pane's bottom edge resizes it. Before the labels, so their × stays on top. */}
              {hasData ? (
                <>
                  <PaneEdge y={heights.price} {...edgeProps('price', t('chart.pane.price'), heights.price)} />
                  {panes.map((pane) => (
                    <PaneEdge key={pane.key} y={pane.top + pane.height} {...edgeProps(pane.key, t(PANE_META[pane.key].label), pane.height)} />
                  ))}
                </>
              ) : null}

              {/* Pane labels, each with its own remove. */}
              {panes.map((pane) => {
                const status = paneStatus(pane.key);
                return (
                  <div key={pane.key}>
                    <span className="absolute left-1.5 flex items-center gap-1.5 text-2xs leading-4 text-ink-dim" style={{ top: pane.top + 3 }}>
                      {paneLabel(pane.key)}
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        static
                        className="size-4.5 rounded-sm text-ink-dim hover:text-ink"
                        aria-label={t('chart.pane.remove', { name: t(PANE_META[pane.key].label) })}
                        title={t('chart.pane.remove', { name: t(PANE_META[pane.key].label) })}
                        onClick={() => onRemovePane(pane.key)}
                      >
                        <i className="ti ti-x text-xs" aria-hidden="true" />
                      </Button>
                    </span>
                    {status ? (
                      <div className="absolute inset-x-0 flex items-center justify-center" style={{ top: pane.top + 14, height: pane.height - 14 }}>
                        {notEnough(status.have, status.need)}
                      </div>
                    ) : null}
                  </div>
                );
              })}

              {timeTicks.map((tick, index) =>
                dragPills.some((pill) => Math.abs(pill.px - xOfT(tick)) < PILL_CLEARANCE) ? null : (
                <span
                  key={tick}
                  className="absolute text-2xs leading-3 whitespace-nowrap text-ink-faint tabular-nums"
                  style={{
                    left: xOfT(tick),
                    top: heights.total - X_AXIS + 6,
                    transform: index === 0 ? 'none' : index === timeTicks.length - 1 ? 'translateX(-100%)' : 'translateX(-50%)',
                  }}
                >
                  {formatTick(tick, tMax - tMin)}
                </span>
                ),
              )}
              {dragPills.map((pill, index) => (
                <span
                  key={index}
                  className="pointer-events-none absolute rounded-sm border border-line-hover bg-bg-elevated px-1.5 text-2xs leading-4 whitespace-nowrap text-ink tabular-nums"
                  style={{
                    left: Math.min(Math.max(pill.px, 48), plotWidth - 48),
                    top: heights.total - X_AXIS + 3,
                    transform: 'translateX(-50%)',
                  }}
                >
                  {formatHover(pill.t)}
                </span>
              ))}

              <Tooltip open={hover !== null && hoverRows.length > 0}>
                <TooltipContent anchor={crosshairAnchor} side="right" align="start" sideOffset={14} className="w-52 max-w-none px-2.5 py-2">
                  {hoverBucket ? (
                    <div className="flex flex-col">
                      <span className="mb-0.5 font-semibold text-ink">{formatHover(hoverBucket.t)}</span>
                      {hoverRows.map((row) => (
                        <span key={row.key} className="flex h-5 items-center gap-2 text-ink-soft">
                          {row.swatch}
                          {row.label}
                          <b className="ml-auto font-semibold text-ink tabular-nums">{row.value}</b>
                        </span>
                      ))}
                      {hoverTrades.map((trade, index) => (
                        <span key={`trade:${index}`} className="flex h-5 items-center gap-2 text-accent-primary-soft tabular-nums">
                          <i className={`ti ${trade.side === 'buy' ? 'ti-triangle-filled' : 'ti-triangle-inverted-filled'} text-xs`} aria-hidden="true" />
                          {t(trade.side === 'buy' ? 'chart.trade.buy' : 'chart.trade.sell', { n: trade.quantity, price: `${fmt(trade.price)} pt` })}
                        </span>
                      ))}
                      {hoverEvents.map((event) => (
                        <span key={`${event.kind}:${event.start}`} className="mt-1 flex h-5 items-center gap-2 border-t border-line pt-1 font-medium text-accent-amber">
                          <i className="ti ti-flag text-xs" aria-hidden="true" />
                          {t(EVENT_LABEL[event.kind])}
                        </span>
                      ))}
                    </div>
                  ) : null}
                </TooltipContent>
              </Tooltip>
            </div>

            {/* The levels ladder: the chart's own price axis, extended. */}
            <div className="relative shrink-0" style={{ width: ladderWidth, height: heights.total - X_AXIS }}>
              <div className="absolute inset-y-0 left-0 w-px bg-line" aria-hidden="true" />
              <svg width={LADDER_TICKS} height={heights.price} className="absolute top-0 left-0" aria-hidden="true">
                {laidLevels.filter((level) => level.pinned === null).map((level) => (
                  <polyline
                    key={level.keys.join()}
                    fill="none"
                    stroke="var(--color-line-hover)"
                    points={`0,${level.anchorY} 24,${level.anchorY} 36,${level.labelY}`}
                  />
                ))}
              </svg>
              {priceTicks.map((tick) => (
                <span key={tick} className="absolute left-2 -translate-y-1/2 text-2xs leading-3 text-ink-faint tabular-nums" style={{ top: yOf(tick) }}>
                  {fmt(tick)}
                </span>
              ))}
              {panes.flatMap((pane) =>
                paneTicks(pane).map((tick) => (
                  <span key={`${pane.key}:${tick.label}`} className="absolute left-2 -translate-y-1/2 text-2xs leading-3 text-ink-faint tabular-nums" style={{ top: tick.y }}>
                    {tick.label}
                  </span>
                )),
              )}
              {laidLevels.map((level) => {
                const first = level.keys[0];
                const meta = LEVEL_META[first];
                const label = level.keys.map((key, index) => t(index === 0 ? LEVEL_META[key].label : LEVEL_META[key].inline)).join(' · ');
                const distance = levels.cheapest !== null && !level.keys.includes('cheapest') ? Math.round(level.price - levels.cheapest) : null;
                const hint = level.keys.map((key) => levelHints[key]).find(Boolean);
                const row = (
                  <span
                    className={`absolute flex h-5 items-center gap-1.5 rounded-sm px-1.5 text-xs whitespace-nowrap text-ink-soft ${
                      level.keys.includes('cheapest') ? 'bg-chart-lowest/14' : hint ? 'hover:bg-fill' : ''
                    }`}
                    style={{ left: LADDER_TICKS, right: 0, top: level.labelY - 10 }}
                  >
                    <Swatch color={meta.color} style={meta.style} />
                    <span className="min-w-0 truncate">
                      {level.pinned ? <span aria-hidden="true">{level.pinned === 'up' ? '↑ ' : '↓ '}</span> : null}
                      {label}
                    </span>
                    <b
                      className="ml-auto text-sm font-semibold tabular-nums"
                      style={{ color: level.keys.includes('cheapest') ? 'var(--color-chart-lowest)' : 'var(--color-ink)' }}
                    >
                      {level.price}
                    </b>
                    {wide ? (
                      <i className="w-6.5 text-right text-2xs not-italic text-ink-dim tabular-nums">
                        {distance === null || distance === 0 ? '' : `${distance > 0 ? '+' : '−'}${Math.abs(distance)}`}
                      </i>
                    ) : null}
                  </span>
                );
                return hint ? (
                  <Tooltip key={level.keys.join()}>
                    <TooltipTrigger render={<span tabIndex={0} className="focus-visible:outline-none" />}>{row}</TooltipTrigger>
                    <TooltipContent side="left" className="max-w-64">
                      <span className="block font-semibold text-ink">
                        {label} {level.price}
                      </span>
                      {hint}
                    </TooltipContent>
                  </Tooltip>
                ) : (
                  <span key={level.keys.join()}>{row}</span>
                );
              })}
            </div>
          </>
        )}
      </div>
    </div>
  );
}

export { WIDE_CHART_MIN, LADDER_WIDE, LADDER_NARROW, Swatch, StartsLate };
