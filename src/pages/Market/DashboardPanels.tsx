/**
 * Overview's live panels: Sellers and Price 24h.
 *
 * These were Quick View, moved here from Home's Overview tab. The redesign (2026-12,
 * `.claude/design/overview-redesign-2026-12.md`) put Sellers first in the reading order, beside
 * the decision card; Price 24h now carries the Buy at / Sell at lines and the 30-day range, and
 * its three signals moved to Market health.
 */
import { useEffect, useMemo, useState } from 'react';
import { Button } from '@/components/ui/button';
import { EmptyState } from '@/components/ui/empty-state';
import { Skeleton } from '@/components/ui/skeleton';
import { Panel, PanelHeader, PanelTitle } from '@/components/ui/panel';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { formatHomeErrorMessage } from '../../lib/homeErrorHandling';
import { copyWhisperMessage } from '../../lib/marketMessages';
import { resolveLocalizedName } from '../../lib/itemNames';
import { useTranslation } from '../../i18n';
import type { TranslationKey } from '../../i18n/en';
import { useAppStore } from '../../stores/useAppStore';
import { MarketStatus } from './parts';
import type { PriceRange30d, WfmTopSellOrder } from '../../types';

const COPY_RESET_DELAY_MS = 1800;

const TREND_CHART_WIDTH = 300;
const TREND_CHART_HEIGHT = 56;
/** Vertical inset so the stroke and the end dot aren't clipped at the extremes. */
const TREND_CHART_INSET = 5;

interface TrendChartGeometry {
  line: string;
  area: string;
  min: number;
  max: number;
  first: number;
  last: number;
  lastX: number;
  lastY: number;
  yOf: (value: number) => number;
}

/**
 * Geometry for the 24h price-trend chart: a line path plus the closed area beneath it, and the
 * end-point coordinates so the caller can mark "where the price is now". Flat series (every
 * bucket identical) fall back to a mid-height line rather than dividing by a zero range.
 */
function buildTrendChartGeometry(points: number[], guides: number[] = []): TrendChartGeometry | null {
  if (points.length === 0) {
    return null;
  }

  const safePoints = points.length === 1 ? [points[0], points[0]] : points;
  const max = Math.max(...safePoints);
  const min = Math.min(...safePoints);
  // The buy and sell lines widen the frame so they are always on it; the corner labels still
  // report the price's own range.
  const frameMax = Math.max(max, ...guides);
  const frameMin = Math.min(min, ...guides);
  const range = frameMax - frameMin;
  const usableHeight = TREND_CHART_HEIGHT - TREND_CHART_INSET * 2;
  const step = TREND_CHART_WIDTH / (safePoints.length - 1);
  const yOf = (value: number) =>
    range === 0
      ? TREND_CHART_HEIGHT / 2
      : TREND_CHART_INSET + (1 - (value - frameMin) / range) * usableHeight;

  const coordinates = safePoints.map((value, index) => ({ x: index * step, y: yOf(value) }));

  const line = coordinates
    .map((point, index) => `${index === 0 ? 'M' : 'L'}${point.x.toFixed(1)},${point.y.toFixed(1)}`)
    .join(' ');
  const lastPoint = coordinates[coordinates.length - 1];

  return {
    line,
    area: `${line} L${TREND_CHART_WIDTH},${TREND_CHART_HEIGHT} L0,${TREND_CHART_HEIGHT} Z`,
    min,
    max,
    first: safePoints[0],
    last: safePoints[safePoints.length - 1],
    lastX: lastPoint.x,
    lastY: lastPoint.y,
    yOf,
  };
}

type MarketPositionTone = 'green' | 'blue' | 'muted';

/**
 * Where the live cheapest listing sits relative to the analysis pipeline's recommended entry and
 * exit prices — the "should I be buying or selling right now?" read that the raw numbers alone
 * don't make obvious. Returns `null` when the analysis hasn't produced both bounds yet, so the
 * badge is simply absent rather than showing a guess.
 */
