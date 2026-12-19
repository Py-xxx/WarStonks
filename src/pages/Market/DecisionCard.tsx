/**
 * The decision card: Market › Overview's "what should I do", beside Sellers (redesign 2026-12;
 * it replaced the full-width decision strip, whose price-check figures moved into the heading).
 *
 * - **One verdict**: the action card built in Rust, vetoes included, with its reason line and, once
 *   enough suggestions have been graded under the current rules, its track record.
 *   Until enough snapshots exist for every manipulation check, an amber line says so: the core can
 *   say Buy on a first look.
 * - **Buy at / Sell at / Net margin** in a well.
 * - **You**: owned (planner inventory), listed (the cached trade overview, signed in only) and the
 *   watch target with how far the cheapest listing is from it. A row that is not known is left
 *   out, never shown as 0. Nothing here makes a request.
 * - **Watch / Edit watch** and **Sell / Edit listing** open a dialog in place
 *   (`QuickActionDialogs.tsx`). Signed out, Sell goes to Trades' sign-in as before.
 *
 * The actions are pinned to the bottom, so the card fills its row beside Sellers without a gap.
 */
import { useEffect, useState } from 'react';
import { Button } from '@/components/ui/button';
import { Metric, MetricGrid } from '@/components/ui/metric';
import { Panel, PanelWell } from '@/components/ui/panel';
import { Skeleton } from '@/components/ui/skeleton';
import { useTranslation } from '../../i18n';
import { tActionRationale, tHealth } from '../../lib/healthLabels';
import { resolveLocalizedName } from '../../lib/itemNames';
import { getBacktestSummary } from '../../lib/tauriClient';
import { tradeOverviewCache } from '../../lib/tradeCache';
import { useAppStore } from '../../stores/useAppStore';
import type { BacktestSummary } from '../../types';
import { SellDialog, WatchDialog } from './QuickActionDialogs';

/** Same palette the action card used on Charts: green buy, blue hold, red caution, amber wait. */
const VERDICT_TONE: Record<string, string> = {
  green: 'text-accent-green',
  blue: 'text-accent-blue',
  red: 'text-accent-red',
  amber: 'text-accent-amber',
};
const VERDICT_DOT: Record<string, string> = {
  green: 'bg-accent-green',
  blue: 'bg-accent-blue',
  red: 'bg-accent-red',
  amber: 'bg-accent-amber',
};

/** A track record line needs at least this many graded trades to say anything. */
const MIN_GRADED_FOR_RECORD = 5;

function formatPt(value: number | null | undefined): string {
  return value === null || value === undefined || Number.isNaN(value) ? '—' : `${Math.round(value)} pt`;
}

function YouRow({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex h-8 items-center justify-between gap-3 border-t border-line-subtle text-sm first:border-t-0">
      <span className="text-ink-dim">{label}</span>
      <span className="truncate font-medium text-ink tabular-nums">{children}</span>
    </div>
  );
}

