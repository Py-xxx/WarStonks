import { create } from 'zustand';
import { type AppUpdateSummary, clearPendingAppUpdate, installPendingAppUpdate } from '../lib/appUpdater';
import {
  mergeWalletSnapshot,
  parsePersistedWalletBalances,
  serializeWalletBalances,
  shouldPersistWalletSnapshot,
  type PersistedWalletBalances,
} from '../lib/walletSnapshot';
import {
  closeWfmBuyOrder,
  settleListingForManualTrade,
  createWfmBuyOrder,
  deleteWfmBuyOrder,
  ensureMarketTracking,
  getCachedWfmProfileTradeLog,
  getWfmAutocompleteItems,
  getLanguagePackStatus,
  populateLanguageItemNames,
  getAppSettings,
  getItemAnalytics,
  getItemAnalyticsCached,
  getItemAnalysis,
  getItemAnalysisCached,
  readAlecaframeInventory,
  refreshWalletFromAppdata,
  getItemVariantsForMarket,
  getWfmTradeOverview,
  getWfmItemOrders,
  setWfmTradeStatus,
  updateWfmBuyOrder,
  getWfmTopSellOrdersForVariant,
  getWfmTopSellOrders,
  saveAlecaframeSettings,
  saveDiscordWebhookSettings,
  saveSmartManageSettings,
  sendWatchlistFoundDiscordNotification,
  sendUnderpricedListingDiscordNotification,
  sendScannerStaleDiscordNotification,
  getArbitrageScannerState,
  getSetCompletionOwnedItems,
  setSetCompletionOwnedItemQuantity,
  isTauriRuntime,
  signInWfmTradeAccount,
  signOutWfmTradeAccount,
  stopMarketTracking,
  tryAutoSignInWfmTradeAccount,
  getOpportunities,
  getCachedOpportunities,
  getOwnedRelicInventoryCache,
  refreshOwnedRelicInventory,
  scanItemExitPrices,
  getWorldStateCycles,
  getWorldStateSteelPath,
  getWorldStateNightwave,
  getWorldStateVaultTrader,
  setAppLanguage,
  setWorldstateLanguage,
  type RealtimeWatchlistOrder,
  type UnderpricedListing,
  type Opportunity,
} from '../lib/tauriClient';
import { buildRewardScanSignature } from '../lib/worldStatePricing';
import { perfMark, timedInvoke } from '../lib/perfLog';
import {
  fetchWorldStateAlertsSnapshot,
  fetchWorldStateArbitrationSnapshot,
  fetchWorldStateArchonHuntSnapshot,
  fetchWorldStateEventsSnapshot,
  fetchWorldStateFissuresSnapshot,
  fetchWorldStateInvasionsSnapshot,
  fetchWorldStateMarketNewsSnapshot,
  fetchWorldStateSortieSnapshot,
  fetchWorldStateSyndicateMissionsSnapshot,
  fetchWorldStateVoidTraderSnapshot,
  restoreCachedWorldStateAlerts,
  restoreCachedWorldStateArbitration,
  restoreCachedWorldStateArchonHunt,
  restoreCachedWorldStateEvents,
  restoreCachedWorldStateFissures,
  restoreCachedWorldStateInvasions,
  restoreCachedWorldStateMarketNews,
  restoreCachedWorldStateSortie,
  restoreCachedWorldStateSyndicateMissions,
  restoreCachedWorldStateVoidTrader,
  WORLDSTATE_ENDPOINT_KEYS,
  worldstateEndpointLabel,
  WORLDSTATE_RETRY_DELAY_MS,
  worldStateObjectExpiry,
  worldStateCyclesNextRefresh,
} from '../lib/worldState';
import {
  persistWorldStateCacheEntry,
  readWorldStateCacheEntry,
} from '../lib/worldStateCache';
import {
  buildWatchlistUserKey,
  getWatchlistPollIntervalMs,
  getWatchlistRequestPriority,
  getWatchlistRetryDelayMs,
  selectPreferredWatchlistOrder,
} from '../lib/watchlist';
import {
  applyWatchlistBuys,
  buildTradeBuyOrderVariantKey,
  indexTradeBuyOrdersByVariant,
} from '../lib/watchlistTradeSync';
import {
  findActiveWatchlistBuyOrder,
  hasRecentClosedBuyTradeAtPrice,
} from '../lib/watchlistPurchase';
import { orderQuickViewVariants } from '../lib/marketVariantFallback';
import { formatEventsErrorMessage } from '../lib/eventsErrorHandling';
import { formatHomeErrorMessage } from '../lib/homeErrorHandling';
import { formatMarketErrorMessage } from '../lib/marketErrorHandling';
import { formatSettingsErrorMessage } from '../lib/settingsErrorHandling';
import { describeSignInError } from '../lib/tradesErrorHandling';
import { isWorldStateDataStale } from '../lib/worldStateRefreshWindow';
import type {
  InventorySubTab,
  ScannersSubTab,
  PortfolioSubTab,
} from '../lib/navigation';
import type {
  AppToast,
  ItemQuickViewTarget,
  OwnedRelicEntry,
  NavigationSnapshot,
  PageId,
  QuickViewSelection,
  SellerMode,
  SettingsSection,
  TradeAccountSummary,
  TradeSignInInput,
  TradePeriod,
  TradesSubTab,
  WatchlistAlert,
  WatchlistItem,
  SystemAlert,
  WorldStateEndpointKey,
  WorldStateExtraKey,
  EventsSubTab,
  WfstatAlert,
  WfstatArchonHunt,
  WfstatArbitration,
  WfstatFlashSale,
  WfstatFissure,
  WfstatInvasion,
  WfstatNewsItem,
  WfstatSortie,
  WfstatSyndicateMission,
  WfstatVoidTrader,
  WfstatWorldStateEvent,
  AlecaframeSettingsInput,
  SmartManageSettings,
  AppSettings,
  AppUpdateInstallState,
  DiscordWebhookSettingsInput,
  ItemAnalysisResponse,
  MarketVariant,
  TradeOverview,
  WalletSnapshot,
  AlecaframeInventory,
  WfmAutocompleteItem,
  FarmingSession,
  FarmingSessionDrop,
  FarmingSessionRun,
  WfmTopSellOrder,
  NotificationSettings,
  WatchlistBoughtItem,
} from '../types';
import {
  fireAlertNotification,
  loadNotificationSettings,
  saveNotificationSettings,
} from '../lib/notifications';
import { loadAutoScanEnabled, saveAutoScanEnabled } from '../lib/autoScan';
import { type AppLanguage, loadLanguage, saveLanguage, wfmLangCode, wfstatLangCode } from '../lib/language';
import { englishNameKey } from '../lib/itemNames';
import {
  CHART_SETTINGS_STORAGE_KEY,
  parseChartSettings,
  serializeChartSettings,
  type ChartSettings,
} from '../lib/chartSettings';
import { tActive, tUserMessage } from '../i18n';
import { buildFarmingRelic, parseRelicTierCode, rankByTargetOdds } from '../lib/farmingSession';
import {
  loadPinnedOpportunities,
  savePinnedOpportunities,
  mergePinSnapshots,
  type PinnedOpportunities,
} from '../lib/pinnedOpportunities';

let quickViewRequestSequence = 0;
let marketAnalysisRequestSequence = 0;
const marketAnalysisLoadPromises = new Map<string, Promise<ItemAnalysisResponse | null>>();
let worldStateEventsRefreshPromise: Promise<void> | null = null;
let worldStateAlertsRefreshPromise: Promise<void> | null = null;
let worldStateSortieRefreshPromise: Promise<void> | null = null;
let worldStateArbitrationRefreshPromise: Promise<void> | null = null;
let worldStateArchonHuntRefreshPromise: Promise<void> | null = null;
let worldStateFissuresRefreshPromise: Promise<void> | null = null;
let worldStateMarketNewsRefreshPromise: Promise<void> | null = null;
let worldStateInvasionsRefreshPromise: Promise<void> | null = null;
let worldStateSyndicateMissionsRefreshPromise: Promise<void> | null = null;
let worldStateVoidTraderRefreshPromise: Promise<void> | null = null;
let tradeAccountLoadPromise: Promise<void> | null = null;
let tradeActivityTimer: ReturnType<typeof setTimeout> | null = null;
const TRADE_ACTIVITY_DEBOUNCE_MS = 1_500;

/** One reference worldstate source held generically — raw payload + its load/cache state. */
export interface WorldStateExtraEntry {
  payload: unknown;
  loading: boolean;
  error: string | null;
  nextRefreshAt: string | null;
  lastUpdatedAt: string | null;
}

/** Generic plumbing for the four reference worldstate sources (cycles/steel-path/nightwave/vault). */
export const WORLDSTATE_EXTRA_KEYS: WorldStateExtraKey[] = [
  'cycles',
  'steel-path',
  'nightwave',
  'vault-trader',
];
const WORLDSTATE_EXTRA_CONFIG: Record<
  WorldStateExtraKey,
  { fetch: () => Promise<unknown>; nextRefreshAt: (payload: unknown) => string | null }
> = {
  cycles: { fetch: getWorldStateCycles, nextRefreshAt: worldStateCyclesNextRefresh },
  'steel-path': { fetch: getWorldStateSteelPath, nextRefreshAt: worldStateObjectExpiry },
  nightwave: { fetch: getWorldStateNightwave, nextRefreshAt: worldStateObjectExpiry },
  'vault-trader': { fetch: getWorldStateVaultTrader, nextRefreshAt: worldStateObjectExpiry },
};
const worldStateExtraRefreshPromises: Record<WorldStateExtraKey, Promise<void> | null> = {
  cycles: null,
  'steel-path': null,
  nightwave: null,
  'vault-trader': null,
};
const emptyWorldStateExtraEntry = (): WorldStateExtraEntry => ({
  payload: null,
  loading: false,
  error: null,
  nextRefreshAt: null,
  lastUpdatedAt: null,
});
let backgroundWalletRefreshPromise: Promise<void> | null = null;
const watchlistRefreshGenerations = new Map<string, number>();
let autocompleteCatalogPromise: Promise<WfmAutocompleteItem[]> | null = null;
// The catalog is fetched per display language; changing language invalidates it.
let autocompleteCatalogLang: AppLanguage | null = null;

const defaultAppSettings: AppSettings = {
  alecaframe: {
    enabled: false,
    publicLink: null,
    usernameWhenPublic: null,
    lastValidatedAt: null,
  },
  discordWebhook: {
    enabled: false,
    webhookUrl: null,
    notifications: {
      watchlistFound: true,
      tradeDetected: true,
      underpricedListing: true,
      priceChange: true,
      listingHealth: true,
      scannerStale: true,
      appUpdate: true,
      privateMessage: true,
    },
    lastValidatedAt: null,
  },
  smartManage: {
    enabled: false,
    aggressiveness: 'balanced',
    minMarginPct: 0,
    maxChangesPerDay: 8,
    minIntervalMinutes: 10,
  },
};

const defaultWalletSnapshot: WalletSnapshot = {
  enabled: false,
  configured: false,
  balances: {
    platinum: null,
    credits: null,
    endo: null,
    ducats: null,
    aya: null,
    regalAya: null,
  },
  usernameWhenPublic: null,
  lastUpdate: null,
  errorMessage: null,
};

/**
 * The snapshot the app opens with: last known balances if any were cached, otherwise empty.
 *
 * `enabled` stays false until a refresh says otherwise — the cache restores *numbers*, never
 * the claim that the integration is live. If the first refresh succeeds it replaces these
 * outright; if it fails, `mergeWalletSnapshot` keeps them, which is the whole point.
 */
function initialWalletSnapshot(): WalletSnapshot {
  const cached = readPersistedWalletBalances();
  if (!cached) {
    return defaultWalletSnapshot;
  }

  return {
    ...defaultWalletSnapshot,
    balances: cached.balances,
    lastUpdate: cached.lastUpdate,
  };
}

const WATCHLIST_STORAGE_KEY = 'warstonks.watchlist.v1';
const WALLET_BALANCES_STORAGE_KEY = 'warstonks.wallet.balances.v1';

/**
 * The last trustworthy currency balances, so a restart does not start with a blank strip.
 *
 * Only the numbers and their "as of" are kept — see `PersistedWalletBalances`. `enabled` and
 * `configured` are re-established by the first refresh, which is also what replaces these the
 * moment a real read succeeds.
 */
function readPersistedWalletBalances(): PersistedWalletBalances | null {
  if (typeof window === 'undefined') {
    return null;
  }

  try {
    return parsePersistedWalletBalances(window.localStorage.getItem(WALLET_BALANCES_STORAGE_KEY));
  } catch (error) {
    console.error('[wallet] failed to read persisted balances', error);
    return null;
  }
}

function writePersistedWalletBalances(snapshot: WalletSnapshot): void {
  if (typeof window === 'undefined' || !shouldPersistWalletSnapshot(snapshot)) {
    return;
  }

  try {
    window.localStorage.setItem(WALLET_BALANCES_STORAGE_KEY, serializeWalletBalances(snapshot));
  } catch (error) {
    console.error('[wallet] failed to persist balances', error);
  }
}

interface PersistedWatchlistState {
  watchlist: Array<{
    itemId: number;
    name: string;
    displayName: string;
    slug: string;
    variantKey: string;
    variantLabel: string;
    imagePath: string | null;
    itemFamily: string | null;
    targetPrice: number;
    maxRank: number | null;
    ignoredUserKeys: string[];
    linkedBuyOrderId: string | null;
    quantity?: number;
  }>;
  selectedWatchlistId: string | null;
}

interface WatchlistRefreshResult {
  alertTriggered: boolean;
}

interface CachedWorldStateSnapshot<T> {
  payload: T;
  fetchedAt: string;
  nextRefreshAt: string | null;
}

/**
 * Every distinct item an active invasion pays out.
 *
 * Completed invasions are excluded — they pay nobody — and credits are skipped because they are
 * not an item the catalog can resolve. `countedItems` carries its own quantity, but the price is
 * per unit, so only the type goes in.
 */
function collectInvasionRewardNames(invasions: WfstatInvasion[]): string[] {
  const names = new Set<string>();
  for (const invasion of invasions) {
    if (invasion.completed) {
      continue;
    }
    for (const side of [invasion.attacker, invasion.defender]) {
      for (const item of side.reward?.items ?? []) {
        if (item.trim()) {
          names.add(item.trim());
        }
      }
      for (const counted of side.reward?.countedItems ?? []) {
        if (counted.type?.trim()) {
          names.add(counted.type.trim());
        }
      }
    }
  }
  return [...names];
}

function beginWatchlistRefresh(id: string): number {
  const nextGeneration = (watchlistRefreshGenerations.get(id) ?? 0) + 1;
  watchlistRefreshGenerations.set(id, nextGeneration);
  return nextGeneration;
}

function isLatestWatchlistRefresh(id: string, generation: number): boolean {
  return watchlistRefreshGenerations.get(id) === generation;
}

function buildMarketAnalysisCacheKey(
  itemId: number,
  variantKey: string,
  sellerMode: SellerMode,
): string {
  return `${itemId}:${variantKey}:${sellerMode}`;
}

function readPersistedWatchlistState(): PersistedWatchlistState {
  if (typeof window === 'undefined') {
    return { watchlist: [], selectedWatchlistId: null };
  }

  try {
    const raw = window.localStorage.getItem(WATCHLIST_STORAGE_KEY);
    if (!raw) {
      return { watchlist: [], selectedWatchlistId: null };
    }

    const parsed = JSON.parse(raw) as Partial<PersistedWatchlistState>;
    return {
      watchlist: Array.isArray(parsed.watchlist) ? parsed.watchlist : [],
      selectedWatchlistId:
        typeof parsed.selectedWatchlistId === 'string' ? parsed.selectedWatchlistId : null,
    };
  } catch (error) {
    console.error('[watchlist] failed to read persisted state', error);
    return { watchlist: [], selectedWatchlistId: null };
  }
}

function writePersistedWatchlistState(
  watchlist: WatchlistItem[],
  selectedWatchlistId: string | null,
): void {
  if (typeof window === 'undefined') {
    return;
  }

  const nextState: PersistedWatchlistState = {
    watchlist: watchlist.map((item) => ({
      itemId: item.itemId,
      name: item.name,
      displayName: item.displayName,
      slug: item.slug,
      variantKey: item.variantKey,
      variantLabel: item.variantLabel,
      imagePath: item.imagePath,
      itemFamily: item.itemFamily,
      targetPrice: item.targetPrice,
      maxRank: item.maxRank,
      ignoredUserKeys: item.ignoredUserKeys,
      linkedBuyOrderId: item.linkedBuyOrderId,
      quantity: item.quantity,
    })),
    selectedWatchlistId,
  };

  try {
    window.localStorage.setItem(WATCHLIST_STORAGE_KEY, JSON.stringify(nextState));
  } catch (error) {
    console.error('[watchlist] failed to persist state', error);
  }
}

/** Market › Charts: what the chart draws and your presets, the same for every item. */
function readPersistedChartSettings(): ChartSettings {
  try {
    return parseChartSettings(window.localStorage.getItem(CHART_SETTINGS_STORAGE_KEY));
  } catch {
    return parseChartSettings(null);
  }
}

function writePersistedChartSettings(settings: ChartSettings): void {
  try {
    window.localStorage.setItem(CHART_SETTINGS_STORAGE_KEY, serializeChartSettings(settings));
  } catch (error) {
    console.error('[charts] failed to persist chart settings', error);
  }
}

const RECENT_ITEMS_STORAGE_KEY = 'warstonks.recentItems.v1';
const RECENT_ITEMS_LIMIT = 8;

function readPersistedRecentItems(): WfmAutocompleteItem[] {
  try {
    const raw = window.localStorage.getItem(RECENT_ITEMS_STORAGE_KEY);
    if (!raw) {
      return [];
    }
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? (parsed as WfmAutocompleteItem[]).slice(0, RECENT_ITEMS_LIMIT) : [];
  } catch {
    return [];
  }
}

function writePersistedRecentItems(items: WfmAutocompleteItem[]): void {
  try {
    window.localStorage.setItem(RECENT_ITEMS_STORAGE_KEY, JSON.stringify(items.slice(0, RECENT_ITEMS_LIMIT)));
  } catch (error) {
    console.error('[recents] failed to persist recent items', error);
  }
}

/**
 * Quantity edits are debounced per watchlist item: `+`/`-` updates local state instantly but the
 * WFM buy-order update only fires once the user stops adjusting, so spamming the stepper can't
 * flood the API. 3s comfortably absorbs a burst of clicks while still feeling immediate — the
 * write also goes through the rate-limited WFM scheduler, so a stray extra request is cheap.
 * Timers live at module scope so a pending sync still lands if the user navigates away from the
 * watchlist before it fires.
 */
const WATCHLIST_QUANTITY_SYNC_DELAY_MS = 3_000;
const watchlistQuantitySyncTimers = new Map<string, ReturnType<typeof setTimeout>>();

/** `slug:variantKey` of watchlist entries a purchase fulfilled, with when that stops mattering. */
const watchlistBoughtOut = new Map<string, number>();
/** Long enough for any overview already in flight when the order was settled to land. */
const WATCHLIST_BOUGHT_OUT_MS = 2 * 60 * 1000;

function noteWatchlistBoughtOut(key: string) {
  watchlistBoughtOut.set(key, Date.now() + WATCHLIST_BOUGHT_OUT_MS);
}

function wasWatchlistBoughtOut(key: string): boolean {
  const until = watchlistBoughtOut.get(key);
  if (until === undefined) {
    return false;
  }
  if (until <= Date.now()) {
    watchlistBoughtOut.delete(key);
    return false;
  }
  return true;
}

const FARMING_SESSION_STORAGE_KEY = 'warstonks.farmingSession.v1';

function readPersistedFarmingSession(): FarmingSession | null {
  try {
    const raw = window.localStorage.getItem(FARMING_SESSION_STORAGE_KEY);
    if (!raw) {
      return null;
    }
    const parsed = JSON.parse(raw) as FarmingSession;
    // Guard against a malformed/older shape rather than rendering a broken panel.
    // Reject anything that isn't the current shape — an older saved session would render broken.
    return parsed && Array.isArray(parsed.cycle) && parsed.cycle.length > 0
      ? {
          ...parsed,
          activeIndex: Math.min(Math.max(0, parsed.activeIndex ?? 0), parsed.cycle.length - 1),
          runs: Array.isArray(parsed.runs) ? parsed.runs : [],
        }
      : null;
  } catch {
    return null;
  }
}

function writePersistedFarmingSession(session: FarmingSession | null): void {
  try {
    if (session) {
      window.localStorage.setItem(FARMING_SESSION_STORAGE_KEY, JSON.stringify(session));
    } else {
      window.localStorage.removeItem(FARMING_SESSION_STORAGE_KEY);
    }
  } catch (error) {
    console.error('[farming] failed to persist farming session', error);
  }
}

function extractQuickViewSparklinePoints(chartPoints: Awaited<ReturnType<typeof getItemAnalytics>>['chartPoints']): number[] {
  return chartPoints
    .slice(-24)
    .map((point) => point.lowestSell)
    .filter((value): value is number => value !== null && value !== undefined && !Number.isNaN(value));
}

const WORLDSTATE_SYSTEM_ALERT_ID = 'system:worldstate-offline';
const SCANNER_STALE_SYSTEM_ALERT_ID = 'system:scanner-stale';
const APP_UPDATE_SYSTEM_ALERT_ID = 'system:app-update';
const SCANNER_STALE_THRESHOLD_MS = 48 * 60 * 60 * 1000;

function toErrorMessage(error: unknown): string {
  if (error instanceof Error) {
    return error.message;
  }

  return String(error);
}

/**
 * The store fields for a failed sign-in. A local cooldown is not shown as fixed text: the panel
 * counts it down from `tradeAccountRetryAt` and holds the Connect button until it lapses, so a
 * press is never silently refused.
 */
function signInFailureState(error: unknown): {
  tradeAccountError: string | null;
  tradeAccountRetryAt: number | null;
} {
  const { message, retryAfterSeconds } = describeSignInError(error);
  return retryAfterSeconds === null
    ? { tradeAccountError: message, tradeAccountRetryAt: null }
    : { tradeAccountError: null, tradeAccountRetryAt: Date.now() + retryAfterSeconds * 1000 };
}

function buildWatchlistDiscordLabels(currentPrice: number, targetPrice: number) {
  const savings = Math.max(targetPrice - currentPrice, 0);
  return {
    titleSuffix: tActive('discord.watchlist.titleSuffix'),
    description: tActive('discord.watchlist.description', {
      current: String(currentPrice),
      savings: String(savings),
      target: String(targetPrice),
    }),
    listedLabel: tActive('discord.watchlist.listedLabel'),
    targetLabel: tActive('discord.watchlist.targetLabel'),
    savingsLabel: tActive('discord.watchlist.savingsLabel'),
    sellerLabel: tActive('discord.watchlist.sellerLabel'),
    qtyLabel: tActive('discord.watchlist.qtyLabel'),
    rankLabel: tActive('discord.watchlist.rankLabel'),
    footer: tActive('discord.watchlist.footer'),
  };
}

function buildUnderpricedDiscordLabels(
  listedPrice: number,
  recommendedPrice: number,
  pctBelow: number,
) {
  const profit = Math.max(recommendedPrice - listedPrice, 0);
  return {
    titleSuffix: tActive('discord.underpriced.titleSuffix'),
    description: tActive('discord.underpriced.description', {
      listed: String(listedPrice),
      pctBelow: String(pctBelow),
      recommended: String(recommendedPrice),
      profit: String(profit),
    }),
    listedLabel: tActive('discord.underpriced.listedLabel'),
    recommendedLabel: tActive('discord.underpriced.recommendedLabel'),
    upsideLabel: tActive('discord.underpriced.upsideLabel'),
    sellerLabel: tActive('discord.underpriced.sellerLabel'),
    rankLabel: tActive('discord.underpriced.rankLabel'),
    footer: tActive('discord.underpriced.footer'),
  };
}

function buildWatchlistId(item: WfmAutocompleteItem): string {
  return item.slug;
}

function buildMarketDisplayName(name: string, variantLabel: string | null | undefined): string {
  if (!variantLabel || variantLabel === 'Base Market') {
    return name;
  }

  return `${name} · ${variantLabel}`;
}

function deriveVariantRankFromKey(variantKey: string): number | null {
  if (!variantKey.startsWith('rank:')) {
    return null;
  }

  const parsed = Number.parseInt(variantKey.slice(5), 10);
  return Number.isInteger(parsed) && parsed >= 0 ? parsed : null;
}

function restoreSelectedWatchlistId(
  watchlist: WatchlistItem[],
  selectedWatchlistId: string | null,
): string | null {
  return selectedWatchlistId && watchlist.some((item) => item.id === selectedWatchlistId)
    ? selectedWatchlistId
    : watchlist[0]?.id ?? null;
}

