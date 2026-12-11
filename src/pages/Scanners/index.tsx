import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useProgressiveRows } from '../../hooks/useProgressiveRows';
import { PriceHistoryFacts } from '../../components/PriceHistoryBar';
import {
  getArbitrageScannerState,
  listenToArbitrageScannerProgress,
  startArbitrageScanner,
  stopArbitrageScanner,
  getSetCompletionOwnedItems,
  isTauriRuntime,
} from '../../lib/tauriClient';
import { formatElapsedTime, formatShortLocalDateTime } from '../../lib/dateTime';
import { useItemQueryMatcher } from '../../hooks/useItemSearch';
import { useTranslation } from '../../i18n';
import {
  ARBITRAGE_SORT_LABEL,
  ArbitrageCard,
  RELIC_REFINEMENT_KEYS,
  RELIC_REFINEMENT_LABEL_KEYS,
  RELIC_SORT_LABEL,
  RelicCard,
  RelicDetailDialog,
  ScanSearch,
  type RelicRefinementKey,
} from './parts';
import {
  formatScannerErrorMessage,
  type ScannerErrorContext,
} from '../../lib/scannerErrorHandling';
import {
  clearWatchlistAddFeedbackTimeouts,
  markWatchlistAddFeedback,
} from '../../lib/watchlistAddFeedback';
import { buildFarmingRelic, parseRelicTierCode } from '../../lib/farmingSession';
import {
  ARBITRAGE_SORT_KEYS,
  RELIC_SORT_KEYS,
  ownedRelicHintsByDrop,
  ownedRelicsByKey,
  relicKey,
  setHoldings,
  setParts,
  sortArbitrage,
  sortRelics,
  type ArbitrageSortKey,
  type RelicSortKey,
  type SetPartState,
} from '../../lib/setCards';
import { PageContent } from '../../components/PageContent';
import { PageHeading } from '../../components/PageHeading';
import { SetDetailDialog } from '../../components/SetDetailDialog';
import { Button } from '@/components/ui/button';
import { CARD_GRID_CLASS, CardGridSkeleton } from '@/components/ui/card';
import { EmptyState } from '@/components/ui/empty-state';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { Select } from '@/components/ui/select';
import { Switch } from '@/components/ui/switch';
import { useAppStore } from '../../stores/useAppStore';
import type {
  ArbitrageScannerComponentEntry,
  ArbitrageScannerProgress,
  ArbitrageScannerResponse,
  ArbitrageScannerSetEntry,
  RelicRoiEntry,
  WfmAutocompleteItem,
} from '../../types';

type ScannerErrorState = {
  context: ScannerErrorContext;
  message: string;
  tone: 'warning' | 'error';
};

/** What the target input is seeded with, and what `Watch N` adds at. Midpoint of the entry band. */
function getDefaultComponentTarget(component: ArbitrageScannerComponentEntry): string {
  if (
    component.recommendedEntryLow !== null &&
    component.recommendedEntryHigh !== null
  ) {
    return String(
      Math.max(
        1,
        Math.ceil((component.recommendedEntryLow + component.recommendedEntryHigh) / 2),
      ),
    );
  }

  if (component.recommendedEntryPrice !== null) {
    return String(Math.max(1, Math.ceil(component.recommendedEntryPrice)));
  }

  if (component.currentStatsPrice !== null) {
    return String(Math.max(1, Math.ceil(component.currentStatsPrice)));
  }

  return '';
}

/** The last saved scan read, so returning to the page shows it while it is read again. */
let lastLoadedScan: ArbitrageScannerResponse | null = null;