function buildMarketPosition(
  cheapestPrice: number | null,
  entryPrice: number | null,
  exitPrice: number | null,
): { labelKey: TranslationKey; tone: MarketPositionTone } | null {
  if (cheapestPrice === null || entryPrice === null || exitPrice === null) {
    return null;
  }
  if (cheapestPrice <= entryPrice) {
    return { labelKey: 'ov.pos.nearEntry', tone: 'green' };
  }
  if (cheapestPrice >= exitPrice) {
    return { labelKey: 'ov.pos.nearExit', tone: 'blue' };
  }
  return { labelKey: 'ov.pos.fairValue', tone: 'muted' };
}

/** How close a listing is to the cheapest one — drives the green/amber row highlighting. */
type SellerPriceTier = 'cheapest' | 'near' | 'normal';

/** Listings within this many platinum of the cheapest are worth flagging as still competitive. */
const NEAR_CHEAPEST_PLATINUM = 2;

function getSellerPriceTier(platinum: number, cheapestPrice: number): SellerPriceTier {
  if (platinum === cheapestPrice) {
    return 'cheapest';
  }
  if (platinum - cheapestPrice <= NEAR_CHEAPEST_PLATINUM) {
    return 'near';
  }
  return 'normal';
}




/**
 * A seller listing you can click to copy the whisper. **The shipped app's "seller card"** — name,
 * quantity, price — registered in `ELEMENTS.md` §4.
 *
 * It existed twice in this file, once in the top-5 list and once in the View-all dialog, differing
 * only in whether the meta line included the seller's status. Now one component with a `showStatus`
 * flag, so the dialog can never drift from the list it is "more of".
 *
 * The copy affordance sits on every row rather than on hover: at a glance it has to be obvious the
 * row does something, and a hover-only hint is invisible until you have already guessed.
 */
function SellerRow({
  order,
  tier,
  copied,
  showStatus = false,
  onCopy,
}: {
  order: WfmTopSellOrder;
  tier: SellerPriceTier;
  copied: boolean;
  showStatus?: boolean;
  onCopy: () => void;
}) {
  const { t } = useTranslation();
  // Cheapest (and anything tied with it) reads green; within a couple of platinum is still
  // competitive, so it reads amber. Everything else is neutral.
  const edge =
    tier === 'cheapest'
      ? 'border-l-accent-green'
      : tier === 'near'
        ? 'border-l-accent-amber'
        : 'border-l-line-strong';
  const price =
    tier === 'cheapest' ? 'text-accent-green' : tier === 'near' ? 'text-accent-amber' : 'text-ink';

  return (
    <Button
      variant="ghost"
      static
      onClick={onCopy}
      title={t('ov.copyWhisperTitle', { user: order.username })}
      className={`h-auto w-full justify-start gap-3 rounded-md border border-line border-l-[3px] bg-bg-base px-3 py-2 text-left hover:border-accent-blue/35 hover:bg-bg-elevated ${edge}`}
    >
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="truncate font-mono text-xs font-bold text-ink">{order.username}</span>
        <span className="truncate font-mono text-2xs font-normal text-ink-dim">
          {t('pf.qtyValue', { n: order.quantity })}
          {order.rank !== null && order.rank !== undefined
            ? ` · ${t('pf.rank')} ${order.rank}`
            : ''}
          {showStatus && order.status ? ` · ${order.status}` : ''}
        </span>
      </span>
      <span className={`shrink-0 font-mono text-sm font-bold tabular-nums ${price}`}>
        {order.platinum} pt
      </span>
      <span
        className={`shrink-0 rounded-sm border px-1.5 py-0.5 font-mono text-2xs ${
 copied
 ? 'border-accent-green/45 bg-accent-green/10 text-accent-green'
 : 'border-line text-ink-dim'
 }`}
        aria-hidden="true"
      >
        {copied ? t('common.copied') : t('ov.copyShort')}
      </span>
    </Button>
  );
}

/**
 * Sellers: the five cheapest live listings, Copy per row, View all. Split out of Quick View in the
 * layout pass (`layout-pass-2026-12.md` §1); Quick View's posture box became the decision strip
 * above and its chart became `PriceSignalsPanel` beside this one.
 *
 * The market-position status ("Within fair value") moved here from Quick View's header: it is a
 * read on these listings, so it heads them.
 */