export function DecisionCard({
  cachedFigureHint,
  ownedItems,
}: {
  /** The "pre-network" marker for figures the live wave recomputes (Sell at, Net margin). */
  cachedFigureHint?: React.ReactNode;
  ownedItems: ReadonlyMap<string, number> | null;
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
  const requestTradeListing = useAppStore((s) => s.requestTradeListing);
  const [backtest, setBacktest] = useState<BacktestSummary | null>(null);
  const [watchOpen, setWatchOpen] = useState(false);
  const [sellOpen, setSellOpen] = useState(false);
  /** Bumped after a listing write so the listed row re-reads the overview cache. */
  const [, setListingRevision] = useState(0);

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

  // ---- You (local data only) ----
  const ownedQuantity = slug && ownedItems ? (ownedItems.get(slug) ?? 0) : null;
  const watched = slug ? watchlist.find((item) => item.slug === slug && item.variantKey === variantKey) : undefined;
  const listing =
    slug && tradeAccount
      ? ((tradeOverviewCache.get(sellerMode)?.sellOrders ?? []).find(
          (order) =>
            order.orderType === 'sell' &&
            order.slug === slug &&
            (variant?.rank == null || order.rank === variant.rank),
        ) ?? null)
      : null;
  const watchGap = watched && cheapestNow !== null ? Math.round(cheapestNow - watched.targetPrice) : null;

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
    <Panel className="h-full gap-4 p-4">
      <div className="flex min-h-[4.5rem] flex-col gap-1">
        {phase === 'loading' ? (
          <Skeleton type="text@3" leafClassName="h-4" />
        ) : (
          <>
            <div className="flex items-center gap-2">
              {card ? <span className={`size-2 rounded-full ${VERDICT_DOT[card.tone] ?? 'bg-ink-dim'}`} aria-hidden="true" /> : null}
              <span
                className={`text-2xl font-bold tracking-tight ${
                  card ? (VERDICT_TONE[card.tone] ?? 'text-ink') : 'text-ink-faint'
                }`}
              >
                {card ? tHealth(t, card.suggestedAction) : '—'}
              </span>
            </div>
            {card ? (
              <p className="text-sm leading-snug text-ink-soft">
                {tActionRationale(t, card.rationale, card.confidenceSummary)}
              </p>
            ) : null}
            {card && analysis && !analysis.manipulationRisk.patternChecksRan ? (
              <p className="text-xs text-accent-amber">{t('mkt.strip.earlyRead')}</p>
            ) : null}
            {recordLine ? <p className="text-xs text-ink-dim tabular-nums">{recordLine}</p> : null}
          </>
        )}
      </div>

      <PanelWell className="px-4 py-3">
        <MetricGrid columns={3} className="grid-cols-3 lg:grid-cols-3">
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
        </MetricGrid>
      </PanelWell>

      {/* Always the three rows, so the card reads the same for every item and the actions stay
          where they were. Unknown is a dash, never 0. */}
      {selectedItem ? (
        <div className="flex flex-col">
          <YouRow label={t('mkt.you.owned')}>{ownedQuantity === null ? '—' : ownedQuantity}</YouRow>
          <YouRow label={t('mkt.you.listed')}>
            {listing
              ? t('mkt.you.listedValue', { n: listing.quantity, price: formatPt(listing.yourPrice) })
              : tradeAccount
                ? t('mkt.you.notListed')
                : '—'}
          </YouRow>
          <YouRow label={t('mkt.you.watching')}>
            {watched ? (
              <>
                {formatPt(watched.targetPrice)}
                {watchGap !== null ? (
                  <span className="font-normal text-ink-dim">
                    {' · '}
                    {watchGap > 0 ? t('mkt.you.toGo', { n: watchGap }) : t('mkt.you.atTarget')}
                  </span>
                ) : null}
              </>
            ) : (
              <span className="font-normal text-ink-dim">{t('mkt.you.notWatched')}</span>
            )}
          </YouRow>
        </div>
      ) : null}

      <div className="mt-auto flex gap-2">
        <Button
          variant="outline"
          className="flex-1"
          disabled={!selectedItem || !variantKey}
          onClick={() => setWatchOpen(true)}
        >
          {watched ? t('mkt.editWatch') : t('health.watch')}
        </Button>
        <Button
          className="flex-1"
          disabled={!selectedItem}
          onClick={() => {
            if (!selectedItem) return;
            if (tradeAccount) {
              setSellOpen(true);
              return;
            }
            // Signed out, Sell lands on Trades' sign-in panel and the listing opens after sign-in;
            // the label says so up front.
            requestTradeListing({
              orderType: 'sell',
              name,
              slug: selectedItem.slug,
              rank: variant?.rank ?? null,
              price: exit !== null ? Math.round(exit) : null,
            });
          }}
        >
          {!tradeAccount ? t('mkt.strip.signInToSell') : listing ? t('mkt.editListing') : t('home.actSell')}
        </Button>
      </div>

      {selectedItem && variantKey ? (
        <WatchDialog
          open={watchOpen}
          onOpenChange={setWatchOpen}
          item={selectedItem}
          name={name}
          variantKey={variantKey}
          variantLabel={variant?.label ?? ''}
          watched={watched}
          suggestedPrice={entry}
        />
      ) : null}
      {selectedItem ? (
        <SellDialog
          open={sellOpen}
          onOpenChange={setSellOpen}
          item={selectedItem}
          name={name}
          rank={variant?.rank ?? null}
          listing={listing}
          suggestedPrice={exit}
          ownedQuantity={ownedQuantity}
          onDone={() => setListingRevision((revision) => revision + 1)}
        />
      ) : null}
    </Panel>
  );
}
