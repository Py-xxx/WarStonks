/**
 * The decision strip: the top of Market › Overview, and everything a buy or sell decision needs
 * without scrolling (`.claude/design/layout-pass-2026-12.md` §1).
 *
 * - The item, with the two facts from Item details that move a price (vaulted, ducats) and Wiki.
 * - **One verdict**: the action card built in Rust, vetoes included (§3). It replaced two
 *   verdicts that could disagree on the same item: Quick View's trade posture and Charts'
 *   suggested action. Its reason line carries the confidence; there is no separate badge.
 * - Six numbers in a well: Buy at, Sell at, Net margin, Cheapest now, Top bid, Sold 48h.
 * - Your position, from what is already local: owned (set planner inventory), listed (the cached
 *   trade overview, signed in only) and watching (the watchlist). A part that is not known is
 *   left out, never shown as 0. Nothing here makes a network call.
 * - Watch at <entry> and Sell, so Market can act rather than only copy a whisper.
 *
 * Buyer-side figures belong here (Top bid). What the app does not have is a list of buyers to
 * whisper, like Sellers below: `handoff.md` §4.
 */
import { useEffect, useState } from 'react';
import { Button } from '@/components/ui/button';
import { Metric, MetricGrid } from '@/components/ui/metric';
import { Panel, PanelWell } from '@/components/ui/panel';
import { Skeleton } from '@/components/ui/skeleton';
import { ItemThumb } from '../../components/ListRow';
import { useTranslation } from '../../i18n';
import { tActionRationale, tHealth } from '../../lib/healthLabels';
import { resolveLocalizedName } from '../../lib/itemNames';
import { getBacktestSummary, getSetCompletionOwnedItems, openExternalUrl } from '../../lib/tauriClient';
import { tradeOverviewCache } from '../../lib/tradeCache';
import { resolveWfmAssetUrl } from '../../lib/wfmAssets';
import { useAppStore } from '../../stores/useAppStore';
import type { BacktestSummary, ItemDetailSummary } from '../../types';

/** Same palette the action card used on Charts: green buy, blue hold, red caution, amber wait. */
const VERDICT_TONE: Record<string, string> = {
  green: 'text-accent-green',
  blue: 'text-accent-blue',
  red: 'text-accent-red',
  amber: 'text-accent-amber',
};

/** A track record line needs at least this many graded trades to say anything. */
const MIN_GRADED_FOR_RECORD = 5;

function formatPt(value: number | null | undefined): string {
  return value === null || value === undefined || Number.isNaN(value) ? '—' : `${Math.round(value)} pt`;
}