export function SellersPanel() {
  const { t } = useTranslation();
  const quickView = useAppStore((s) => s.quickView);
  const loadQuickViewItem = useAppStore((state) => state.loadQuickViewItem);
  const analysis = useAppStore((state) => state.selectedMarketAnalysis);
  const analysisLoading = useAppStore((state) => state.selectedMarketAnalysisLoading);
  const sellerMode = useAppStore((state) => state.sellerMode);
  const setSellerMode = useAppStore((state) => state.setSellerMode);
  const [copiedOrderId, setCopiedOrderId] = useState<string | null>(null);
  const [copyFeedback, setCopyFeedback] = useState<string | null>(null);
  const [viewAllOpen, setViewAllOpen] = useState(false);

  const selectedItem = quickView.selectedItem;
  const itemNameMap = useAppStore((s) => s.itemNameMap);
  const selectedItemName = selectedItem ? resolveLocalizedName(itemNameMap, selectedItem) : '';
  // Full snapshot, cheapest first — drives both the top-5 list and the "View All" popup.
  const allOrders = useMemo(
    () => [...quickView.sellOrders].sort((a, b) => a.platinum - b.platinum),
    [quickView.sellOrders],
  );
  const mainOrder = allOrders[0] ?? null;
  const topSellers = allOrders.slice(0, 5);
  const cheapestPrice = mainOrder?.platinum ?? null;
  // Both bounds come from the shared analysis pipeline (the same numbers the Market analysis
  // shows), so the position badge agrees with the full analysis rather than re-deriving its own.
  const marketPosition = buildMarketPosition(
    cheapestPrice,
    analysis?.headline.entryPrice ?? null,
    analysis?.headline.exitPrice ?? null,
  );

  useEffect(() => {
    setCopiedOrderId(null);
    setCopyFeedback(null);
    setViewAllOpen(false);
  }, [selectedItem?.slug]);

  const handleCopy = async (order: WfmTopSellOrder) => {
    if (!selectedItem) {
      return;
    }

    try {
      await copyWhisperMessage(
        { username: order.username, platinum: order.platinum, rank: order.rank, maxRank: selectedItem.maxRank },
        selectedItem.name,
      );
      setCopiedOrderId(order.orderId);
      setCopyFeedback(null);
      window.setTimeout(
        () => setCopiedOrderId((current) => (current === order.orderId ? null : current)),
        COPY_RESET_DELAY_MS,
      );
    } catch {
      setCopiedOrderId(null);
      setCopyFeedback(
        formatHomeErrorMessage('dashboard-quick-view-copy', new Error('copy failed')),
      );
    }
  };

  return (
    <Panel className="h-full gap-0">
      <PanelHeader>
        <div className="flex min-w-0 items-baseline gap-2">
          <PanelTitle variant="heading">{t('mkt.sellers')}</PanelTitle>
          {allOrders.length > 0 ? (
            <span className="text-xs text-ink-dim tabular-nums">{t('mkt.sellersOnline', { n: allOrders.length })}</span>
          ) : null}
        </div>
        {marketPosition ? (
          <MarketStatus tone={marketPosition.tone === 'muted' ? 'neutral' : marketPosition.tone}>
            {t(marketPosition.labelKey)}
          </MarketStatus>
        ) : analysisLoading ? (
          <MarketStatus>{t('hm.building')}</MarketStatus>
        ) : null}
      </PanelHeader>

      <div className="relative flex min-h-20 flex-1 flex-col gap-3 p-4">
        {!selectedItem ? (
          <EmptyState
            icon="ti-search"
            title={t('ov.searchToLoadQv')}
            detail={t('ov.autocompleteHint')}
          />
        ) : null}

        {selectedItem && quickView.loading ? (
          <Skeleton type="table-row@5" leafClassName="h-9" />
        ) : null}

        {selectedItem && !quickView.loading && quickView.errorMessage ? (
          <EmptyState
            icon="ti-alert-triangle"
            title={t('ov.qvFailed')}
            detail={quickView.errorMessage}
            action={
              <Button
                variant="outline"
                size="sm"
                onClick={() => {
                  void loadQuickViewItem(selectedItem);
                }}
              >
                {t('ov.retryQuickView')}
              </Button>
            }
          />
        ) : null}

        {selectedItem && !quickView.loading && !quickView.errorMessage && !mainOrder ? (
          <EmptyState
            icon="ti-search-off"
            title={t('ov.noOnlineOrders')}
            detail={t('ov.noOnlineOrdersDetail', { item: selectedItemName })}
          />
        ) : null}

        {selectedItem && mainOrder && !quickView.loading && !quickView.errorMessage ? (
          <>
            <div className="flex flex-col gap-1.5">
              {topSellers.map((order) => (
                <SellerRow
                  key={order.orderId}
                  order={order}
                  tier={cheapestPrice !== null ? getSellerPriceTier(order.platinum, cheapestPrice) : 'normal'}
                  copied={copiedOrderId === order.orderId}
                  onCopy={() => void handleCopy(order)}
                />
              ))}
            </div>

            {/* The row stretches to its neighbour. A short list says why and offers the sellers it
                left out (the seller mode: in game only, or online too), so the room under it is
                a choice and not a hole. View all sits at the bottom either way. */}
            <div className="mt-auto flex flex-wrap items-center gap-3">
              {allOrders.length > topSellers.length ? (
                <Button
                  variant="secondary"
                  size="sm"
                  className="h-7 border-line px-2.5 text-xs"
                  onClick={() => setViewAllOpen(true)}
                >
                  {t('ov.viewAllCount', { n: allOrders.length })}
                </Button>
              ) : null}
              {topSellers.length < 5 && sellerMode === 'ingame' ? (
                <>
                  <span className="text-xs text-ink-dim">{t('mkt.noMoreInGame')}</span>
                  <Button variant="ghost" size="sm" className="ml-auto" onClick={() => setSellerMode('ingame-online')}>
                    {t('mkt.includeOnline')}
                  </Button>
                </>
              ) : null}
            </div>

            {copyFeedback ? (
              <p className="text-xs text-accent-green">{copyFeedback}</p>
            ) : null}
          </>
        ) : null}
      </div>

      {/* The hand-rolled portal + `modal-backdrop` + `useModalA11y` is gone: `Dialog` owns the
          backdrop, the focus trap, Escape and focus restore, and it is the app's only modal. */}
      <Dialog open={viewAllOpen && Boolean(selectedItem)} onOpenChange={setViewAllOpen}>
        <DialogContent className="max-w-lg gap-0 overflow-hidden p-0">
          <DialogHeader className="border-b border-line px-4 py-3">
            <DialogTitle>{selectedItemName}</DialogTitle>
            <DialogDescription>
              {t('ov.listingsCheapestFirst', { n: allOrders.length })}
            </DialogDescription>
          </DialogHeader>

          {/* Same row as the top-5 list — literally the same component — so the dialog reads as
              "more of that list" rather than a second design. */}
          <div className="flex min-h-0 flex-1 flex-col gap-1.5 overflow-y-auto p-3">
            {allOrders.map((order) => (
              <SellerRow
                key={order.orderId}
                order={order}
                tier={cheapestPrice !== null ? getSellerPriceTier(order.platinum, cheapestPrice) : 'normal'}
                copied={copiedOrderId === order.orderId}
                showStatus
                onCopy={() => void handleCopy(order)}
              />
            ))}
          </div>

          {copyFeedback ? (
            <p className="border-t border-line px-4 py-2 text-xs text-accent-green">
              {copyFeedback}
            </p>
          ) : null}
        </DialogContent>
      </Dialog>
    </Panel>
  );
}