export function ScannersPage() {
  const { t } = useTranslation();
  // Sub-view selection lives in the store: the sidebar renders this page's sub-navigation.
  const activeTab = useAppStore((s) => s.scannersSubTab);
  const [arbitrage, setArbitrage] = useState<ArbitrageScannerResponse | null>(
    () => lastLoadedScan,
  );
  /** Owned prime-part counts, so "add to watchlist" can want only the shortfall. Best-effort:
   *  an empty map simply means "own nothing", which watches the full requirement. */
  const [ownedPartQuantities, setOwnedPartQuantities] = useState<Map<string, number>>(new Map());
  const [progress, setProgress] = useState<ArbitrageScannerProgress | null>(null);
  const [scannerError, setScannerError] = useState<ScannerErrorState | null>(null);
  /**
   * Whether the first `getArbitrageScannerState()` call has come back — success OR failure.
   *
   * Needed because `arbitrage === null` means two different things: "we have not asked yet" and
   * "there is genuinely no saved scan". Skeletoning on the second would be a fake loading state
   * that never resolves. This flips exactly once, on a real response.
   */
  const [scannerStateLoaded, setScannerStateLoaded] = useState(() => lastLoadedScan !== null);
  /** The set / relic whose dialog is open. A dialog, not a sub-view: the page stays where it is. */
  const [openSetSlug, setOpenSetSlug] = useState<string | null>(null);
  const [openRelicSlug, setOpenRelicSlug] = useState<string | null>(null);
  const [componentTargets, setComponentTargets] = useState<Record<string, string>>({});
  const [watchlistAddFeedback, setWatchlistAddFeedback] = useState<Record<string, boolean>>({});
  const [relicRefinement, setRelicRefinement] = useState<RelicRefinementKey>('intact');
  const [showOnlyUnvaulted, setShowOnlyUnvaulted] = useState(false);
  const [showOnlyOwned, setShowOnlyOwned] = useState(false);
  // Sort is a filter on the list, not a sub-view, so local state is the right home for it.
  const [arbitrageSort, setArbitrageSort] = useState<ArbitrageSortKey>('score');
  const [relicSort, setRelicSort] = useState<RelicSortKey>('score');
  const ownedRelics = useAppStore((state) => state.ownedRelics);
  const ownedRelicsUpdatedAt = useAppStore((state) => state.ownedRelicsUpdatedAt);
  const alecaframeEnabled = useAppStore((state) => state.appSettings.alecaframe.enabled);
  const requestOpportunitiesTab = useAppStore((state) => state.requestOpportunitiesTab);
  const startFarmingSession = useAppStore((state) => state.startFarmingSession);
  const activeFarmingRelicSlug = useAppStore(
    (state) => state.farmingSession?.cycle[state.farmingSession.activeIndex]?.relicSlug ?? null,
  );
  const [arbitrageSearch, setArbitrageSearch] = useState('');
  const [relicSearch, setRelicSearch] = useState('');
  const watchlistAddFeedbackTimeoutsRef = useRef(new Map<string, number>());
  const lastSavedScanAtRef = useRef<string | null>(null);
  const addExplicitItemToWatchlist = useAppStore((state) => state.addExplicitItemToWatchlist);
  const syncScannerStaleAlert = useAppStore((state) => state.syncScannerStaleAlert);
  const autoScanEnabled = useAppStore((state) => state.autoScanEnabled);
  const setAutoScanEnabled = useAppStore((state) => state.setAutoScanEnabled);

  useEffect(() => {
    lastSavedScanAtRef.current = arbitrage?.scanFinishedAt ?? progress?.lastCompletedAt ?? null;
  }, [arbitrage?.scanFinishedAt, progress?.lastCompletedAt]);

  const setScannerErrorFrom = useCallback(
    (
      context: ScannerErrorContext,
      error: unknown,
      options?: { lastCompletedAt?: string | null; tone?: 'warning' | 'error' },
    ) => {
      const lastCompletedAt = options?.lastCompletedAt ?? lastSavedScanAtRef.current;
      setScannerError({
        context,
        message: formatScannerErrorMessage(context, error, { lastCompletedAt }),
        tone: options?.tone ?? (lastCompletedAt ? 'warning' : 'error'),
      });
    },
    [],
  );

  // True only while the live effect (mount → cleanup) is active. loadScannerState reads this
  // instead of taking a `cancelled` argument, so every call site (mount, poll, progress event,
  // start/stop) is guarded uniformly and can never setState after unmount.
  const scannerEffectActiveRef = useRef(false);

  const loadScannerState = useCallback(async () => {
    try {
      const response = await getArbitrageScannerState();
      if (!scannerEffectActiveRef.current) {
        return;
      }
      lastLoadedScan = response.latestScan;
      setArbitrage(response.latestScan);
      setProgress(response.progress);
      syncScannerStaleAlert(response.latestScan?.scanFinishedAt ?? null);
      if (response.progress.status === 'error') {
        const lastCompletedAt = response.latestScan?.scanFinishedAt ?? response.progress.lastCompletedAt;
        setScannerErrorFrom('scanner-run', response.progress.lastError, {
          lastCompletedAt,
          tone: lastCompletedAt ? 'warning' : 'error',
        });
      } else {
        setScannerError(null);
      }
    } catch (error) {
      if (!scannerEffectActiveRef.current) {
        return;
      }
      const lastCompletedAt = lastSavedScanAtRef.current;
      setScannerErrorFrom(lastCompletedAt ? 'scanner-state-refresh' : 'scanner-state-load', error, {
        lastCompletedAt,
        tone: lastCompletedAt ? 'warning' : 'error',
      });
    } finally {
      // `finally`, not the success branch: a failed load has still finished loading, and leaving
      // the skeleton up would hide the error the catch block just set.
      if (scannerEffectActiveRef.current) {
        setScannerStateLoaded(true);
      }
    }
  }, [setScannerErrorFrom, syncScannerStaleAlert]);

  useEffect(() => {
    scannerEffectActiveRef.current = true;
    void loadScannerState();

    let unsubscribe: (() => void) | null = null;
    void listenToArbitrageScannerProgress((nextProgress) => {
      if (!scannerEffectActiveRef.current) {
        return;
      }

      setProgress(nextProgress);
      if (nextProgress.status === 'error') {
        setScannerErrorFrom('scanner-run', nextProgress.lastError, {
          lastCompletedAt: nextProgress.lastCompletedAt,
          tone: nextProgress.lastCompletedAt ? 'warning' : 'error',
        });
      } else {
        setScannerError(null);
      }

      if (nextProgress.status === 'success' || nextProgress.status === 'error') {
        void loadScannerState();
      }
    })
      .then((cleanup) => {
        // If we already unmounted before the subscription resolved, tear it down immediately —
        // otherwise the real unlisten is never wired up and the listener leaks.
        if (!scannerEffectActiveRef.current) {
          cleanup();
          return;
        }
        unsubscribe = cleanup;
      })
      .catch((error) => {
        // A failed subscription must not silently stop progress — the 1250ms poll below is the
        // backstop, so just log and keep going.
        console.error('[scanners] failed to subscribe to scanner progress', error);
      });

    const pollInterval = window.setInterval(() => {
      void loadScannerState();
    }, 1250);

    return () => {
      scannerEffectActiveRef.current = false;
      window.clearInterval(pollInterval);
      unsubscribe?.();
    };
  }, [loadScannerState, setScannerErrorFrom]);

  const runArbitrageScan = async () => {
    setScannerError(null);
    try {
      const started = await startArbitrageScanner();
      if (started) {
        setProgress((current) => ({
          scannerKey: current?.scannerKey ?? 'arbitrage',
          status: 'running',
          progressValue: 0,
          stageLabel: t('scan.queued'),
          statusText: t('scan.arbitrageQueued'),
          updatedAt: new Date().toISOString(),
          startedAt: new Date().toISOString(),
          lastCompletedAt: current?.lastCompletedAt ?? null,
          lastError: null,
          currentSetName: null,
          currentComponentName: null,
          completedSetCount: 0,
          totalSetCount: current?.totalSetCount ?? 0,
          completedComponentCount: 0,
          totalComponentCount: current?.totalComponentCount ?? 0,
          skippedEntryCount: 0,
          retryingItemName: null,
          retryAttempt: null,
        }));
        void loadScannerState();
      } else {
        setProgress((current) =>
          current
            ? {
                ...current,
                statusText: current.status === 'running'
                  ? current.statusText
                  : t('scan.arbitrageAlreadyRunning'),
              }
            : current,
        );
      }
    } catch (error) {
      const lastCompletedAt = lastSavedScanAtRef.current;
      setScannerErrorFrom('scanner-start', error, {
        lastCompletedAt,
        tone: lastCompletedAt ? 'warning' : 'error',
      });
    }
  };

  const stopArbitrageScan = async () => {
    setScannerError(null);
    try {
      const stopped = await stopArbitrageScanner();
      if (stopped) {
        setProgress((current) =>
          current
            ? {
                ...current,
                status: 'running',
                stageLabel: t('scan.stopping'),
                statusText: t('scan.stoppingArbitrage'),
                updatedAt: new Date().toISOString(),
              }
            : current,
        );
        void loadScannerState();
      }
      if (!stopped) {
        setProgress((current) =>
          current
            ? {
                ...current,
                statusText: current.statusText || t('scan.noArbitrageToStop'),
              }
            : current,
        );
      }
    } catch (error) {
      setScannerErrorFrom('scanner-stop', error, { tone: 'error' });
    }
  };

  const isRunning = progress?.status === 'running';
  const hasSavedScan = Boolean(arbitrage);
  const actionLabel = hasSavedScan ? t('scan.rescan') : t('scan.startScan');
  const normalizedArbitrageSearch = arbitrageSearch.trim();
  const normalizedRelicSearch = relicSearch.trim();
  // Matches against the localized name shown on the row, not just the English one behind it.
  const matchesItem = useItemQueryMatcher();
  const arbitrageResults = useMemo(() => {
    const source = arbitrage?.results ?? [];
    const filtered = normalizedArbitrageSearch
      ? source.filter((entry) => matchesItem(normalizedArbitrageSearch, entry))
      : source;
    // The rank on a card is its position in THIS order, so the big figure and the rank always
    // agree: sorted by margin, #1 has the best margin.
    return sortArbitrage(filtered, arbitrageSort);
  }, [arbitrage?.results, normalizedArbitrageSearch, matchesItem, arbitrageSort]);

  /** Owned relics, when AlecaFrame has given us any. `null` = unknown, which is not "none". */
  const relicsKnown = alecaframeEnabled && ownedRelicsUpdatedAt !== null;
  const ownedRelicMap = useMemo(() => ownedRelicsByKey(ownedRelics), [ownedRelics]);
  const ownedRelicFor = useCallback(
    (name: string) => {
      const key = relicKey(name);
      return key ? (ownedRelicMap.get(key) ?? null) : null;
    },
    [ownedRelicMap],
  );
  const ownedOnlyActive = showOnlyOwned && relicsKnown;

  const relicResults = useMemo(() => {
    let rows = arbitrage?.relicRoiResults ?? [];
    if (showOnlyUnvaulted) {
      rows = rows.filter((entry) => entry.isUnvaulted);
    }
    // "Owned only" is the old Farm Now part-profit mode's job: rank the relics you can run now.
    if (ownedOnlyActive) {
      rows = rows.filter((entry) => (ownedRelicFor(entry.name)?.counts.total ?? 0) > 0);
    }
    if (normalizedRelicSearch) {
      rows = rows.filter(
        (entry) =>
          matchesItem(normalizedRelicSearch, entry) ||
          entry.drops.some((drop) => matchesItem(normalizedRelicSearch, drop)),
      );
    }
    return sortRelics(rows, relicRefinement, relicSort);
  }, [
    arbitrage?.relicRoiResults,
    normalizedRelicSearch,
    relicRefinement,
    relicSort,
    showOnlyUnvaulted,
    ownedOnlyActive,
    ownedRelicFor,
    matchesItem,
  ]);

  // Hundreds of cards each: rendered in slices so opening the page does not hang. The slice is
  // layout-agnostic, so it works over the grid as it did over rows.
  const arbitrageRows = useProgressiveRows(
    arbitrageResults,
    `${normalizedArbitrageSearch}|${arbitrageSort}`,
    40,
  );
  const relicRows = useProgressiveRows(
    relicResults,
    `${normalizedRelicSearch}|${relicRefinement}|${relicSort}|${showOnlyUnvaulted}|${ownedOnlyActive}`,
    40,
  );

  // Looked up in the full scan, not the filtered list: a poll or a search must not close a dialog.
  const openSet = openSetSlug
    ? (arbitrage?.results.find((entry) => entry.slug === openSetSlug) ?? null)
    : null;
  const openRelic = openRelicSlug
    ? (arbitrage?.relicRoiResults.find((entry) => entry.slug === openRelicSlug) ?? null)
    : null;
  const relicHints = useMemo(() => ownedRelicHintsByDrop(ownedRelics), [ownedRelics]);
  const ownedQuantity = useCallback(
    (slug: string) => ownedPartQuantities.get(slug) ?? 0,
    [ownedPartQuantities],
  );

  useEffect(
    () => () => {
      clearWatchlistAddFeedbackTimeouts(watchlistAddFeedbackTimeoutsRef);
    },
    [],
  );

  const updateComponentTarget = (
    component: ArbitrageScannerComponentEntry,
    value: string,
  ) => {
    setComponentTargets((current) => ({
      ...current,
      [component.slug]: value,
    }));
  };

  useEffect(() => {
    if (!isTauriRuntime()) {
      return;
    }
    let cancelled = false;
    void getSetCompletionOwnedItems()
      .then((items) => {
        if (!cancelled) {
          setOwnedPartQuantities(new Map(items.map((item) => [item.slug, item.quantity])));
        }
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, []);

  const addComponentToWatchlist = (component: ArbitrageScannerComponentEntry) => {
    if (component.itemKey === null) {
      return;
    }
    // Want only the shortfall. No inventory loaded (or item absent) reads as 0 owned, so the
    // full set requirement is watched — which is the right default for a fresh flip.
    const owned = ownedPartQuantities.get(component.slug) ?? 0;
    const needed = Math.max(1, (component.quantityInSet ?? 1) - owned);

    const rawTarget = componentTargets[component.slug] ?? getDefaultComponentTarget(component);
    const targetPrice = Number.parseInt(rawTarget || '0', 10);
    if (!Number.isFinite(targetPrice) || targetPrice <= 0) {
      return;
    }

    const item: WfmAutocompleteItem = {
      itemId: 0,
      wfmId: component.itemKey,
      name: component.name,
      slug: component.slug,
      maxRank: null,
      itemFamily: null,
      imagePath: component.imagePath,
      bulkTradable: false,
    };

    addExplicitItemToWatchlist(item, 'base', 'Base Market', targetPrice, needed);
    markWatchlistAddFeedback(component.slug, setWatchlistAddFeedback, watchlistAddFeedbackTimeoutsRef);
  };

  /**
   * "Add all" / "Add unowned" — the same single-component path in a loop, deliberately.
   *
   * Reusing it means the shortfall maths, the target-price parsing and the per-row "added"
   * feedback stay in one place; a separate bulk implementation would drift from the single one
   * the first time either changed. Components with no `itemKey` or an unusable target are skipped
   * by that path already, so a partial set adds what it can rather than failing wholesale.
   */
  const addComponentsToWatchlist = (components: ArbitrageScannerComponentEntry[]) => {
    for (const component of components) {
      addComponentToWatchlist(component);
    }
  };

  /** A card's `Watch N`: the parts you are short of, at the targets their inputs are seeded with. */
  const watchMissingParts = (entry: ArbitrageScannerSetEntry) => {
    const missing = setParts(entry.components, ownedQuantity).filter((part) => part.missing > 0);
    addComponentsToWatchlist(missing.map((part) => part.component));
    markWatchlistAddFeedback(`set:${entry.slug}`, setWatchlistAddFeedback, watchlistAddFeedbackTimeoutsRef);
  };

  const startRelicFarm = (entry: RelicRoiEntry) => {
    const parsed = parseRelicTierCode(entry.name);
    if (!parsed) {
      return;
    }
    const relic = buildFarmingRelic(entry, ownedRelicFor(entry.name) ?? undefined, parsed.tier, parsed.code, {
      fallbackRefinement: relicRefinement,
    });
    startFarmingSession({ cycle: [relic], activeIndex: 0, targetDropSlug: null, targetDropName: null });
  };

  // While a scan runs the stamp shows live progress; otherwise it's the elapsed time since the
  // last finished scan, with the full timestamp on hover.
  const lastScanAt = arbitrage?.scanFinishedAt ?? progress?.lastCompletedAt ?? null;
  const lastScanLabel = isRunning
    ? `${Math.round(progress?.progressValue ?? 0)}%`
    : lastScanAt
      ? t('scan.scannedAgo', { time: formatElapsedTime(lastScanAt) })
      : t('scan.noSavedScan');
  const lastScanTitle = lastScanAt
    ? t('common.updatedAt', { time: formatShortLocalDateTime(lastScanAt) })
    : null;
  const showInlineScannerNotice = Boolean(scannerError && hasSavedScan);
  const showBlockingScannerEmptyState = Boolean(scannerError && !hasSavedScan && !isRunning);
  const scannerErrorAction = scannerError
    ? scannerError.context === 'scanner-run' || scannerError.context === 'scanner-start'
      ? {
          label: actionLabel,
          onClick: () => {
            void runArbitrageScan();
          },
        }
      : scannerError.context === 'scanner-stop'
        ? {
            label: t('scan.tryAgain'),
            onClick: () => {
              void stopArbitrageScan();
            },
          }
        : {
            label: t('common.retry'),
            onClick: () => {
              void loadScannerState();
            },
          }
    : null;

  const progressPct = Math.max(0, Math.min(100, progress?.progressValue ?? 0));
  const showList = (activeTab === 'arbitrage' || activeTab === 'relic-roi') && (arbitrage || !scannerStateLoaded);

  return (
    <>
      <PageHeading
        page="scanners"
        actions={
          <div className="flex flex-wrap items-center gap-3">
            <label className="flex cursor-pointer items-center gap-2" title={t('scan.autoScanHelp')}>
              <span className="text-[11px] text-ink-dim">{t('scan.autoScan')}</span>
              <Switch
                tone="positive"
                checked={autoScanEnabled}
                aria-label={t('scan.autoScan')}
                onCheckedChange={setAutoScanEnabled}
              />
            </label>
            {/* One freshness stamp. Its popover keeps what the four strips used to say: the exact
                time, what the scan covered, and the price-history baseline with its Refresh. */}
            <Popover>
              <PopoverTrigger
                render={
                  <Button
                    variant="ghost"
                    size="sm"
                    className="font-mono text-[10px] tracking-[0.04em] text-ink-dim tabular-nums hover:text-ink"
                    title={lastScanTitle ?? undefined}
                  />
                }
              >
                {lastScanLabel}
                <i className="ti ti-chevron-down text-[11px]" aria-hidden="true" />
              </PopoverTrigger>
              <PopoverContent side="bottom" align="end" className="flex w-72 flex-col gap-3 p-3">
                <div className="flex flex-col gap-1.5">
                  {lastScanTitle ? (
                    <span className="font-mono text-[10px] text-ink-dim tabular-nums">{lastScanTitle}</span>
                  ) : null}
                  {arbitrage ? (
                    <div className="flex flex-wrap items-center gap-x-4 gap-y-1 font-mono text-[10px] tabular-nums text-ink-dim">
                      {(
                        [
                          [arbitrage.scannedSetCount, t('scan.sets')],
                          [arbitrage.scannedComponentCount, t('scan.components')],
                          [arbitrage.scannedRelicCount, t('scan.relics')],
                        ] as const
                      ).map(([count, label]) => (
                        <span key={label}>
                          <span className="font-semibold text-ink">{count}</span> {label}
                        </span>
                      ))}
                    </div>
                  ) : null}
                </div>
                <div className="flex flex-col gap-1.5 border-t border-line pt-3">
                  <span className="font-mono text-[9px] tracking-[0.07em] text-ink-dim uppercase">
                    {t('scan.priceHistory')}
                  </span>
                  <PriceHistoryFacts />
                </div>
              </PopoverContent>
            </Popover>
            <Button
              variant={isRunning ? 'outline' : 'default'}
              size="sm"
              onClick={() => {
                if (isRunning) {
                  void stopArbitrageScan();
                  return;
                }
                void runArbitrageScan();
              }}
            >
              <i className={`ti ${isRunning ? 'ti-player-pause' : 'ti-radar'}`} aria-hidden="true" />
              {isRunning ? t('scan.stopScan') : actionLabel}
            </Button>
          </div>
        }
      />

      {/* Only while a scan runs: the real `progressValue`, driven by the scan, never by a poll. */}
      {isRunning ? (
        <div className="h-1 shrink-0 bg-bg-base" role="progressbar" aria-valuenow={Math.round(progressPct)} aria-valuemin={0} aria-valuemax={100}>
          <span
            className="block h-full bg-accent-blue transition-[width] duration-300 ease-out"
            style={{ width: `${progressPct}%` }}
          />
        </div>
      ) : null}

      {/* `[&>*]:shrink-0` — `.page-content` is `flex: 1` + `overflow-y: auto`, so without it the
          browser squashes short children instead of scrolling. See the handoff's traps. */}
      <PageContent stack>
        <div className="flex min-w-0 flex-col gap-3">
            {showInlineScannerNotice && scannerError ? (
              <p
                role="alert"
                className={`flex items-start gap-2 rounded-md border px-2.5 py-2 text-[11px] leading-relaxed ${
                  scannerError.tone === 'warning'
                    ? 'border-accent-amber/25 bg-accent-amber/8 text-accent-amber'
                    : 'border-accent-red/25 bg-accent-red/8 text-accent-red'
                }`}
              >
                <i className="ti ti-alert-triangle mt-px shrink-0 text-sm" aria-hidden="true" />
                <span className="min-w-0 flex-1">{scannerError.message}</span>
                {scannerErrorAction ? (
                  <Button
                    variant="ghost"
                    size="sm"
                    static
                    onClick={scannerErrorAction.onClick}
                    className="-my-0.5 h-5 shrink-0 px-1.5 text-[10px] text-current hover:bg-white/10 hover:text-current"
                  >
                    {scannerErrorAction.label}
                  </Button>
                ) : null}
              </p>
            ) : null}

            {/* `|| !scannerStateLoaded` so the toolbar and its skeleton render while the first
                state call is still out: `arbitrage` is null for exactly the period the skeleton
                is for. The toolbar renders whatever the result count is, so a search with no
                matches never removes the box that caused it. */}
            {showList && activeTab === 'arbitrage' ? (
              <div className="flex min-w-0 flex-col gap-3">
                <div className="flex flex-wrap items-center gap-3">
                  <ScanSearch
                    value={arbitrageSearch}
                    placeholder={t('scan.searchSetsOrParts')}
                    onChange={setArbitrageSearch}
                  />
                  <label className="flex shrink-0 items-center gap-1.5">
                    <span className="font-mono text-[9px] tracking-[0.07em] text-ink-dim uppercase">
                      {t('card.sort')}
                    </span>
                    <Select
                      className="h-8 w-32"
                      value={arbitrageSort}
                      onChange={(event) => setArbitrageSort(event.target.value as ArbitrageSortKey)}
                    >
                      {ARBITRAGE_SORT_KEYS.map((key) => (
                        <option key={key} value={key}>
                          {t(ARBITRAGE_SORT_LABEL[key])}
                        </option>
                      ))}
                    </Select>
                  </label>
                  {scannerStateLoaded ? (
                    <span className="ml-auto font-mono text-[10px] text-ink-dim tabular-nums">
                      {t('scan.setsRankedBy', {
                        n: arbitrageResults.length,
                        sort: t(ARBITRAGE_SORT_LABEL[arbitrageSort]),
                      })}
                    </span>
                  ) : null}
                </div>
                {!scannerStateLoaded ? (
                  <CardGridSkeleton rank />
                ) : arbitrageResults.length > 0 ? (
                  <div className={CARD_GRID_CLASS}>
                    {arbitrageRows.visible.map((entry, index) => {
                      const holdings = setHoldings(setParts(entry.components, ownedQuantity));
                      const missingCount = holdings.total - holdings.held;
                      return (
                        <ArbitrageCard
                          key={entry.slug}
                          entry={entry}
                          rank={index}
                          sort={arbitrageSort}
                          held={holdings.held}
                          total={holdings.total}
                          missingCount={missingCount}
                          watching={Boolean(watchlistAddFeedback[`set:${entry.slug}`])}
                          onOpen={() => setOpenSetSlug(entry.slug)}
                          onWatchMissing={() => watchMissingParts(entry)}
                        />
                      );
                    })}
                  </div>
                ) : (
                  <EmptyState icon="ti-search-off" title={t('scan.noSets')} detail={t('scan.tryAnotherSet')} />
                )}
                {arbitrageRows.hasMore ? (
                  <div ref={arbitrageRows.sentinelRef} className="h-px" />
                ) : null}
              </div>
            ) : showList && activeTab === 'relic-roi' ? (
              <div className="flex min-w-0 flex-col gap-3">
                <div className="flex flex-wrap items-center gap-3">
                  <ScanSearch
                    value={relicSearch}
                    placeholder={t('scan.searchRelicsOrDrops')}
                    onChange={setRelicSearch}
                  />
                  <label className="flex shrink-0 items-center gap-1.5">
                    <span className="font-mono text-[9px] tracking-[0.07em] text-ink-dim uppercase">
                      {t('scan.refinement')}
                    </span>
                    <Select
                      className="h-8 w-32"
                      value={relicRefinement}
                      onChange={(event) =>
                        setRelicRefinement(event.target.value as RelicRefinementKey)
                      }
                    >
                      {RELIC_REFINEMENT_KEYS.map((key) => (
                        <option key={key} value={key}>
                          {t(RELIC_REFINEMENT_LABEL_KEYS[key])}
                        </option>
                      ))}
                    </Select>
                  </label>
                  <label className="flex shrink-0 items-center gap-1.5">
                    <span className="font-mono text-[9px] tracking-[0.07em] text-ink-dim uppercase">
                      {t('card.sort')}
                    </span>
                    <Select
                      className="h-8 w-32"
                      value={relicSort}
                      onChange={(event) => setRelicSort(event.target.value as RelicSortKey)}
                    >
                      {RELIC_SORT_KEYS.map((key) => (
                        <option key={key} value={key}>
                          {t(RELIC_SORT_LABEL[key])}
                        </option>
                      ))}
                    </Select>
                  </label>
                  {/* Hidden, not disabled, when AlecaFrame has no relics for us: there is nothing
                      it could filter by. */}
                  {relicsKnown ? (
                    <label className="flex shrink-0 cursor-pointer items-center gap-2">
                      <span className="text-[11px] text-ink-dim">{t('scan.ownedOnly')}</span>
                      <Switch
                        tone="positive"
                        checked={showOnlyOwned}
                        aria-label={t('scan.ownedOnly')}
                        onCheckedChange={setShowOnlyOwned}
                      />
                    </label>
                  ) : null}
                  <label className="flex shrink-0 cursor-pointer items-center gap-2">
                    <span className="text-[11px] text-ink-dim">{t('scan.unvaultedOnly')}</span>
                    <Switch
                      tone="positive"
                      checked={showOnlyUnvaulted}
                      aria-label={t('scan.unvaultedOnly')}
                      onCheckedChange={setShowOnlyUnvaulted}
                    />
                  </label>
                  {scannerStateLoaded ? (
                    <span className="ml-auto font-mono text-[10px] text-ink-dim tabular-nums">
                      {t('scan.relicsRankedBy', {
                        n: relicResults.length,
                        sort: t(RELIC_SORT_LABEL[relicSort]),
                      })}
                    </span>
                  ) : null}
                </div>
                {!scannerStateLoaded ? (
                  <CardGridSkeleton rank />
                ) : relicResults.length > 0 ? (
                  <div className={CARD_GRID_CLASS}>
                    {relicRows.visible.map((entry, index) => (
                      <RelicCard
                        key={entry.slug}
                        entry={entry}
                        rank={index}
                        sort={relicSort}
                        refinement={relicRefinement}
                        owned={relicsKnown ? (ownedRelicFor(entry.name)?.counts.total ?? 0) : null}
                        onOpen={() => setOpenRelicSlug(entry.slug)}
                      />
                    ))}
                  </div>
                ) : (
                  <EmptyState
                    icon={normalizedRelicSearch ? 'ti-search' : 'ti-diamond'}
                    title={
                      normalizedRelicSearch
                        ? t('scan.noRelicsMatchSearch')
                        : showOnlyUnvaulted
                          ? t('scan.noUnvaultedResults')
                          : t('scan.noRelicRoiRows')
                    }
                  />
                )}
                {relicRows.hasMore ? (
                  <div ref={relicRows.sentinelRef} className="h-px" />
                ) : null}
              </div>
            ) : showBlockingScannerEmptyState && scannerError ? (
              <EmptyState
                icon="ti-alert-triangle"
                title={t('scan.dataCouldNotLoad')}
                detail={scannerError.message}
                action={
                  scannerErrorAction ? (
                    <Button variant="outline" size="sm" onClick={scannerErrorAction.onClick}>
                      {scannerErrorAction.label}
                    </Button>
                  ) : null
                }
              />
            ) : !isRunning ? (
              <EmptyState
                icon="ti-radar"
                title={t('scan.noCachedResults')}
                detail={t('scan.startScanFirstResult')}
                action={
                  <Button
                    size="sm"
                    onClick={() => {
                      void runArbitrageScan();
                    }}
                  >
                    {actionLabel}
                  </Button>
                }
              />
            ) : null}
        </div>
      </PageContent>

      <SetDetailDialog
        entry={openSet}
        onClose={() => setOpenSetSlug(null)}
        ownedQuantity={ownedQuantity}
        figures={
          openSet
            ? {
                costLabel: t('scan.buyIn'),
                cost: openSet.basketEntryCost,
                profitLabel: t('scan.margin'),
                profit: openSet.grossMargin,
                roi: openSet.roiPct,
              }
            : null
        }
        pricedAt={arbitrage?.computedAt ?? arbitrage?.scanFinishedAt ?? null}
        targetFor={(part: SetPartState) =>
          componentTargets[part.component.slug] ?? getDefaultComponentTarget(part.component)
        }
        onTargetChange={(part, value) => updateComponentTarget(part.component, value)}
        onWatch={(part) => addComponentToWatchlist(part.component)}
        isWatching={(part) => Boolean(watchlistAddFeedback[part.component.slug])}
        onWatchAll={(parts) => addComponentsToWatchlist(parts.map((part) => part.component))}
        onWatchMissing={(parts) => addComponentsToWatchlist(parts.map((part) => part.component))}
        relicHints={relicHints}
        onFarm={(part) => requestOpportunitiesTab('farm-now', part.component.name)}
      />
      <RelicDetailDialog
        entry={openRelic}
        refinement={relicRefinement}
        owned={relicsKnown && openRelic ? ownedRelicFor(openRelic.name) : null}
        farming={openRelic !== null && activeFarmingRelicSlug === openRelic.slug}
        onFarm={() => {
          if (openRelic) startRelicFarm(openRelic);
        }}
        onClose={() => setOpenRelicSlug(null)}
      />
    </>
  );
}
