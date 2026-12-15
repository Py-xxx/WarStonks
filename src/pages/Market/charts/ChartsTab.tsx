/**
 * Market › Charts (redesign 2026-12, `.claude/design/charts-redesign-2026-12.md`).
 *
 * Loads the item's analytics in two waves, as the old tab did: SQLite first (no WFM call), then
 * live. Everything else on this page is local: the trade log cache, your watchlist, your listing
 * from the trade cache, the event history table and the catalog's release and vault dates. No
 * new WFM calls.
 */
import { useEffect, useMemo, useRef, useState } from 'react';
import { Button } from '@/components/ui/button';
import { EmptyState } from '@/components/ui/empty-state';
import { Panel, PanelHeader } from '@/components/ui/panel';
import { PageContent } from '../../../components/PageContent';
import { PageHeading } from '../../../components/PageHeading';
import { useTranslation } from '../../../i18n';
import { formatAxisDateTime, formatShortLocalDateTime } from '../../../lib/dateTime';
import { resolveLocalizedName } from '../../../lib/itemNames';
import { tEntryRationale, tExitRationale } from '../../../lib/healthLabels';
import { formatMarketErrorMessage } from '../../../lib/marketErrorHandling';
import { timedInvoke } from '../../../lib/perfLog';
import { tradeOverviewCache } from '../../../lib/tradeCache';
import {
  getCachedWfmProfileTradeLog,
  getItemAnalytics,
  getItemAnalyticsCached,
  getItemDetailSummary,
  getItemEventHistory,
  stopMarketTracking,
} from '../../../lib/tauriClient';
import {
  computeIndicators,
  lateStart,
  earliestStart,
  eventMarkers,
  summarizeRange,
  toBuckets,
  tradeMarkers,
  type ChartEventInput,
  type ChartEventKind,
  type ChartIndicators,
  type LevelKey,
} from '../../../lib/chartModel';
import { latest } from '../../../lib/chartIndicators';
import {
  LINE_KEYS,
  setChartHeight,
  setDomain,
  togglePane,
  type ChartLineKey,
  type ChartOverlayKey,
  type ChartPaneKey,
} from '../../../lib/chartSettings';
import { useAppStore } from '../../../stores/useAppStore';
import type { ItemAnalyticsResponse, ItemDetailSummary, ItemEventRecord, PortfolioTradeLogEntry } from '../../../types';
import { MarketItemHeading } from '../MarketHeader';
import { BUCKET_MS, DOMAIN_LABEL, LINE_META, OVERLAY_META } from './chartLabels';
import { ChartReadingPanel, OrderBookPanel, RangeStrip } from './ChartPanels';
import { ChartGuide } from './ChartGuide';
import { ChartToolbar, type ChartToolbarFacts, type IndicatorShortfall } from './ChartToolbar';
import { PriceChart, StartsLate, Swatch, type ChartLevels, type ChartPhase } from './PriceChart';

const RECORDED_KINDS: ReadonlySet<string> = new Set(['baro', 'primeResurgence', 'primeAccess']);

function eventInputs(history: ItemEventRecord[], details: ItemDetailSummary | null): ChartEventInput[] {
  const inputs: ChartEventInput[] = history.map((record) => ({
    kind: (RECORDED_KINDS.has(record.kind) ? record.kind : 'other') as ChartEventKind,
    start: record.startedAt,
    end: record.endedAt,
  }));
  if (details?.releaseDate) inputs.push({ kind: 'released', start: details.releaseDate, end: null });
  if (details?.vaultDate) inputs.push({ kind: 'vaulted', start: details.vaultDate, end: null });
  return inputs;
}

function shortfall(result: { value: unknown; have: number; need: number }): IndicatorShortfall {
  return result.value === null ? { have: result.have, need: result.need } : null;
}

function overlayShortfalls(indicators: ChartIndicators): Record<ChartOverlayKey, IndicatorShortfall> {
  return {
    ema: shortfall(indicators.emaSlow),
    sma: null,
    bollinger: shortfall(indicators.bollinger),
    donchian: shortfall(indicators.donchian),
    vwap: shortfall(indicators.vwap),
  };
}

function paneShortfalls(indicators: ChartIndicators): Record<ChartPaneKey, IndicatorShortfall> {
  return { volume: null, rsi: shortfall(indicators.rsi), macd: shortfall(indicators.macd), spread: shortfall(indicators.spread) };
}