function isSameWatchlistSequence(left: WatchlistItem[], right: WatchlistItem[]): boolean {
  return left.length === right.length && left.every((item, index) => item === right[index]);
}

function findMatchingBuyOrderId(
  item: WfmAutocompleteItem,
  variantKey: string,
  targetPrice: number,
  overview: Awaited<ReturnType<typeof createWfmBuyOrder>>,
): string | null {
  const expectedRank = deriveVariantRankFromKey(variantKey);
  const matchingOrders = overview.buyOrders.filter(
    (order) =>
      order.wfmId === item.wfmId &&
      order.yourPrice === Math.round(targetPrice) &&
      order.quantity === 1 &&
      order.rank === expectedRank,
  );

  if (matchingOrders.length === 0) {
    return null;
  }

  matchingOrders.sort((left, right) => right.updatedAt.localeCompare(left.updatedAt));
  return matchingOrders[0]?.orderId ?? null;
}

function findBuyOrderById(
  buyOrders: TradeOverview['buyOrders'],
  orderId: string,
): TradeOverview['buyOrders'][number] | null {
  return buyOrders.find((order) => order.orderId === orderId) ?? null;
}

function isBuyOrderConfirmedForPurchase(input: {
  order: TradeOverview['buyOrders'][number] | null;
  expectedPrice: number;
  expectedRank: number | null;
}): boolean {
  const { order, expectedPrice, expectedRank } = input;
  return Boolean(
    order
    && order.yourPrice === expectedPrice
    && order.quantity === 1
    && order.visible
    && order.rank === expectedRank,
  );
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => {
    window.setTimeout(resolve, ms);
  });
}

async function confirmWatchlistBuyOrderReadyForClose(input: {
  overview: TradeOverview;
  orderId: string;
  expectedPrice: number;
  expectedRank: number | null;
  sellerMode: SellerMode;
}): Promise<TradeOverview> {
  const { orderId, expectedPrice, expectedRank, sellerMode } = input;
  let latestOverview = input.overview;

  for (let attempt = 0; attempt < 4; attempt += 1) {
    const matchingOrder = findBuyOrderById(latestOverview.buyOrders, orderId);
    if (
      isBuyOrderConfirmedForPurchase({
        order: matchingOrder,
        expectedPrice,
        expectedRank,
      })
    ) {
      return latestOverview;
    }

    await delay(175);
    latestOverview = await getWfmTradeOverview(sellerMode);
  }

  throw new Error('Failed to confirm the updated buy order price before closing the order.');
}

function clearLinkedBuyOrderFromWatchlistState(
  watchlist: WatchlistItem[],
  id: string,
): WatchlistItem[] {
  return watchlist.map((entry) =>
    entry.id === id && entry.linkedBuyOrderId !== null
      ? { ...entry, linkedBuyOrderId: null }
      : entry,
  );
}

async function getAutocompleteCatalog(): Promise<WfmAutocompleteItem[]> {
  const lang = useAppStore.getState().language;
  if (!autocompleteCatalogPromise || autocompleteCatalogLang !== lang) {
    autocompleteCatalogLang = lang;
    autocompleteCatalogPromise = getWfmAutocompleteItems(lang).catch((error) => {
      autocompleteCatalogPromise = null;
      autocompleteCatalogLang = null;
      throw error;
    });
  }

  return autocompleteCatalogPromise;
}

async function resolveWatchlistWfmIdentity(item: WfmAutocompleteItem): Promise<WfmAutocompleteItem> {
  if (item.wfmId) {
    return item;
  }

  const catalog = await getAutocompleteCatalog();
  const matched =
    catalog.find((entry) => entry.itemId === item.itemId) ??
    catalog.find((entry) => entry.slug === item.slug);

  return matched
    ? {
        ...item,
        wfmId: matched.wfmId,
        maxRank: item.maxRank ?? matched.maxRank,
        itemFamily: item.itemFamily ?? matched.itemFamily,
        imagePath: item.imagePath ?? matched.imagePath,
      }
    : item;
}

async function syncWatchlistBuyOrder(
  item: WfmAutocompleteItem,
  variantKey: string,
  targetPrice: number,
  sellerMode: SellerMode,
  linkedBuyOrderId: string | null,
  quantity = 1,
): Promise<string | null> {
  const resolvedItem = await resolveWatchlistWfmIdentity(item);
  if (!resolvedItem.wfmId) {
    return linkedBuyOrderId;
  }

  const rank = deriveVariantRankFromKey(variantKey);
  const normalizedPrice = Math.max(1, Math.round(targetPrice));
  const normalizedQuantity = Math.max(1, Math.round(quantity));

  if (linkedBuyOrderId) {
    const overview = await updateWfmBuyOrder(
      {
        orderId: linkedBuyOrderId,
        price: normalizedPrice,
        quantity: normalizedQuantity,
        rank,
        visible: true,
      },
      sellerMode,
    );
    return findMatchingBuyOrderId(resolvedItem, variantKey, normalizedPrice, overview) ?? linkedBuyOrderId;
  }

  const overview = await createWfmBuyOrder(
    {
      wfmId: resolvedItem.wfmId,
      price: normalizedPrice,
      quantity: normalizedQuantity,
      rank,
      visible: true,
    },
    sellerMode,
  );

  return findMatchingBuyOrderId(resolvedItem, variantKey, normalizedPrice, overview);
}

async function removeWatchlistBuyOrder(
  orderId: string | null,
  sellerMode: SellerMode,
): Promise<void> {
  if (!orderId) {
    return;
  }

  await deleteWfmBuyOrder(orderId, sellerMode);
}

function buildWatchlistAlertId(watchlistId: string, orderId: string): string {
  return `${watchlistId}:${orderId}`;
}

/**
 * Identity of an alert by what it MEANS, not which order id triggered it: the same item, from the
 * same seller, at the same price. Dismissing records this so the exact same alert can't reappear
 * when the trigger refreshes — while a cheaper price or a different seller (a new signature) still
 * alerts as it should.
 */
function watchlistAlertSignature(alert: {
  watchlistId: string;
  rank: number | null;
  price: number;
  username: string;
}): string {
  return `${alert.watchlistId}:${alert.rank ?? 'base'}:${alert.price}:${alert.username.trim().toLowerCase()}`;
}

function sanitizePositiveIntegerInput(value: string): string {
  const digitsOnly = value.replace(/\D+/g, '');
  const trimmedLeadingZeroes = digitsOnly.replace(/^0+/, '');
  return trimmedLeadingZeroes;
}

function parsePositiveWholeNumber(value: string): number | null {
  const normalized = sanitizePositiveIntegerInput(value);
  if (!normalized) {
    return null;
  }

  const parsed = Number.parseInt(normalized, 10);
  if (!Number.isInteger(parsed) || parsed <= 0) {
    return null;
  }

  return parsed;
}

function buildWatchlistAlert(
  item: WatchlistItem,
  order: WfmTopSellOrder,
): WatchlistAlert {
  return {
    id: buildWatchlistAlertId(item.id, order.orderId),
    watchlistId: item.id,
    itemName: item.displayName,
    itemSlug: item.slug,
    itemImagePath: item.imagePath,
    username: order.username,
    userSlug: order.userSlug,
    price: order.platinum,
    quantity: order.quantity,
    rank: order.rank,
    orderId: order.orderId,
    createdAt: new Date().toISOString(),
  };
}

function buildWorldStateSystemAlert(sourceKeys: WorldStateEndpointKey[]): SystemAlert {
  const uniqueSourceKeys = [...new Set(sourceKeys)];
  const affectedLabels = uniqueSourceKeys
    .map((sourceKey) => worldstateEndpointLabel(sourceKey))
    .sort((left, right) => left.localeCompare(right));
  const affectedSummary =
    affectedLabels.length > 3
      ? `${affectedLabels.slice(0, 3).join(', ')}, ${tActive('sys.moreFeeds', { count: affectedLabels.length - 3 })}`
      : affectedLabels.join(', ');

  return {
    id: WORLDSTATE_SYSTEM_ALERT_ID,
    kind: 'worldstate-offline',
    sourceKeys: uniqueSourceKeys,
    title: tActive('sys.wfstatTitle'),
    message: tActive('sys.wfstatMsg', { feeds: affectedSummary }),
    createdAt: new Date().toISOString(),
  };
}

function buildScannerStaleSystemAlert(scanFinishedAt: string): SystemAlert {
  return {
    id: SCANNER_STALE_SYSTEM_ALERT_ID,
    kind: 'scanner-stale',
    title: tActive('sys.scannerStaleTitle'),
    message: tActive('sys.scannerStaleMsg'),
    createdAt: scanFinishedAt,
  };
}

function buildAppUpdateSystemAlert(input: {
  version: string;
  currentVersion: string;
  notes: string | null;
  installState: AppUpdateInstallState;
  progressPercent?: number | null;
  errorMessage?: string | null;
}): SystemAlert {
  let message = tActive('sys.updAvailable', { v: input.version, cur: input.currentVersion });
  if (input.installState === 'downloading') {
    message = input.progressPercent !== null && input.progressPercent !== undefined
      ? `${tActive('sys.updDownloading', { v: input.version })} ${input.progressPercent}%`
      : tActive('sys.updDownloading', { v: input.version });
  } else if (input.installState === 'installing') {
    message = tActive('sys.updInstalling', { v: input.version });
  } else if (input.installState === 'error') {
    message = input.errorMessage ?? tActive('sys.updFailed', { v: input.version });
  }

  return {
    id: APP_UPDATE_SYSTEM_ALERT_ID,
    kind: 'app-update',
    title: input.installState === 'error' ? tActive('sys.updateFailed') : tActive('sys.updateAvailable'),
    message,
    createdAt: new Date().toISOString(),
    updateVersion: input.version,
    currentVersion: input.currentVersion,
    releaseNotes: input.notes,
    installState: input.installState,
    progressPercent: input.progressPercent ?? null,
  };
}

function upsertWorldStateSystemAlert(
  alerts: SystemAlert[],
  sourceKey: WorldStateEndpointKey,
  allowCreate: boolean,
): SystemAlert[] {
  const existingAlert = alerts.find((alert) => alert.id === WORLDSTATE_SYSTEM_ALERT_ID);
  if (!existingAlert && !allowCreate) {
    return alerts;
  }

  const nextAlert = buildWorldStateSystemAlert([
    ...(existingAlert?.sourceKeys ?? []),
    sourceKey,
  ]);

  return [nextAlert, ...alerts.filter((alert) => alert.id !== WORLDSTATE_SYSTEM_ALERT_ID)];
}

function shouldCreateWorldStateOfflineAlert(input: {
  dismissed: boolean;
  hasUsableData: boolean;
  /** When the data last refreshed successfully; data that old is not usable however much of it there is. */
  lastUpdatedAt: string | null;
}): boolean {
  if (input.dismissed) {
    return false;
  }
  return !input.hasUsableData || isWorldStateDataStale(input.lastUpdatedAt, Date.now());
}

function clearWorldStateSystemAlertSource(
  alerts: SystemAlert[],
  sourceKey: WorldStateEndpointKey,
): SystemAlert[] {
  const existingAlert = alerts.find((alert) => alert.id === WORLDSTATE_SYSTEM_ALERT_ID);
  if (!existingAlert) {
    return alerts;
  }

  const remainingSourceKeys = (existingAlert.sourceKeys ?? []).filter((key) => key !== sourceKey);
  if (remainingSourceKeys.length === 0) {
    return alerts.filter((alert) => alert.id !== WORLDSTATE_SYSTEM_ALERT_ID);
  }

  const nextAlert = buildWorldStateSystemAlert(remainingSourceKeys);
  return [nextAlert, ...alerts.filter((alert) => alert.id !== WORLDSTATE_SYSTEM_ALERT_ID)];
}

function upsertScannerStaleSystemAlert(
  alerts: SystemAlert[],
  scanFinishedAt: string | null,
): SystemAlert[] {
  const filteredAlerts = alerts.filter((alert) => alert.id !== SCANNER_STALE_SYSTEM_ALERT_ID);
  if (!scanFinishedAt) {
    return filteredAlerts;
  }

  const finishedAtMs = Date.parse(scanFinishedAt);
  if (!Number.isFinite(finishedAtMs)) {
    return filteredAlerts;
  }

  if (Date.now() - finishedAtMs < SCANNER_STALE_THRESHOLD_MS) {
    return filteredAlerts;
  }

  // Once the user dismisses the stale-scanner alert, stop re-adding it and stop
  // re-notifying for that scan for the rest of the session (until a fresh scan runs).
  if (dismissedScannerStaleScans.has(scanFinishedAt)) {
    return filteredAlerts;
  }

  // Fire a desktop/sound notification once per distinct stale scan (not on every
  // reconciliation tick).
  if (lastScannerStaleNotifiedAt !== scanFinishedAt) {
    lastScannerStaleNotifiedAt = scanFinishedAt;
    fireAlertNotification(
      useAppStore.getState().notificationSettings,
      'scannerStale',
      tActive('sys.scannerStaleTitle'),
      tActive('sys.scannerStaleMsg'),
    );
    // Discord (gated backend-side on discord.enabled && scanner_stale).
    if (isTauriRuntime()) {
      void sendScannerStaleDiscordNotification({
        scannerName: tActive('sys.scannerStaleTitle'),
        minutesStale: null,
        labels: {
          titleSuffix: tActive('discord.scannerStale.titleSuffix'),
          ageKnown: tActive('discord.scannerStale.ageKnown'),
          ageUnknown: tActive('discord.scannerStale.ageUnknown'),
          outro: tActive('discord.scannerStale.outro'),
          footer: tActive('discord.scannerStale.footer'),
        },
      }).catch(() => undefined);
    }
  }

  return [buildScannerStaleSystemAlert(scanFinishedAt), ...filteredAlerts];
}

let lastScannerStaleNotifiedAt: string | null = null;
// Scan timestamps the user has dismissed this session; not re-added or re-notified.
const dismissedScannerStaleScans = new Set<string>();

function upsertAppUpdateSystemAlert(
  alerts: SystemAlert[],
  input: {
    version: string;
    currentVersion: string;
    notes: string | null;
    installState: AppUpdateInstallState;
    progressPercent?: number | null;
    errorMessage?: string | null;
  },
): SystemAlert[] {
  const nextAlert = buildAppUpdateSystemAlert(input);
  return [nextAlert, ...alerts.filter((alert) => alert.id !== APP_UPDATE_SYSTEM_ALERT_ID)];
}

async function persistWorldStateSnapshot<T>(
  sourceKey: WorldStateEndpointKey,
  snapshot: CachedWorldStateSnapshot<T>,
) {
  try {
    await persistWorldStateCacheEntry(sourceKey, {
      payload: snapshot.payload,
      fetchedAt: snapshot.fetchedAt,
      nextRefreshAt: snapshot.nextRefreshAt,
    });
  } catch (error) {
    console.error(`[worldstate-cache] failed to persist ${sourceKey}`, error);
  }
}

async function loadCachedWorldStateSnapshot<T>(
  sourceKey: WorldStateEndpointKey,
  restore: (payload: unknown) => T,
): Promise<CachedWorldStateSnapshot<T> | null> {
  try {
    const cachedEntry = await readWorldStateCacheEntry(sourceKey);
    if (!cachedEntry) {
      return null;
    }

    return {
      payload: restore(cachedEntry.payload),
      fetchedAt: cachedEntry.fetchedAt,
      nextRefreshAt: cachedEntry.nextRefreshAt,
    };
  } catch (error) {
    console.error(`[worldstate-cache] failed to load ${sourceKey}`, error);
    return null;
  }
}

function applyWatchlistOrder(
  item: WatchlistItem,
  order: WfmTopSellOrder | null,
  nextScanAt: number,
): WatchlistItem {
  return {
    ...item,
    currentPrice: order?.platinum ?? null,
    currentSeller: order?.username ?? null,
    currentUserSlug: order?.userSlug ?? null,
    currentOrderId: order?.orderId ?? null,
    currentQuantity: order?.quantity ?? null,
    currentRank: order?.rank ?? null,
    entryPrice: order?.platinum ?? null,
    lastUpdatedAt: new Date().toISOString(),
    nextScanAt,
    retryCount: 0,
    lastError: order ? null : 'No eligible sell orders are available right now.',
  };
}

function createWatchlistItem(
  item: WfmAutocompleteItem,
  variantKey: string,
  variantLabel: string,
  targetPrice: number,
  currentOrder: WfmTopSellOrder | null,
  currentCount: number,
  ignoredUserKeys: string[] = [],
  linkedBuyOrderId: string | null = null,
  quantity = 1,
): WatchlistItem {
  const nextScanAt = currentOrder
    ? Date.now() + getWatchlistPollIntervalMs(currentCount)
    : Date.now();

  return {
    id: `${buildWatchlistId(item)}:${variantKey}`,
    quantity: Math.max(1, Math.round(quantity)),
    itemId: item.itemId,
    wfmId: item.wfmId ?? null,
    name: item.name,
    displayName: buildMarketDisplayName(item.name, variantLabel),
    slug: item.slug,
    variantKey,
    variantLabel,
    imagePath: item.imagePath,
    itemFamily: item.itemFamily,
    targetPrice,
    currentPrice: currentOrder?.platinum ?? null,
    currentSeller: currentOrder?.username ?? null,
    currentUserSlug: currentOrder?.userSlug ?? null,
    currentOrderId: currentOrder?.orderId ?? null,
    currentQuantity: currentOrder?.quantity ?? null,
    currentRank: currentOrder?.rank ?? null,
    maxRank: item.maxRank ?? null,
    entryPrice: currentOrder?.platinum ?? null,
    exitPrice: null,
    volume: 0,
    delta24h: 0,
    score: 0,
    lastUpdatedAt: currentOrder ? new Date().toISOString() : null,
    nextScanAt,
    retryCount: 0,
    lastError: currentOrder ? null : 'Waiting for the first market refresh.',
    ignoredUserKeys,
    linkedBuyOrderId,
  };
}

function restorePersistedWatchlistItems(entries: PersistedWatchlistState['watchlist']): WatchlistItem[] {
  const currentCount = Math.max(entries.length, 1);
  return entries.map((entry) =>
    createWatchlistItem(
      {
        itemId: entry.itemId,
        wfmId: null,
        name: entry.name,
        slug: entry.slug,
        maxRank: entry.maxRank ?? deriveVariantRankFromKey(entry.variantKey),
        itemFamily: entry.itemFamily,
        imagePath: entry.imagePath,
        bulkTradable: false,
      },
      entry.variantKey,
      entry.variantLabel,
      entry.targetPrice,
      null,
      currentCount,
      entry.ignoredUserKeys,
      entry.linkedBuyOrderId,
      // Saves from before quantity existed default to 1.
      entry.quantity ?? 1,
    ),
  );
}

function createWatchlistItemFromTradeBuyOrder(
  order: Awaited<ReturnType<typeof getWfmTradeOverview>>['buyOrders'][number],
  currentCount: number,
): WatchlistItem | null {
  if (order.itemId === null) {
    return null;
  }

  const variantKey = buildTradeBuyOrderVariantKey(order.rank);
  const variantLabel = order.rank === null ? 'Base Market' : tActive('watchlist.rankLabel', { n: order.rank });
  return createWatchlistItem(
    {
      itemId: order.itemId,
      wfmId: order.wfmId,
      name: order.name,
      slug: order.slug,
      maxRank: order.maxRank,
      itemFamily: null,
      imagePath: order.imagePath,
      bulkTradable: false,
    },
    variantKey,
    variantLabel,
    order.yourPrice,
    null,
    currentCount,
    [],
    order.orderId,
    order.quantity,
  );
}

function mergeWatchlistWithTradeBuyOrders(
  existingWatchlist: WatchlistItem[],
  buyOrders: Awaited<ReturnType<typeof getWfmTradeOverview>>['buyOrders'],
): WatchlistItem[] {
  const orderMap = indexTradeBuyOrdersByVariant(buyOrders);
  let nextWatchlist = existingWatchlist.map((item) => {
    const matchingOrder = orderMap.get(`${item.slug}:${item.variantKey}`);
    if (!matchingOrder) {
      return item.linkedBuyOrderId ? { ...item, linkedBuyOrderId: null } : item;
    }

    // A pending debounced sync means the local value is newer than the server's — don't let a
    // background overview refresh snap the stepper back while the user is still adjusting.
    const hasPendingQuantityEdit = watchlistQuantitySyncTimers.has(item.id);
    const orderQuantity = hasPendingQuantityEdit
      ? item.quantity
      : Math.max(1, matchingOrder.quantity);
    if (
      item.targetPrice === matchingOrder.yourPrice
      && item.linkedBuyOrderId === matchingOrder.orderId
      && item.quantity === orderQuantity
      && item.imagePath === (matchingOrder.imagePath ?? item.imagePath)
    ) {
      return item;
    }

    return {
      ...item,
      targetPrice: matchingOrder.yourPrice,
      linkedBuyOrderId: matchingOrder.orderId,
      // Mirror the order's quantity so "mark as bought" knows how many units are outstanding.
      quantity: orderQuantity,
      imagePath: matchingOrder.imagePath ?? item.imagePath,
    };
  });

  for (const order of buyOrders) {
    const variantKey = buildTradeBuyOrderVariantKey(order.rank);
    // A watchlist entry just fulfilled by a purchase must not come back from an overview fetched
    // before its buy order was settled.
    if (wasWatchlistBoughtOut(`${order.slug}:${variantKey}`)) {
      continue;
    }
    const existingIndex = nextWatchlist.findIndex(
      (item) => item.slug === order.slug && item.variantKey === variantKey,
    );

    if (existingIndex >= 0) {
      nextWatchlist[existingIndex] = {
        ...nextWatchlist[existingIndex],
        targetPrice: order.yourPrice,
        linkedBuyOrderId: order.orderId,
        imagePath: order.imagePath ?? nextWatchlist[existingIndex].imagePath,
      };
      continue;
    }

    const nextItem = createWatchlistItemFromTradeBuyOrder(order, nextWatchlist.length + 1);
    if (nextItem) {
      nextWatchlist = [...nextWatchlist, nextItem];
    }
  }

  return nextWatchlist;
}

function buildAutocompleteItemFromWatchlistEntry(item: WatchlistItem): WfmAutocompleteItem {
  return {
    itemId: item.itemId,
    wfmId: null,
    name: item.name,
    slug: item.slug,
    maxRank: deriveVariantRankFromKey(item.variantKey),
    itemFamily: item.itemFamily,
    imagePath: item.imagePath,
    bulkTradable: false,
  };
}

/**
 * Reconciles the watchlist against the user's live buy orders. This ONLY links/unlinks
 * existing orders — it never creates them. Auto buy orders are created exclusively when an
 * item is first added to the watchlist (in `addWatchlistItem`, when "Auto Buy Order" is on),
 * so manually deleting/hiding a linked buy order has zero effect and is never re-created.
 */
function reconcileWatchlistWithTradeBuyOrders(input: {
  watchlist: WatchlistItem[];
  selectedWatchlistId: string | null;
  buyOrders: TradeOverview['buyOrders'];
}): {
  watchlist: WatchlistItem[];
  selectedWatchlistId: string | null;
} {
  const nextWatchlist = mergeWatchlistWithTradeBuyOrders(input.watchlist, input.buyOrders);
  return {
    watchlist: nextWatchlist,
    selectedWatchlistId: restoreSelectedWatchlistId(nextWatchlist, input.selectedWatchlistId),
  };
}

const persistedWatchlistState = readPersistedWatchlistState();
const restoredWatchlist = restorePersistedWatchlistItems(persistedWatchlistState.watchlist);
const restoredSelectedWatchlistId =
  persistedWatchlistState.selectedWatchlistId
  && restoredWatchlist.some((item) => item.id === persistedWatchlistState.selectedWatchlistId)
    ? persistedWatchlistState.selectedWatchlistId
    : restoredWatchlist[0]?.id ?? null;