/**
 * Price 24h (redesign 2026-12): the 24h cheapest-price line with the verdict's Buy at and Sell at
 * drawn across it, and under it where today's price sits in the last 30 days. The three signals
 * that sat here moved to Market health beside it. The chart takes whatever height its row gives
 * it, so the panel matches its neighbour without a gap.
 */
export function PricePanel() {
  const { t } = useTranslation();
  const selectedItem = useAppStore((s) => s.quickView.selectedItem);
  const sparklinePoints = useAppStore((state) => state.quickView.sparklinePoints);
  const sparklineLoading = useAppStore((state) => state.quickView.sparklineLoading);
  const quickViewLoading = useAppStore((state) => state.quickView.loading);
  const analysis = useAppStore((state) => state.selectedMarketAnalysis);
  const entry = analysis?.headline.entryPrice ?? null;
  const exit = analysis?.headline.exitPrice ?? null;
  const range = analysis?.priceRange30d ?? null;
  const first = sparklinePoints[0];
  const last = sparklinePoints[sparklinePoints.length - 1];
  const changePercent =
    sparklinePoints.length > 1 && first > 0 ? ((last - first) / first) * 100 : null;

  return (
    <Panel className="h-full gap-0">
      <PanelHeader>
        <PanelTitle variant="heading">{t('mkt.price24h')}</PanelTitle>
        {changePercent !== null ? (
          <span
            className={`text-sm font-semibold tabular-nums ${
              changePercent > 0 ? 'text-accent-green' : changePercent < 0 ? 'text-accent-red' : 'text-ink-dim'
            }`}
          >
            {changePercent > 0 ? '+' : ''}
            {changePercent.toFixed(1)}%
          </span>
        ) : null}
      </PanelHeader>
      <div className="flex min-h-0 flex-1 flex-col gap-3 p-4 pt-2">
        {selectedItem && quickViewLoading ? (
          <Skeleton type="image" className="flex-1" leafClassName="h-full min-h-24" />
        ) : selectedItem ? (
          <PriceTrendChart points={sparklinePoints} loading={sparklineLoading} entry={entry} exit={exit} />
        ) : (
          <div className="min-h-24 flex-1" />
        )}
        <PriceRangeBar range={range} current={last ?? null} />
      </div>
    </Panel>
  );
}