export function ChartsTab() {
  const { t } = useTranslation();
  const pageContentRef = useRef<HTMLDivElement | null>(null);
  const analyticsIdentityRef = useRef<string | null>(null);
  const loadingRef = useRef(false);
  const lastRefreshNonceRef = useRef(0);

  const selectedItem = useAppStore((state) => state.quickView.selectedItem);
  const sellOrders = useAppStore((state) => state.quickView.sellOrders);
  const marketVariants = useAppStore((state) => state.marketVariants);
  const marketVariantsLoading = useAppStore((state) => state.marketVariantsLoading);
  const marketVariantsError = useAppStore((state) => state.marketVariantsError);
  const loadQuickViewItem = useAppStore((state) => state.loadQuickViewItem);
  const sellerMode = useAppStore((state) => state.sellerMode);
  const itemNameMap = useAppStore((state) => state.itemNameMap);
  const variantKey = useAppStore((state) => state.selectedMarketVariantKey);
  const settings = useAppStore((state) => state.chartSettings);
  const updateChartSettings = useAppStore((state) => state.updateChartSettings);
  const analysis = useAppStore((state) => state.selectedMarketAnalysis);
  const loadSelectedMarketAnalysis = useAppStore((state) => state.loadSelectedMarketAnalysis);
  const watchlist = useAppStore((state) => state.watchlist);
  const tradeAccount = useAppStore((state) => state.tradeAccount);
  const pushToast = useAppStore((state) => state.pushToast);

  const [analytics, setAnalytics] = useState<ItemAnalyticsResponse | null>(null);
  const [loading, setLoading] = useState(false);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [refreshNonce, setRefreshNonce] = useState(0);
  const [guideOpen, setGuideOpen] = useState(false);
  const [details, setDetails] = useState<ItemDetailSummary | null>(null);
  const [eventHistory, setEventHistory] = useState<ItemEventRecord[]>([]);
  const [tradeLog, setTradeLog] = useState<PortfolioTradeLogEntry[]>([]);

  const { domain, bucket } = settings;

  useEffect(() => {
    pageContentRef.current?.scrollTo({ top: 0, left: 0, behavior: 'auto' });
  }, [selectedItem?.itemId, variantKey]);

  // ---- Analytics: cached wave, then live ----
  useEffect(() => {
    if (!selectedItem || !variantKey || !selectedItem.wfmId) {
      analyticsIdentityRef.current = null;
      setAnalytics(null);
      setLoading(false);
      setErrorMessage(null);
      return;
    }
    let isMounted = true;
    const itemKey = selectedItem.wfmId;
    const identity = `${selectedItem.itemId}:${variantKey}:${sellerMode}`;
    const keepCurrent = analyticsIdentityRef.current === identity && analytics !== null;
    const forced = refreshNonce !== lastRefreshNonceRef.current;
    lastRefreshNonceRef.current = refreshNonce;
    setLoading(true);
    loadingRef.current = true;
    setErrorMessage(null);
    if (!keepCurrent) setAnalytics(null);

    // Wave 1: SQLite only. Dropped once the live wave has landed, and skipped on Refresh (the
    // chart on screen is already newer than the cache).
    if (!forced) {
      void timedInvoke<ItemAnalyticsResponse>('analytics:cached', () =>
        getItemAnalyticsCached(itemKey, selectedItem.slug, variantKey, sellerMode, domain, bucket),
      )
        .then((response) => {
          if (!isMounted || !loadingRef.current) return;
          analyticsIdentityRef.current = identity;
          setAnalytics(response);
        })
        .catch(() => undefined);
    }

    void timedInvoke('analytics:live', () =>
      getItemAnalytics(itemKey, selectedItem.slug, variantKey, sellerMode, domain, bucket, forced),
    )
      .then((response) => {
        if (!isMounted) return;
        analyticsIdentityRef.current = identity;
        setAnalytics(response);
        loadingRef.current = false;
        setLoading(false);
      })
      .catch((error) => {
        if (!isMounted) return;
        if (!keepCurrent) {
          analyticsIdentityRef.current = null;
          setAnalytics(null);
        }
        loadingRef.current = false;
        setLoading(false);
        setErrorMessage(formatMarketErrorMessage(keepCurrent ? 'market-analytics-refresh' : 'market-analytics-load', error));
      });

    return () => {
      isMounted = false;
      void stopMarketTracking(itemKey, selectedItem.slug, variantKey, 'analytics').catch(() => undefined);
    };
    // `analytics` is read only to decide whether to keep it on screen.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedItem, variantKey, refreshNonce, domain, bucket, sellerMode]);

  // ---- Local facts: details (release/vault), event history, the store's analysis ----
  useEffect(() => {
    setDetails(null);
    setEventHistory([]);
    if (!selectedItem?.wfmId) return;
    let isMounted = true;
    void getItemDetailSummary(selectedItem.wfmId, selectedItem.slug)
      .then((response) => isMounted && setDetails(response))
      .catch(() => undefined);
    void getItemEventHistory(selectedItem.slug)
      .then((records) => isMounted && setEventHistory(records))
      .catch(() => undefined);
    return () => {
      isMounted = false;
    };
  }, [selectedItem]);

  useEffect(() => {
    if (selectedItem && variantKey && !analysis) void loadSelectedMarketAnalysis().catch(() => undefined);
  }, [selectedItem, variantKey, analysis, loadSelectedMarketAnalysis]);

  useEffect(() => {
    setTradeLog([]);
    if (!tradeAccount?.name) return;
    let isMounted = true;
    void getCachedWfmProfileTradeLog(tradeAccount.name)
      .then((state) => isMounted && setTradeLog(state.entries))
      .catch(() => undefined);
    return () => {
      isMounted = false;
    };
  }, [tradeAccount?.name]);

  // ---- Model ----
  const buckets = useMemo(() => toBuckets(analytics?.chartPoints ?? []), [analytics]);
  const warmup = useMemo(() => toBuckets(analytics?.warmupPoints ?? []), [analytics]);
  const indicators = useMemo(() => computeIndicators(warmup, buckets), [warmup, buckets]);
  const bucketMs = BUCKET_MS[bucket] ?? 3_600_000;
  const from = buckets[0]?.t ?? 0;
  const to = buckets.length ? buckets[buckets.length - 1].t + bucketMs : 0;

  const variant = marketVariants.find((entry) => entry.key === variantKey) ?? null;
  const rank = variant?.rank ?? null;
  const cheapestNow = sellOrders.length > 0 ? Math.min(...sellOrders.map((order) => order.platinum)) : (analytics?.orderbookPressure.cheapestSell ?? null);
  const summary = useMemo(() => (buckets.length ? summarizeRange(buckets, cheapestNow) : null), [buckets, cheapestNow]);
  const trades = useMemo(
    () => (selectedItem && buckets.length ? tradeMarkers(tradeLog, selectedItem.slug, rank, from, to) : []),
    [tradeLog, selectedItem, rank, from, to, buckets.length],
  );
  const events = useMemo(
    () => (buckets.length ? eventMarkers(eventInputs(eventHistory, details ?? analysis?.itemDetails ?? null), from, to, Date.now()) : []),
    [eventHistory, details, analysis, from, to, buckets.length],
  );
  const watched = selectedItem ? watchlist.find((item) => item.slug === selectedItem.slug && item.variantKey === variantKey) : undefined;
  const listing =
    selectedItem && tradeAccount
      ? ((tradeOverviewCache.get(sellerMode)?.sellOrders ?? []).find(
          (order) => order.orderType === 'sell' && order.slug === selectedItem.slug && (rank === null || order.rank === rank),
        ) ?? null)
      : null;

  const zones = analytics?.entryExitZoneOverview ?? null;
  const levels: ChartLevels = {
    buyAt: settings.study.levels.buySell ? (analysis?.headline.entryPrice ?? null) : null,
    sellAt: settings.study.levels.buySell ? (analysis?.headline.exitPrice ?? null) : null,
    fairHigh: settings.study.levels.fairBand ? (zones?.fairValueHigh ?? null) : null,
    fairLow: settings.study.levels.fairBand ? (zones?.fairValueLow ?? null) : null,
    cheapest: cheapestNow,
    listing: listing?.yourPrice ?? null,
    watch: watched?.targetPrice ?? null,
  };
  const levelHints: Partial<Record<LevelKey, string>> = {
    buyAt: zones ? tEntryRationale(t, zones.entryRationale, zones.confidenceSummary) || undefined : undefined,
    sellAt: zones ? tExitRationale(t, zones.exitRationale, zones.confidenceSummary) || undefined : undefined,
  };

  const lineValues = Object.fromEntries(
    LINE_KEYS.map((key) => [key, latest(buckets.map((entry) => entry[key]))]),
  ) as Record<ChartLineKey, number | null>;
  const facts: ChartToolbarFacts = {
    lineValues,
    overlayShortfall: overlayShortfalls(indicators),
    paneShortfall: paneShortfalls(indicators),
    tradesInRange: trades.length,
    watchPrice: watched?.targetPrice ?? null,
    listingPrice: listing?.yourPrice ?? null,
    eventsInRange: events.length,
  };

  const phase: ChartPhase = !selectedItem ? 'idle' : analytics ? 'ready' : 'loading';
  const hourly = bucketMs < 24 * 3_600_000;
  const formatDate = (time: number) => formatAxisDateTime(new Date(time).toISOString()).date;
  const formatHover = (time: number) => {
    const parts = formatAxisDateTime(new Date(time).toISOString());
    return hourly ? `${parts.date} · ${parts.time}` : parts.date;
  };
  /** Ticks carry the time when they are under a day apart: on 48h, or zoomed into under 4 days. */
  const formatTick = (time: number, spanMs: number) => {
    const parts = formatAxisDateTime(new Date(time).toISOString());
    return domain === '48h' || spanMs < 4 * 86_400_000 ? `${parts.date} ${parts.time}` : parts.date;
  };

  const wantsMore =
    settings.study.panes.some((key) => facts.paneShortfall[key] !== null) ||
    (Object.keys(facts.overlayShortfall) as ChartOverlayKey[]).some((key) => settings.study.overlays[key] && facts.overlayShortfall[key] !== null);
  const onShowLonger = domain !== '90d' && wantsMore ? () => updateChartSettings((current) => setDomain(current, '90d')) : null;

  const legend = (viewFrom: number, viewTo: number) => (
    <>
      {LINE_KEYS.filter((key) => settings.study.lines[key]).map((key) => (
        <span key={key} className="flex items-center gap-1.5 text-xs text-ink-dim">
          <Swatch color={LINE_META[key].color} />
          {t(LINE_META[key].short)}
          <b className="font-semibold text-ink tabular-nums">{lineValues[key] !== null ? Math.round(lineValues[key] as number) : '—'}</b>
        </span>
      ))}
      {(Object.keys(settings.study.overlays) as ChartOverlayKey[])
        .filter((key) => settings.study.overlays[key])
        .map((key) => {
          const value =
            key === 'ema'
              ? indicators.emaFast.value && latest(indicators.emaFast.value)
              : key === 'sma'
                ? latest(buckets.map((entry) => entry.sma))
                : key === 'vwap'
                  ? indicators.vwap.value && latest(indicators.vwap.value)
                  : key === 'bollinger'
                    ? indicators.bollinger.value && latest(indicators.bollinger.value.middle)
                    : indicators.donchian.value && latest(indicators.donchian.value.middle);
          const bands = key === 'bollinger' ? indicators.bollinger.value : key === 'donchian' ? indicators.donchian.value : null;
          const lines =
            key === 'ema'
              ? [indicators.emaFast.value, indicators.emaSlow.value]
              : key === 'sma'
                ? [buckets.map((entry) => entry.sma)]
                : key === 'vwap'
                  ? [indicators.vwap.value]
                  : [bands?.upper, bands?.middle, bands?.lower];
          const late = lateStart(lines);
          const need =
            key === 'ema' ? indicators.emaSlow.need : key === 'sma' ? null : key === 'vwap' ? indicators.vwap.need : key === 'bollinger' ? indicators.bollinger.need : indicators.donchian.need;
          return (
            <span key={key} className="flex items-center gap-1.5 text-xs text-ink-dim">
              <Swatch color={OVERLAY_META[key].color} style={OVERLAY_META[key].dashed ? 'dashed' : 'solid'} />
              {t(OVERLAY_META[key].short)}
              <b className="font-semibold text-ink tabular-nums">{value !== null && value !== undefined ? Math.round(value) : '—'}</b>
              {late !== null ? <StartsLate buckets={buckets} index={late} need={need} hasHistory={warmup.length > 0} from={viewFrom} to={viewTo} firstLine={earliestStart(lines)} /> : null}
            </span>
          );
        })}
    </>
  );

  const heading = selectedItem ? (
    <MarketItemHeading
      details={details ?? analysis?.itemDetails ?? null}
      analysis={analysis}
      stamp={
        <>
          {t('mkt.fresh.computed')} {analytics?.computedAt ? formatShortLocalDateTime(analytics.computedAt) : '—'}
          {analytics && loading ? ` · ${t('mkt.fresh.updating')}` : ''}
        </>
      }
      refreshing={loading}
      onRefresh={() => setRefreshNonce((value) => value + 1)}
      refreshLabel={t('market.refreshAnalytics')}
    />
  ) : (
    <PageHeading page="market" />
  );

  const retry = (
    <Button variant="outline" size="sm" onClick={() => (selectedItem ? void loadQuickViewItem(selectedItem) : undefined)}>
      {t('common.retry')}
    </Button>
  );

  if (marketVariantsError && marketVariants.length === 0 && !variantKey) {
    return (
      <>
        {heading}
        <PageContent>
          <EmptyState icon="ti-search" title={t('a11y.analyticsFailed')} detail={marketVariantsError} action={retry} />
        </PageContent>
      </>
    );
  }
  if (marketVariants.length > 1 && !variantKey) {
    return (
      <>
        {heading}
        <PageContent>
          <EmptyState icon="ti-search" title={t('mkt.emptyReady')} detail={t('mkb.pickRankCharts')} />
        </PageContent>
      </>
    );
  }

  const rangeLabel = t(DOMAIN_LABEL[domain]);
  const chartPhase: ChartPhase = marketVariantsLoading && !analytics ? 'loading' : phase;

  return (
    <>
      {heading}
      <PageContent ref={pageContentRef} stack gap={5}>
        {errorMessage ? (
          analytics ? (
            <p role="alert" className="flex items-start gap-2 rounded-md border border-accent-amber/25 bg-accent-amber/8 px-2.5 py-2 text-xs text-accent-amber">
              <i className="ti ti-alert-triangle mt-px shrink-0 text-sm" aria-hidden="true" />
              {errorMessage}
            </p>
          ) : !loading ? (
            <EmptyState
              icon="ti-search"
              title={t('a11y.analyticsFailed')}
              detail={errorMessage}
              action={
                <Button variant="outline" size="sm" onClick={() => setRefreshNonce((value) => value + 1)}>
                  {t('common.retry')}
                </Button>
              }
            />
          ) : null
        ) : null}

        <RangeStrip
          domain={domain}
          onDomainChange={(next) => updateChartSettings((current) => setDomain(current, next))}
          summary={summary}
          phase={chartPhase}
          formatDate={formatDate}
        />

        <Panel className="min-w-0">
          <PanelHeader>
            <ChartToolbar
              settings={settings}
              onChange={updateChartSettings}
              facts={facts}
              onPresetDeleted={() => pushToast(t('chart.presets.deleted'))}
              onOpenGuide={() => setGuideOpen(true)}
            />
          </PanelHeader>
          <div className="min-w-0 px-4 pt-1 pb-4">
            <PriceChart
              buckets={buckets}
              indicators={indicators}
              settings={settings}
              bucketMs={bucketMs}
              levels={levels}
              levelHints={levelHints}
              trades={trades}
              events={events}
              phase={chartPhase}
              ariaLabel={t('chart.aria.price', {
                item: selectedItem ? resolveLocalizedName(itemNameMap, selectedItem) : '',
                range: rangeLabel,
                min: summary?.low ? Math.round(summary.low.value) : '—',
                max: summary?.high ? Math.round(summary.high.value) : '—',
              })}
              formatTick={formatTick}
              formatHover={formatHover}
              onRemovePane={(pane) => updateChartSettings((current) => togglePane(current, pane, false).settings)}
              onShowLonger={onShowLonger}
              legend={legend}
              hasHistory={warmup.length > 0}
              onHeightChange={(key, px) => updateChartSettings((current) => setChartHeight(current, key, px))}
              viewKey={`${selectedItem?.itemId ?? ''}:${variantKey ?? ''}:${domain}:${bucket}`}
            />
          </div>
        </Panel>

        <div className="grid min-w-0 grid-cols-[minmax(0,7fr)_minmax(0,5fr)] gap-5">
          <ChartReadingPanel
            analytics={analytics}
            buckets={buckets}
            indicators={indicators}
            readFrom={settings.readFrom}
            onReadFromChange={(readFrom) => updateChartSettings((current) => ({ ...current, readFrom }))}
            phase={chartPhase}
            formatDate={formatDate}
          />
          <OrderBookPanel
            buckets={buckets}
            pressure={analytics?.orderbookPressure ?? null}
            phase={chartPhase}
            rangeLabel={rangeLabel}
            formatDate={formatDate}
          />
        </div>
      </PageContent>
      <ChartGuide open={guideOpen} onOpenChange={setGuideOpen} />
    </>
  );
}