function buildWatchlistUpdateState(
  currentState: AppStore,
  item: WfmAutocompleteItem,
  variantKey: string,
  variantLabel: string,
  targetPrice: number,
  preferredOrder: WfmTopSellOrder | null,
  linkedBuyOrderId: string | null,
  quantity = 1,
) {
  const existingItem = currentState.watchlist.find(
    (entry) => entry.slug === item.slug && entry.variantKey === variantKey,
  );
  const watchlistCount = existingItem
    ? currentState.watchlist.length
    : currentState.watchlist.length + 1;
  const nextItem = createWatchlistItem(
    item,
    variantKey,
    variantLabel,
    targetPrice,
    preferredOrder,
    watchlistCount,
    existingItem?.ignoredUserKeys ?? [],
    linkedBuyOrderId ?? existingItem?.linkedBuyOrderId ?? null,
    quantity,
  );
  const nextAlert =
    preferredOrder && targetPrice >= preferredOrder.platinum
      ? buildWatchlistAlert(nextItem, preferredOrder)
      : null;

  return {
    watchlist: existingItem
      ? currentState.watchlist.map((entry) =>
          entry.id === existingItem.id
            ? {
                ...nextItem,
                retryCount: existingItem.retryCount,
                ignoredUserKeys: existingItem.ignoredUserKeys,
                linkedBuyOrderId: linkedBuyOrderId ?? existingItem.linkedBuyOrderId,
              }
            : entry,
        )
      : [...currentState.watchlist, nextItem],
    alerts: nextAlert
      ? [
          nextAlert,
          ...currentState.alerts.filter((alert) => alert.watchlistId !== nextItem.id),
        ]
      : currentState.alerts.filter((alert) => alert.watchlistId !== nextItem.id),
    selectedWatchlistId: existingItem?.id ?? nextItem.id,
    watchlistTargetInput: '',
    watchlistQuantityInput: '1',
    watchlistFormError: null,
  };
}

async function stopTrackedSelection(
  trackedSelection: { itemKey: string; slug: string; variantKey: string } | null,
) {
  if (!trackedSelection) {
    return;
  }

  try {
    await stopMarketTracking(
      trackedSelection.itemKey,
      trackedSelection.slug,
      trackedSelection.variantKey,
      'search',
    );
  } catch (error) {
    console.error('[market] failed to stop tracked search selection', error);
  }
}

async function loadQuickViewOrdersForSelection(
  item: WfmAutocompleteItem,
  variantKey: string | null,
  sellerMode: SellerMode,
): Promise<{ sellOrders: WfmTopSellOrder[]; apiVersion: string | null }> {
  const response = variantKey
    ? await getWfmTopSellOrdersForVariant(item.slug, variantKey, sellerMode)
    : await getWfmTopSellOrders(item.slug, sellerMode);

  return {
    sellOrders: response.sellOrders,
    apiVersion: response.apiVersion,
  };
}

async function loadQuickViewOrdersForBestVariant(
  item: WfmAutocompleteItem,
  variants: MarketVariant[],
  sellerMode: SellerMode,
): Promise<{
  variantKey: string | null;
  variantLabel: string | null;
  sellOrders: WfmTopSellOrder[];
  apiVersion: string | null;
}> {
  const orderedVariants = orderQuickViewVariants(variants);
  let fallbackVariant = orderedVariants[0] ?? null;
  let fallbackResponse: { sellOrders: WfmTopSellOrder[]; apiVersion: string | null } | null = null;

  for (const variant of orderedVariants) {
    const response = await loadQuickViewOrdersForSelection(item, variant.key, sellerMode);
    if (!fallbackResponse) {
      fallbackResponse = response;
      fallbackVariant = variant;
    }

    if (response.sellOrders.length > 0) {
      return {
        variantKey: variant.key,
        variantLabel: variant.label,
        sellOrders: response.sellOrders,
        apiVersion: response.apiVersion,
      };
    }
  }

  return {
    variantKey: fallbackVariant?.key ?? null,
    variantLabel: fallbackVariant?.label ?? null,
    sellOrders: fallbackResponse?.sellOrders ?? [],
    apiVersion: fallbackResponse?.apiVersion ?? null,
  };
}

async function syncSearchTrackingSelection(
  previousSelection: { itemKey: string; slug: string; variantKey: string } | null,
  item: WfmAutocompleteItem,
  variantKey: string | null,
  sellerMode: SellerMode,
): Promise<{
  nextTrackedSelection: { itemKey: string; slug: string; variantKey: string } | null;
  selectedVariantLabel: string | null;
}> {
  if (!variantKey || !item.wfmId) {
    await stopTrackedSelection(previousSelection);
    return {
      nextTrackedSelection: null,
      selectedVariantLabel: null,
    };
  }

  if (
    previousSelection &&
    previousSelection.itemKey === item.wfmId &&
    previousSelection.slug === item.slug &&
    previousSelection.variantKey === variantKey
  ) {
    return {
      nextTrackedSelection: previousSelection,
      selectedVariantLabel: variantKey.startsWith('rank:')
        ? tActive('watchlist.rankLabel', { n: variantKey.slice(5) })
        : 'Base Market',
    };
  }

  await stopTrackedSelection(previousSelection);
  await ensureMarketTracking(item.wfmId, item.slug, variantKey, sellerMode, 'search');
  const nextTrackedSelection = {
    itemKey: item.wfmId,
    slug: item.slug,
    variantKey,
  };

  return {
    nextTrackedSelection,
    selectedVariantLabel: variantKey.startsWith('rank:')
      ? tActive('watchlist.rankLabel', { n: variantKey.slice(5) })
      : 'Base Market',
  };
}

// Search-tracking syncs run strictly one after another. Each stops the previous selection and
// registers the next, and both halves capture an order book over the network, so two overlapping
// syncs would each read the same "previous" and one of them would never be stopped.
let searchTrackingSyncChain: Promise<unknown> = Promise.resolve();

/**
 * Registers the selected item as tracked by search, off the paint path.
 *
 * This used to be awaited before the Quick View painted — a stop-capture for the previous item and
 * an ensure-capture for the new one, each a rate-limited order-book request, and for a rank-variant
 * item a second pair after that. Two to four sequential round trips (~0.6s each) gated a panel
 * whose own data had already arrived, and gated the Market page's cached wave too, since that only
 * starts once the variant key is set. Nothing on screen reads the result; the tracker only needs it
 * to keep snapshotting the item while it stays selected.
 *
 * The previous selection is read when the sync *runs*, not when it is scheduled, so a queued sync
 * sees what the one ahead of it left behind. A sync superseded before it starts is dropped.
 */
function syncSearchTrackingInBackground(
  item: WfmAutocompleteItem,
  variantKey: string | null,
  sellerMode: SellerMode,
  isCurrent: () => boolean,
): void {
  searchTrackingSyncChain = searchTrackingSyncChain.then(async () => {
    if (!isCurrent()) {
      return;
    }
    try {
      const synced = await syncSearchTrackingSelection(
        useAppStore.getState().searchTrackingSource,
        item,
        variantKey,
        sellerMode,
      );
      useAppStore.setState({ searchTrackingSource: synced.nextTrackedSelection });
    } catch (error) {
      console.error('[market] failed to sync search tracking', error);
    }
  });
}

/** How long an underpriced-listing card lives before it's auto-removed (we can't see removals). */
export const UNDERPRICED_LISTING_TTL_MS = 5 * 60 * 1000;
const UNDERPRICED_LISTING_CAP = 60;

/** Hard cooldown between AlecaFrame relic refreshes (manual refresh bypasses it). */
const OWNED_RELICS_REFRESH_COOLDOWN_MS = 3 * 60 * 1000;

/** A request to open the Trades listing modal pre-filled (from an opportunity action button). */
export interface PendingTradeListing {
  orderType: 'sell' | 'buy';
  name: string;
  slug: string | null;
  rank: number | null;
  price: number | null;
}

/** A live underpriced listing as held in the store: the backend event plus UI/verify state. */
export interface UnderpricedListingCard extends UnderpricedListing {
  receivedAt: number;
  /**
   * `overpriced` is distinct from `gone`: the listing is still live, but the seller raised the
   * price out of deal territory. Collapsing the two would tell the user "unavailable" about a
   * listing they can still buy — just not at a price worth whispering for.
   */
  status: 'new' | 'verifying' | 'verified' | 'gone' | 'overpriced';
  verifiedPrice: number | null;
  /**
   * Set when re-verification found the seller had edited the price. Kept so the card can show
   * the change (old → new) instead of silently swapping the number under the user.
   */
  repricedFrom: { price: number; pctBelow: number } | null;
}

/** The single underpriced alert card shown in the notification bar. */
export interface UnderpricedAlertState {
  listing: UnderpricedListingCard;
}

interface AppStore {
  activePage: PageId;
  setActivePage: (page: PageId) => void;


  // Quality-of-life: clickable item names, back navigation, toasts, recents, ⌘K.
  /**
   * Loads an item into Quick View. `destination` is the caller's call — this used to force
   * 'home' for everyone, which silently overrode buttons that meant to land on Market.
   */
  openItemInQuickView: (
    item: ItemQuickViewTarget,
    destination?: 'home' | 'market' | 'stay',
  ) => Promise<void>;
  navigationBack: NavigationSnapshot | null;
  goBack: () => void;
  recentItems: WfmAutocompleteItem[];
  chartSettings: ChartSettings;
  /** Applies `update` to the chart settings and saves the result. */
  updateChartSettings: (update: (current: ChartSettings) => ChartSettings) => void;
  toasts: AppToast[];
  /** A toast with an `action` (Undo) stays up longer, 8 s, so there is time to reach it. */
  pushToast: (message: string, tone?: AppToast['tone'], action?: AppToast['action']) => void;
  dismissToast: (id: string) => void;
  searchFocusNonce: number;
  requestSearchFocus: () => void;
  tradeOverviewReloadNonce: number;
  requestTradeOverviewReload: () => void;
  /** Bumped when a completed trade is detected (EE.log or the backend's trade check). The trade
   *  log re-reads its local cache on it; the open-orders overview reloads through
   *  `tradeOverviewReloadNonce`. */
  tradeActivityEpoch: number;
  /** Debounced: the EE.log write and the backend's `wfm-trade-detected` event usually report the
   *  same trade within a second, and that must cost one `GET /orders/my`, not two. */
  noteTradeActivity: () => void;

  sidebarCollapsed: boolean;
  toggleSidebar: () => void;

  // Settings is ONE overlay. It used to be a drawer plus four modals that opened on top of it,
  // which is why there were five booleans here and four focus traps on screen.
  settingsOpen: boolean;
  settingsSection: SettingsSection;
  // While true (during an import/export), background scans/polls pause so nothing writes
  // to the databases mid-operation.
  dataMaintenanceActive: boolean;
  setDataMaintenanceActive: (active: boolean) => void;
  // Display language (Phase 1: localizes item names via the catalog's per-language data).
  language: AppLanguage;
  setLanguage: (language: AppLanguage) => void;
  /** Bumped when the language changes so worldstate hooks refetch localized data immediately. */
  worldstateEpoch: number;
  /** Localized item names keyed by wfmId and slug, for display across the UI. */
  itemNameMap: Record<string, string>;
  loadLocalizedNames: () => Promise<void>;
  /** Ensure the active language's WFM name pack is present/current, then rebuild the name map. */
  ensureLanguagePackFresh: () => Promise<void>;
  /** True when WFStat data (item catalog enrichment and/or live worldstate) is being served
   * from cache because warframestat.us was unreachable at startup. Drives a dismissible banner;
   * resolves itself once WFStat is back online. */
  wfstatDataStale: boolean;
  notificationSettings: NotificationSettings;
  appSettings: AppSettings;
  walletSnapshot: WalletSnapshot;
  /** Platinum the first time we read it this session — the baseline the top bar's delta
   *  measures against. Null until a real balance arrives, so "no data" never reads as zero. */
  walletSessionPlatinum: number | null;
  settingsLoading: boolean;
  walletLoading: boolean;
  settingsError: string | null;
  worldStateEvents: WfstatWorldStateEvent[];
  worldStateEventsLoading: boolean;
  worldStateEventsError: string | null;
  worldStateEventsNextRefreshAt: string | null;
  worldStateEventsLastUpdatedAt: string | null;
  worldStateAlerts: WfstatAlert[];
  worldStateAlertsLoading: boolean;
  worldStateAlertsError: string | null;
  worldStateAlertsNextRefreshAt: string | null;
  worldStateAlertsLastUpdatedAt: string | null;
  worldStateSortie: WfstatSortie | null;
  worldStateSortieLoading: boolean;
  worldStateSortieError: string | null;
  worldStateSortieNextRefreshAt: string | null;
  worldStateSortieLastUpdatedAt: string | null;
  worldStateArbitration: WfstatArbitration | null;
  worldStateArbitrationLoading: boolean;
  worldStateArbitrationError: string | null;
  worldStateArbitrationNextRefreshAt: string | null;
  worldStateArbitrationLastUpdatedAt: string | null;
  worldStateArchonHunt: WfstatArchonHunt | null;
  worldStateArchonHuntLoading: boolean;
  worldStateArchonHuntError: string | null;
  worldStateArchonHuntNextRefreshAt: string | null;
  worldStateArchonHuntLastUpdatedAt: string | null;
  worldStateFissures: WfstatFissure[];
  worldStateFissuresLoading: boolean;
  worldStateFissuresError: string | null;
  worldStateFissuresNextRefreshAt: string | null;
  worldStateFissuresLastUpdatedAt: string | null;
  worldStateNews: WfstatNewsItem[];
  worldStateFlashSales: WfstatFlashSale[];
  worldStateMarketNewsLoading: boolean;
  worldStateMarketNewsError: string | null;
  worldStateMarketNewsNextRefreshAt: string | null;
  worldStateMarketNewsLastUpdatedAt: string | null;
  worldStateInvasions: WfstatInvasion[];
  worldStateInvasionsLoading: boolean;
  worldStateInvasionsError: string | null;
  worldStateInvasionsNextRefreshAt: string | null;
  worldStateInvasionsLastUpdatedAt: string | null;
  worldStateSyndicateMissions: WfstatSyndicateMission[];
  worldStateSyndicateMissionsLoading: boolean;
  worldStateSyndicateMissionsError: string | null;
  worldStateSyndicateMissionsNextRefreshAt: string | null;
  worldStateSyndicateMissionsLastUpdatedAt: string | null;
  worldStateVoidTrader: WfstatVoidTrader | null;
  worldStateVoidTraderLoading: boolean;
  worldStateVoidTraderError: string | null;
  worldStateVoidTraderNextRefreshAt: string | null;
  worldStateVoidTraderLastUpdatedAt: string | null;
  // Recommended exit prices for Baro's inventory (item name → platinum). Scanned once per visit.
  voidTraderPrices: Record<string, number | null>;
  voidTraderPricesScannedFor: string | null;
  voidTraderPricesLoading: boolean;
  scanVoidTraderPricesIfNeeded: () => Promise<void>;
  // Recommended exit prices for invasion rewards (item name → platinum). Keyed off a signature of
  // the reward set, not the payload, because invasions poll and their rewards rarely change.
  invasionRewardPrices: Record<string, number | null>;
  invasionRewardPricesScannedFor: string | null;
  invasionRewardPricesLoading: boolean;
  scanInvasionRewardPricesIfNeeded: () => Promise<void>;
  // Reference worldstate sources (cycles / steel-path / nightwave / vault-trader), held generically.
  worldStateExtra: Record<WorldStateExtraKey, WorldStateExtraEntry>;
  refreshWorldStateExtra: (key: WorldStateExtraKey) => Promise<void>;
  /** Resolves true when every source is error-free afterwards. */
  refreshAllWorldState: () => Promise<boolean>;
  openSettings: (section?: SettingsSection) => void;
  closeSettings: () => void;
  setSettingsSection: (section: SettingsSection) => void;
  setWfstatDataStale: (stale: boolean) => void;
  setNotificationSettings: (settings: NotificationSettings) => void;
  clearSettingsError: () => void;
  loadAppSettings: () => Promise<void>;
  refreshWalletSnapshot: () => Promise<void>;
  refreshWalletSnapshotSilently: () => Promise<void>;
  /** AlecaFrame's inventory with detected trades applied. Held here so switching tabs shows it
   *  at once instead of reading it again behind a skeleton. */
  alecaInventory: AlecaframeInventory | null;
  alecaInventoryError: string | null;
  alecaInventoryLoaded: boolean;
  loadAlecaInventory: () => Promise<void>;
  /** Bumped after a detected trade is recorded; screens showing owned things read again. */
  inventoryEpoch: number;
  noteTradeDetected: () => void;
  /** Bumped when a background rebuild installs a new item catalog (new items from a game
   *  update). Anything holding its own copy of the item list reloads on it. */
  catalogEpoch: number;
  noteCatalogRefreshed: () => void;
  saveAlecaframeConfiguration: (input: AlecaframeSettingsInput) => Promise<void>;
  saveDiscordWebhookConfiguration: (input: DiscordWebhookSettingsInput) => Promise<void>;
  saveSmartManageConfiguration: (input: SmartManageSettings) => Promise<void>;
  refreshWorldStateEvents: () => Promise<void>;
  refreshWorldStateAlerts: () => Promise<void>;
  refreshWorldStateSortie: () => Promise<void>;
  refreshWorldStateArbitration: () => Promise<void>;
  refreshWorldStateArchonHunt: () => Promise<void>;
  refreshWorldStateFissures: () => Promise<void>;
  refreshWorldStateMarketNews: () => Promise<void>;
  refreshWorldStateInvasions: () => Promise<void>;
  refreshWorldStateSyndicateMissions: () => Promise<void>;
  refreshWorldStateVoidTrader: () => Promise<void>;

  sellerMode: SellerMode;
  setSellerMode: (mode: SellerMode) => void;

  watchlist: WatchlistItem[];
  alerts: WatchlistAlert[];
  /** Signatures of alerts the user dismissed this session — suppresses the exact same alert from
   *  reappearing on refresh. Cleared on app restart (a fresh session re-alerts). */
  dismissedAlertKeys: Set<string>;
  systemAlerts: SystemAlert[];
  worldStateSystemAlertDismissed: boolean;
  selectedWatchlistId: string | null;
  watchlistTargetInput: string;
  watchlistFormError: string | null;
  watchlistActionError: string | null;
  setWatchlistActionError: (message: string | null) => void;
  setSelectedWatchlist: (id: string | null) => void;
  setWatchlistTargetInput: (val: string) => void;
  watchlistQuantityInput: string;
  setWatchlistQuantityInput: (value: string) => void;
  addSelectedQuickViewToWatchlist: () => void;
  /** Optimistic quantity change; the WFM buy order is updated after a quiet period. */
  setWatchlistItemQuantity: (id: string, quantity: number) => void;
  addExplicitItemToWatchlist: (
    item: WfmAutocompleteItem,
    variantKey: string,
    variantLabel: string,
    targetPrice: number,
    /** How many units to want — callers pass the shortfall (needed minus owned). */
    quantity?: number,
  ) => void;
  removeWatchlistItem: (id: string) => void;
  markWatchlistItemBought: (
    id: string,
    price: number,
    quantity?: number,
  ) => Promise<{ confirmationMessage: string }>;
  /** A detected purchase (`wfm-watchlist-bought`): lowers what the watchlist still wants, and
   *  drops entries it covers in full. Local only; the backend has already settled the order. */
  applyDetectedWatchlistBuys: (buys: WatchlistBoughtItem[]) => void;
  dismissAlert: (id: string) => void;
  clearAllAlerts: () => void;
  markAlertNoResponse: (id: string) => void;
  dismissSystemAlert: (id: string) => void;
  clearAllSystemAlerts: () => void;
  showAppUpdateAvailable: (update: AppUpdateSummary) => void;
  installAppUpdate: () => Promise<void>;
  retryWorldStateSystemAlert: (sourceKeys: WorldStateEndpointKey[]) => Promise<void>;
  syncScannerStaleAlert: (scanFinishedAt: string | null) => void;
  refreshWatchlistItem: (id: string) => Promise<WatchlistRefreshResult>;
  /**
   * Ingests a realtime newOrder match pushed from the backend subscription. Raises/updates
   * the per-item alert (deduped) and reflects the live cheapest price. Returns true when a
   * new alert was triggered (so the caller can play the sound).
   */
  ingestRealtimeWatchlistOrder: (order: RealtimeWatchlistOrder) => boolean;

  // Underpriced-listings radar (Opportunities tab). Collected from the always-on firehose.
  underpricedListings: UnderpricedListingCard[];
  ingestUnderpricedListing: (listing: UnderpricedListing) => void;
  updateUnderpricedListing: (orderId: string, patch: Partial<UnderpricedListingCard>) => void;
  removeUnderpricedListing: (orderId: string) => void;
  pruneExpiredUnderpricedListings: () => void;
  // Single replaceable alert card shown in the notification bar for the latest notified
  // underpriced listing (so a ping always has a visible counterpart).
  underpricedAlert: UnderpricedAlertState | null;
  dismissUnderpricedAlert: () => void;

  // Opportunities board (the Set Decision Engine + future detectors). Computed cache-side.
  opportunities: Opportunity[];
  opportunitiesLoading: boolean;
  opportunitiesError: string | null;
  opportunitiesLoadedAt: number | null;
  loadCachedOpportunities: () => Promise<void>;
  refreshOpportunities: () => Promise<void>;
  // Pinned ("accepted") opportunities — kept on top, survive recomputes + app restarts, and update
  // in place when the recompute produces a newer card for the same subject.
  pinnedOpportunities: PinnedOpportunities;
  pinOpportunity: (opportunity: Opportunity) => void;
  unpinOpportunity: (subjectKey: string) => void;
  // Dismissed ("not interested") subjects — hidden for this session only (cleared on restart).
  dismissedOpportunityKeys: Set<string>;
  dismissOpportunity: (subjectKey: string) => void;
  restoreDismissedOpportunities: () => void;
  // In-app routing for opportunity action buttons.
  pendingTradeListing: PendingTradeListing | null;
  requestTradeListing: (req: PendingTradeListing) => void;
  clearPendingTradeListing: () => void;

  /** Slugs of every item obtainable from a relic, from the cached arbitrage scan. Lets any item
   *  name in the app decide whether "View drop details" is meaningful without its own query. */
  relicDropSlugs: Set<string>;
  /** Recommended sell price per slug, from the same cached scan — powers the context-menu header. */
  itemExitPrices: Map<string, number>;
  loadRelicDropIndex: () => Promise<void>;

  // "Now farming" session: one active relic at a time, persisted across tabs + restarts.
  farmingSession: FarmingSession | null;
  /** Expanded panel vs collapsed FAB bubble. */
  farmingPanelExpanded: boolean;
  /** Set the moment a session is requested, before its data resolves, so the panel can paint
   *  immediately with a loading state instead of leaving a dead window. Holds what we're
   *  loading for, so the skeleton can name it. */
  farmingSessionLoading: { label: string } | null;
  startFarmingSession: (session: Omit<FarmingSession, 'startedAt' | 'runs'>) => void;
  /** Move through the frozen relic cycle. Wraps at both ends. */
  cycleFarmingRelic: (delta: number) => void;
  /** Starts an item-targeted session: every owned relic that drops `slug`, ranked by real odds. */
  startFarmingForItem: (slug: string, name: string) => Promise<void>;
  stopFarmingSession: () => void;
  setFarmingPanelExpanded: (expanded: boolean) => void;
  /** Logs one run's reward. Real parts increment the owned-parts inventory; filler (Forma) is
   *  recorded for run-count/odds accuracy only. */
  logFarmingDrop: (drop: FarmingSessionDrop) => Promise<void>;
  undoLastFarmingRun: () => Promise<void>;
  /** Opens Inventory › What to farm with `search` in its search box (empty when omitted): the
   *  deep link behind every "Farm" action. Navigation, so it clears the back button. */
  openFarmNow: (search?: string) => void;
  openItemAnalysis: (target: ItemQuickViewTarget) => Promise<void>;

  // Owned relics — single source of truth in the store (persists across navigation). Display reads
  // the local SQLite cache; AlecaFrame refresh is cooldown-gated so we don't hammer/timeout it.
  ownedRelics: OwnedRelicEntry[];
  ownedRelicsUpdatedAt: string | null;
  ownedRelicsCacheLoaded: boolean;
  ownedRelicsLoading: boolean;
  ownedRelicsRefreshing: boolean;
  ownedRelicsError: string | null;
  ownedRelicsLastRefreshAt: number | null;
  loadOwnedRelicsCache: () => Promise<void>;
  refreshOwnedRelics: (force?: boolean) => Promise<void>;

  quickView: QuickViewSelection;
  marketVariants: MarketVariant[];
  marketVariantsLoading: boolean;
  marketVariantsError: string | null;
  selectedMarketVariantKey: string | null;
  selectedMarketVariantLabel: string | null;
  searchTrackingSource: {
    itemKey: string;
    slug: string;
    variantKey: string;
  } | null;
  selectedMarketAnalysis: ItemAnalysisResponse | null;
  selectedMarketAnalysisLoading: boolean;
  /** True while the analysis on screen came from the cache-only build and the live one is still
   *  in flight. The numbers are real but pre-network, so any surface asserting them says so. */
  selectedMarketAnalysisFromCache: boolean;
  selectedMarketAnalysisError: string | null;
  marketAnalysisCache: Record<string, ItemAnalysisResponse>;
  loadQuickViewItem: (item: WfmAutocompleteItem) => Promise<void>;
  setSelectedMarketVariantKey: (variantKey: string | null) => Promise<void>;
  loadSelectedMarketAnalysis: (options?: { force?: boolean }) => Promise<ItemAnalysisResponse | null>;