/** Where today's price sits among the last 30 days' daily prices. Nothing when there are too few
 *  days to call it a range (the backend returns no bounds then). */
function PriceRangeBar({ range, current }: { range: PriceRange30d | null; current: number | null }) {
  const { t } = useTranslation();
  if (!range || range.low === null || range.high === null) {
    return null;
  }
  const span = range.high - range.low;
  const at = (value: number) => (span <= 0 ? 50 : Math.min(100, Math.max(0, ((value - range.low!) / span) * 100)));
  const medianAt = range.median !== null ? at(range.median) : null;
  const currentAt = current !== null ? at(current) : null;

  return (
    <div className="flex flex-col gap-2 border-t border-line pt-3">
      <div className="flex items-baseline gap-2">
        <span className="text-xs text-ink-dim">{t('mkt.range30d')}</span>
        {range.cheaperThanPct !== null ? (
          <span className="ml-auto text-sm font-medium text-ink tabular-nums">
            {t('mkt.range30dCheaper', { n: Math.round(range.cheaperThanPct) })}
          </span>
        ) : null}
      </div>
      <div className="relative h-3" aria-hidden="true">
        <div className="absolute inset-x-0 top-[3px] h-1.5 rounded-full bg-fill" />
        {medianAt !== null ? (
          <div className="absolute top-0 h-3 w-0.5 rounded-full bg-ink-dim" style={{ left: `calc(${medianAt}% - 1px)` }} />
        ) : null}
        {currentAt !== null ? (
          <div
            className="absolute top-0 size-3 rounded-full bg-ink shadow-[0_0_0_3px_var(--color-bg-panel)]"
            style={{ left: `calc(${currentAt}% - 6px)` }}
          />
        ) : null}
      </div>
      <div className="relative h-4 text-2xs text-ink-dim tabular-nums">
        <span className="absolute left-0">{Math.round(range.low)} pt</span>
        {range.median !== null && medianAt !== null && medianAt > 18 && medianAt < 82 ? (
          <span className="absolute -translate-x-1/2" style={{ left: `${medianAt}%` }}>
            {t('mkt.range30dMedian', { price: Math.round(range.median) })}
          </span>
        ) : null}
        <span className="absolute right-0">{Math.round(range.high)} pt</span>
      </div>
    </div>
  );
}

/**
 * The 24h low-price move: the line, the range it travelled (min/max in the corners), where it is
 * now, and the verdict's Buy at / Sell at as dashed lines. Points are the last 24 analytics
 * buckets' lowest-sell values (see `extractQuickViewSparklinePoints`).
 */