export function DecisionStrip({
  itemDetails,
  cachedFigureHint,
}: {
  itemDetails: ItemDetailSummary | null;
  /** The "pre-network" marker for figures the live wave recomputes (Sell at, Net margin). */
  cachedFigureHint?: React.ReactNode;
}) {
  const { t } = useTranslation();
  const selectedItem = useAppStore((s) => s.quickView.selectedItem);
  const sellOrders = useAppStore((s) => s.quickView.sellOrders);
  const itemNameMap = useAppStore((s) => s.itemNameMap);
  const analysis = useAppStore((s) => s.selectedMarketAnalysis);
  const analysisLoading = useAppStore((s) => s.selectedMarketAnalysisLoading);
  const analysisError = useAppStore((s) => s.selectedMarketAnalysisError);
  const marketVariants = useAppStore((s) => s.marketVariants);
  const variantKey = useAppStore((s) => s.selectedMarketVariantKey);
  const watchlist = useAppStore((s) => s.watchlist);
  const sellerMode = useAppStore((s) => s.sellerMode);
  const tradeAccount = useAppStore((s) => s.tradeAccount);
  const inventoryEpoch = useAppStore((s) => s.inventoryEpoch);
  const addExplicitItemToWatchlist = useAppStore((s) => s.addExplicitItemToWatchlist);
  const requestTradeListing = useAppStore((s) => s.requestTradeListing);
  const [ownedQuantity, setOwnedQuantity] = useState<number | null>(null);
  const [backtest, setBacktest] = useState<BacktestSummary | null>(null);

  const slug = selectedItem?.slug ?? null;
  /* `failed` is its own phase: a failed build used to read as `loading`, so the verdict and the
     numbers pulsed for ever under the page's error notice. */
  const phase = !selectedItem
    ? 'idle'
    : analysis
      ? 'ready'
      : analysisError && !analysisLoading
        ? 'failed'
        : 'loading';

  useEffect(() => {
    let alive = true;
    setOwnedQuantity(null);
    if (!slug) return;
    getSetCompletionOwnedItems()
      .then((items) => {
        if (alive) setOwnedQuantity(items.find((item) => item.slug === slug)?.quantity ?? null);
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, [slug, inventoryEpoch]);

  useEffect(() => {
    let alive = true;
    getBacktestSummary()
      .then((summary) => {
        if (alive) setBacktest(summary);
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, []);

  const name = selectedItem ? resolveLocalizedName(itemNameMap, selectedItem) : '';
  const variant = marketVariants.find((entry) => entry.key === variantKey) ?? null;
  const entry = analysis?.headline.entryPrice ?? null;
  const exit = analysis?.headline.exitPrice ?? null;
  const cheapestNow = sellOrders.length > 0 ? Math.min(...sellOrders.map((order) => order.platinum)) : null;
  const card = analysis?.actionCard ?? null;

  // ---- Your position (local data only) ----
  const watched = slug ? watchlist.find((item) => item.slug === slug && item.variantKey === variantKey) : undefined;
  const listedOrders =
    slug && tradeAccount
      ? (tradeOverviewCache.get(sellerMode)?.sellOrders ?? []).filter(
          (order) =>
            order.orderType === 'sell' &&
            order.slug === slug &&
            (variant?.rank == null || order.rank === variant.rank),
        )
      : [];
  const positionParts: string[] = [];
  if (ownedQuantity !== null && ownedQuantity > 0) {
    positionParts.push(t('mkt.strip.owned', { n: ownedQuantity }));
  }
  if (listedOrders.length > 0) {
    positionParts.push(
      t('mkt.strip.listed', {
        n: listedOrders.reduce((sum, order) => sum + order.quantity, 0),
        price: formatPt(Math.min(...listedOrders.map((order) => order.yourPrice))),
      }),
    );
  }
  if (watched) {
    positionParts.push(t('mkt.strip.watching', { price: formatPt(watched.targetPrice) }));
  }
  const positionLine = positionParts.join(' · ');

  // ---- Track record for this verdict, current rules only ----
  const recordStats = card ? backtest?.buyTradeStats.find((stats) => stats.label === card.suggestedAction) : undefined;
  const recordLine =
    card &&
    recordStats &&
    recordStats.tradeCount >= MIN_GRADED_FOR_RECORD &&
    recordStats.hitRate !== null &&
    recordStats.medianReturnPct !== null
      ? t('mkt.strip.trackRecord', {
          action: tHealth(t, card.suggestedAction),
          hit: Math.round(recordStats.hitRate * 100),
          n: recordStats.tradeCount,
          ret: `${recordStats.medianReturnPct >= 0 ? '+' : ''}${recordStats.medianReturnPct.toFixed(1)}%`,
        })
      : null;

  const loadingValue = <Skeleton type="text" leafClassName="h-5 w-14" />;
  const value = (text: string) => (phase === 'loading' ? loadingValue : text);

  return (
    <Panel className="gap-4 p-4">
      <div className="flex flex-wrap items-start gap-x-8 gap-y-3">
        <div className="flex min-w-0 items-center gap-3">
          <ItemThumb
            src={resolveWfmAssetUrl(itemDetails?.imagePath ?? selectedItem?.imagePath, slug) ?? null}
            fallback={(name || '?').slice(0, 1)}
            size="size-14"
          />
          <div className="flex min-w-0 flex-col gap-1">
            <span className="truncate text-lg font-semibold text-ink">
              {name || t('ov.searchToLoadQv')}
              {variant && marketVariants.length > 1 ? (
                <span className="ml-2 text-sm font-normal text-ink-dim">{variant.label}</span>
              ) : null}
            </span>
            <div className="flex min-w-0 flex-wrap items-center gap-x-2 text-xs text-ink-dim tabular-nums">
              {itemDetails?.vaulted ? <span>{t('scan.vaulted')}</span> : null}
              {itemDetails?.vaulted && itemDetails?.ducats ? <span aria-hidden="true">·</span> : null}
              {itemDetails?.ducats ? <span>{t('evt.ducatsSuffix', { n: itemDetails.ducats })}</span> : null}
              {itemDetails?.wikiLink ? (
                <>
                  {itemDetails.vaulted || itemDetails.ducats ? <span aria-hidden="true">·</span> : null}
                  <Button
                    variant="ghost"
                    size="sm"
                    static
                    className="-ml-1 h-5 px-1 text-xs text-accent-blue hover:bg-accent-blue/10 hover:text-accent-blue"
                    onClick={() => {
                      void openExternalUrl(itemDetails.wikiLink as string).catch(() => undefined);
                    }}
                  >
                    {t('mkt.openWiki')}
                  </Button>
                </>
              ) : null}
            </div>
          </div>
        </div>

        <div className="flex min-w-0 flex-1 basis-80 flex-col gap-1">
          {phase === 'loading' ? (
            <Skeleton type="text@2" leafClassName="h-4" />
          ) : (
            <>
              <span
                className={`text-2xl font-bold tracking-tight ${
                  card ? (VERDICT_TONE[card.tone] ?? 'text-ink') : 'text-ink-faint'
                }`}
              >
                {card ? tHealth(t, card.suggestedAction) : '—'}
              </span>
              {card ? (
                <p className="text-xs leading-relaxed text-ink-soft">
                  {tActionRationale(t, card.rationale, card.confidenceSummary)}
                </p>
              ) : null}
              {recordLine ? <p className="text-xs text-ink-dim tabular-nums">{recordLine}</p> : null}
            </>
          )}
        </div>
      </div>

      <PanelWell className="px-4 py-3">
        <MetricGrid columns={6}>
          <Metric label={t('mkt.strip.buyAt')} value={value(formatPt(entry))} />
          <Metric label={t('mkt.strip.sellAt')} value={value(formatPt(exit))} hint={cachedFigureHint} />
          <Metric
            label={t('mkt.netMargin')}
            tone={
              analysis?.headline.netMargin == null
                ? 'neutral'
                : analysis.headline.netMargin > 0
                  ? 'green'
                  : 'red'
            }
            value={value(formatPt(analysis?.headline.netMargin))}
            hint={cachedFigureHint}
          />
          <Metric label={t('mkt.strip.cheapestNow')} value={formatPt(cheapestNow)} />
          <Metric label={t('mkt.strip.topBid')} value={value(formatPt(analysis?.headline.topBid))} />
          <Metric
            label={t('mkt.strip.sold48h')}
            value={value(analysis?.headline.sold48h != null ? String(Math.round(analysis.headline.sold48h)) : '—')}
          />
        </MetricGrid>
      </PanelWell>

      <div className="flex flex-wrap items-center gap-3">
        {positionLine ? (
          <span className="text-sm text-ink-dim tabular-nums">
            {positionLine.charAt(0).toUpperCase() + positionLine.slice(1)}
          </span>
        ) : null}
        <div className="ml-auto flex items-center gap-2">
          <Button
            size="sm"
            disabled={!selectedItem || entry === null || !variantKey}
            onClick={() => {
              if (!selectedItem || entry === null || !variantKey) return;
              addExplicitItemToWatchlist(selectedItem, variantKey, variant?.label ?? '', Math.round(entry));
            }}
          >
            {entry !== null ? t('mkt.strip.watchAt', { price: formatPt(entry) }) : t('mkt.strip.watchAt', { price: '—' })}
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={!selectedItem}
            onClick={() => {
              if (!selectedItem) return;
              requestTradeListing({
                orderType: 'sell',
                name,
                slug: selectedItem.slug,
                rank: variant?.rank ?? null,
                price: exit !== null ? Math.round(exit) : null,
              });
            }}
          >
            {/* Signed out, Sell lands on Trades' sign-in panel and the listing opens after sign-in;
                the label says so up front. */}
            {tradeAccount ? t('home.actSell') : t('mkt.strip.signInToSell')}
          </Button>
        </div>
      </div>
    </Panel>
  );
}