  tradeAccount: TradeAccountSummary | null;
  tradeAccountLoading: boolean;
  tradeAccountError: string | null;
  /** Epoch ms before which another sign-in attempt would be refused locally (rate-limit cooldown). */
  tradeAccountRetryAt: number | null;
  loadTradeAccount: () => Promise<void>;
  syncWatchlistTradeOverview: (overview: TradeOverview) => Promise<TradeOverview>;
  signInTradeAccount: (input: TradeSignInInput) => Promise<void>;
  signOutTradeAccount: () => Promise<void>;
  setTradeAccountStatus: (status: 'ingame' | 'online' | 'invisible') => Promise<void>;
  autoWatchlistBuyOrdersEnabled: boolean;
  setAutoWatchlistBuyOrdersEnabled: (enabled: boolean) => void;
  /** Opt-in: keep the arbitrage scan fresh automatically (~daily). Drives useAutoScanScheduler. */
  autoScanEnabled: boolean;
  setAutoScanEnabled: (enabled: boolean) => void;
  tradesSubTab: TradesSubTab;
  setTradesSubTab: (tab: TradesSubTab) => void;

  tradePeriod: TradePeriod;
  setTradePeriod: (p: TradePeriod) => void;

  marketSubTab: 'analysis' | 'analytics';
  setMarketSubTab: (tab: 'analysis' | 'analytics') => void;

  eventsSubTab: EventsSubTab;
  setEventsSubTab: (tab: EventsSubTab) => void;

  /* Sub-view selection for the pages that used to hold it in component `useState`. It lives here
     now because the sidebar owns sub-navigation, and the sidebar cannot read a page's local
     state. See `src/lib/navigation.ts` for the definitions these ids come from. */
  inventorySubTab: InventorySubTab;
  setInventorySubTab: (tab: InventorySubTab) => void;
  /** What to farm's search query. Store-owned so a "Farm" action elsewhere can open the view
   *  with a part already searched, without a one-shot request the page has to consume. */
  farmNowSearch: string;
  setFarmNowSearch: (search: string) => void;

  scannersSubTab: ScannersSubTab;
  setScannersSubTab: (tab: ScannersSubTab) => void;

  portfolioSubTab: PortfolioSubTab;
  setPortfolioSubTab: (tab: PortfolioSubTab) => void;

  /* Whether AlecaFrame's inventory file is on disk. Probed once at app start rather than on the
     Inventory page's mount, because the sidebar now renders that page's sub-navigation and has
     to know which sub-items exist before the page is ever opened. Pair it with the
     `alecaframe.enabled` setting via `selectAlecaframeInventoryAvailable` — availability is both
     halves, and gating on the probe alone leaves dead tabs in place. */
  alecaframeFilePresent: boolean;
  setAlecaframeFilePresent: (present: boolean) => void;
}

