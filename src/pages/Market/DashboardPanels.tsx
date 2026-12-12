/**
 * Overview's live panels: Sellers and Price 24h + signals.
 *
 * These were Quick View, moved here from Home's Overview tab. The layout pass (2026-12,
 * `.claude/design/layout-pass-2026-12.md` §1) split it: the posture box became the decision
 * strip (`DecisionStrip.tsx`), the seller list and the chart became the two panels below it.
 */
import { useEffect, useMemo, useState } from 'react';
import { Button } from '@/components/ui/button';
import { EmptyState } from '@/components/ui/empty-state';
import { Skeleton } from '@/components/ui/skeleton';
import { Panel, PanelHeader, PanelTitle, PanelWell } from '@/components/ui/panel';
import { Metric, MetricGrid } from '@/components/ui/metric';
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
import { tHealth } from '../../lib/healthLabels';
import { useAppStore } from '../../stores/useAppStore';
import { getRiskTone, getTrendTone } from './posture';
import { MarketStatus } from './parts';
import type { WfmTopSellOrder } from '../../types';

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
}

/**
 * Geometry for the 24h price-trend chart: a line path plus the closed area beneath it, and the
 * end-point coordinates so the caller can mark "where the price is now". Flat series (every
 * bucket identical) fall back to a mid-height line rather than dividing by a zero range.
 */