function PriceTrendChart({
  points,
  loading,
  entry,
  exit,
}: {
  points: number[];
  loading: boolean;
  entry: number | null;
  exit: number | null;
}) {
  const { t } = useTranslation();
  const guides = [entry, exit].filter((value): value is number => value !== null);
  const geometry = buildTrendChartGeometry(points, guides);

  if (!geometry) {
    return loading ? (
      <Skeleton type="image" className="flex-1" leafClassName="h-full min-h-24" />
    ) : (
      <div className="min-h-24 flex-1" />
    );
  }

  const change = geometry.last - geometry.first;
  // Green up, red down, muted flat — profit and loss, the meanings the accents already carry.
  const stroke =
    change > 0 ? 'text-accent-green' : change < 0 ? 'text-accent-red' : 'text-chart-lowest';
  const percentY = (y: number) => `${(y / TREND_CHART_HEIGHT) * 100}%`;

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2">
      <div className={`relative min-h-24 flex-1 rounded-md bg-bg-base ${stroke}`}>
        <svg
          viewBox={`0 0 ${TREND_CHART_WIDTH} ${TREND_CHART_HEIGHT}`}
          preserveAspectRatio="none"
          role="img"
          className="absolute inset-0 block size-full"
          aria-label={t('ov.trend24hAria', {
            min: String(Math.round(geometry.min)),
            max: String(Math.round(geometry.max)),
          })}
        >
          {exit !== null ? (
            <line
              x1={0}
              x2={TREND_CHART_WIDTH}
              y1={geometry.yOf(exit)}
              y2={geometry.yOf(exit)}
              className="text-chart-exit"
              stroke="currentColor"
              strokeWidth={1.5}
              strokeDasharray="5 5"
              vectorEffect="non-scaling-stroke"
            />
          ) : null}
          {entry !== null ? (
            <line
              x1={0}
              x2={TREND_CHART_WIDTH}
              y1={geometry.yOf(entry)}
              y2={geometry.yOf(entry)}
              className="text-chart-entry"
              stroke="currentColor"
              strokeWidth={1.5}
              strokeDasharray="5 5"
              vectorEffect="non-scaling-stroke"
            />
          ) : null}
          {/* `currentColor` on both, so the tone is set once on the wrapper and the fill is the
              same hue at 12% rather than a second colour to keep in sync. */}
          <path d={geometry.area} fill="currentColor" opacity={0.12} stroke="none" />
          <path
            d={geometry.line}
            fill="none"
            stroke="currentColor"
            strokeWidth={1.5}
            vectorEffect="non-scaling-stroke"
            strokeLinejoin="round"
          />
        </svg>
        {/* The end dot is HTML, not an SVG circle: the chart stretches to its row, and a circle
            in a non-uniformly scaled SVG would draw as an ellipse. */}
        <span
          className="pointer-events-none absolute size-1.5 -translate-x-1/2 -translate-y-1/2 rounded-full bg-current"
          style={{ left: `${(geometry.lastX / TREND_CHART_WIDTH) * 100}%`, top: percentY(geometry.lastY) }}
          aria-hidden="true"
        />
        <span className="pointer-events-none absolute top-1 right-1.5 text-2xs tabular-nums text-ink-faint">
          {Math.round(geometry.max)}
        </span>
        <span className="pointer-events-none absolute right-1.5 bottom-1 text-2xs tabular-nums text-ink-faint">
          {Math.round(geometry.min)}
        </span>
      </div>
      <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-ink-dim tabular-nums">
        <span className="flex items-center gap-1.5">
          <span className={`h-0.5 w-3 bg-current ${stroke}`} aria-hidden="true" />
          {t('mkt.strip.cheapestNow')}
        </span>
        {entry !== null ? (
          <span className="flex items-center gap-1.5">
            <span className="w-3 border-t-2 border-dashed border-chart-entry" aria-hidden="true" />
            {t('mkt.strip.buyAt')} {Math.round(entry)}
          </span>
        ) : null}
        {exit !== null ? (
          <span className="flex items-center gap-1.5">
            <span className="w-3 border-t-2 border-dashed border-chart-exit" aria-hidden="true" />
            {t('mkt.strip.sellAt')} {Math.round(exit)}
          </span>
        ) : null}
      </div>
    </div>
  );
}