export const useAppStore = create<AppStore>((set, get) => ({
  activePage: 'home',
  // Manual navigation clears the "back" target (openItemInQuickView sets activePage
  // directly, bypassing this, so its back target survives the redirect).
  setActivePage: (page) => set({ activePage: page, navigationBack: null }),


  navigationBack: null,
  recentItems: readPersistedRecentItems(),
  chartSettings: readPersistedChartSettings(),
  updateChartSettings: (update) => {
    const next = update(get().chartSettings);
    if (next === get().chartSettings) return;
    set({ chartSettings: next });
    writePersistedChartSettings(next);
  },
  toasts: [],
  underpricedListings: [],
  underpricedAlert: null,
  opportunities: [],
  opportunitiesLoading: false,
  opportunitiesError: null,
  opportunitiesLoadedAt: null,
  pinnedOpportunities: loadPinnedOpportunities(),
  dismissedOpportunityKeys: new Set<string>(),
  pendingTradeListing: null,
  relicDropSlugs: new Set<string>(),
  itemExitPrices: new Map<string, number>(),
  farmingSession: readPersistedFarmingSession(),
  farmingSessionLoading: null,
  farmingPanelExpanded: true,
  ownedRelics: [],
  ownedRelicsUpdatedAt: null,
  ownedRelicsCacheLoaded: false,
  ownedRelicsLoading: false,
  ownedRelicsRefreshing: false,
  ownedRelicsError: null,
  ownedRelicsLastRefreshAt: null,
  searchFocusNonce: 0,
  requestSearchFocus: () => set((state) => ({ searchFocusNonce: state.searchFocusNonce + 1 })),
  tradeOverviewReloadNonce: 0,
  requestTradeOverviewReload: () => set((state) => ({ tradeOverviewReloadNonce: state.tradeOverviewReloadNonce + 1 })),
  tradeActivityEpoch: 0,
  noteTradeActivity: () => {
    if (tradeActivityTimer !== null) {
      clearTimeout(tradeActivityTimer);
    }
    // Refresh only on the event, never on a timer: the overview reload is one WFM call through
    // the backend scheduler, and `loadTradeOverviewSnapshot` shares an in-flight fetch.
    tradeActivityTimer = setTimeout(() => {
      tradeActivityTimer = null;
      set((state) => ({
        tradeActivityEpoch: state.tradeActivityEpoch + 1,
        tradeOverviewReloadNonce: state.tradeOverviewReloadNonce + 1,
      }));
    }, TRADE_ACTIVITY_DEBOUNCE_MS);
  },
  pushToast: (message, tone = 'info', action) => {
    const id = `toast-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    set((state) => ({ toasts: [...state.toasts, action ? { id, tone, message, action } : { id, tone, message }] }));
    window.setTimeout(() => {
      set((state) => ({ toasts: state.toasts.filter((toast) => toast.id !== id) }));
    }, action ? 8000 : 3600);
  },
  dismissToast: (id) =>
    set((state) => ({ toasts: state.toasts.filter((toast) => toast.id !== id) })),
  goBack: () => {
    const target = get().navigationBack;
    if (!target) {
      return;
    }
    set({
      activePage: target.activePage,
      marketSubTab: target.marketSubTab,
      navigationBack: null,
    });
  },
  openItemInQuickView: async (target, destination = 'stay') => {
    const state = get();

    // Only a move records Back. `'stay'` (the global search) used to record it too, which put a
    // Back button on screen pointing at the page you were already on. A move that lands where you
    // already are records nothing either, for the same reason. `'market'` always lands on
    // Overview: it is where an opened item is, and Charts is reached from the sidebar.
    const navigate = () => {
      if (destination === 'stay') {
        return;
      }
      const nextPage = destination === 'home' ? ('home' as const) : ('market' as const);
      const nextSubTab = destination === 'market' ? ('analysis' as const) : state.marketSubTab;
      if (state.activePage === nextPage && state.marketSubTab === nextSubTab) {
        return;
      }
      set({
        navigationBack: {
          activePage: state.activePage,
          marketSubTab: state.marketSubTab,
        } satisfies NavigationSnapshot,
        activePage: nextPage,
        marketSubTab: nextSubTab,
      });
    };

    // Opening the item that is already loaded (TopBar's "Open in Market", or an `ItemName` row for
    // the current item) only moves. Reloading reset the chosen rank to the default and fetched
    // the orders again. An item that failed to load is reloaded, so opening it is also a retry.
    const loaded = state.quickView.selectedItem;
    const isLoadedItem =
      loaded !== null
      && ((target.wfmId != null && target.wfmId === loaded.wfmId)
        || (target.slug != null && target.slug === loaded.slug));
    if (destination !== 'stay' && isLoadedItem && !state.quickView.errorMessage) {
      navigate();
      return;
    }

    // Resolve to a full autocomplete item. Most call sites already carry the itemId +
    // slug + wfmId; if wfmId is missing (e.g. a watchlist entry persisted before wfmId
    // existed) or only a name/slug is available, fall back to a catalog lookup by slug.
    let resolved: WfmAutocompleteItem | null = null;
    if (target.itemId != null && target.slug && target.wfmId) {
      resolved = {
        itemId: target.itemId,
        wfmId: target.wfmId,
        name: target.name,
        slug: target.slug,
        maxRank: target.maxRank ?? null,
        itemFamily: target.itemFamily ?? null,
        imagePath: target.imagePath ?? null,
        bulkTradable: false,
      };
    } else {
      try {
        const catalog = await getAutocompleteCatalog();
        const needleSlug = target.slug?.trim().toLowerCase();
        const needleName = target.name.trim().toLowerCase();
        // Match on the localized name AND the English one: the incoming target usually carries
        // an English name (backend rows aren't localized) while the catalog's `name` is
        // localized, so comparing only those two would fail for every non-English user.
        resolved =
          (needleSlug ? catalog.find((entry) => entry.slug.toLowerCase() === needleSlug) : undefined) ??
          catalog.find(
            (entry) =>
              entry.name.toLowerCase() === needleName ||
              entry.nameEn?.toLowerCase() === needleName,
          ) ??
          null;
      } catch (error) {
        console.error('[quick-view] failed to resolve item from catalog', error);
      }
    }

    if (!resolved) {
      get().pushToast(tActive('sys.openItemFailed', { name: target.name }), 'error');
      return;
    }

    navigate();

    // Record in recents (most-recent first, deduped by slug).
    set((current) => {
      const withoutDuplicate = current.recentItems.filter((entry) => entry.slug !== resolved!.slug);
      const nextRecents = [resolved!, ...withoutDuplicate].slice(0, RECENT_ITEMS_LIMIT);
      writePersistedRecentItems(nextRecents);
      return { recentItems: nextRecents };
    });

    await get().loadQuickViewItem(resolved);
  },

  sidebarCollapsed: false,
  toggleSidebar: () => set((s) => ({ sidebarCollapsed: !s.sidebarCollapsed })),

  settingsOpen: false,
  settingsSection: 'notifications',
  dataMaintenanceActive: false,
  setDataMaintenanceActive: (active) => set({ dataMaintenanceActive: active }),
  language: loadLanguage(),
  setLanguage: (language) => {
    saveLanguage(language);
    // Invalidate the cached item catalog so search/quick-view re-fetch localized names.
    autocompleteCatalogPromise = null;
    autocompleteCatalogLang = null;
    // Point warframestat.us worldstate fetches at the new language, then bump the epoch so the
    // worldstate hooks refetch immediately (rather than waiting for their next poll).
    void setWorldstateLanguage(wfstatLangCode(language)).catch(() => undefined);
    void setAppLanguage(language).catch(() => undefined);
    set((state) => ({ language, worldstateEpoch: state.worldstateEpoch + 1 }));
    void useAppStore.getState().loadLocalizedNames();
  },
  worldstateEpoch: 0,
  itemNameMap: {},
  loadLocalizedNames: async () => {
    try {
      const language = useAppStore.getState().language;
      // Names come from WFM (i18n keyed by the WFM language code, e.g. "zh-hans"); they're
      // complete and already carry the localized "Set" suffix, so no post-processing is needed.
      const items = await getWfmAutocompleteItems(language);
      const map: Record<string, string> = {};
      for (const item of items) {
        if (!item.name) {
          continue;
        }
        if (item.wfmId) {
          map[item.wfmId] = item.name;
        }
        if (item.slug) {
          map[item.slug] = item.name;
        }
        // Also index by the English name, so item names the backend interpolates into strings
        // (opportunity labels, subtitles, reasons) can be localized even though they arrive
        // with no id or slug attached.
        if (item.nameEn) {
          map[englishNameKey(item.nameEn)] = item.name;
        }
      }
      set({ itemNameMap: map });
    } catch {
      // Keep the previous map on failure; names fall back to English per-row.
    }
  },
  // Startup: make sure the active language's WFM name pack is present and current, then (re)build
  // the name map. Silently upgrades installs whose names predate the WFM switch — the pack is
  // "stale" whenever its recorded version isn't WFM's, and missing for es/zh-hans which WFStat
  // never covered. English needs no pack. Fire-and-forget; names fall back to English until done.
  ensureLanguagePackFresh: async () => {
    const language = useAppStore.getState().language;
    if (language !== 'en') {
      const code = wfmLangCode(language);
      try {
        const status = await getLanguagePackStatus(code);
        if (status && status.wfstatReachable && (!status.populated || !status.upToDate)) {
          await populateLanguageItemNames(code);
        }
      } catch {
        // Offline or failed → fall through; existing/English names still render.
      }
    }
    await useAppStore.getState().loadLocalizedNames();
  },
  wfstatDataStale: false,
  notificationSettings: loadNotificationSettings(),
  appSettings: defaultAppSettings,
  walletSnapshot: initialWalletSnapshot(),
  walletSessionPlatinum: null,
  settingsLoading: false,
  walletLoading: false,
  settingsError: null,
  worldStateEvents: [],
  worldStateEventsLoading: false,
  worldStateEventsError: null,
  worldStateEventsNextRefreshAt: null,
  worldStateEventsLastUpdatedAt: null,
  worldStateAlerts: [],
  worldStateAlertsLoading: false,
  worldStateAlertsError: null,
  worldStateAlertsNextRefreshAt: null,
  worldStateAlertsLastUpdatedAt: null,
  worldStateSortie: null,
  worldStateSortieLoading: false,
  worldStateSortieError: null,
  worldStateSortieNextRefreshAt: null,
  worldStateSortieLastUpdatedAt: null,
  worldStateArbitration: null,
  worldStateArbitrationLoading: false,
  worldStateArbitrationError: null,
  worldStateArbitrationNextRefreshAt: null,
  worldStateArbitrationLastUpdatedAt: null,
  worldStateArchonHunt: null,
  worldStateArchonHuntLoading: false,
  worldStateArchonHuntError: null,
  worldStateArchonHuntNextRefreshAt: null,
  worldStateArchonHuntLastUpdatedAt: null,
  worldStateFissures: [],
  worldStateFissuresLoading: false,
  worldStateFissuresError: null,
  worldStateFissuresNextRefreshAt: null,
  worldStateFissuresLastUpdatedAt: null,
  worldStateNews: [],
  worldStateFlashSales: [],
  worldStateMarketNewsLoading: false,
  worldStateMarketNewsError: null,
  worldStateMarketNewsNextRefreshAt: null,
  worldStateMarketNewsLastUpdatedAt: null,
  worldStateInvasions: [],
  worldStateInvasionsLoading: false,
  worldStateInvasionsError: null,
  worldStateInvasionsNextRefreshAt: null,
  worldStateInvasionsLastUpdatedAt: null,
  worldStateSyndicateMissions: [],
  worldStateSyndicateMissionsLoading: false,
  worldStateSyndicateMissionsError: null,
  worldStateSyndicateMissionsNextRefreshAt: null,
  worldStateSyndicateMissionsLastUpdatedAt: null,
  worldStateVoidTrader: null,
  worldStateVoidTraderLoading: false,
  voidTraderPrices: {},
  invasionRewardPrices: {},
  invasionRewardPricesScannedFor: null,
  invasionRewardPricesLoading: false,
  voidTraderPricesScannedFor: null,
  voidTraderPricesLoading: false,
  worldStateVoidTraderError: null,
  worldStateVoidTraderNextRefreshAt: null,
  worldStateVoidTraderLastUpdatedAt: null,
  worldStateExtra: {
    cycles: emptyWorldStateExtraEntry(),
    'steel-path': emptyWorldStateExtraEntry(),
    nightwave: emptyWorldStateExtraEntry(),
    'vault-trader': emptyWorldStateExtraEntry(),
  },
  refreshWorldStateExtra: async (key) => {
    if (worldStateExtraRefreshPromises[key]) {
      return worldStateExtraRefreshPromises[key]!;
    }
    set((state) => ({
      worldStateExtra: {
        ...state.worldStateExtra,
        [key]: { ...state.worldStateExtra[key], loading: true },
      },
    }));

    const config = WORLDSTATE_EXTRA_CONFIG[key];
    worldStateExtraRefreshPromises[key] = (async () => {
      try {
        const payload = await config.fetch();
        const fetchedAt = new Date().toISOString();
        const nextRefreshAt = config.nextRefreshAt(payload);
        await persistWorldStateSnapshot(key, { payload, fetchedAt, nextRefreshAt });
        set((state) => ({
          worldStateExtra: {
            ...state.worldStateExtra,
            [key]: { payload, loading: false, error: null, nextRefreshAt, lastUpdatedAt: fetchedAt },
          },
        }));
      } catch (error) {
        // Keep the last-good payload on screen; retry on the standard backoff.
        const cached = await loadCachedWorldStateSnapshot(key, (value) => value);
        set((state) => {
          const existing = state.worldStateExtra[key];
          return {
            worldStateExtra: {
              ...state.worldStateExtra,
              [key]: {
                payload: existing.payload ?? cached?.payload ?? null,
                loading: false,
                error:
                  error instanceof Error ? error.message : 'Could not load worldstate data.',
                nextRefreshAt: new Date(Date.now() + WORLDSTATE_RETRY_DELAY_MS).toISOString(),
                lastUpdatedAt: existing.lastUpdatedAt ?? cached?.fetchedAt ?? null,
              },
            },
          };
        });
      } finally {
        worldStateExtraRefreshPromises[key] = null;
      }
    })();

    return worldStateExtraRefreshPromises[key]!;
  },
  openSettings: (section = 'notifications') =>
    set({ settingsOpen: true, settingsSection: section, settingsError: null }),
  closeSettings: () => set({ settingsOpen: false, settingsError: null }),
  setSettingsSection: (section) => set({ settingsSection: section, settingsError: null }),
  setWfstatDataStale: (stale) => set({ wfstatDataStale: stale }),
  setNotificationSettings: (settings) => {
    saveNotificationSettings(settings);
    set({ notificationSettings: settings });
  },
  clearSettingsError: () => set({ settingsError: null }),
  loadAppSettings: async () => {
    set({ settingsLoading: true, settingsError: null });

    try {
      const settings = await getAppSettings();
      set({
        appSettings: settings,
        settingsLoading: false,
        settingsError: null,
      });
    } catch (error) {
      set({
        settingsLoading: false,
        settingsError: formatSettingsErrorMessage('settings-load', error),
      });
    }
  },
  refreshWalletSnapshot: async () => {
    const previousSnapshot = get().walletSnapshot;
    set({ walletLoading: true });

    try {
      // Merged, not assigned: a failed read comes back as a successful `Ok` with every balance
      // null, which would otherwise blank the currency strip. See `mergeWalletSnapshot`.
      const merged = mergeWalletSnapshot(previousSnapshot, await refreshWalletFromAppdata());
      // No-ops unless the read was trustworthy, so a carried-forward failure never overwrites
      // the cache with the emptiness it exists to cover.
      writePersistedWalletBalances(merged);
      set({
        walletSnapshot: merged,
        walletSessionPlatinum: get().walletSessionPlatinum ?? merged.balances.platinum,
        walletLoading: false,
      });
    } catch (error) {
      set({
        walletSnapshot: {
          ...previousSnapshot,
          enabled: previousSnapshot.enabled || get().appSettings.alecaframe.enabled,
          configured:
            previousSnapshot.configured || Boolean(get().appSettings.alecaframe.publicLink),
          errorMessage: formatSettingsErrorMessage('alecaframe-refresh', error),
        },
        walletLoading: false,
      });
    }
  },
  alecaInventory: null,
  alecaInventoryError: null,
  alecaInventoryLoaded: false,
  loadAlecaInventory: async () => {
    try {
      const next = await readAlecaframeInventory();
      const state = get();
      // Same revision, same inventory: leave the object alone so a poll re-renders nothing.
      if (
        state.alecaInventoryLoaded
        && state.alecaInventoryError === null
        && state.alecaInventory?.revision === next?.revision
      ) {
        return;
      }
      set({ alecaInventory: next, alecaInventoryError: null, alecaInventoryLoaded: true });
    } catch (error) {
      // The last good inventory stays: a failed read is degraded, not empty.
      set({ alecaInventoryError: toErrorMessage(error), alecaInventoryLoaded: true });
    }
  },
  catalogEpoch: 0,
  noteCatalogRefreshed: () => {
    autocompleteCatalogPromise = null;
    autocompleteCatalogLang = null;
    set((state) => ({ catalogEpoch: state.catalogEpoch + 1 }));
    void get().loadLocalizedNames();
  },
  inventoryEpoch: 0,
  noteTradeDetected: () => {
    set((state) => ({ inventoryEpoch: state.inventoryEpoch + 1 }));
    get().noteTradeActivity();
    if (get().appSettings.alecaframe.enabled) {
      void get().refreshWalletSnapshotSilently();
      void get().refreshOwnedRelics(true);
    }
  },
  refreshWalletSnapshotSilently: async () => {
    if (backgroundWalletRefreshPromise) {
      return backgroundWalletRefreshPromise;
    }

    backgroundWalletRefreshPromise = (async () => {
      try {
        // The 60-second background poll is the path that actually blanked the strip in use:
        // it lands mid-write whenever AlecaFrame rewrites its data file.
        const merged = mergeWalletSnapshot(
          get().walletSnapshot,
          await refreshWalletFromAppdata(),
        );
        writePersistedWalletBalances(merged);
        set({
          walletSnapshot: merged,
          walletSessionPlatinum: get().walletSessionPlatinum ?? merged.balances.platinum,
        });
      } catch (error) {
        console.warn('[alecaframe] background wallet refresh failed', error);
        const previousSnapshot = get().walletSnapshot;
        set({
          walletSnapshot: {
            ...previousSnapshot,
            enabled: previousSnapshot.enabled || get().appSettings.alecaframe.enabled,
            configured:
              previousSnapshot.configured || Boolean(get().appSettings.alecaframe.publicLink),
            errorMessage: formatSettingsErrorMessage('alecaframe-refresh', error),
          },
        });
      } finally {
        backgroundWalletRefreshPromise = null;
      }
    })();

    return backgroundWalletRefreshPromise;
  },
  saveAlecaframeConfiguration: async (input) => {
    set({ settingsLoading: true, settingsError: null });

    try {
      const previousSnapshot = get().walletSnapshot;
      const settings = await saveAlecaframeSettings(input);
      set({
        appSettings: settings,
        settingsLoading: false,
        settingsError: null,
        walletLoading: true,
      });

      try {
        const merged = mergeWalletSnapshot(previousSnapshot, await refreshWalletFromAppdata());
        writePersistedWalletBalances(merged);
        set({ walletSnapshot: merged, walletLoading: false });
      } catch (error) {
        set({
          walletSnapshot: {
            ...previousSnapshot,
            enabled: settings.alecaframe.enabled,
            configured: Boolean(settings.alecaframe.publicLink),
            usernameWhenPublic:
              settings.alecaframe.usernameWhenPublic ?? previousSnapshot.usernameWhenPublic,
            lastUpdate: settings.alecaframe.lastValidatedAt ?? previousSnapshot.lastUpdate,
            errorMessage: formatSettingsErrorMessage('alecaframe-refresh', error),
          },
          walletLoading: false,
        });
      }
    } catch (error) {
      set({
        settingsLoading: false,
        settingsError: formatSettingsErrorMessage('alecaframe-save', error),
      });
      throw error;
    }
  },
  saveDiscordWebhookConfiguration: async (input) => {
    set({ settingsLoading: true, settingsError: null });

    try {
      const settings = await saveDiscordWebhookSettings(input);
      set({
        appSettings: settings,
        settingsLoading: false,
        settingsError: null,
      });
    } catch (error) {
      set({
        settingsLoading: false,
        settingsError: formatSettingsErrorMessage('discord-webhook-save', error),
      });
      throw error;
    }
  },
  saveSmartManageConfiguration: async (input) => {
    set({ settingsLoading: true, settingsError: null });
    try {
      const settings = await saveSmartManageSettings(input);
      set({ appSettings: settings, settingsLoading: false, settingsError: null });
    } catch (error) {
      set({
        settingsLoading: false,
        settingsError: formatSettingsErrorMessage('smart-manage-save', error),
      });
      throw error;
    }
  },
  refreshWorldStateEvents: async () => {
    if (worldStateEventsRefreshPromise) {
      return worldStateEventsRefreshPromise;
    }

    set({ worldStateEventsLoading: true });

    worldStateEventsRefreshPromise = (async () => {
      try {
        const snapshot = await fetchWorldStateEventsSnapshot();
        await persistWorldStateSnapshot(WORLDSTATE_ENDPOINT_KEYS.events, {
          payload: snapshot.events,
          fetchedAt: snapshot.fetchedAt,
          nextRefreshAt: snapshot.nextRefreshAt,
        });
        set({
          worldStateEvents: snapshot.events,
          worldStateEventsLoading: false,
          worldStateEventsError: null,
          worldStateEventsNextRefreshAt: snapshot.nextRefreshAt,
          worldStateEventsLastUpdatedAt: snapshot.fetchedAt,
          worldStateSystemAlertDismissed: false,
        });
        set((state) => ({
          systemAlerts: clearWorldStateSystemAlertSource(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.events,
          ),
        }));
      } catch (error) {
        const cachedSnapshot = await loadCachedWorldStateSnapshot(
          WORLDSTATE_ENDPOINT_KEYS.events,
          restoreCachedWorldStateEvents,
        );

        set((state) => ({
          worldStateEvents: state.worldStateEvents.length > 0
            ? state.worldStateEvents
            : (cachedSnapshot?.payload ?? []),
          worldStateEventsLoading: false,
          worldStateEventsError: formatEventsErrorMessage('events-active-events', error, {
            lastAvailableAt: state.worldStateEventsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          }),
          worldStateEventsNextRefreshAt: new Date(
            Date.now() + WORLDSTATE_RETRY_DELAY_MS,
          ).toISOString(),
          worldStateEventsLastUpdatedAt:
            state.worldStateEventsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          systemAlerts: upsertWorldStateSystemAlert(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.events,
            shouldCreateWorldStateOfflineAlert({
              dismissed: state.worldStateSystemAlertDismissed,
              lastUpdatedAt: state.worldStateEventsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
              hasUsableData:
                state.worldStateEvents.length > 0 || (cachedSnapshot?.payload.length ?? 0) > 0,
            }),
          ),
        }));
      } finally {
        worldStateEventsRefreshPromise = null;
      }
    })();

    return worldStateEventsRefreshPromise;
  },
  refreshWorldStateAlerts: async () => {
    if (worldStateAlertsRefreshPromise) {
      return worldStateAlertsRefreshPromise;
    }

    set({ worldStateAlertsLoading: true });

    worldStateAlertsRefreshPromise = (async () => {
      try {
        const snapshot = await fetchWorldStateAlertsSnapshot();
        await persistWorldStateSnapshot(WORLDSTATE_ENDPOINT_KEYS.alerts, {
          payload: snapshot.alerts,
          fetchedAt: snapshot.fetchedAt,
          nextRefreshAt: snapshot.nextRefreshAt,
        });
        set({
          worldStateAlerts: snapshot.alerts,
          worldStateAlertsLoading: false,
          worldStateAlertsError: null,
          worldStateAlertsNextRefreshAt: snapshot.nextRefreshAt,
          worldStateAlertsLastUpdatedAt: snapshot.fetchedAt,
          worldStateSystemAlertDismissed: false,
        });
        set((state) => ({
          systemAlerts: clearWorldStateSystemAlertSource(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.alerts,
          ),
        }));
      } catch (error) {
        const cachedSnapshot = await loadCachedWorldStateSnapshot(
          WORLDSTATE_ENDPOINT_KEYS.alerts,
          restoreCachedWorldStateAlerts,
        );

        set((state) => ({
          worldStateAlerts: state.worldStateAlerts.length > 0
            ? state.worldStateAlerts
            : (cachedSnapshot?.payload ?? []),
          worldStateAlertsLoading: false,
          worldStateAlertsError: formatEventsErrorMessage('events-alerts', error, {
            lastAvailableAt: state.worldStateAlertsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          }),
          worldStateAlertsNextRefreshAt: new Date(
            Date.now() + WORLDSTATE_RETRY_DELAY_MS,
          ).toISOString(),
          worldStateAlertsLastUpdatedAt:
            state.worldStateAlertsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          systemAlerts: upsertWorldStateSystemAlert(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.alerts,
            shouldCreateWorldStateOfflineAlert({
              dismissed: state.worldStateSystemAlertDismissed,
              lastUpdatedAt: state.worldStateAlertsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
              hasUsableData:
                state.worldStateAlerts.length > 0 || (cachedSnapshot?.payload.length ?? 0) > 0,
            }),
          ),
        }));
      } finally {
        worldStateAlertsRefreshPromise = null;
      }
    })();

    return worldStateAlertsRefreshPromise;
  },
  refreshWorldStateSortie: async () => {
    if (worldStateSortieRefreshPromise) {
      return worldStateSortieRefreshPromise;
    }

    set({ worldStateSortieLoading: true });

    worldStateSortieRefreshPromise = (async () => {
      try {
        const snapshot = await fetchWorldStateSortieSnapshot();
        await persistWorldStateSnapshot(WORLDSTATE_ENDPOINT_KEYS.sortie, {
          payload: snapshot.sortie,
          fetchedAt: snapshot.fetchedAt,
          nextRefreshAt: snapshot.nextRefreshAt,
        });
        set({
          worldStateSortie: snapshot.sortie,
          worldStateSortieLoading: false,
          worldStateSortieError: null,
          worldStateSortieNextRefreshAt: snapshot.nextRefreshAt,
          worldStateSortieLastUpdatedAt: snapshot.fetchedAt,
          worldStateSystemAlertDismissed: false,
        });
        set((state) => ({
          systemAlerts: clearWorldStateSystemAlertSource(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.sortie,
          ),
        }));
      } catch (error) {
        const cachedSnapshot = await loadCachedWorldStateSnapshot(
          WORLDSTATE_ENDPOINT_KEYS.sortie,
          restoreCachedWorldStateSortie,
        );

        set((state) => ({
          worldStateSortie: state.worldStateSortie ?? cachedSnapshot?.payload ?? null,
          worldStateSortieLoading: false,
          worldStateSortieError: formatEventsErrorMessage('events-sortie', error, {
            lastAvailableAt: state.worldStateSortieLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          }),
          worldStateSortieNextRefreshAt: new Date(
            Date.now() + WORLDSTATE_RETRY_DELAY_MS,
          ).toISOString(),
          worldStateSortieLastUpdatedAt:
            state.worldStateSortieLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          systemAlerts: upsertWorldStateSystemAlert(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.sortie,
            shouldCreateWorldStateOfflineAlert({
              dismissed: state.worldStateSystemAlertDismissed,
              lastUpdatedAt: state.worldStateSortieLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
              hasUsableData: state.worldStateSortie !== null || cachedSnapshot?.payload !== null,
            }),
          ),
        }));
      } finally {
        worldStateSortieRefreshPromise = null;
      }
    })();

    return worldStateSortieRefreshPromise;
  },
  refreshWorldStateArbitration: async () => {
    if (worldStateArbitrationRefreshPromise) {
      return worldStateArbitrationRefreshPromise;
    }

    set({ worldStateArbitrationLoading: true });

    worldStateArbitrationRefreshPromise = (async () => {
      try {
        const snapshot = await fetchWorldStateArbitrationSnapshot();
        await persistWorldStateSnapshot(WORLDSTATE_ENDPOINT_KEYS.arbitration, {
          payload: snapshot.arbitration,
          fetchedAt: snapshot.fetchedAt,
          nextRefreshAt: snapshot.nextRefreshAt,
        });
        set({
          worldStateArbitration: snapshot.arbitration,
          worldStateArbitrationLoading: false,
          worldStateArbitrationError: null,
          worldStateArbitrationNextRefreshAt: snapshot.nextRefreshAt,
          worldStateArbitrationLastUpdatedAt: snapshot.fetchedAt,
          worldStateSystemAlertDismissed: false,
        });
        set((state) => ({
          systemAlerts: clearWorldStateSystemAlertSource(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.arbitration,
          ),
        }));
      } catch (error) {
        const cachedSnapshot = await loadCachedWorldStateSnapshot(
          WORLDSTATE_ENDPOINT_KEYS.arbitration,
          restoreCachedWorldStateArbitration,
        );

        set((state) => ({
          worldStateArbitration: state.worldStateArbitration ?? cachedSnapshot?.payload ?? null,
          worldStateArbitrationLoading: false,
          worldStateArbitrationError: formatEventsErrorMessage('events-arbitration', error, {
            lastAvailableAt: state.worldStateArbitrationLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          }),
          worldStateArbitrationNextRefreshAt: new Date(
            Date.now() + WORLDSTATE_RETRY_DELAY_MS,
          ).toISOString(),
          worldStateArbitrationLastUpdatedAt:
            state.worldStateArbitrationLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          systemAlerts: upsertWorldStateSystemAlert(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.arbitration,
            shouldCreateWorldStateOfflineAlert({
              dismissed: state.worldStateSystemAlertDismissed,
              lastUpdatedAt: state.worldStateArbitrationLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
              hasUsableData:
                state.worldStateArbitration !== null || cachedSnapshot?.payload !== null,
            }),
          ),
        }));
      } finally {
        worldStateArbitrationRefreshPromise = null;
      }
    })();

    return worldStateArbitrationRefreshPromise;
  },
  refreshWorldStateArchonHunt: async () => {
    if (worldStateArchonHuntRefreshPromise) {
      return worldStateArchonHuntRefreshPromise;
    }

    set({ worldStateArchonHuntLoading: true });

    worldStateArchonHuntRefreshPromise = (async () => {
      try {
        const snapshot = await fetchWorldStateArchonHuntSnapshot();
        await persistWorldStateSnapshot(WORLDSTATE_ENDPOINT_KEYS.archonHunt, {
          payload: snapshot.archonHunt,
          fetchedAt: snapshot.fetchedAt,
          nextRefreshAt: snapshot.nextRefreshAt,
        });
        set({
          worldStateArchonHunt: snapshot.archonHunt,
          worldStateArchonHuntLoading: false,
          worldStateArchonHuntError: null,
          worldStateArchonHuntNextRefreshAt: snapshot.nextRefreshAt,
          worldStateArchonHuntLastUpdatedAt: snapshot.fetchedAt,
          worldStateSystemAlertDismissed: false,
        });
        set((state) => ({
          systemAlerts: clearWorldStateSystemAlertSource(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.archonHunt,
          ),
        }));
      } catch (error) {
        const cachedSnapshot = await loadCachedWorldStateSnapshot(
          WORLDSTATE_ENDPOINT_KEYS.archonHunt,
          restoreCachedWorldStateArchonHunt,
        );

        set((state) => ({
          worldStateArchonHunt: state.worldStateArchonHunt ?? cachedSnapshot?.payload ?? null,
          worldStateArchonHuntLoading: false,
          worldStateArchonHuntError: formatEventsErrorMessage('events-archon-hunt', error, {
            lastAvailableAt: state.worldStateArchonHuntLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          }),
          worldStateArchonHuntNextRefreshAt: new Date(
            Date.now() + WORLDSTATE_RETRY_DELAY_MS,
          ).toISOString(),
          worldStateArchonHuntLastUpdatedAt:
            state.worldStateArchonHuntLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          systemAlerts: upsertWorldStateSystemAlert(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.archonHunt,
            shouldCreateWorldStateOfflineAlert({
              dismissed: state.worldStateSystemAlertDismissed,
              lastUpdatedAt: state.worldStateArchonHuntLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
              hasUsableData:
                state.worldStateArchonHunt !== null || cachedSnapshot?.payload !== null,
            }),
          ),
        }));
      } finally {
        worldStateArchonHuntRefreshPromise = null;
      }
    })();

    return worldStateArchonHuntRefreshPromise;
  },
  refreshWorldStateFissures: async () => {
    if (worldStateFissuresRefreshPromise) {
      return worldStateFissuresRefreshPromise;
    }

    set({ worldStateFissuresLoading: true });

    worldStateFissuresRefreshPromise = (async () => {
      try {
        const snapshot = await fetchWorldStateFissuresSnapshot();
        await persistWorldStateSnapshot(WORLDSTATE_ENDPOINT_KEYS.fissures, {
          payload: snapshot.fissures,
          fetchedAt: snapshot.fetchedAt,
          nextRefreshAt: snapshot.nextRefreshAt,
        });
        set({
          worldStateFissures: snapshot.fissures,
          worldStateFissuresLoading: false,
          worldStateFissuresError: null,
          worldStateFissuresNextRefreshAt: snapshot.nextRefreshAt,
          worldStateFissuresLastUpdatedAt: snapshot.fetchedAt,
          worldStateSystemAlertDismissed: false,
        });
        set((state) => ({
          systemAlerts: clearWorldStateSystemAlertSource(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.fissures,
          ),
        }));
      } catch (error) {
        const cachedSnapshot = await loadCachedWorldStateSnapshot(
          WORLDSTATE_ENDPOINT_KEYS.fissures,
          restoreCachedWorldStateFissures,
        );

        set((state) => ({
          worldStateFissures: state.worldStateFissures.length > 0
            ? state.worldStateFissures
            : (cachedSnapshot?.payload ?? []),
          worldStateFissuresLoading: false,
          worldStateFissuresError: formatEventsErrorMessage('events-fissures', error, {
            lastAvailableAt: state.worldStateFissuresLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          }),
          worldStateFissuresNextRefreshAt: new Date(
            Date.now() + WORLDSTATE_RETRY_DELAY_MS,
          ).toISOString(),
          worldStateFissuresLastUpdatedAt:
            state.worldStateFissuresLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          systemAlerts: upsertWorldStateSystemAlert(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.fissures,
            shouldCreateWorldStateOfflineAlert({
              dismissed: state.worldStateSystemAlertDismissed,
              lastUpdatedAt: state.worldStateFissuresLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
              hasUsableData:
                state.worldStateFissures.length > 0 || (cachedSnapshot?.payload.length ?? 0) > 0,
            }),
          ),
        }));
      } finally {
        worldStateFissuresRefreshPromise = null;
      }
    })();

    return worldStateFissuresRefreshPromise;
  },
  refreshWorldStateMarketNews: async () => {
    if (worldStateMarketNewsRefreshPromise) {
      return worldStateMarketNewsRefreshPromise;
    }

    set({ worldStateMarketNewsLoading: true });

    worldStateMarketNewsRefreshPromise = (async () => {
      try {
        const snapshot = await fetchWorldStateMarketNewsSnapshot();
        await persistWorldStateSnapshot(WORLDSTATE_ENDPOINT_KEYS.marketNews, {
          payload: {
            news: snapshot.news,
            flashSales: snapshot.flashSales,
          },
          fetchedAt: snapshot.fetchedAt,
          nextRefreshAt: snapshot.nextRefreshAt,
        });
        set({
          worldStateNews: snapshot.news,
          worldStateFlashSales: snapshot.flashSales,
          worldStateMarketNewsLoading: false,
          worldStateMarketNewsError: null,
          worldStateMarketNewsNextRefreshAt: snapshot.nextRefreshAt,
          worldStateMarketNewsLastUpdatedAt: snapshot.fetchedAt,
          worldStateSystemAlertDismissed: false,
        });
        set((state) => ({
          systemAlerts: clearWorldStateSystemAlertSource(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.marketNews,
          ),
        }));
      } catch (error) {
        const cachedSnapshot = await loadCachedWorldStateSnapshot(
          WORLDSTATE_ENDPOINT_KEYS.marketNews,
          restoreCachedWorldStateMarketNews,
        );

        set((state) => ({
          worldStateNews:
            state.worldStateNews.length > 0 ? state.worldStateNews : (cachedSnapshot?.payload.news ?? []),
          worldStateFlashSales:
            state.worldStateFlashSales.length > 0
              ? state.worldStateFlashSales
              : (cachedSnapshot?.payload.flashSales ?? []),
          worldStateMarketNewsLoading: false,
          worldStateMarketNewsError: formatEventsErrorMessage('events-market-news', error, {
            lastAvailableAt: state.worldStateMarketNewsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          }),
          worldStateMarketNewsNextRefreshAt: new Date(
            Date.now() + WORLDSTATE_RETRY_DELAY_MS,
          ).toISOString(),
          worldStateMarketNewsLastUpdatedAt:
            state.worldStateMarketNewsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          systemAlerts: upsertWorldStateSystemAlert(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.marketNews,
            shouldCreateWorldStateOfflineAlert({
              dismissed: state.worldStateSystemAlertDismissed,
              lastUpdatedAt: state.worldStateMarketNewsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
              hasUsableData:
                state.worldStateNews.length > 0 ||
                state.worldStateFlashSales.length > 0 ||
                (cachedSnapshot?.payload.news.length ?? 0) > 0 ||
                (cachedSnapshot?.payload.flashSales.length ?? 0) > 0,
            }),
          ),
        }));
      } finally {
        worldStateMarketNewsRefreshPromise = null;
      }
    })();

    return worldStateMarketNewsRefreshPromise;
  },
  refreshWorldStateInvasions: async () => {
    if (worldStateInvasionsRefreshPromise) {
      return worldStateInvasionsRefreshPromise;
    }

    set({ worldStateInvasionsLoading: true });

    worldStateInvasionsRefreshPromise = (async () => {
      try {
        const snapshot = await fetchWorldStateInvasionsSnapshot();
        await persistWorldStateSnapshot(WORLDSTATE_ENDPOINT_KEYS.invasions, {
          payload: snapshot.invasions,
          fetchedAt: snapshot.fetchedAt,
          nextRefreshAt: snapshot.nextRefreshAt,
        });
        set({
          worldStateInvasions: snapshot.invasions,
          worldStateInvasionsLoading: false,
          worldStateInvasionsError: null,
          worldStateInvasionsNextRefreshAt: snapshot.nextRefreshAt,
          worldStateInvasionsLastUpdatedAt: snapshot.fetchedAt,
          worldStateSystemAlertDismissed: false,
        });
        set((state) => ({
          systemAlerts: clearWorldStateSystemAlertSource(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.invasions,
          ),
        }));
      } catch (error) {
        const cachedSnapshot = await loadCachedWorldStateSnapshot(
          WORLDSTATE_ENDPOINT_KEYS.invasions,
          restoreCachedWorldStateInvasions,
        );

        set((state) => ({
          worldStateInvasions: state.worldStateInvasions.length > 0
            ? state.worldStateInvasions
            : (cachedSnapshot?.payload ?? []),
          worldStateInvasionsLoading: false,
          worldStateInvasionsError: formatEventsErrorMessage('events-invasions', error, {
            lastAvailableAt: state.worldStateInvasionsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          }),
          worldStateInvasionsNextRefreshAt: new Date(
            Date.now() + WORLDSTATE_RETRY_DELAY_MS,
          ).toISOString(),
          worldStateInvasionsLastUpdatedAt:
            state.worldStateInvasionsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          systemAlerts: upsertWorldStateSystemAlert(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.invasions,
            shouldCreateWorldStateOfflineAlert({
              dismissed: state.worldStateSystemAlertDismissed,
              lastUpdatedAt: state.worldStateInvasionsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
              hasUsableData:
                state.worldStateInvasions.length > 0 || (cachedSnapshot?.payload.length ?? 0) > 0,
            }),
          ),
        }));
      } finally {
        worldStateInvasionsRefreshPromise = null;
      }
    })();

    return worldStateInvasionsRefreshPromise;
  },
  refreshWorldStateSyndicateMissions: async () => {
    if (worldStateSyndicateMissionsRefreshPromise) {
      return worldStateSyndicateMissionsRefreshPromise;
    }

    set({ worldStateSyndicateMissionsLoading: true });

    worldStateSyndicateMissionsRefreshPromise = (async () => {
      try {
        const snapshot = await fetchWorldStateSyndicateMissionsSnapshot();
        await persistWorldStateSnapshot(WORLDSTATE_ENDPOINT_KEYS.syndicateMissions, {
          payload: snapshot.syndicateMissions,
          fetchedAt: snapshot.fetchedAt,
          nextRefreshAt: snapshot.nextRefreshAt,
        });
        set({
          worldStateSyndicateMissions: snapshot.syndicateMissions,
          worldStateSyndicateMissionsLoading: false,
          worldStateSyndicateMissionsError: null,
          worldStateSyndicateMissionsNextRefreshAt: snapshot.nextRefreshAt,
          worldStateSyndicateMissionsLastUpdatedAt: snapshot.fetchedAt,
          worldStateSystemAlertDismissed: false,
        });
        set((state) => ({
          systemAlerts: clearWorldStateSystemAlertSource(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.syndicateMissions,
          ),
        }));
      } catch (error) {
        const cachedSnapshot = await loadCachedWorldStateSnapshot(
          WORLDSTATE_ENDPOINT_KEYS.syndicateMissions,
          restoreCachedWorldStateSyndicateMissions,
        );

        set((state) => ({
          worldStateSyndicateMissions: state.worldStateSyndicateMissions.length > 0
            ? state.worldStateSyndicateMissions
            : (cachedSnapshot?.payload ?? []),
          worldStateSyndicateMissionsLoading: false,
          worldStateSyndicateMissionsError: formatEventsErrorMessage('events-syndicate-missions', error, {
            lastAvailableAt: state.worldStateSyndicateMissionsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          }),
          worldStateSyndicateMissionsNextRefreshAt: new Date(
            Date.now() + WORLDSTATE_RETRY_DELAY_MS,
          ).toISOString(),
          worldStateSyndicateMissionsLastUpdatedAt:
            state.worldStateSyndicateMissionsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          systemAlerts: upsertWorldStateSystemAlert(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.syndicateMissions,
            shouldCreateWorldStateOfflineAlert({
              dismissed: state.worldStateSystemAlertDismissed,
              lastUpdatedAt: state.worldStateSyndicateMissionsLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
              hasUsableData:
                state.worldStateSyndicateMissions.length > 0 ||
                (cachedSnapshot?.payload.length ?? 0) > 0,
            }),
          ),
        }));
      } finally {
        worldStateSyndicateMissionsRefreshPromise = null;
      }
    })();

    return worldStateSyndicateMissionsRefreshPromise;
  },
  refreshWorldStateVoidTrader: async () => {
    if (worldStateVoidTraderRefreshPromise) {
      return worldStateVoidTraderRefreshPromise;
    }

    set({ worldStateVoidTraderLoading: true });

    worldStateVoidTraderRefreshPromise = (async () => {
      try {
        const snapshot = await fetchWorldStateVoidTraderSnapshot();
        await persistWorldStateSnapshot(WORLDSTATE_ENDPOINT_KEYS.voidTrader, {
          payload: snapshot.voidTrader,
          fetchedAt: snapshot.fetchedAt,
          nextRefreshAt: snapshot.nextRefreshAt,
        });
        set({
          worldStateVoidTrader: snapshot.voidTrader,
          worldStateVoidTraderLoading: false,
          worldStateVoidTraderError: null,
          worldStateVoidTraderNextRefreshAt: snapshot.nextRefreshAt,
          worldStateVoidTraderLastUpdatedAt: snapshot.fetchedAt,
          worldStateSystemAlertDismissed: false,
        });
        set((state) => ({
          systemAlerts: clearWorldStateSystemAlertSource(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.voidTrader,
          ),
        }));
      } catch (error) {
        const cachedSnapshot = await loadCachedWorldStateSnapshot(
          WORLDSTATE_ENDPOINT_KEYS.voidTrader,
          restoreCachedWorldStateVoidTrader,
        );

        set((state) => ({
          worldStateVoidTrader: state.worldStateVoidTrader ?? cachedSnapshot?.payload ?? null,
          worldStateVoidTraderLoading: false,
          worldStateVoidTraderError: formatEventsErrorMessage('events-void-trader', error, {
            lastAvailableAt: state.worldStateVoidTraderLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          }),
          worldStateVoidTraderNextRefreshAt: new Date(
            Date.now() + WORLDSTATE_RETRY_DELAY_MS,
          ).toISOString(),
          worldStateVoidTraderLastUpdatedAt:
            state.worldStateVoidTraderLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
          systemAlerts: upsertWorldStateSystemAlert(
            state.systemAlerts,
            WORLDSTATE_ENDPOINT_KEYS.voidTrader,
            shouldCreateWorldStateOfflineAlert({
              dismissed: state.worldStateSystemAlertDismissed,
              lastUpdatedAt: state.worldStateVoidTraderLastUpdatedAt ?? cachedSnapshot?.fetchedAt ?? null,
              hasUsableData: state.worldStateVoidTrader !== null || cachedSnapshot?.payload !== null,
            }),
          ),
        }));
      } finally {
        worldStateVoidTraderRefreshPromise = null;
      }
    })();

    return worldStateVoidTraderRefreshPromise;
  },
  scanVoidTraderPricesIfNeeded: async () => {
    const state = get();
    const voidTrader = state.worldStateVoidTrader;
    // Only scan while Baro is actually present (he has inventory) and not yet scanned this visit.
    if (
      !voidTrader ||
      voidTrader.inventory.length === 0 ||
      state.voidTraderPricesLoading ||
      state.voidTraderPricesScannedFor === voidTrader.id
    ) {
      return;
    }

    set({ voidTraderPricesLoading: true });
    try {
      const names = voidTrader.inventory.map((entry) => entry.item);
      const results = await scanItemExitPrices(names);
      const prices: Record<string, number | null> = {};
      for (const result of results) {
        prices[result.item] = result.recommendedExitPrice;
      }
      set({
        voidTraderPrices: prices,
        voidTraderPricesScannedFor: voidTrader.id,
        voidTraderPricesLoading: false,
      });
    } catch (error) {
      console.error('[void-trader] failed to scan inventory prices', error);
      set({ voidTraderPricesLoading: false });
    }
  },

  /**
   * Prices the items an active invasion pays out.
   *
   * Baro's equivalent keys off his visit id, because his whole inventory changes at once. Invasions
   * do not work that way: they arrive and complete continuously, the list re-fetches on a timer,
   * and most of the rewards repeat (Mutagen Mass, Fieldron, Detonite Injector are permanent
   * fixtures). Keying off the payload would rescan every poll, which is the request-hygiene
   * failure the wallet poll already made once. So the key is a signature of the reward *names*,
   * and the scan re-runs only when the set of things being priced actually changes.
   */
  scanInvasionRewardPricesIfNeeded: async () => {
    const state = get();
    const names = collectInvasionRewardNames(state.worldStateInvasions);
    if (names.length === 0 || state.invasionRewardPricesLoading) {
      return;
    }

    const signature = buildRewardScanSignature(names);
    if (state.invasionRewardPricesScannedFor === signature) {
      return;
    }

    // Only price what we have not priced yet. Invasions rotate a few at a time against a mostly
    // fixed reward pool, so re-sending the whole set on every change would re-scan a dozen names
    // that already have a price — and an uncached name costs a real (Low-priority) WFM statistics
    // fetch on the backend, one per item, sequentially.
    const unpriced = names.filter((name) => !(name in state.invasionRewardPrices));
    if (unpriced.length === 0) {
      set({ invasionRewardPricesScannedFor: signature });
      return;
    }

    set({ invasionRewardPricesLoading: true });
    try {
      const results = await scanItemExitPrices(unpriced);
      const prices: Record<string, number | null> = { ...state.invasionRewardPrices };
      for (const result of results) {
        prices[result.item] = result.recommendedExitPrice;
      }
      set({
        invasionRewardPrices: prices,
        invasionRewardPricesScannedFor: signature,
        invasionRewardPricesLoading: false,
      });
    } catch (error) {
      console.error('[invasions] failed to scan reward prices', error);
      set({ invasionRewardPricesLoading: false });
    }
  },

  /**
   * Every worldstate source at once.
   *
   * One home for the list: it is used by the Events page's refresh button and by the day/night
   * cycle watcher, and two copies would drift the first time a source was added.
   *
   * `allSettled`, not `all` — one dead endpoint must not stop the other eleven from updating, and
   * each panel renders its own error from the store.
   */
  refreshAllWorldState: async () => {
    const state = get();
    await Promise.allSettled([
      state.refreshWorldStateEvents(),
      state.refreshWorldStateAlerts(),
      state.refreshWorldStateSortie(),
      state.refreshWorldStateArchonHunt(),
      state.refreshWorldStateFissures(),
      state.refreshWorldStateInvasions(),
      state.refreshWorldStateVoidTrader(),
      state.refreshWorldStateMarketNews(),
      state.refreshWorldStateExtra('cycles'),
      state.refreshWorldStateExtra('nightwave'),
      state.refreshWorldStateExtra('steel-path'),
      state.refreshWorldStateExtra('vault-trader'),
    ]);

    // Whether the refresh actually worked, so a caller can say so. Each source keeps its own error
    // and swallows its own failure, which left "Refresh" with no result of its own — against an
    // upstream outage it flashed and changed nothing visible.
    const after = get();
    return ![
      after.worldStateEventsError,
      after.worldStateAlertsError,
      after.worldStateSortieError,
      after.worldStateArchonHuntError,
      after.worldStateFissuresError,
      after.worldStateInvasionsError,
      after.worldStateVoidTraderError,
      after.worldStateMarketNewsError,
      after.worldStateExtra.cycles.error,
      after.worldStateExtra.nightwave.error,
      after.worldStateExtra['steel-path'].error,
      after.worldStateExtra['vault-trader'].error,
    ].some(Boolean);
  },

  sellerMode: 'ingame',
  setSellerMode: (mode) => {
    const state = get();
    if (state.sellerMode === mode) {
      return;
    }

    const selectedItem = state.quickView.selectedItem;
    const selectedVariantKey = state.selectedMarketVariantKey;
    set({
      sellerMode: mode,
      selectedMarketAnalysis:
        selectedItem && selectedVariantKey
          ? state.marketAnalysisCache[
              buildMarketAnalysisCacheKey(selectedItem.itemId, selectedVariantKey, mode)
            ] ?? null
          : null,
      selectedMarketAnalysisLoading: false,
      selectedMarketAnalysisError: null,
    });

    if (selectedItem && selectedVariantKey) {
      void get().setSelectedMarketVariantKey(selectedVariantKey);
      void get().loadSelectedMarketAnalysis({ force: true });
    }
  },

  watchlist: restoredWatchlist,
  alerts: [],
  dismissedAlertKeys: new Set<string>(),
  systemAlerts: [],
  worldStateSystemAlertDismissed: false,
  selectedWatchlistId: restoredSelectedWatchlistId,
  watchlistTargetInput: '',
  watchlistFormError: null,
  watchlistActionError: null,
  setWatchlistActionError: (message) => set({ watchlistActionError: message }),
  setSelectedWatchlist: (id) => {
    set({ selectedWatchlistId: id });
    writePersistedWatchlistState(get().watchlist, id);
  },
  setWatchlistTargetInput: (val) =>
    set({
      watchlistTargetInput: sanitizePositiveIntegerInput(val),
      watchlistFormError: null,
    }),
  watchlistQuantityInput: '1',
  setWatchlistQuantityInput: (value) =>
    set({ watchlistQuantityInput: sanitizePositiveIntegerInput(value), watchlistFormError: null }),

  setWatchlistItemQuantity: (id, quantity) => {
    const normalized = Math.max(1, Math.min(999, Math.round(quantity)));

    // Update local state immediately so the stepper feels instant.
    set((currentState) => {
      const nextWatchlist = currentState.watchlist.map((entry) =>
        entry.id === id ? { ...entry, quantity: normalized } : entry,
      );
      writePersistedWatchlistState(nextWatchlist, currentState.selectedWatchlistId);
      return { watchlist: nextWatchlist };
    });

    // Debounce the WFM write: restart the timer on every adjustment so only the settled value
    // is ever sent.
    const existingTimer = watchlistQuantitySyncTimers.get(id);
    if (existingTimer) {
      clearTimeout(existingTimer);
    }
    watchlistQuantitySyncTimers.set(
      id,
      setTimeout(() => {
        watchlistQuantitySyncTimers.delete(id);
        const state = get();
        const item = state.watchlist.find((entry) => entry.id === id);
        if (!item || !item.linkedBuyOrderId || !state.tradeAccount) {
          return;
        }
        void updateWfmBuyOrder(
          {
            orderId: item.linkedBuyOrderId,
            price: item.targetPrice,
            quantity: item.quantity,
            rank: deriveVariantRankFromKey(item.variantKey),
            visible: true,
          },
          state.sellerMode,
        ).catch((error) => {
          console.error('[watchlist] failed to sync buy-order quantity', error);
          set({
            watchlistActionError: formatHomeErrorMessage('watchlist-buy-sync', error),
          });
        });
      }, WATCHLIST_QUANTITY_SYNC_DELAY_MS),
    );
  },

  addSelectedQuickViewToWatchlist: () => {
    const state = get();
    const selectedItem = state.quickView.selectedItem;
    const selectedVariantKey = state.selectedMarketVariantKey;
    const selectedVariantLabel = state.selectedMarketVariantLabel;

    if (!selectedItem) {
      set({
        watchlistFormError: 'Search and load a WFM item before adding it to the watchlist.',
      });
      return;
    }

    if (state.marketVariants.length > 1 && !selectedVariantKey) {
      set({
        watchlistFormError: 'Select a rank variant before adding this item to the watchlist.',
      });
      return;
    }

    const targetPrice = parsePositiveWholeNumber(state.watchlistTargetInput);
    if (targetPrice === null) {
      set({ watchlistFormError: 'Enter a positive whole-number desired price.' });
      return;
    }

    const desiredQuantity = parsePositiveWholeNumber(state.watchlistQuantityInput) ?? 1;
    const variantKey = selectedVariantKey ?? 'base';
    const variantLabel = selectedVariantLabel ?? 'Base Market';
    const existingItem = state.watchlist.find(
      (item) => item.slug === selectedItem.slug && item.variantKey === variantKey,
    );
    const preferredOrder = selectPreferredWatchlistOrder(
      state.quickView.sellOrders,
      existingItem?.ignoredUserKeys ?? [],
    );
    set((currentState) => {
      const nextState = buildWatchlistUpdateState(
        currentState,
        selectedItem,
        variantKey,
        variantLabel,
        targetPrice,
        preferredOrder,
        existingItem?.linkedBuyOrderId ?? null,
        desiredQuantity,
      );
      writePersistedWatchlistState(nextState.watchlist, nextState.selectedWatchlistId);
      return nextState;
    });
    // Adding is otherwise silent — the row just appears somewhere in the list, which is easy to
    // miss. Says "updated" when the item was already there, so re-adding isn't mistaken for a
    // second entry.
    get().pushToast(
      tActive(existingItem ? 'wl.toastUpdated' : 'wl.toastAdded', { name: selectedItem.name }),
      'success',
    );

    if (selectedItem.wfmId) {
      void ensureMarketTracking(
        selectedItem.wfmId,
        selectedItem.slug,
        variantKey,
        state.sellerMode,
        'watchlist',
      ).catch((error) => {
        console.error('[watchlist] failed to start tracking item', error);
      });
    }

    if (state.tradeAccount && state.autoWatchlistBuyOrdersEnabled) {
      void syncWatchlistBuyOrder(
        selectedItem,
        variantKey,
        targetPrice,
        state.sellerMode,
        existingItem?.linkedBuyOrderId ?? null,
        desiredQuantity,
      )
        .then((linkedBuyOrderId) => {
          set((currentState) => {
            const nextWatchlist = currentState.watchlist.map((entry) =>
              entry.id === `${buildWatchlistId(selectedItem)}:${variantKey}`
                ? { ...entry, linkedBuyOrderId }
                : entry,
            );
            writePersistedWatchlistState(nextWatchlist, currentState.selectedWatchlistId);
            return { watchlist: nextWatchlist };
          });
        })
        .catch((error) => {
          console.error('[watchlist] failed to sync buy order', error);
          set({
            watchlistFormError: formatHomeErrorMessage('watchlist-buy-sync', error),
          });
        });
    }
  },
  addExplicitItemToWatchlist: (item, variantKey, variantLabel, targetPrice, quantity = 1) => {
    if (!Number.isInteger(targetPrice) || targetPrice <= 0) {
      set({ watchlistFormError: 'Enter a positive whole-number desired price.' });
      return;
    }
    const desiredQuantity = Math.max(1, Math.round(quantity));
    const alreadyWatched = get().watchlist.some(
      (entry) => entry.slug === item.slug && entry.variantKey === variantKey,
    );

    void getWfmTopSellOrdersForVariant(item.slug, variantKey, get().sellerMode)
      .then((response) => {
        const preferredOrder = selectPreferredWatchlistOrder(response.sellOrders, []);
        set((currentState) => {
          const nextState = buildWatchlistUpdateState(
            currentState,
            item,
            variantKey,
            variantLabel,
            targetPrice,
            preferredOrder,
            currentState.watchlist.find(
              (entry) => entry.slug === item.slug && entry.variantKey === variantKey,
            )?.linkedBuyOrderId ?? null,
            desiredQuantity,
          );
          writePersistedWatchlistState(nextState.watchlist, nextState.selectedWatchlistId);
          return nextState;
        });
        const latestState = get();
        const existingItem = latestState.watchlist.find(
          (entry) => entry.slug === item.slug && entry.variantKey === variantKey,
        );
        latestState.pushToast(
          tActive(alreadyWatched ? 'wl.toastUpdated' : 'wl.toastAdded', { name: item.name }),
          'success',
        );

        const trackingPromise = item.wfmId
          ? ensureMarketTracking(
              item.wfmId,
              item.slug,
              variantKey,
              latestState.sellerMode,
              'watchlist',
            )
          : Promise.resolve();
        const orderPromise =
          latestState.tradeAccount && latestState.autoWatchlistBuyOrdersEnabled
            ? syncWatchlistBuyOrder(
                item,
                variantKey,
                targetPrice,
                latestState.sellerMode,
                existingItem?.linkedBuyOrderId ?? null,
                desiredQuantity,
              ).then((linkedBuyOrderId) => {
                set((currentState) => {
                  const nextWatchlist = currentState.watchlist.map((entry) =>
                    entry.id === `${buildWatchlistId(item)}:${variantKey}`
                      ? { ...entry, linkedBuyOrderId }
                      : entry,
                  );
                  writePersistedWatchlistState(nextWatchlist, currentState.selectedWatchlistId);
                  return { watchlist: nextWatchlist };
                });
              })
            : Promise.resolve();

        return Promise.all([trackingPromise, orderPromise]);
      })
      .catch((error) => {
        console.error('[watchlist] failed to add explicit item', error);
        const message = formatHomeErrorMessage('watchlist-add', error);
        set({ watchlistFormError: message });
        // Surface the failure everywhere (Opportunities/Scanners don't render
        // watchlistFormError), so an add that silently failed isn't mistaken for success.
        get().pushToast(message, 'error');
      });
  },
  removeWatchlistItem: (id) => {
    const state = get();
    watchlistRefreshGenerations.delete(id);
    const itemToRemove = state.watchlist.find((item) => item.id === id);
    if (itemToRemove && itemToRemove.wfmId) {
      void stopMarketTracking(
        itemToRemove.wfmId,
        itemToRemove.slug,
        itemToRemove.variantKey,
        'watchlist',
      ).catch((error) => {
        console.error('[watchlist] failed to stop tracking item', error);
      });
      if (itemToRemove.linkedBuyOrderId) {
        void removeWatchlistBuyOrder(itemToRemove.linkedBuyOrderId, state.sellerMode).catch(
          (error) => {
            console.error('[watchlist] failed to remove linked buy order', error);
            // Surface it: the item is gone from the watchlist, but its WFM buy order may
            // still be live, so the user can clean it up manually.
            set({
              watchlistActionError: `Removed ${itemToRemove.displayName} from the watchlist, but its linked Warframe.Market buy order may still be live — check your buy orders in the Trades tab.`,
            });
          },
        );
      }
    }

    set((currentState) => {
      const nextWatchlist = currentState.watchlist.filter((item) => item.id !== id);
      const nextSelectedWatchlistId =
        currentState.selectedWatchlistId === id
          ? nextWatchlist[0]?.id ?? null
          : currentState.selectedWatchlistId;
      writePersistedWatchlistState(nextWatchlist, nextSelectedWatchlistId);
      return {
        watchlist: nextWatchlist,
        alerts: currentState.alerts.filter((alert) => alert.watchlistId !== id),
        selectedWatchlistId: nextSelectedWatchlistId,
        watchlistFormError: null,
        // Clear any stale orphaned-order notice; the async buy-order removal above will
        // re-set it only if this removal's cleanup actually fails.
        watchlistActionError: null,
      };
    });
  },
  markWatchlistItemBought: async (id, price, quantity = 1) => {
    try {
      const state = get();
      const item = state.watchlist.find((entry) => entry.id === id);
      if (!item) {
        throw new Error(tUserMessage('val.watchlistNotFound'));
      }

      const normalizedPrice = Math.max(1, Math.round(price));
      if (!Number.isFinite(normalizedPrice) || normalizedPrice <= 0) {
        throw new Error(tUserMessage('val.boughtPriceZero'));
      }

      // Never close more units than the watchlist entry is tracking.
      const outstanding = Math.max(1, item.quantity);
      const boughtQuantity = Math.min(Math.max(1, Math.round(quantity)), outstanding);
      const remaining = outstanding - boughtQuantity;

      /** Adds the purchased units to the parts inventory — the whole point of "mark as bought"
       *  is that you now own them, so the set planner should see them immediately. */
      const addToInventory = async () => {
        if (!isTauriRuntime()) {
          return;
        }
        try {
          const owned = await getSetCompletionOwnedItems();
          const current = owned.find((entry) => entry.slug === item.slug)?.quantity ?? 0;
          await setSetCompletionOwnedItemQuantity({
            itemKey: item.wfmId,
            slug: item.slug,
            name: item.name,
            imagePath: item.imagePath,
            quantity: current + boughtQuantity,
          });
        } catch (error) {
          // A failed inventory write must not undo a real purchase — surface it, keep going.
          console.error('[watchlist] failed to add bought item to inventory', error);
        }
      };

      /** Either drop the entry (fully bought) or decrement what's still outstanding. */
      const settleWatchlistEntry = () => {
        if (remaining <= 0) {
          get().removeWatchlistItem(id);
          return;
        }
        set((currentState) => {
          const nextWatchlist = currentState.watchlist.map((entry) =>
            entry.id === id ? { ...entry, quantity: remaining } : entry,
          );
          writePersistedWatchlistState(nextWatchlist, currentState.selectedWatchlistId);
          return { watchlist: nextWatchlist };
        });
      };

      const expectedRank = deriveVariantRankFromKey(item.variantKey);
      const clearLinkedBuyOrder = () => {
        set((currentState) => {
          const nextWatchlist = clearLinkedBuyOrderFromWatchlistState(currentState.watchlist, id);
          if (isSameWatchlistSequence(nextWatchlist, currentState.watchlist)) {
            return currentState;
          }

          writePersistedWatchlistState(nextWatchlist, currentState.selectedWatchlistId);
          return { watchlist: nextWatchlist };
        });
      };

      if (state.tradeAccount) {
        const activeOverview = await getWfmTradeOverview(state.sellerMode);
        const activeBuyOrder = findActiveWatchlistBuyOrder(item, activeOverview.buyOrders);

        if (activeBuyOrder) {
          // One engine for manual and automatic settlement alike. It decides between closing
          // outright, repricing first, closing part, or mirroring onto a throwaway invisible
          // order — the last of which is what stops a partial buy at a different price from
          // rewriting the asking price of the units still on order.
          await settleListingForManualTrade({
            slug: item.slug,
            orderType: 'buy',
            rank: expectedRank,
            quantity: boughtQuantity,
            unitPrice: normalizedPrice,
            sellerMode: state.sellerMode,
          });
          await addToInventory();
          if (remaining <= 0) {
            clearLinkedBuyOrder();
          }
          settleWatchlistEntry();
          return { confirmationMessage: 'Item has been marked as bought.' };
        }

        const cachedTradeLog = await getCachedWfmProfileTradeLog(state.tradeAccount.name).catch(
          () => null,
        );
        if (
          cachedTradeLog
          && hasRecentClosedBuyTradeAtPrice(
            item,
            normalizedPrice,
            cachedTradeLog.entries,
            Date.now(),
          )
        ) {
          await addToInventory();
          if (remaining <= 0) {
            clearLinkedBuyOrder();
          }
          settleWatchlistEntry();
          return { confirmationMessage: 'Item has been marked as bought.' };
        }

        const resolvedItem = await resolveWatchlistWfmIdentity(
          buildAutocompleteItemFromWatchlistEntry(item),
        );
        if (resolvedItem.wfmId) {
          const createdOverview = await createWfmBuyOrder(
            {
              wfmId: resolvedItem.wfmId,
              price: normalizedPrice,
              quantity: boughtQuantity,
              rank: expectedRank,
              visible: true,
            },
            state.sellerMode,
          );
          const createdOrderId =
            findMatchingBuyOrderId(resolvedItem, item.variantKey, normalizedPrice, createdOverview);
          if (!createdOrderId) {
            throw new Error('Created the buy order but could not confirm it before closing.');
          }
          await confirmWatchlistBuyOrderReadyForClose({
            overview: createdOverview,
            orderId: createdOrderId,
            expectedPrice: normalizedPrice,
            expectedRank,
            sellerMode: state.sellerMode,
          });

          await closeWfmBuyOrder(createdOrderId, boughtQuantity, state.sellerMode);
        }
      }

      await addToInventory();
      if (remaining <= 0) {
        clearLinkedBuyOrder();
      }
      settleWatchlistEntry();
      return { confirmationMessage: 'Item has been marked as bought.' };
    } catch (error) {
      throw new Error(formatHomeErrorMessage('watchlist-mark-bought', error));
    }
  },
  applyDetectedWatchlistBuys: (buys) => {
    if (!buys.length) {
      return;
    }
    const outcome = applyWatchlistBuys(get().watchlist, buys);
    if (!outcome.changed) {
      return;
    }
    const fulfilled = new Set(outcome.fulfilledIds);
    for (const item of outcome.watchlist) {
      if (fulfilled.has(item.id)) {
        noteWatchlistBoughtOut(`${item.slug}:${item.variantKey}`);
      }
    }
    // Unlink fulfilled entries first: `removeWatchlistItem` closes a linked buy order, and the
    // backend has already settled this one. Closing it again would fail or, worse, close a newer
    // order for the same item.
    const nextWatchlist = outcome.watchlist.map((item) =>
      fulfilled.has(item.id) && item.linkedBuyOrderId ? { ...item, linkedBuyOrderId: null } : item,
    );
    set((state) => {
      writePersistedWatchlistState(nextWatchlist, state.selectedWatchlistId);
      return { watchlist: nextWatchlist };
    });
    for (const id of outcome.fulfilledIds) {
      get().removeWatchlistItem(id);
    }
  },
  dismissAlert: (id) =>
    set((state) => {
      const alert = state.alerts.find((entry) => entry.id === id);
      if (!alert) {
        return state;
      }
      // Remember the dismissal so this exact item/seller/price can't re-trigger on refresh.
      const dismissedAlertKeys = new Set(state.dismissedAlertKeys);
      dismissedAlertKeys.add(watchlistAlertSignature(alert));
      return {
        alerts: state.alerts.filter((entry) => entry.id !== id),
        dismissedAlertKeys,
      };
    }),
  clearAllAlerts: () =>
    set((state) => {
      // Treat "clear all" as dismissing each — none of them should pop straight back.
      const dismissedAlertKeys = new Set(state.dismissedAlertKeys);
      for (const alert of state.alerts) {
        dismissedAlertKeys.add(watchlistAlertSignature(alert));
      }
      return { alerts: [], dismissedAlertKeys };
    }),
  markAlertNoResponse: (id) =>
    set((state) => {
      const alert = state.alerts.find((entry) => entry.id === id);
      if (!alert) {
        return state;
      }

      const ignoredUserKey = buildWatchlistUserKey(alert.username, alert.userSlug);

      return {
        alerts: state.alerts.filter((entry) => entry.id !== id),
        watchlist: (() => {
          const nextWatchlist = state.watchlist.map((item) =>
          item.id === alert.watchlistId
            ? {
                ...item,
                ignoredUserKeys: item.ignoredUserKeys.includes(ignoredUserKey)
                  ? item.ignoredUserKeys
                  : [...item.ignoredUserKeys, ignoredUserKey],
                nextScanAt: Date.now(),
                lastError: null,
              }
            : item,
          );
          writePersistedWatchlistState(nextWatchlist, state.selectedWatchlistId);
          return nextWatchlist;
        })(),
      };
    }),
  dismissSystemAlert: (id) =>
    set((state) => {
      if (id === APP_UPDATE_SYSTEM_ALERT_ID) {
        void clearPendingAppUpdate();
      }

      // Remember the dismissed stale scan so it isn't re-added/re-notified this session.
      if (id === SCANNER_STALE_SYSTEM_ALERT_ID) {
        const staleAlert = state.systemAlerts.find(
          (alert) => alert.id === SCANNER_STALE_SYSTEM_ALERT_ID,
        );
        if (staleAlert) {
          dismissedScannerStaleScans.add(staleAlert.createdAt);
        }
      }

      return {
        systemAlerts: state.systemAlerts.filter((alert) => alert.id !== id),
        worldStateSystemAlertDismissed:
          id === WORLDSTATE_SYSTEM_ALERT_ID ? true : state.worldStateSystemAlertDismissed,
      };
    }),
  clearAllSystemAlerts: () =>
    set((state) => {
      if (state.systemAlerts.some((alert) => alert.id === APP_UPDATE_SYSTEM_ALERT_ID)) {
        void clearPendingAppUpdate();
      }

      const staleAlert = state.systemAlerts.find(
        (alert) => alert.id === SCANNER_STALE_SYSTEM_ALERT_ID,
      );
      if (staleAlert) {
        dismissedScannerStaleScans.add(staleAlert.createdAt);
      }

      return {
        systemAlerts: [],
        worldStateSystemAlertDismissed:
          state.systemAlerts.some((alert) => alert.id === WORLDSTATE_SYSTEM_ALERT_ID)
            ? true
            : state.worldStateSystemAlertDismissed,
      };
    }),
  showAppUpdateAvailable: (update) =>
    set((state) => ({
      systemAlerts: upsertAppUpdateSystemAlert(state.systemAlerts, {
        version: update.version,
        currentVersion: update.currentVersion,
        notes: update.notes,
        installState: 'available',
      }),
    })),
  installAppUpdate: async () => {
    const existingAlert = get().systemAlerts.find((alert) => alert.id === APP_UPDATE_SYSTEM_ALERT_ID);
    if (!existingAlert?.updateVersion || !existingAlert.currentVersion) {
      throw new Error('No pending app update was found.');
    }

    let totalBytes: number | null = null;
    let downloadedBytes = 0;

    set((state) => ({
      systemAlerts: upsertAppUpdateSystemAlert(state.systemAlerts, {
        version: existingAlert.updateVersion ?? 'Unknown',
        currentVersion: existingAlert.currentVersion ?? 'Unknown',
        notes: existingAlert.releaseNotes ?? null,
        installState: 'downloading',
        progressPercent: 0,
      }),
    }));

    try {
      await installPendingAppUpdate((event) => {
        if (event.event === 'Started') {
          totalBytes = event.data.contentLength ?? null;
          downloadedBytes = 0;
          set((state) => ({
            systemAlerts: upsertAppUpdateSystemAlert(state.systemAlerts, {
              version: existingAlert.updateVersion ?? 'Unknown',
              currentVersion: existingAlert.currentVersion ?? 'Unknown',
              notes: existingAlert.releaseNotes ?? null,
              installState: 'downloading',
              progressPercent: 0,
            }),
          }));
          return;
        }

        if (event.event === 'Progress') {
          downloadedBytes += event.data.chunkLength;
          const progressPercent = totalBytes && totalBytes > 0
            ? Math.max(0, Math.min(100, Math.round((downloadedBytes / totalBytes) * 100)))
            : null;
          set((state) => ({
            systemAlerts: upsertAppUpdateSystemAlert(state.systemAlerts, {
              version: existingAlert.updateVersion ?? 'Unknown',
              currentVersion: existingAlert.currentVersion ?? 'Unknown',
              notes: existingAlert.releaseNotes ?? null,
              installState: 'downloading',
              progressPercent,
            }),
          }));
          return;
        }

        set((state) => ({
          systemAlerts: upsertAppUpdateSystemAlert(state.systemAlerts, {
            version: existingAlert.updateVersion ?? 'Unknown',
            currentVersion: existingAlert.currentVersion ?? 'Unknown',
            notes: existingAlert.releaseNotes ?? null,
            installState: 'installing',
            progressPercent: 100,
          }),
        }));
      });

      void clearPendingAppUpdate();
      set((state) => ({
        systemAlerts: state.systemAlerts.filter((alert) => alert.id !== APP_UPDATE_SYSTEM_ALERT_ID),
      }));
    } catch (error) {
      const errorMessage = toErrorMessage(error);
      set((state) => ({
        systemAlerts: upsertAppUpdateSystemAlert(state.systemAlerts, {
          version: existingAlert.updateVersion ?? 'Unknown',
          currentVersion: existingAlert.currentVersion ?? 'Unknown',
          notes: existingAlert.releaseNotes ?? null,
          installState: 'error',
          errorMessage,
        }),
      }));
      throw error;
    }
  },
  retryWorldStateSystemAlert: async (sourceKeys) => {
    const uniqueSourceKeys = [...new Set(sourceKeys)];

    set({ worldStateSystemAlertDismissed: false });

    await Promise.allSettled(
      uniqueSourceKeys.map(async (sourceKey) => {
        const latestState = get();

        switch (sourceKey) {
          case 'events':
            await latestState.refreshWorldStateEvents();
            break;
          case 'alerts':
            await latestState.refreshWorldStateAlerts();
            break;
          case 'sortie':
            await latestState.refreshWorldStateSortie();
            break;
          case 'arbitration':
            await latestState.refreshWorldStateArbitration();
            break;
          case 'archon-hunt':
            await latestState.refreshWorldStateArchonHunt();
            break;
          case 'fissures':
            await latestState.refreshWorldStateFissures();
            break;
          case 'market-news':
            await latestState.refreshWorldStateMarketNews();
            break;
          case 'invasions':
            await latestState.refreshWorldStateInvasions();
            break;
          case 'syndicate-missions':
            await latestState.refreshWorldStateSyndicateMissions();
            break;
          case 'void-trader':
            await latestState.refreshWorldStateVoidTrader();
            break;
        }
      }),
    );
  },
  syncScannerStaleAlert: (scanFinishedAt) =>
    set((state) => ({
      systemAlerts: upsertScannerStaleSystemAlert(state.systemAlerts, scanFinishedAt),
    })),
  refreshWatchlistItem: async (id) => {
    const currentState = get();
    const item = currentState.watchlist.find((entry) => entry.id === id);
    if (!item) {
      return { alertTriggered: false };
    }
    const refreshGeneration = beginWatchlistRefresh(id);

    try {
      const latestState = get();
      const response = await getWfmItemOrders(
        item.slug,
        item.variantKey,
        latestState.sellerMode,
        getWatchlistRequestPriority(item),
        'watchlist',
      );
      if (!isLatestWatchlistRefresh(id, refreshGeneration)) {
        return { alertTriggered: false };
      }

      const resolvedState = get();
      const latestItem = resolvedState.watchlist.find((entry) => entry.id === id);
      if (!latestItem) {
        return { alertTriggered: false };
      }

      const nextScanAt =
        Date.now() + getWatchlistPollIntervalMs(Math.max(resolvedState.watchlist.length, 1));
      const candidateOrders = response.sellOrders.map((order) => ({
        orderId: order.orderId,
        platinum: order.platinum,
        quantity: order.quantity,
        perTrade: order.perTrade,
        rank: order.rank,
        username: order.username,
        userSlug: order.userSlug,
        status: order.status,
      }));
      const preferredOrder = selectPreferredWatchlistOrder(
        candidateOrders,
        latestItem.ignoredUserKeys,
      );
      const updatedItem = applyWatchlistOrder(latestItem, preferredOrder, nextScanAt);
      const existingAlert = resolvedState.alerts.find(
        (alert) => alert.watchlistId === latestItem.id,
      );
      const builtAlert =
        preferredOrder && latestItem.targetPrice >= preferredOrder.platinum
          ? buildWatchlistAlert(latestItem, preferredOrder)
          : null;
      // Suppress an alert the user already dismissed (same item/seller/price); the watchlist item
      // itself still updates below.
      const nextAlert =
        builtAlert && get().dismissedAlertKeys.has(watchlistAlertSignature(builtAlert))
          ? null
          : builtAlert;
      const alertTriggered =
        nextAlert !== null &&
        (!existingAlert || existingAlert.orderId !== nextAlert.orderId);

      if (!isLatestWatchlistRefresh(id, refreshGeneration)) {
        return { alertTriggered: false };
      }

      set((state) => {
        if (!isLatestWatchlistRefresh(id, refreshGeneration)) {
          return state;
        }

        return {
          watchlist: state.watchlist.map((entry) =>
            entry.id === latestItem.id ? updatedItem : entry,
          ),
          alerts: nextAlert
            ? [
                nextAlert,
                ...state.alerts.filter((alert) => alert.watchlistId !== latestItem.id),
              ]
            : state.alerts.filter((alert) => alert.watchlistId !== latestItem.id),
        };
      });

      if (nextAlert && alertTriggered && isLatestWatchlistRefresh(id, refreshGeneration)) {
        void sendWatchlistFoundDiscordNotification({
          itemName: nextAlert.itemName,
          itemSlug: nextAlert.itemSlug,
          itemImagePath: nextAlert.itemImagePath,
          targetPrice: latestItem.targetPrice,
          currentPrice: nextAlert.price,
          username: nextAlert.username,
          quantity: nextAlert.quantity,
          rank: nextAlert.rank,
          orderId: nextAlert.orderId,
          createdAt: nextAlert.createdAt,
          labels: buildWatchlistDiscordLabels(nextAlert.price, latestItem.targetPrice),
        }).catch((error) => {
          console.error('[discord] failed to send watchlist notification', error);
        });
      }

      return { alertTriggered };
    } catch (error) {
      if (!isLatestWatchlistRefresh(id, refreshGeneration)) {
        return { alertTriggered: false };
      }

      const latestState = get();
      const latestItem = latestState.watchlist.find((entry) => entry.id === id);
      if (!latestItem) {
        return { alertTriggered: false };
      }

      const nextRetryCount = latestItem.retryCount + 1;
      const retryDelayMs = getWatchlistRetryDelayMs(
        nextRetryCount,
        Math.max(latestState.watchlist.length, 1),
      );

      set((state) => {
        if (!isLatestWatchlistRefresh(id, refreshGeneration)) {
          return state;
        }

        return {
          watchlist: state.watchlist.map((entry) =>
            entry.id === latestItem.id
              ? {
                  ...entry,
                  retryCount: nextRetryCount,
                  nextScanAt: Date.now() + retryDelayMs,
                  lastError: formatHomeErrorMessage('watchlist-refresh', error),
                }
              : entry,
          ),
        };
      });

      return { alertTriggered: false };
    }
  },

  ingestUnderpricedListing: (listing) => {
    const isNew = !get().underpricedListings.some((entry) => entry.orderId === listing.orderId);

    set((state) => {
      const card: UnderpricedListingCard = {
        ...listing,
        receivedAt: Date.now(),
        status: 'new',
        verifiedPrice: null,
        repricedFrom: null,
      };
      // Dedupe by order id (refresh it if the same listing re-arrives), newest first, capped.
      const without = state.underpricedListings.filter((entry) => entry.orderId !== card.orderId);
      return { underpricedListings: [card, ...without].slice(0, UNDERPRICED_LISTING_CAP) };
    });

    // Only alert the first time a given listing appears, so a re-arriving order doesn't re-notify.
    if (!isNew) {
      return;
    }

    // Respect the user's minimum-discount threshold for underpriced alerts (applies to the
    // in-app tone, desktop notification, Discord webhook, and the alert card alike).
    const notificationSettings = get().notificationSettings;
    if (listing.pctBelow < notificationSettings.underpricedMinPctBelow) {
      return;
    }

    // Surface a single, replaceable alert card in the notification bar so a ping is never
    // silent — newest listing shown, earlier ones rolled into the "N others" count.
    set({
      underpricedAlert: {
        listing: {
          ...listing,
          receivedAt: Date.now(),
          status: 'new',
          verifiedPrice: null,
          repricedFrom: null,
        },
      },
    });

    const title = tActive('sys.underpricedListingTitle');
    const body = tActive('sys.underpricedListingBody', {
      itemName: listing.itemName,
      listedPrice: String(listing.listedPrice),
      pctBelow: String(Math.round(listing.pctBelow)),
      recommendedPrice: String(listing.recommendedPrice),
      username: listing.username,
    });
    fireAlertNotification(notificationSettings, 'underpricedListing', title, body);
    void sendUnderpricedListingDiscordNotification({
      itemName: listing.itemName,
      itemSlug: listing.slug,
      listedPrice: listing.listedPrice,
      recommendedPrice: listing.recommendedPrice,
      pctBelow: listing.pctBelow,
      username: listing.username,
      rank: listing.rank,
      orderId: listing.orderId,
      labels: buildUnderpricedDiscordLabels(
        listing.listedPrice,
        listing.recommendedPrice,
        Math.round(listing.pctBelow),
      ),
    }).catch((error) => {
      console.error('[discord] failed to send underpriced listing notification', error);
    });
  },
  updateUnderpricedListing: (orderId, patch) =>
    set((state) => ({
      underpricedListings: state.underpricedListings.map((entry) =>
        entry.orderId === orderId ? { ...entry, ...patch } : entry,
      ),
    })),
  removeUnderpricedListing: (orderId) =>
    set((state) => ({
      underpricedListings: state.underpricedListings.filter((entry) => entry.orderId !== orderId),
      // Drop the alert card when it's showing the listing that just went away.
      ...(state.underpricedAlert?.listing.orderId === orderId ? { underpricedAlert: null } : {}),
    })),
  dismissUnderpricedAlert: () => set({ underpricedAlert: null }),
  pruneExpiredUnderpricedListings: () =>
    set((state) => {
      const cutoff = Date.now() - UNDERPRICED_LISTING_TTL_MS;
      const next = state.underpricedListings.filter((entry) => entry.receivedAt > cutoff);
      // The alert card mirrors a live listing — once that listing expires the card is stale and
      // must go too, otherwise it advertises an offer that no longer exists.
      const alertExpired =
        state.underpricedAlert !== null && state.underpricedAlert.listing.receivedAt <= cutoff;
      if (next.length === state.underpricedListings.length && !alertExpired) {
        return state;
      }
      return {
        underpricedListings: next,
        ...(alertExpired ? { underpricedAlert: null } : {}),
      };
    }),

  loadCachedOpportunities: async () => {
    // Instant paint from the persisted board; only fills in if we don't already have fresher data.
    try {
      const cached = await getCachedOpportunities();
      set((state) => {
        if (state.opportunitiesLoadedAt !== null || cached.length === 0) {
          return state;
        }
        const pinnedOpportunities = mergePinSnapshots(state.pinnedOpportunities, cached);
        if (pinnedOpportunities !== state.pinnedOpportunities) {
          savePinnedOpportunities(pinnedOpportunities);
        }
        return { opportunities: cached, pinnedOpportunities };
      });
    } catch {
      // Best-effort; the live refresh is the source of truth.
    }
  },

  requestTradeListing: (req) => {
    get().setTradesSubTab('orders');
    set({ pendingTradeListing: req, activePage: 'trades', navigationBack: null });
  },
  clearPendingTradeListing: () => set({ pendingTradeListing: null }),
  loadRelicDropIndex: async () => {
    if (!isTauriRuntime() || get().relicDropSlugs.size > 0) {
      return;
    }
    try {
      const state = await getArbitrageScannerState();
      const slugs = new Set<string>();
      const prices = new Map<string, number>();
      for (const relic of state.latestScan?.relicRoiResults ?? []) {
        for (const drop of relic.drops) {
          if (drop.slug) {
            slugs.add(drop.slug);
            if (drop.recommendedExitPrice !== null) {
              prices.set(drop.slug, drop.recommendedExitPrice);
            }
          }
        }
      }
      // Sets aren't relic drops, but their exit price is just as useful in the menu.
      for (const set_ of state.latestScan?.results ?? []) {
        if (set_.recommendedSetExitPrice !== null) {
          prices.set(set_.slug, set_.recommendedSetExitPrice);
        }
      }
      if (slugs.size > 0 || prices.size > 0) {
        set({ relicDropSlugs: slugs, itemExitPrices: prices });
      }
    } catch (error) {
      // Best-effort: without the index the menu just omits the drop-details entry.
      console.error('[items] failed to build relic drop index', error);
    }
  },
  openFarmNow: (search) =>
    set({
      activePage: 'inventory',
      inventorySubTab: 'farm-now',
      farmNowSearch: search ?? '',
      navigationBack: null,
    }),

  startFarmingSession: (session) => {
    const next: FarmingSession = { ...session, startedAt: new Date().toISOString(), runs: [] };
    writePersistedFarmingSession(next);
    // Clearing the pending flag here is what hands the panel over from skeleton to real session.
    set({ farmingSession: next, farmingPanelExpanded: true, farmingSessionLoading: null });
  },
  startFarmingForItem: async (slug, name) => {
    if (!isTauriRuntime()) {
      return;
    }
    // Paint the panel now; the cycle fills in when the scan + inventory resolve.
    set({ farmingSessionLoading: { label: name }, farmingPanelExpanded: true });
    try {
      const [scanState, ownedRelics] = await Promise.all([
        getArbitrageScannerState(),
        getOwnedRelicInventoryCache().then((cache) => cache.entries).catch(() => []),
      ]);
      const ownedByKey = new Map(
        ownedRelics.map((relic) => [`${relic.tier}:${relic.code}`, relic]),
      );
      const candidates = (scanState.latestScan?.relicRoiResults ?? [])
        .filter((relic) => relic.drops.some((drop) => drop.slug === slug))
        .map((relic) => {
          const parsed = parseRelicTierCode(relic.name);
          return buildFarmingRelic(
            relic,
            parsed ? ownedByKey.get(`${parsed.tier}:${parsed.code}`) : undefined,
            parsed?.tier ?? '',
            parsed?.code ?? '',
            { targetDropSlug: slug },
          );
        })
        // Only relics you actually hold are runnable right now.
        .filter((relic) => relic.ownedCount > 0);

      if (candidates.length === 0) {
        set({ farmingSessionLoading: null });
        get().pushToast(tActive('farm.noRelicsForItem'), 'error');
        return;
      }
      // Best real odds first — a single Radiant can beat eight Intacts.
      get().startFarmingSession({
        cycle: rankByTargetOdds(candidates),
        activeIndex: 0,
        targetDropSlug: slug,
        targetDropName: name,
      });
    } catch (error) {
      console.error('[farming] failed to start item-targeted session', error);
      set({ farmingSessionLoading: null });
      get().pushToast(tActive('farm.noRelicsForItem'), 'error');
    }
  },
  cycleFarmingRelic: (delta) => {
    const session = get().farmingSession;
    if (!session || session.cycle.length < 2) {
      return;
    }
    const count = session.cycle.length;
    const activeIndex = (((session.activeIndex + delta) % count) + count) % count;
    const next: FarmingSession = { ...session, activeIndex };
    writePersistedFarmingSession(next);
    set({ farmingSession: next });
  },
  stopFarmingSession: () => {
    writePersistedFarmingSession(null);
    // Must clear the pending flag too — otherwise the panel falls back to its loading skeleton
    // and spins forever, since no request is in flight to ever resolve it.
    set({ farmingSession: null, farmingPanelExpanded: true, farmingSessionLoading: null });
  },
  setFarmingPanelExpanded: (expanded) => set({ farmingPanelExpanded: expanded }),

  logFarmingDrop: async (drop) => {
    const session = get().farmingSession;
    if (!session) {
      return;
    }
    // Record the run first so the counter and odds respond instantly; the inventory write is
    // what can fail, and it's reverted below if it does.
    const activeRelic = session.cycle[session.activeIndex];
    const run: FarmingSessionRun = {
      relicSlug: activeRelic?.relicSlug ?? '',
      dropSlug: drop.slug,
      dropName: drop.name,
      isFiller: drop.isFiller,
      at: new Date().toISOString(),
    };
    const nextRuns = [...session.runs, run];
    // Local-only depletion: once you've logged as many runs as you own copies, that relic is
    // spent for this session and we move to the next one that still has copies left. This never
    // touches the relic cache — AlecaFrame stays the source of truth for real inventory.
    const runsFor = (slug: string) => nextRuns.filter((entry) => entry.relicSlug === slug).length;
    let activeIndex = session.activeIndex;
    if (activeRelic && runsFor(activeRelic.relicSlug) >= activeRelic.ownedCount) {
      const count = session.cycle.length;
      for (let step = 1; step <= count; step += 1) {
        const candidateIndex = (session.activeIndex + step) % count;
        const candidate = session.cycle[candidateIndex];
        if (candidate && runsFor(candidate.relicSlug) < candidate.ownedCount) {
          activeIndex = candidateIndex;
          break;
        }
      }
    }
    const withRun: FarmingSession = { ...session, runs: nextRuns, activeIndex };
    writePersistedFarmingSession(withRun);
    set({ farmingSession: withRun });

    if (drop.isFiller || !isTauriRuntime()) {
      return;
    }

    try {
      // Read-then-set: the command takes an absolute quantity, and the Inventory tab can be
      // editing the same rows, so we always increment from the stored value.
      const owned = await getSetCompletionOwnedItems();
      const current = owned.find((item) => item.slug === drop.slug)?.quantity ?? 0;
      await setSetCompletionOwnedItemQuantity({
        itemKey: drop.itemKey,
        slug: drop.slug,
        name: drop.name,
        imagePath: drop.imagePath,
        quantity: current + 1,
      });
      get().pushToast(tActive('farm.loggedDrop', { item: drop.name }), 'success');
    } catch (error) {
      console.error('[farming] failed to add drop to inventory', error);
      // Roll the run back so the log never claims an inventory change that didn't happen.
      const rolledBack: FarmingSession = { ...withRun, runs: withRun.runs.slice(0, -1) };
      writePersistedFarmingSession(rolledBack);
      set({ farmingSession: rolledBack });
      get().pushToast(tActive('farm.logFailed', { item: drop.name }), 'error');
    }
  },

  undoLastFarmingRun: async () => {
    const session = get().farmingSession;
    const last = session?.runs[session.runs.length - 1];
    if (!session || !last) {
      return;
    }
    const reverted: FarmingSession = { ...session, runs: session.runs.slice(0, -1) };
    writePersistedFarmingSession(reverted);
    set({ farmingSession: reverted });

    if (last.isFiller || !isTauriRuntime()) {
      return;
    }
    try {
      const owned = await getSetCompletionOwnedItems();
      const entry = owned.find((item) => item.slug === last.dropSlug);
      if (entry && entry.quantity > 0) {
        await setSetCompletionOwnedItemQuantity({
          itemKey: entry.itemKey,
          slug: entry.slug,
          name: entry.name,
          imagePath: entry.imagePath,
          quantity: entry.quantity - 1,
        });
      }
    } catch (error) {
      console.error('[farming] failed to undo drop from inventory', error);
    }
  },
  openItemAnalysis: async (target) => {
    await get().openItemInQuickView(target, 'market');
    set({ navigationBack: null });
    void get().loadSelectedMarketAnalysis({ force: false });
  },

  // Reads the local SQLite relic cache once per session (cheap, no network). Subsequent navigation
  // reuses the in-memory store, so switching tabs never wipes the relics or refetches.
  loadOwnedRelicsCache: async () => {
    if (get().ownedRelicsCacheLoaded || get().ownedRelicsLoading) {
      return;
    }
    set({ ownedRelicsLoading: true });
    try {
      const cache = await getOwnedRelicInventoryCache();
      set({
        ownedRelics: cache.entries,
        ownedRelicsUpdatedAt: cache.updatedAt,
        ownedRelicsCacheLoaded: true,
        ownedRelicsLoading: false,
      });
    } catch (error) {
      set({
        ownedRelicsLoading: false,
        ownedRelicsError: error instanceof Error ? error.message : 'Could not load relics.',
      });
    }
  },

  // Refreshes from AlecaFrame and re-caches. Cooldown-gated (3 min) unless forced, so reopening the
  // Opportunities tab can't hammer AlecaFrame. On failure the cached relics stay on screen.
  refreshOwnedRelics: async (force = false) => {
    const state = get();
    if (state.ownedRelicsRefreshing) {
      return;
    }
    if (
      !force &&
      state.ownedRelicsLastRefreshAt !== null &&
      Date.now() - state.ownedRelicsLastRefreshAt < OWNED_RELICS_REFRESH_COOLDOWN_MS
    ) {
      return;
    }
    // Stamp the attempt up front so a hang/timeout still counts toward the cooldown.
    set({ ownedRelicsRefreshing: true, ownedRelicsLastRefreshAt: Date.now() });
    try {
      const cache = await refreshOwnedRelicInventory();
      set({
        ownedRelics: cache.entries,
        ownedRelicsUpdatedAt: cache.updatedAt,
        ownedRelicsCacheLoaded: true,
        ownedRelicsRefreshing: false,
        ownedRelicsError: null,
      });
    } catch (error) {
      set({
        ownedRelicsRefreshing: false,
        ownedRelicsError: error instanceof Error ? error.message : 'Could not refresh relics.',
      });
    }
  },

  refreshOpportunities: async () => {
    set({ opportunitiesLoading: true, opportunitiesError: null });
    try {
      const opportunities = await getOpportunities();
      set((state) => {
        const pinnedOpportunities = mergePinSnapshots(state.pinnedOpportunities, opportunities);
        if (pinnedOpportunities !== state.pinnedOpportunities) {
          savePinnedOpportunities(pinnedOpportunities);
        }
        return {
          opportunities,
          opportunitiesLoading: false,
          opportunitiesLoadedAt: Date.now(),
          pinnedOpportunities,
        };
      });
    } catch (error) {
      set({
        opportunitiesLoading: false,
        opportunitiesError:
          error instanceof Error ? error.message : 'Could not load opportunities.',
      });
    }
  },

  pinOpportunity: (opportunity) =>
    set((state) => {
      const pinnedOpportunities = {
        ...state.pinnedOpportunities,
        [opportunity.subjectKey]: opportunity,
      };
      savePinnedOpportunities(pinnedOpportunities);
      return { pinnedOpportunities };
    }),
  unpinOpportunity: (subjectKey) =>
    set((state) => {
      if (!(subjectKey in state.pinnedOpportunities)) {
        return state;
      }
      const pinnedOpportunities = { ...state.pinnedOpportunities };
      delete pinnedOpportunities[subjectKey];
      savePinnedOpportunities(pinnedOpportunities);
      return { pinnedOpportunities };
    }),
  dismissOpportunity: (subjectKey) =>
    set((state) => {
      const dismissedOpportunityKeys = new Set(state.dismissedOpportunityKeys);
      dismissedOpportunityKeys.add(subjectKey);
      // Dismissing also drops it from "accepted" if it was pinned.
      if (subjectKey in state.pinnedOpportunities) {
        const pinnedOpportunities = { ...state.pinnedOpportunities };
        delete pinnedOpportunities[subjectKey];
        savePinnedOpportunities(pinnedOpportunities);
        return { dismissedOpportunityKeys, pinnedOpportunities };
      }
      return { dismissedOpportunityKeys };
    }),
  restoreDismissedOpportunities: () => set({ dismissedOpportunityKeys: new Set<string>() }),

  ingestRealtimeWatchlistOrder: (order) => {
    const item = get().watchlist.find((entry) => entry.id === order.watchlistId);
    if (!item) {
      return false;
    }

    const realtimeOrder: WfmTopSellOrder = {
      orderId: order.orderId,
      platinum: order.platinum,
      quantity: order.quantity,
      perTrade: 1,
      rank: order.rank,
      username: order.username,
      userSlug: order.userSlug,
      status: null,
    };

    // The backend already filtered to a visible sell ≤ target from an acceptable seller.
    // Dedupe against the per-item alert: only raise/replace when there's no current alert
    // or this order is genuinely cheaper, so a flurry of pricier posts can't spam alerts.
    const existingAlert = get().alerts.find((alert) => alert.watchlistId === item.id);
    if (existingAlert && existingAlert.price <= order.platinum) {
      return false;
    }

    const nextAlert = buildWatchlistAlert(item, realtimeOrder);
    // The user already dismissed this exact item/seller/price — don't pop it back up.
    if (get().dismissedAlertKeys.has(watchlistAlertSignature(nextAlert))) {
      return false;
    }
    const isNewAlert = !existingAlert || existingAlert.orderId !== nextAlert.orderId;

    set((state) => {
      const target = state.watchlist.find((entry) => entry.id === item.id);
      if (!target) {
        return state;
      }
      // Reflect the live cheapest on the item only when it actually beats what we show.
      const shouldUpdateItem =
        target.currentPrice === null || order.platinum < target.currentPrice;
      const updatedItem = shouldUpdateItem
        ? applyWatchlistOrder(target, realtimeOrder, target.nextScanAt)
        : target;

      return {
        watchlist: state.watchlist.map((entry) =>
          entry.id === item.id ? updatedItem : entry,
        ),
        alerts: [
          nextAlert,
          ...state.alerts.filter((alert) => alert.watchlistId !== item.id),
        ],
      };
    });

    if (isNewAlert) {
      void sendWatchlistFoundDiscordNotification({
        itemName: nextAlert.itemName,
        itemSlug: nextAlert.itemSlug,
        itemImagePath: nextAlert.itemImagePath,
        targetPrice: item.targetPrice,
        currentPrice: nextAlert.price,
        username: nextAlert.username,
        quantity: nextAlert.quantity,
        rank: nextAlert.rank,
        orderId: nextAlert.orderId,
        createdAt: nextAlert.createdAt,
        labels: buildWatchlistDiscordLabels(nextAlert.price, item.targetPrice),
      }).catch((error) => {
        console.error('[discord] failed to send realtime watchlist notification', error);
      });
    }

    return isNewAlert;
  },

  quickView: {
    selectedItem: null,
    sellOrders: [],
    sparklinePoints: [],
    sparklineLoading: false,
    apiVersion: null,
    loading: false,
    errorMessage: null,
  },
  marketVariants: [],
  marketVariantsLoading: false,
  marketVariantsError: null,
  selectedMarketVariantKey: null,
  selectedMarketVariantLabel: null,
  searchTrackingSource: null,
  selectedMarketAnalysis: null,
  selectedMarketAnalysisLoading: false,
  selectedMarketAnalysisFromCache: false,
  selectedMarketAnalysisError: null,
  marketAnalysisCache: {},
  loadQuickViewItem: async (item) => {
    const requestId = ++quickViewRequestSequence;
    const state = get();
    const sellerMode = state.sellerMode;

    set({
      quickView: {
        selectedItem: item,
        sellOrders: [],
        sparklinePoints: [],
        sparklineLoading: false,
        apiVersion: null,
        loading: true,
        errorMessage: null,
      },
      marketVariants: [],
      marketVariantsLoading: true,
      marketVariantsError: null,
      selectedMarketVariantKey: null,
      selectedMarketVariantLabel: null,
      selectedMarketAnalysis: null,
      selectedMarketAnalysisLoading: false,
      selectedMarketAnalysisError: null,
    });

    try {
      if (!item.wfmId) {
        throw new Error('Item is missing a WFM id.');
      }
      const itemKey = item.wfmId;
      const variants = await getItemVariantsForMarket(itemKey, item.slug);
      const defaultVariantKey =
        variants.find((variant) => variant.isDefault)?.key
        ?? variants[0]?.key
        ?? 'base';
      const resolvedQuickView = await loadQuickViewOrdersForBestVariant(item, variants, sellerMode);
      if (requestId !== quickViewRequestSequence) {
        return;
      }

      const nextSelectedVariantKey = resolvedQuickView.variantKey ?? defaultVariantKey;
      // A rank variant is always labelled the localized way, as tracking registration used to
      // report it; the base market keeps the label the orders lookup returned.
      const nextSelectedVariantLabel = nextSelectedVariantKey.startsWith('rank:')
        ? tActive('watchlist.rankLabel', { n: nextSelectedVariantKey.slice(5) })
        : nextSelectedVariantKey === 'base'
          ? (resolvedQuickView.variantLabel
            ?? variants.find((variant) => variant.key === nextSelectedVariantKey)?.label
            ?? 'Base Market')
          : 'Base Market';

      set({
        quickView: {
          selectedItem: item,
          sellOrders: resolvedQuickView.sellOrders,
          sparklinePoints: [],
          sparklineLoading: true,
          apiVersion: resolvedQuickView.apiVersion,
          loading: false,
          errorMessage: null,
        },
        marketVariants: variants,
        marketVariantsLoading: false,
        marketVariantsError: null,
        selectedMarketVariantKey: nextSelectedVariantKey,
        selectedMarketVariantLabel: nextSelectedVariantLabel,
        selectedMarketAnalysis:
          state.marketAnalysisCache[
            buildMarketAnalysisCacheKey(item.itemId, nextSelectedVariantKey, sellerMode)
          ] ?? null,
        selectedMarketAnalysisLoading: false,
        selectedMarketAnalysisError: null,
      });

      syncSearchTrackingInBackground(
        item,
        nextSelectedVariantKey,
        sellerMode,
        () => requestId === quickViewRequestSequence,
      );

      // Wave 1 for the sparkline: SQLite only. It was waiting on a **full live analytics build**
      // — a snapshot capture over the network plus the whole chart assembly — to draw twenty-four
      // `lowestSell` values, which is why the Quick View chart lagged the rest of the panel.
      //
      // Dropped once the live build below has answered, so it can never overwrite fresher points.
      void getItemAnalyticsCached(
        itemKey,
        item.slug,
        nextSelectedVariantKey,
        sellerMode,
        '48h',
        '1h',
      )
        .then((cachedAnalytics) => {
          const currentState = get();
          if (
            requestId !== quickViewRequestSequence
            || !currentState.quickView.sparklineLoading
          ) {
            return;
          }
          set({
            quickView: {
              ...currentState.quickView,
              sparklinePoints: extractQuickViewSparklinePoints(cachedAnalytics.chartPoints),
            },
          });
        })
        // A cache miss is the normal state for an item never opened. Not an error.
        .catch(() => undefined);

      void getItemAnalytics(
        itemKey,
        item.slug,
        nextSelectedVariantKey,
        sellerMode,
        '48h',
        '1h',
      )
        .then((analytics) => {
          if (requestId !== quickViewRequestSequence) {
            return;
          }
          set((currentState) => ({
            quickView: {
              ...currentState.quickView,
              sparklinePoints: extractQuickViewSparklinePoints(analytics.chartPoints),
              sparklineLoading: false,
            },
          }));
        })
        .catch(() => {
          if (requestId !== quickViewRequestSequence) {
            return;
          }
          set((currentState) => ({
            quickView: {
              ...currentState.quickView,
              sparklinePoints: [],
              sparklineLoading: false,
            },
          }));
        });
    } catch (error) {
      if (requestId !== quickViewRequestSequence) {
        return;
      }

      const friendlyMessage = formatHomeErrorMessage('dashboard-quick-view-load', error);
      const marketFriendlyMessage = formatMarketErrorMessage('market-variant-load', error);
      set({
        quickView: {
          selectedItem: item,
          sellOrders: [],
          sparklinePoints: [],
          sparklineLoading: false,
          apiVersion: null,
          loading: false,
          errorMessage: friendlyMessage,
        },
        marketVariants: [],
        marketVariantsLoading: false,
        marketVariantsError: marketFriendlyMessage,
        selectedMarketVariantKey: null,
        selectedMarketVariantLabel: null,
        selectedMarketAnalysis: null,
        selectedMarketAnalysisLoading: false,
        selectedMarketAnalysisError: null,
      });
    }
  },
  setSelectedMarketVariantKey: async (variantKey) => {
    const requestId = ++quickViewRequestSequence;
    const state = get();
    const selectedItem = state.quickView.selectedItem;
    const sellerMode = state.sellerMode;

    if (!selectedItem) {
      set({
        selectedMarketVariantKey: null,
        selectedMarketVariantLabel: null,
        searchTrackingSource: null,
        selectedMarketAnalysis: null,
        selectedMarketAnalysisLoading: false,
        selectedMarketAnalysisError: null,
      });
      return;
    }

    set({
      selectedMarketVariantKey: variantKey,
      selectedMarketVariantLabel:
        state.marketVariants.find((entry) => entry.key === variantKey)?.label ?? null,
      selectedMarketAnalysis:
        variantKey
          ? state.marketAnalysisCache[
              buildMarketAnalysisCacheKey(selectedItem.itemId, variantKey, sellerMode)
            ] ?? null
          : null,
      selectedMarketAnalysisLoading: false,
      selectedMarketAnalysisError: null,
      quickView: {
        ...state.quickView,
        sparklinePoints: [],
        sparklineLoading: false,
        loading: true,
        errorMessage: null,
      },
    });

    try {
      const response = await loadQuickViewOrdersForSelection(selectedItem, variantKey, sellerMode);
      if (requestId !== quickViewRequestSequence) {
        return;
      }
      set((currentState) => ({
        selectedMarketVariantKey: variantKey,
        selectedMarketVariantLabel:
          currentState.marketVariants.find((entry) => entry.key === variantKey)?.label ?? null,
        selectedMarketAnalysis:
          variantKey
            ? currentState.marketAnalysisCache[
                buildMarketAnalysisCacheKey(selectedItem.itemId, variantKey, sellerMode)
              ] ?? null
            : null,
        selectedMarketAnalysisLoading: false,
        selectedMarketAnalysisError: null,
        quickView: {
          ...currentState.quickView,
          selectedItem,
          sellOrders: response.sellOrders,
          sparklinePoints: [],
          sparklineLoading: true,
          apiVersion: response.apiVersion,
          loading: false,
          errorMessage: null,
        },
      }));

      // Off the paint path — see `syncSearchTrackingInBackground`.
      syncSearchTrackingInBackground(
        selectedItem,
        variantKey,
        sellerMode,
        () => requestId === quickViewRequestSequence,
      );

      if (selectedItem.wfmId) {
        void getItemAnalytics(
          selectedItem.wfmId,
          selectedItem.slug,
          variantKey,
          sellerMode,
          '48h',
          '1h',
        )
          .then((analytics) => {
            if (requestId !== quickViewRequestSequence) {
              return;
            }
            set((currentState) => ({
              quickView: {
                ...currentState.quickView,
                sparklinePoints: extractQuickViewSparklinePoints(analytics.chartPoints),
                sparklineLoading: false,
              },
            }));
          })
          .catch(() => {
            if (requestId !== quickViewRequestSequence) {
              return;
            }
            set((currentState) => ({
              quickView: {
                ...currentState.quickView,
                sparklinePoints: [],
                sparklineLoading: false,
              },
            }));
          });
      }
    } catch (error) {
      const friendlyMessage = formatHomeErrorMessage('dashboard-quick-view-load', error);
      const marketFriendlyMessage = formatMarketErrorMessage('market-variant-load', error);
      set((currentState) => ({
        selectedMarketAnalysisLoading: false,
        selectedMarketAnalysisError: marketFriendlyMessage,
        quickView: {
          ...currentState.quickView,
          sparklinePoints: [],
          sparklineLoading: false,
          loading: false,
          errorMessage: friendlyMessage,
        },
      }));
    }
  },
  loadSelectedMarketAnalysis: async (options) => {
    const state = get();
    const selectedItem = state.quickView.selectedItem;
    const selectedVariantKey = state.selectedMarketVariantKey;
    const sellerMode = state.sellerMode;
    const force = options?.force ?? false;

    if (!selectedItem || !selectedVariantKey || !selectedItem.wfmId) {
      set({
        selectedMarketAnalysis: null,
        selectedMarketAnalysisLoading: false,
        selectedMarketAnalysisFromCache: false,
        selectedMarketAnalysisError: null,
      });
      return null;
    }
    const itemKey = selectedItem.wfmId;

    const cacheKey = buildMarketAnalysisCacheKey(selectedItem.itemId, selectedVariantKey, sellerMode);
    const cached = state.marketAnalysisCache[cacheKey] ?? null;

    if (cached && !force) {
      set({
        selectedMarketAnalysis: cached,
        selectedMarketAnalysisLoading: false,
        // This cache holds *live* results from an earlier load, so the pre-network marker must
        // clear. Without it a flag left true by an abandoned two-wave load would follow the user
        // to the next item and mark live numbers as cached.
        selectedMarketAnalysisFromCache: false,
        selectedMarketAnalysisError: null,
      });
      return cached;
    }

    if (!force) {
      const existingPromise = marketAnalysisLoadPromises.get(cacheKey);
      if (existingPromise) {
        set({
          selectedMarketAnalysis: cached,
          selectedMarketAnalysisLoading: true,
          selectedMarketAnalysisFromCache: false,
          selectedMarketAnalysisError: null,
        });
        return existingPromise;
      }
    }

    const requestId = ++marketAnalysisRequestSequence;
    set({
      selectedMarketAnalysis: cached,
      selectedMarketAnalysisLoading: true,
      selectedMarketAnalysisFromCache: false,
      selectedMarketAnalysisError: null,
    });

    let loadPromise: Promise<ItemAnalysisResponse | null> | null = null;
    loadPromise = (async () => {
      // Paint from the cache-only build first. It does no WFM calls, so it answers in
      // milliseconds, while the live build below waits on up to three rate-limited requests.
      // Deliberately not awaited — it is a head start, never a dependency.
      // Both waves are timed from the same origin, so the log shows which one actually landed
      // first — the reported symptom is that the *live* result arrives before the "head start".
      const waveStartedAt = performance.now();
      void timedInvoke('analysis:cached', () =>
        getItemAnalysisCached(itemKey, selectedItem.slug, selectedVariantKey, sellerMode),
      )
        .then((cachedAnalysis) => {
          perfMark('wave1:cached-landed', performance.now() - waveStartedAt);
          set((currentState) => {
            // Drop it if the selection moved on, if this request was superseded, or if the live
            // result already landed — cached data must never overwrite fresher data.
            const stillCurrent =
              requestId === marketAnalysisRequestSequence
              && currentState.quickView.selectedItem?.itemId === selectedItem.itemId
              && currentState.selectedMarketVariantKey === selectedVariantKey;
            if (!stillCurrent || !currentState.selectedMarketAnalysisLoading) {
              return {};
            }
            return {
              selectedMarketAnalysis: cachedAnalysis,
              selectedMarketAnalysisFromCache: true,
            };
          });
        })
        // A cache miss is the normal state for an item that has never been opened. Not an error.
        .catch(() => undefined);

      try {
        const analysis = await timedInvoke('analysis:live', () =>
          // An explicit Refresh forces a real statistics fetch; an ordinary load reuses a recent
          // one rather than spending a rate-limited request on an unchanged hourly aggregate.
          getItemAnalysis(itemKey, selectedItem.slug, selectedVariantKey, sellerMode, force),
        );
        perfMark('wave2:live-landed', performance.now() - waveStartedAt);
        if (requestId === marketAnalysisRequestSequence) {
          set((currentState) => {
            const nextCache = {
              ...currentState.marketAnalysisCache,
              [cacheKey]: analysis,
            };
            return {
              marketAnalysisCache: nextCache,
              selectedMarketAnalysis:
                currentState.quickView.selectedItem?.itemId === selectedItem.itemId
                && currentState.selectedMarketVariantKey === selectedVariantKey
                  ? analysis
                  : currentState.selectedMarketAnalysis,
              selectedMarketAnalysisLoading: false,
              selectedMarketAnalysisFromCache: false,
              selectedMarketAnalysisError: null,
            };
          });
        }
        return analysis;
      } catch (error) {
        if (requestId === marketAnalysisRequestSequence) {
          const friendlyMessage = formatMarketErrorMessage(
            force ? 'market-analysis-refresh' : 'market-analysis-load',
            error,
          );
          set((currentState) => ({
            selectedMarketAnalysis: currentState.marketAnalysisCache[cacheKey] ?? currentState.selectedMarketAnalysis,
            selectedMarketAnalysisLoading: false,
            selectedMarketAnalysisError: friendlyMessage,
          }));
        }
        throw error;
      } finally {
        if (loadPromise && marketAnalysisLoadPromises.get(cacheKey) === loadPromise) {
          marketAnalysisLoadPromises.delete(cacheKey);
        }
      }
    })();

    marketAnalysisLoadPromises.set(cacheKey, loadPromise);
    return loadPromise;
  },

  tradeAccount: null,
  tradeAccountLoading: false,
  tradeAccountError: null,
  tradeAccountRetryAt: null,
  syncWatchlistTradeOverview: async (overview) => {
    const currentState = get();
    const reconciled = reconcileWatchlistWithTradeBuyOrders({
      watchlist: currentState.watchlist,
      selectedWatchlistId: currentState.selectedWatchlistId,
      buyOrders: overview.buyOrders,
    });

    const finalWatchlist = reconciled.watchlist;
    const finalSelectedWatchlistId = reconciled.selectedWatchlistId;
    const finalOverview = overview;

    const watchlistChanged =
      !isSameWatchlistSequence(finalWatchlist, currentState.watchlist)
      || finalSelectedWatchlistId !== currentState.selectedWatchlistId;

    if (watchlistChanged) {
      writePersistedWatchlistState(finalWatchlist, finalSelectedWatchlistId);
      set({
        watchlist: finalWatchlist,
        selectedWatchlistId: finalSelectedWatchlistId,
      });
    }

    return finalOverview;
  },
  loadTradeAccount: async () => {
    if (tradeAccountLoadPromise) {
      return tradeAccountLoadPromise;
    }

    const loadPromise = (async () => {
      set({ tradeAccountLoading: true, tradeAccountError: null, tradeAccountRetryAt: null });

      try {
        const sessionState = await tryAutoSignInWfmTradeAccount();
        let nextWatchlist = get().watchlist;
        let nextSelectedWatchlistId = get().selectedWatchlistId;

        if (sessionState.account) {
          try {
            const overview = await getWfmTradeOverview(get().sellerMode);
            const reconciled = reconcileWatchlistWithTradeBuyOrders({
              watchlist: nextWatchlist,
              selectedWatchlistId: nextSelectedWatchlistId,
              buyOrders: overview.buyOrders,
            });
            nextWatchlist = reconciled.watchlist;
            nextSelectedWatchlistId = reconciled.selectedWatchlistId;
            writePersistedWatchlistState(nextWatchlist, nextSelectedWatchlistId);
          } catch (error) {
            console.error('[watchlist] failed to hydrate from active buy orders', error);
          }
        }

        set({
          tradeAccount: sessionState.account,
          watchlist: nextWatchlist,
          selectedWatchlistId: nextSelectedWatchlistId,
          tradeAccountLoading: false,
          tradeAccountError: null,
        });
      } catch (error) {
        set({
          tradeAccount: null,
          tradeAccountLoading: false,
          ...signInFailureState(error),
        });
      } finally {
        tradeAccountLoadPromise = null;
      }
    })();

    tradeAccountLoadPromise = loadPromise;
    return loadPromise;
  },
  signInTradeAccount: async (input) => {
    set({ tradeAccountLoading: true, tradeAccountError: null, tradeAccountRetryAt: null });

    try {
      const sessionState = await signInWfmTradeAccount(input);
      let nextWatchlist = get().watchlist;
      let nextSelectedWatchlistId = get().selectedWatchlistId;

      if (sessionState.account) {
        try {
          const overview = await getWfmTradeOverview(get().sellerMode);
          const reconciled = reconcileWatchlistWithTradeBuyOrders({
            watchlist: nextWatchlist,
            selectedWatchlistId: nextSelectedWatchlistId,
            buyOrders: overview.buyOrders,
          });
          nextWatchlist = reconciled.watchlist;
          nextSelectedWatchlistId = reconciled.selectedWatchlistId;
          writePersistedWatchlistState(nextWatchlist, nextSelectedWatchlistId);
        } catch (error) {
          console.error('[watchlist] failed to hydrate from active buy orders', error);
        }
      }

      set({
        tradeAccount: sessionState.account,
        watchlist: nextWatchlist,
        selectedWatchlistId: nextSelectedWatchlistId,
        tradeAccountLoading: false,
        tradeAccountError: null,
        activePage: 'trades',
        tradesSubTab: 'orders',
      });
    } catch (error) {
      set({
        tradeAccountLoading: false,
        ...signInFailureState(error),
      });
      throw error;
    }
  },
  signOutTradeAccount: async () => {
    set({ tradeAccountLoading: true, tradeAccountError: null });

    try {
      await signOutWfmTradeAccount();
      set({
        tradeAccount: null,
        tradeAccountLoading: false,
        tradeAccountError: null,
      });
    } catch (error) {
      set({
        tradeAccountLoading: false,
        tradeAccountError: toErrorMessage(error),
      });
      throw error;
    }
  },
  setTradeAccountStatus: async (status) => {
    set({ tradeAccountLoading: true, tradeAccountError: null });

    try {
      const sessionState = await setWfmTradeStatus(status);
      set({
        tradeAccount: sessionState.account,
        tradeAccountLoading: false,
        tradeAccountError: null,
      });
    } catch (error) {
      set({
        tradeAccountLoading: false,
        tradeAccountError: toErrorMessage(error),
      });
      throw error;
    }
  },
  autoScanEnabled: loadAutoScanEnabled(),
  setAutoScanEnabled: (enabled) => {
    saveAutoScanEnabled(enabled);
    set({ autoScanEnabled: enabled });
  },
  autoWatchlistBuyOrdersEnabled: true,
  setAutoWatchlistBuyOrdersEnabled: (enabled) => {
    set({ autoWatchlistBuyOrdersEnabled: enabled });
    if (!enabled) {
      return;
    }

    const state = get();
    if (!state.tradeAccount) {
      return;
    }

    void getWfmTradeOverview(state.sellerMode)
      .then((overview) => get().syncWatchlistTradeOverview(overview))
      .catch((error) => {
        console.error('[watchlist] failed to reconcile after enabling auto buy order', error);
        set({ tradeAccountError: toErrorMessage(error) });
      });
  },
  tradesSubTab: 'orders',
  setTradesSubTab: (tab) => set({ tradesSubTab: tab }),

  tradePeriod: '30d',
  setTradePeriod: (period) => set({ tradePeriod: period }),

  marketSubTab: 'analysis',
  setMarketSubTab: (tab) => set({ marketSubTab: tab }),

  eventsSubTab: 'overview',
  setEventsSubTab: (tab) => set({ eventsSubTab: tab }),

  inventorySubTab: 'set-planner',
  setInventorySubTab: (tab) => set({ inventorySubTab: tab }),
  farmNowSearch: '',
  setFarmNowSearch: (search) => set({ farmNowSearch: search }),

  scannersSubTab: 'arbitrage',
  setScannersSubTab: (tab) => set({ scannersSubTab: tab }),

  portfolioSubTab: 'pnl',
  setPortfolioSubTab: (tab) => set({ portfolioSubTab: tab }),

  alecaframeFilePresent: false,
  setAlecaframeFilePresent: (present) => set({ alecaframeFilePresent: present }),
}));

/** Availability is BOTH halves: the file exists AND the setting is on. The backend refuses to
 *  read AlecaFrame when the setting is off, so a probe-only check leaves Parts / Mods / Arcanes
 *  showing while rendering nothing, with the manual Inventory view unreachable. */
export function selectAlecaframeInventoryAvailable(state: AppStore): boolean {
  return state.alecaframeFilePresent && state.appSettings.alecaframe.enabled;
}