function buildTrendChartGeometry(points: number[]): TrendChartGeometry | null {
  if (points.length === 0) {
    return null;
  }

  const safePoints = points.length === 1 ? [points[0], points[0]] : points;
  const max = Math.max(...safePoints);
  const min = Math.min(...safePoints);
  const range = max - min;
  const usableHeight = TREND_CHART_HEIGHT - TREND_CHART_INSET * 2;
  const step = TREND_CHART_WIDTH / (safePoints.length - 1);

  const coordinates = safePoints.map((value, index) => ({
    x: index * step,
    y:
      range === 0
        ? TREND_CHART_HEIGHT / 2
        : TREND_CHART_INSET + (1 - (value - min) / range) * usableHeight,
  }));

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
    <Panel className="gap-0">
      <PanelHeader>
        <PanelTitle variant="heading">{t('mkt.sellers')}</PanelTitle>
        {marketPosition ? (
          <MarketStatus tone={marketPosition.tone === 'muted' ? 'neutral' : marketPosition.tone}>
            {t(marketPosition.labelKey)}
          </MarketStatus>
        ) : analysisLoading ? (
          <MarketStatus>{t('hm.building')}</MarketStatus>
        ) : null}
      </PanelHeader>

      <div className="relative flex min-h-20 flex-col gap-3 p-4">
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

            {allOrders.length > topSellers.length ? (
              <Button
                variant="secondary"
                size="sm"
                className="h-7 self-start border-line px-2.5 text-xs"
                onClick={() => setViewAllOpen(true)}
              >
                {t('ov.viewAllCount', { n: allOrders.length })}
              </Button>
            ) : null}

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
 * Price 24h and the three signals, beside Sellers. The signals were meters inside Quick View's
 * posture box; they are plain metrics now. A meter added a bar per figure without adding a fact,
 * and the verdict they used to feed lives in the strip.
 */
export function PriceSignalsPanel() {
  const { t } = useTranslation();
  const selectedItem = useAppStore((s) => s.quickView.selectedItem);
  const sparklinePoints = useAppStore((state) => state.quickView.sparklinePoints);
  const sparklineLoading = useAppStore((state) => state.quickView.sparklineLoading);
  const quickViewLoading = useAppStore((state) => state.quickView.loading);
  const analysis = useAppStore((state) => state.selectedMarketAnalysis);
  const trendDirection = tHealth(t, analysis?.trend.direction);
  const trendConfidence =
    analysis?.trend.confidence != null ? `${Math.round(analysis.trend.confidence)}%` : null;

  return (
    <Panel className="gap-0">
      <PanelHeader>
        <PanelTitle variant="heading">{t('mkt.price24h')}</PanelTitle>
      </PanelHeader>
      <div className="flex min-h-20 flex-col gap-3 p-4">
        {selectedItem && quickViewLoading ? (
          <Skeleton type="image" leafClassName="h-14" />
        ) : selectedItem ? (
          <PriceTrendChart points={sparklinePoints} loading={sparklineLoading} />
        ) : null}
        <PanelWell className="px-3 py-2.5">
          <MetricGrid columns={3} className="grid-cols-3">
            <Metric
              label={t('mkt.liquidity')}
              value={
                analysis?.headline.liquidityScore != null
                  ? `${Math.round(analysis.headline.liquidityScore)}%`
                  : '—'
              }
            />
            <Metric
              label={t('ov.trend')}
              tone={getTrendTone(analysis?.trend.direction)}
              value={
                trendDirection
                  ? trendConfidence
                    ? `${trendDirection} · ${trendConfidence}`
                    : trendDirection
                  : '—'
              }
            />
            <Metric
              label={t('ov.risk')}
              tone={getRiskTone(analysis?.manipulationRisk.riskLevel)}
              value={tHealth(t, analysis?.manipulationRisk.riskLevel) || '—'}
            />
          </MetricGrid>
        </PanelWell>
      </div>
    </Panel>
  );
}

/**
 * The 24h low-price move, in more detail than a bare sparkline: the range it travelled between
 * (min/max), where it ended up, and the net change over the window. Points are the last 24
 * analytics buckets' lowest-sell values (see `extractQuickViewSparklinePoints`).
 */
function PriceTrendChart({ points, loading }: { points: number[]; loading: boolean }) {
  const { t } = useTranslation();
  const geometry = buildTrendChartGeometry(points);

  if (!geometry) {
    return loading ? (
      <div className="flex flex-col gap-1.5">
        <span className="self-end font-mono text-2xs text-ink-dim">{t('hm.building')}</span>
        <Skeleton type="image" leafClassName="h-14" />
      </div>
    ) : null;
  }

  const change = geometry.last - geometry.first;
  const changePercent = geometry.first > 0 ? (change / geometry.first) * 100 : null;
  // Green up, red down, muted flat — profit and loss, the meanings the accents already carry.
  const stroke =
    change > 0 ? 'text-accent-green' : change < 0 ? 'text-accent-red' : 'text-ink-dim';

  return (
    <div className="flex flex-col gap-1.5">
      {/* The panel's title says "Price 24h"; the chart's own label repeated it. */}
      <div className="flex items-baseline justify-end gap-2">
        <span className={`font-mono text-xs font-semibold tabular-nums ${stroke}`}>
          {change > 0 ? '+' : ''}
          {Math.round(change)} pt
          {changePercent !== null ? ` (${change > 0 ? '+' : ''}${changePercent.toFixed(1)}%)` : ''}
        </span>
      </div>
      <div className={`relative rounded-md bg-bg-base p-1 ${stroke}`}>
        <svg
          width="100%"
          height={TREND_CHART_HEIGHT}
          viewBox={`0 0 ${TREND_CHART_WIDTH} ${TREND_CHART_HEIGHT}`}
          preserveAspectRatio="none"
          role="img"
          className="block"
          aria-label={t('ov.trend24hAria', {
            min: String(Math.round(geometry.min)),
            max: String(Math.round(geometry.max)),
          })}
        >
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
          {/* Marks where the price sits now, so the eye lands on the current value first. */}
          <circle cx={geometry.lastX} cy={geometry.lastY} r="3" fill="currentColor" />
        </svg>
        <span className="pointer-events-none absolute top-1 right-1.5 font-mono text-2xs tabular-nums text-ink-faint">
          {Math.round(geometry.max)}
        </span>
        <span className="pointer-events-none absolute right-1.5 bottom-1 font-mono text-2xs tabular-nums text-ink-faint">
          {Math.round(geometry.min)}
        </span>
      </div>
    </div>
  );
}
