export type PageId =
  | 'home'
  | 'watchlist'
  | 'market'
  | 'events'
  | 'scanners'
  | 'opportunities'
  | 'inventory'
  | 'ducats'
  | 'trades'
  | 'portfolio'
  | 'strategy'
  | 'guide';

export type SellerMode = 'ingame' | 'ingame-online';
export type TradePeriod = '7d' | '30d' | '90d' | 'all';
export type TradesSubTab = 'orders' | 'health';
/** The four sections of the settings dialog. `discord-webhook` is gone: Discord is a
 *  notification channel, and it now lives inside Notifications where its toggles are. */
export type SettingsSection = 'notifications' | 'alecaframe' | 'language' | 'data';
export type WorldStateEndpointKey =
  | 'events'
  | 'alerts'
  | 'sortie'
  | 'arbitration'
  | 'archon-hunt'
  | 'fissures'
  | 'invasions'
  | 'syndicate-missions'
  | 'void-trader'
  | 'market-news'
  | 'cycles'
  | 'steel-path'
  | 'nightwave'
  | 'vault-trader';

/** The four reference worldstate sources added in the Events overhaul, served via a generic slice. */
export type WorldStateExtraKey = 'cycles' | 'steel-path' | 'nightwave' | 'vault-trader';

/** Events-page sub-tabs after the overhaul. */
export type EventsSubTab =
  /** What is happening right now, across every source. The default. */
  | 'overview'
  | 'fissures'
  | 'vendors'
  | 'activities'
  | 'progression'
  | 'events-news';

export type SystemAlertKind = 'worldstate-offline' | 'scanner-stale' | 'app-update';
export type AppUpdateInstallState = 'available' | 'downloading' | 'installing' | 'error';

export interface WatchlistItem {
  id: string;
  itemId: number;
  wfmId: string | null;
  name: string;
  displayName: string;
  slug: string;
  variantKey: string;
  variantLabel: string;
  imagePath: string | null;
  itemFamily: string | null;
  targetPrice: number;
  currentPrice: number | null;
  currentSeller: string | null;
  currentUserSlug: string | null;
  currentOrderId: string | null;
  currentQuantity: number | null;
  currentRank: number | null;
  maxRank: number | null;
  entryPrice: number | null;
  exitPrice: number | null;
  volume: number;
  delta24h: number; // percent
  score: number;
  lastUpdatedAt: string | null;
  nextScanAt: number;
  retryCount: number;
  lastError: string | null;
  ignoredUserKeys: string[];
  linkedBuyOrderId: string | null;
  /** How many units you're after — mirrors the linked buy order's quantity so "mark as bought"
   *  can close part of it instead of wiping the whole order. */
  quantity: number;
}

export interface WatchlistAlert {
  id: string;
  watchlistId: string;
  itemName: string;
  itemSlug: string;
  itemImagePath: string | null;
  username: string;
  userSlug: string | null;
  price: number;
  quantity: number;
  rank: number | null;
  orderId: string;
  createdAt: string;
}

export interface SystemAlert {
  id: string;
  kind: SystemAlertKind;
  title: string;
  message: string;
  createdAt: string;
  sourceKeys?: WorldStateEndpointKey[];
  updateVersion?: string | null;
  currentVersion?: string | null;
  releaseNotes?: string | null;
  installState?: AppUpdateInstallState | null;
  progressPercent?: number | null;
}

export interface TradeAccountSummary {
  userId: string;
  name: string;
  status: 'offline' | 'online' | 'ingame';
  platform: string | null;
  reputation: number | null;
  avatarUrl: string | null;
  lastUpdatedAt: string;
}

export interface TradeSessionState {
  connected: boolean;
  account: TradeAccountSummary | null;
}

export interface TradeSellOrder {
  orderId: string;
  orderType: 'buy' | 'sell';
  wfmId: string;
  itemId: number | null;
  name: string;
  slug: string;
  imagePath: string | null;
  rank: number | null;
  maxRank: number | null;
  /** Relic refinement or mod variant; null for items without one. */
  subtype?: string | null;
  quantity: number;
  perTrade: number;
  bulkTradable: boolean;
  yourPrice: number;
  marketLow: number | null;
  priceGap: number | null;
  visible: boolean;
  updatedAt: string;
  createdAt: string | null;
  healthScore: number | null;
  healthNote: string | null;
  health: TradeListingHealth | null;
}

export interface TradeHealthScoreFactor {
  label: string;
  delta: number;
}

export interface TradeListingHealth {
  refreshedAt: string;
  score: number;
  label: string;
  tone: string;
  actionLabel: string;
  actionTone: string;
  outlookLabel: string;
  postureLabel: string;
  marketDirection: string;
  reason: string;
  sellersAhead: number;
  quantityAhead: number;
  tieCount: number;
  marketLow: number | null;
  priceGap: number | null;
  recommendedPrice: number | null;
  liquidityScore: number | null;
  liquidityLabel: string | null;
  pressureLabel: string | null;
  dailyVolume: number | null;
  estSellHoursAtPrice: number | null;
  estSellHoursAtMarket: number | null;
  costBasis: number | null;
  wouldRealizeLoss: boolean;
  listingAgeHours: number | null;
  scoreFactors: TradeHealthScoreFactor[];
  confidenceLevel: string;
  confidenceLabel: string;
  undercutVelocity: number | null;
  isPriceWar: boolean;
  buyDemand: number;
  isOnlyVariantSeller: boolean;
  isDegraded: boolean;
}

export interface TradeOverview {
  account: TradeAccountSummary;
  lastUpdatedAt: string;
  activeTradeValue: number;
  totalCompletedTrades: number | null;
  openPositions: number;
  sellOrders: TradeSellOrder[];
  buyOrders: TradeSellOrder[];
}

export interface TradeSignInInput {
  email: string;
  password: string;
  stayLoggedIn?: boolean;
}

export interface TradeCreateListingInput {
  wfmId: string;
  price: number;
  quantity: number;
  rank: number | null;
  visible: boolean;
  /** Batch size for bulk-tradable items (arcanes). Omit/null for non-bulk items. */
  perTrade?: number | null;
  /** WFM subtype for subtyped items (Atragraph mods, relics…). Omit for the item default. */
  subtype?: string | null;
}

export interface TradeUpdateListingInput {
  orderId: string;
  price: number;
  quantity: number;
  rank: number | null;
  visible: boolean;
  /** Item id of the order being edited — lets the backend decide whether perTrade applies. */
  wfmId?: string | null;
  perTrade?: number | null;
}

export interface PortfolioTradeLogEntry {
  id: string;
  itemName: string;
  slug: string;
  imagePath: string | null;
  orderType: 'buy' | 'sell';
  source: 'eelog' | 'wfm' | 'alecaframe';
  platinum: number;
  quantity: number;
  rank: number | null;
  closedAt: string;
  updatedAt: string;
  profit: number | null;
  margin: number | null;
  status: string | null;
  keepItem: boolean;
  groupId: string | null;
  groupLabel: string | null;
  groupTotalPlatinum: number | null;
  groupItemCount: number | null;
  allocationTotalPlatinum: number | null;
  groupSortOrder: number | null;
  allocationMode: 'auto' | 'manual' | null;
  costBasisConfidence: 'full' | 'partial' | 'none' | null;
  costBasisLabel: string | null;
  matchedCost: number | null;
  matchedQuantity: number | null;
  matchedBuyCount: number;
  matchedBuyRows: PortfolioMatchedBuyRow[];
  setComponentRows: PortfolioSetComponentRow[];
  profitFormula: string | null;
  duplicateRisk: boolean;
}

export interface PortfolioTradeLogState {
  entries: PortfolioTradeLogEntry[];
  lastUpdatedAt: string | null;
}

export type PortfolioPnlPeriod = '7d' | '30d' | '90d' | 'all';

export interface PortfolioMatchedBuyRow {
  orderId: string;
  itemName: string;
  slug: string;
  quantity: number;
  consumedCost: number;
  closedAt: string;
  matchKind: 'flip' | 'sold_as_set';
}

export interface PortfolioSetComponentRow {
  slug: string;
  name: string;
  requiredQuantity: number;
  matchedQuantity: number;
  missingQuantity: number;
  matchedCost: number;
}

export interface PortfolioPnlMetricPoint {
  bucketAt: string;
  label: string;
  realizedProfit: number;
  cumulativeProfit: number;
}

export interface PortfolioTradeProfitPoint {
  id: string;
  itemName: string;
  closedAt: string;
  profit: number;
}

export interface PortfolioBreakdownRow {
  label: string;
  value: number;
  tradeCount: number;
}

export interface PortfolioInventoryRow {
  id: string;
  itemName: string;
  slug: string;
  imagePath: string | null;
  quantity: number;
  rank: number | null;
  status: 'open' | 'kept';
  costBasis: number;
  estimatedValue: number;
  unrealizedPnl: number;
  lastUpdatedAt: string;
}

export interface PortfolioAuditRow {
  id: string;
  itemName: string;
  slug: string;
  orderType: 'buy' | 'sell';
  source: 'eelog' | 'wfm' | 'alecaframe';
  closedAt: string;
  label: string;
  detail: string;
}

export interface SetCompletionInventoryValue {
  /** Value of owned prime parts (Set Completion Planner inventory) at recommended exit. */
  totalValue: number;
  pricedCount: number;
  unpricedCount: number;
  lastScanAt: string | null;
}

export interface SetCompletionOwnedItemValue {
  slug: string;
  itemId: number | null;
  /** Cached recommended exit price (platinum), or null if not yet scanned. */
  recommendedExitPrice: number | null;
}

export interface PortfolioPnlSummary {
  period: PortfolioPnlPeriod;
  lastUpdatedAt: string | null;
  realizedProfit: number;
  unrealizedValue: number;
  unrealizedPnl: number;
  totalPnl: number;
  openExposure: number;
  turnoverBought: number;
  turnoverSold: number;
  totalTrades: number;
  closedTrades: number;
  openBuys: number;
  keptItems: number;
  costBasisCoveragePct: number;
  currentValueCoveragePct: number;
  winRate: number;
  averageMargin: number | null;
  averageProfitPerTrade: number;
  averageHoldHours: number | null;
  soldAsSetProfit: number;
  flipProfit: number;
  unmatchedSellRevenue: number;
  partialCostBasisRevenue: number;
  keptInventoryValue: number;
  partialSetProfit: number;
  bestTradeItem: string | null;
  bestTradeProfit: number | null;
  worstTradeItem: string | null;
  worstTradeProfit: number | null;
  previousRealizedProfit: number | null;
  itemBreakdown: PortfolioBreakdownRow[];
  inventoryRows: PortfolioInventoryRow[];
  auditRows: PortfolioAuditRow[];
  categoryBreakdown: PortfolioBreakdownRow[];
  sourceBreakdown: PortfolioBreakdownRow[];
  cumulativeProfitPoints: PortfolioPnlMetricPoint[];
  profitPerTradePoints: PortfolioTradeProfitPoint[];
  notes: string[];
}

export interface AlecaframeTradeMigrationInput {
  baselineDate: string;
}

export interface TradeGroupAllocationInput {
  orderId: string;
  totalPlatinum: number;
}

export interface TradeSetMapSummary {
  ready: boolean;
  refreshed: boolean;
  apiVersion: string | null;
  setCount: number;
  filePath: string;
}

/** Result of writing detected (or imported) trades into the trade log. */
export interface DetectedTradeOutcome {
  /** Trades (a multi-item trade counts once) that are new in the log. */
  added: number;
  notificationCount: number;
  lastUpdatedAt: string | null;
  /** Trades the log already held, from this source or another. */
  alreadyInLog: number;
  /** Multi-item trades that partly matched a logged trade and were skipped whole. */
  needsALook: number;
  /** Purchases the import marked as kept; null when it was not asked to. */
  markedKept: number | null;
}

/** One item a detected purchase brought in (`wfm-watchlist-bought`). */
export interface WatchlistBoughtItem {
  slug: string;
  rank: number | null;
  quantity: number;
  unitPrice: number;
}

export interface WfstatEventRewardCountedItem {
  count: number;
  type: string;
  key: string | null;
}

export interface WfstatEventReward {
  items: string[];
  countedItems: WfstatEventRewardCountedItem[];
  credits: number | null;
  thumbnail: string | null;
  color: number | null;
}

export interface WfstatEventInterimStep {
  goal: number | null;
  reward: WfstatEventReward | null;
  message: Record<string, unknown>;
}

export interface WfstatWorldStateEvent {
  id: string;
  activation: string | null;
  expiry: string | null;
  description: string;
  tooltip: string | null;
  node: string | null;
  rewards: WfstatEventReward[];
  interimSteps: WfstatEventInterimStep[];
  jobs: Record<string, unknown>[];
  previousJobs: Record<string, unknown>[];
  concurrentNodes: string[];
  progressSteps: number[];
  regionDrops: string[];
  archwingDrops: string[];
  maximumScore: number | null;
  currentScore: number | null;
  health: number | null;
  scoreLocTag: string | null;
  scoreVar: string | null;
  tag: string | null;
  altExpiry: string | null;
  altActivation: string | null;
  isPersonal: boolean;
  isCommunity: boolean;
  showTotalAtEndOfMission: boolean;
  expired?: boolean;
}

export interface WfstatAlertMission {
  description: string | null;
  node: string | null;
  nodeKey: string | null;
  type: string | null;
  typeKey: string | null;
  faction: string | null;
  factionKey: string | null;
  reward: WfstatEventReward | null;
  minEnemyLevel: number | null;
  maxEnemyLevel: number | null;
  maxWaveNum: number | null;
  nightmare: boolean;
  archwingRequired: boolean;
  isSharkwing: boolean;
}

export interface WfstatAlert {
  id: string;
  activation: string | null;
  expiry: string | null;
  mission: WfstatAlertMission | null;
  rewardTypes: string[];
  tag: string | null;
  expired?: boolean;
}

export interface WfstatSortieVariant {
  missionType: string | null;
  missionTypeKey: string | null;
  modifier: string | null;
  modifierDescription: string | null;
  node: string | null;
  nodeKey: string | null;
}

export interface WfstatSortie {
  id: string;
  activation: string | null;
  expiry: string | null;
  rewardPool: string | null;
  variants: WfstatSortieVariant[];
  boss: string | null;
  faction: string | null;
  factionKey: string | null;
  expired?: boolean;
}

export interface WfstatArbitration {
  id: string;
  node: string | null;
  nodeKey: string | null;
  activation: string | null;
  expiry: string | null;
  enemy: string | null;
  type: string | null;
  typeKey: string | null;
  archwing: boolean;
  sharkwing: boolean;
  expired?: boolean;
}

export interface WfstatArchonMission {
  node: string | null;
  nodeKey: string | null;
  type: string | null;
  typeKey: string | null;
  nightmare: boolean;
  archwingRequired: boolean;
  isSharkwing: boolean;
}

export interface WfstatArchonHunt {
  id: string;
  activation: string | null;
  expiry: string | null;
  rewardPool: string | null;
  missions: WfstatArchonMission[];
  boss: string | null;
  faction: string | null;
  factionKey: string | null;
  expired?: boolean;
}

export interface WfstatInvasionSide {
  reward: WfstatEventReward | null;
  faction: string | null;
  factionKey: string | null;
}

export interface WfstatInvasion {
  id: string;
  activation: string | null;
  node: string | null;
  nodeKey: string | null;
  desc: string | null;
  attacker: WfstatInvasionSide;
  defender: WfstatInvasionSide;
  vsInfestation: boolean;
  count: number | null;
  requiredRuns: number | null;
  completion: number | null;
  completed: boolean;
  rewardTypes: string[];
}

export interface WfstatSyndicateJobDrop {
  item: string;
  rarity: string | null;
  chance: number | null;
  count: number | null;
}

export interface WfstatSyndicateJob {
  id: string;
  expiry: string | null;
  uniqueName: string | null;
  rewardPool: string[];
  rewardPoolDrops: WfstatSyndicateJobDrop[];
  type: string | null;
  enemyLevels: number[];
  standingStages: number[];
  minMR: number | null;
}

export interface WfstatSyndicateMission {
  id: string;
  activation: string | null;
  expiry: string | null;
  syndicate: string | null;
  syndicateKey: string | null;
  nodes: string[];
  jobs: WfstatSyndicateJob[];
  expired?: boolean;
}

export interface VoidTraderInventoryItem {
  item: string;
  ducats: number | null;
  credits: number | null;
  category: string;
  imagePath: string | null;
}

export interface WfstatVoidTrader {
  id: string;
  activation: string | null;
  expiry: string | null;
  character: string;
  location: string | null;
  inventory: VoidTraderInventoryItem[];
  psId: string | null;
  initialStart: string | null;
  schedule: Record<string, unknown>[];
  expired?: boolean;
}

export interface WfstatFissure {
  id: string;
  activation: string | null;
  expiry: string | null;
  node: string | null;
  missionType: string | null;
  missionTypeKey: string | null;
  enemy: string | null;
  enemyKey: string | null;
  nodeKey: string | null;
  tier: string | null;
  tierNum: number | null;
  isStorm: boolean;
  isHard: boolean;
  expired?: boolean;
}

export interface WfstatNewsItem {
  id: string;
  message: string;
  link: string | null;
  imageLink: string | null;
  priority: boolean;
  date: string | null;
  activation: string | null;
  expiry: string | null;
  update: boolean;
  primeAccess: boolean;
  stream: boolean;
  mobileOnly: boolean;
  expired?: boolean;
}

export interface WfstatFlashSale {
  id: string;
  item: string;
  activation: string | null;
  expiry: string | null;
  discount: number | null;
  premiumOverride: number | null;
  regularOverride: number | null;
  isShownInMarket: boolean;
  expired?: boolean;
}

export interface RelicTierIcon {
  tier: string;
  imagePath: string;
}

export interface CurrencyBalance {
  platinum: number | null;
  credits: number | null;
  endo: number | null;
  ducats: number | null;
  aya: number | null;
  /**
   * Premium Prime Resurgence currency. Deliberately **not** in the currency strip — it only
   * means anything next to Varzia's stock, so the Prime Resurgence panel shows it instead.
   */
  regalAya: number | null;
}

export interface AlecaframeSettings {
  enabled: boolean;
  publicLink: string | null;
  usernameWhenPublic: string | null;
  lastValidatedAt: string | null;
  /** The public link "Import from AlecaFrame" last used; read only by that import. */
  tradeImportLink?: string | null;
}

export interface DiscordWebhookSettings {
  enabled: boolean;
  webhookUrl: string | null;
  notifications: DiscordWebhookNotificationSettings;
  lastValidatedAt: string | null;
}

export interface DiscordWebhookNotificationSettings {
  watchlistFound: boolean;
  tradeDetected: boolean;
  underpricedListing: boolean;
  priceChange: boolean;
  listingHealth: boolean;
  scannerStale: boolean;
  appUpdate: boolean;
  privateMessage: boolean;
}

export interface DiscordPrivateMessageLabels {
  /** The whole embed — `{user}` already interpolated by the caller. */
  body: string;
  footer: string;
}

export interface DiscordPrivateMessageNotificationInput {
  user: string;
  labels: DiscordPrivateMessageLabels;
}

export interface DiscordListingHealthItem {
  itemName: string;
  yourPrice: number;
  marketLow: number | null;
  status: string;
}

export interface DiscordListingHealthLabels {
  title: string;
  intro: string;
  empty: string;
  footer: string;
}

export interface DiscordListingHealthNotificationInput {
  count: number;
  examples: DiscordListingHealthItem[];
  labels: DiscordListingHealthLabels;
}

export interface DiscordScannerStaleLabels {
  titleSuffix: string;
  ageKnown: string;
  ageUnknown: string;
  outro: string;
  footer: string;
}

export interface DiscordScannerStaleNotificationInput {
  scannerName: string;
  minutesStale: number | null;
  labels: DiscordScannerStaleLabels;
}

export interface DiscordAppUpdateLabels {
  titleSuffix: string;
  description: string;
  footer: string;
}

export interface DiscordAppUpdateNotificationInput {
  version: string;
  currentVersion: string | null;
  notes: string | null;
  labels: DiscordAppUpdateLabels;
}

/** Opportunities-engine tunables, edited on the Strategy tab. */
export type SmartAggressiveness = 'conservative' | 'balanced' | 'aggressive';

/** Global config for Smart Manage — optional auto-repricing of sell listings. */
export interface SmartManageSettings {
  enabled: boolean;
  aggressiveness: SmartAggressiveness;
  minMarginPct: number;
  maxChangesPerDay: number;
  minIntervalMinutes: number;
}

export interface SmartManageStateEntry {
  wfmId: string;
  variantKey: string;
  enabled: boolean;
  /** Per-listing overrides; null means the listing follows the global setting. */
  aggressiveness: SmartAggressiveness | null;
  minPrice: number | null;
  maxPrice: number | null;
}

/** Per-listing strategy overrides, as edited in the Trades row popover. */
export interface SmartListingOverrides {
  aggressiveness: SmartAggressiveness | null;
  minPrice: number | null;
  maxPrice: number | null;
}

export interface SmartManageImpact {
  sampleCount: number;
  totalDeltaPlat: number;
  avgDeltaPlat: number;
  wins: number;
  losses: number;
  /** Listings the circuit breaker stopped retrying after repeated failed price updates. */
  stuck: SmartManageStuckListing[];
  /** Learned median(actual / predicted) sell time; >1 means sales run slower than modelled. */
  sellTimeCalibration: number | null;
}

export interface SmartManageStuckListing {
  wfmId: string;
  variantKey: string;
  slug: string;
  itemName: string;
  failures: number;
  lastReason: string;
  lastAt: string;
}

export interface SmartManageLogEntry {
  logId: number;
  wfmId: string;
  variantKey: string;
  slug: string;
  itemName: string;
  at: string;
  oldPrice: number;
  newPrice: number;
  action: string;
  reasonCode: string;
  applied: boolean;
  preview: boolean;
}

export interface AppSettings {
  alecaframe: AlecaframeSettings;
  discordWebhook: DiscordWebhookSettings;
  smartManage: SmartManageSettings;
}

export type RingtoneId = 'chime' | 'ping' | 'coin' | 'arpeggio' | 'alert' | 'bell';

export interface NotificationSettings {
  /** Native OS desktop notifications when an alert fires. */
  desktopEnabled: boolean;
  /** Play an in-app tone when an alert fires. */
  soundEnabled: boolean;
  /** Which in-app tone to play. */
  ringtone: RingtoneId;
  /**
   * Minimum discount (percent below recommended price) an underpriced listing must reach
   * to trigger a notification. e.g. 25 = only listings ≥25% below recommended notify.
   */
  underpricedMinPctBelow: number;
  events: {
    watchlistAlert: boolean;
    tradeDetected: boolean;
    scannerStale: boolean;
    appUpdate: boolean;
    underpricedListing: boolean;
    /** Proactive alert when several listings need action (reprice / outbid). Opt-in. */
    listingHealth: boolean;
    /** Smart Manage auto price changes. */
    priceChange: boolean;
    /** Someone opened a DM with you in-game (detected from EE.log). */
    privateMessage: boolean;
  };
}

export interface AlecaframeSettingsInput {
  enabled: boolean;
  publicLink: string | null;
}

export interface DiscordWebhookSettingsInput {
  enabled: boolean;
  webhookUrl: string | null;
  notifications: DiscordWebhookNotificationSettings;
}

export interface DiscordWatchlistNotificationLabels {
  titleSuffix: string;
  description: string;
  listedLabel: string;
  targetLabel: string;
  savingsLabel: string;
  sellerLabel: string;
  qtyLabel: string;
  rankLabel: string;
  footer: string;
}

export interface DiscordWatchlistNotificationInput {
  itemName: string;
  itemSlug: string;
  itemImagePath: string | null;
  targetPrice: number;
  currentPrice: number;
  username: string;
  quantity: number;
  rank: number | null;
  orderId: string;
  createdAt: string;
  labels: DiscordWatchlistNotificationLabels;
}

export interface DiscordUnderpricedNotificationLabels {
  titleSuffix: string;
  description: string;
  listedLabel: string;
  recommendedLabel: string;
  upsideLabel: string;
  sellerLabel: string;
  rankLabel: string;
  footer: string;
}

export interface DiscordUnderpricedNotificationInput {
  itemName: string;
  itemSlug: string;
  listedPrice: number;
  recommendedPrice: number;
  pctBelow: number;
  username: string;
  rank: number | null;
  orderId: string;
  labels: DiscordUnderpricedNotificationLabels;
}

export interface AlecaframeValidationResult {
  valid: boolean;
  normalizedPublicLink: string;
  publicToken: string;
  usernameWhenPublic: string | null;
  lastUpdate: string | null;
  balances: CurrencyBalance;
}

export interface WalletSnapshot {
  enabled: boolean;
  configured: boolean;
  balances: CurrencyBalance;
  usernameWhenPublic: string | null;
  lastUpdate: string | null;
  errorMessage: string | null;
}

export interface WfmAutocompleteItem {
  itemId: number;
  wfmId: string | null;
  /** Localized display name, falling back to English when no translation exists. */
  name: string;
  /**
   * The English name, so search matches whichever name the player knows. Always present on
   * items from the backend catalog; optional because the app also builds ad-hoc items (from a
   * search result, an order, a scanner row) that only ever carry the one name.
   */
  nameEn?: string;
  slug: string;
  maxRank: number | null;
  itemFamily: string | null;
  imagePath: string | null;
  bulkTradable: boolean;
}

export interface WfmTopSellOrder {
  orderId: string;
  platinum: number;
  quantity: number;
  perTrade: number;
  rank: number | null;
  username: string;
  userSlug: string | null;
  status: string | null;
}

export type MarketTrackingSource =
  | 'search'
  | 'watchlist'
  | 'analytics'
  | 'trade-health';

export interface MarketVariant {
  key: string;
  label: string;
  rank: number | null;
  isDefault: boolean;
}

export interface MarketDepthLevel {
  side: string;
  price: number;
  quantity: number;
  orderCount: number;
  bandKind: string;
}

export interface MarketSnapshot {
  capturedAt: string;
  lowestSell: number | null;
  medianSell: number | null;
  highestBuy: number | null;
  spread: number | null;
  spreadPct: number | null;
  sellOrderCount: number;
  sellQuantity: number;
  buyOrderCount: number;
  buyQuantity: number;
  nearFloorSellerCount: number;
  nearFloorQuantity: number;
  uniqueSellUsers: number;
  uniqueBuyUsers: number;
  pressureRatio: number | null;
  entryDepth: number;
  exitDepth: number;
  depthLevels: MarketDepthLevel[];
}

export interface WfmDetailedOrder {
  orderId: string;
  orderType: string;
  platinum: number;
  quantity: number;
  perTrade: number;
  rank: number | null;
  username: string;
  userSlug: string | null;
  status: string | null;
  updatedAt: string | null;
}

export interface MarketConfidenceSummary {
  level: 'high' | 'medium' | 'low';
  label: string;
  reasons: string[];
  isDegraded: boolean;
}

export interface EntryExitZoneOverview {
  currentLowestPrice: number | null;
  currentMedianLowestPrice: number | null;
  fairValueLow: number | null;
  fairValueHigh: number | null;
  entryZoneLow: number | null;
  entryZoneHigh: number | null;
  exitZoneLow: number | null;
  exitZoneHigh: number | null;
  zoneQuality: string;
  entryRationale: string;
  exitRationale: string;
  confidenceSummary: MarketConfidenceSummary;
}

export interface OrderbookPressureSummary {
  cheapestSell: number | null;
  highestBuy: number | null;
  spread: number | null;
  spreadPct: number | null;
  entryDepth: number;
  exitDepth: number;
  pressureRatio: number | null;
  pressureLabel: string;
  confidenceSummary: MarketConfidenceSummary;
}

export interface TrendMetricSet {
  slope1h: number | null;
  slope3h: number | null;
  slope6h: number | null;
  crossSignal: string;
  reversal: string;
  confidence: number;
  confirmingSignals: string[];
}

export interface TrendQualityBreakdown {
  selectedTab: string;
  tabs: Record<string, TrendMetricSet>;
  stability: number;
  volatility: number;
  noise: number;
  confidenceSummary: MarketConfidenceSummary;
}

export interface AnalyticsActionCard {
  suggestedAction: string;
  tone: string;
  zoneQuality: string;
  zoneAdjustedEdge: number | null;
  spread: number | null;
  spreadPct: number | null;
  pressureLabel: string;
  alignedSignals: string[];
  rationale: string;
  confidenceSummary: MarketConfidenceSummary;
}

export type AnalyticsDomainKey = '48h' | '7d' | '30d' | '90d';
export type AnalyticsBucketSizeKey = '1h' | '3h' | '6h' | '12h' | '18h' | '24h' | '7d' | '14d';

export interface AnalyticsChartPoint {
  bucketAt: string;
  openPrice: number | null;
  closedPrice: number | null;
  lowPrice: number | null;
  highPrice: number | null;
  lowestSell: number | null;
  medianSell: number | null;
  movingAvg: number | null;
  weightedAvg: number | null;
  averagePrice: number | null;
  highestBuy: number | null;
  fairValueLow: number | null;
  fairValueHigh: number | null;
  entryZone: number | null;
  exitZone: number | null;
  volume: number;
}

export interface ItemAnalyticsResponse {
  itemKey: string;
  slug: string;
  variantKey: string;
  variantLabel: string;
  chartDomainKey: AnalyticsDomainKey;
  chartBucketSizeKey: AnalyticsBucketSizeKey;
  computedAt: string;
  sourceSnapshotAt: string | null;
  sourceStatsFetchedAt: string | null;
  currentSnapshot: MarketSnapshot | null;
  chartPoints: AnalyticsChartPoint[];
  /** Buckets just before the range, for indicator warm-up; empty for 48h and 90d. */
  warmupPoints?: AnalyticsChartPoint[];
  entryExitZoneOverview: EntryExitZoneOverview;
  orderbookPressure: OrderbookPressureSummary;
  trendQualityBreakdown: TrendQualityBreakdown;
  actionCard: AnalyticsActionCard;
}

export interface AnalysisHeadline {
  /** Closed trades in the latest 48h statistics window; null when none, or older than a day. */
  sold48h: number | null;
  /** The highest buy order in the current snapshot. */
  topBid: number | null;
  entryPrice: number | null;
  exitPrice: number | null;
  exitPercentileLabel: string;
  netMargin: number | null;
  liquidityScore: number | null;
  liquidityLabel: string;
  confidenceSummary: MarketConfidenceSummary;
}

export interface FlipAnalysisSummary {
  entryPrice: number | null;
  exitPrice: number | null;
  grossMargin: number | null;
  netMargin: number | null;
  efficiencyScore: number | null;
  efficiencyLabel: string;
  confidenceSummary: MarketConfidenceSummary;
}

export interface LiquidityDetailSummary {
  demandRatio: number | null;
  state: string;
  sellersWithinTwoPt: number;
  undercutVelocity: number | null;
  quantityWeightedDemand: number | null;
  liquidityScore: number | null;
  confidenceSummary: MarketConfidenceSummary;
}

export interface TrendSummary {
  direction: string;
  confidence: number | null;
  summary: string;
  slope1h: number | null;
  slope3h: number | null;
  slope6h: number | null;
  confidenceSummary: MarketConfidenceSummary;
}

export interface ManipulationSignalState {
  key: string;
  label: string;
  active: boolean;
  detail: string;
}

export interface ManipulationRiskSummary {
  riskLevel: string;
  activeSignals: number;
  efficiencyPenaltyPct: number;
  signals: ManipulationSignalState[];
  confidenceSummary: MarketConfidenceSummary;
}

export interface TimeOfDayLiquidityBucket {
  /** 0 = Monday … 6 = Sunday. */
  weekday: number;
  /** 0 = 00:00–02:00 … 11 = 22:00–00:00. */
  bucketIndex: number;
  hour: number;
  label: string;
  avgVisibleQuantity: number;
  avgSellOrders: number;
  avgSpreadPct: number | null;
  avgLiquidityScore: number;
  avgHourlyVolume: number;
  sampleCount: number;
  normalizedLiquidity: number;
  normalizedVolume: number;
  heatScore: number;
}

export interface TimeOfDayLiquiditySummary {
  currentHourLabel: string;
  strongestWindowLabel: string | null;
  weakestWindowLabel: string | null;
  /** 0 = Monday … 6 = Sunday. */
  todayWeekday: number;
  /** Best 2-hour windows for today's weekday, highest heat first. */
  todayBestLabels: string[];
  buckets: TimeOfDayLiquidityBucket[];
  /** 7 × 24 UTC hours (Monday 00:00 first), unscored. The grid is drawn from these in local time. */
  hourOfWeek: HourOfWeekCell[];
  confidenceSummary: MarketConfidenceSummary;
}

export interface HourOfWeekCell {
  /** 0 = Monday … 6 = Sunday, UTC. */
  weekday: number;
  /** 0–23, UTC. */
  hour: number;
  avgLiquidityScore: number;
  liquiditySamples: number;
  avgHourlyVolume: number;
  volumeSamples: number;
}

export interface ItemDetailSummary {
  itemKey: string;
  name: string;
  slug: string;
  imagePath: string | null;
  wikiLink: string | null;
  description: string | null;
  itemFamily: string | null;
  category: string | null;
  itemType: string | null;
  rarity: string | null;
  compatName: string | null;
  productCategory: string | null;
  polarity: string | null;
  stancePolarity: string | null;
  modSet: string | null;
  masteryReq: number | null;
  maxRank: number | null;
  baseDrain: number | null;
  fusionLimit: number | null;
  ducats: number | null;
  marketCost: number | null;
  buildPrice: number | null;
  buildQuantity: number | null;
  buildTime: number | null;
  skipBuildTimePrice: number | null;
  itemCount: number | null;
  tradable: boolean | null;
  prime: boolean | null;
  vaulted: boolean | null;
  relicTier: string | null;
  relicCode: string | null;
  criticalChance: number | null;
  criticalMultiplier: number | null;
  statusChance: number | null;
  fireRate: number | null;
  reloadTime: number | null;
  magazineSize: number | null;
  multishot: number | null;
  totalDamage: number | null;
  disposition: number | null;
  range: number | null;
  followThrough: number | null;
  blockingAngle: number | null;
  comboDuration: number | null;
  heavyAttackDamage: number | null;
  slamAttack: number | null;
  heavySlamAttack: number | null;
  windUp: number | null;
  health: number | null;
  shield: number | null;
  armor: number | null;
  sprintSpeed: number | null;
  power: number | null;
  stamina: number | null;
  noise: string | null;
  trigger: string | null;
  releaseDate: string | null;
  estimatedVaultDate: string | null;
  vaultDate: string | null;
  tags: string[];
  polarities: string[];
  parentNames: string[];
  abilityNames: string[];
  attackNames: string[];
  rankScaleLabel: string | null;
  statHighlights: string[];
}

export interface SetComponentAnalysisEntry {
  itemKey: string | null;
  slug: string;
  name: string;
  imagePath: string | null;
  quantityInSet: number;
  currentLowestPrice: number | null;
  recommendedEntryPrice: number | null;
  variantKey: string;
  variantLabel: string;
}

export interface DropSourceEntry {
  location: string;
  chance: number | null;
  rarity: string | null;
  sourceType: string | null;
}

export interface ItemSupplyContext {
  mode: 'set-components' | 'drop-sources' | 'none';
  components: SetComponentAnalysisEntry[];
  dropSources: DropSourceEntry[];
  confidenceSummary: MarketConfidenceSummary;
}

export interface ItemAnalysisResponse {
  itemKey: string;
  slug: string;
  variantKey: string;
  variantLabel: string;
  computedAt: string;
  sourceSnapshotAt: string | null;
  sourceStatsFetchedAt: string | null;
  headline: AnalysisHeadline;
  flipAnalysis: FlipAnalysisSummary;
  liquidityDetail: LiquidityDetailSummary;
  trend: TrendSummary;
  manipulationRisk: ManipulationRiskSummary;
  timeOfDayLiquidity: TimeOfDayLiquiditySummary;
  itemDetails: ItemDetailSummary;
  supplyContext: ItemSupplyContext;
  /** The one verdict: the action card the analytics build makes, vetoes included. */
  actionCard: AnalyticsActionCard;
  /** Where the cheapest listing sits in the last 30 days of daily prices. */
  priceRange30d: PriceRange30d;
  /** How long the item has traded; `isNew` warns that the numbers describe a launch. */
  marketAge: MarketAge;
}

export interface PriceRange30d {
  /** Lowest and highest daily median in the window. */
  low: number | null;
  high: number | null;
  median: number | null;
  /** Share of the days (0–100) priced above the cheapest listing now; null with too few days. */
  cheaperThanPct: number | null;
  days: number;
}

export interface MarketAge {
  firstTradeAt: string | null;
  /** Days since release, or since the first trade seen; null when unknown. */
  ageDays: number | null;
  /** Under three weeks old: prices open high and fall, so trends and margins overstate. */
  isNew: boolean;
}

export interface ArbitrageScannerComponentEntry {
  itemKey: string | null;
  slug: string;
  name: string;
  imagePath: string | null;
  quantityInSet: number;
  recommendedEntryLow: number | null;
  recommendedEntryHigh: number | null;
  recommendedEntryPrice: number | null;
  currentStatsPrice: number | null;
  entryAtOrBelowPrice: boolean;
  liquidityScore: number;
  confidenceSummary: MarketConfidenceSummary;
}

export interface ArbitrageScannerSetEntry {
  setItemKey: string;
  slug: string;
  name: string;
  imagePath: string | null;
  componentCount: number;
  basketEntryCost: number | null;
  setExitLow: number | null;
  setExitHigh: number | null;
  recommendedSetExitPrice: number | null;
  /** The set's median sale over the last 7 days, and how many sold in them. */
  medianSalePrice?: number | null;
  soldWeek?: number | null;
  /** How recent the sales behind these prices are; newer than the scan when stored sales are. */
  pricedAt?: string | null;
  grossMargin: number | null;
  roiPct: number | null;
  liquidityScore: number;
  arbitrageScore: number;
  saleState: string;
  confidenceSummary: MarketConfidenceSummary;
  note: string;
  components: ArbitrageScannerComponentEntry[];
}

export interface RelicRefinementChanceProfile {
  intact: number | null;
  exceptional: number | null;
  flawless: number | null;
  radiant: number | null;
}

export interface RelicRoiDropEntry {
  itemKey: string | null;
  slug: string;
  name: string;
  imagePath: string | null;
  rarity: string | null;
  chanceProfile: RelicRefinementChanceProfile;
  recommendedExitLow: number | null;
  recommendedExitHigh: number | null;
  recommendedExitPrice: number | null;
  currentStatsPrice: number | null;
  liquidityScore: number;
  confidenceSummary: MarketConfidenceSummary;
}

export interface RelicRoiRefinementSummary {
  refinementKey: string;
  refinementLabel: string;
  runValue: number | null;
  liquidityScore: number;
  relicRoiScore: number;
  confidenceSummary: MarketConfidenceSummary;
  note: string;
}

export interface RelicRoiEntry {
  /** The WFM item id (was a locally-renumbered integer id; now the catalog's own stable string
   * identity, same value `wfmId` carries elsewhere). */
  relicItemId: string;
  slug: string;
  name: string;
  imagePath: string | null;
  isUnvaulted: boolean;
  dropCount: number;
  confidenceSummary: MarketConfidenceSummary;
  note: string;
  refinements: RelicRoiRefinementSummary[];
  drops: RelicRoiDropEntry[];
}

export interface ArbitrageScannerResponse {
  computedAt: string;
  scanStartedAt: string;
  scanFinishedAt: string;
  scannedSetCount: number;
  scannedComponentCount: number;
  opportunityCount: number;
  refreshedSetCount: number;
  refreshedStatisticsCount: number;
  skippedEntryCount: number;
  skippedEntries: Array<{ name: string; reason: string }>;
  skippedSummaryText: string | null;
  scannedRelicCount: number;
  relicOpportunityCount: number;
  results: ArbitrageScannerSetEntry[];
  relicRoiResults: RelicRoiEntry[];
}

export interface ArbitrageScannerProgress {
  scannerKey: string;
  status: 'idle' | 'running' | 'success' | 'error' | string;
  progressValue: number;
  stageLabel: string;
  statusText: string;
  updatedAt: string;
  startedAt: string | null;
  lastCompletedAt: string | null;
  lastError: string | null;
  currentSetName: string | null;
  currentComponentName: string | null;
  completedSetCount: number;
  totalSetCount: number;
  completedComponentCount: number;
  totalComponentCount: number;
  skippedEntryCount: number;
  retryingItemName: string | null;
  retryAttempt: number | null;
}

export interface ArbitrageScannerState {
  latestScan: ArbitrageScannerResponse | null;
  progress: ArbitrageScannerProgress;
}

/** One selectable reward in an active farming session. */
export interface FarmingSessionDrop {
  itemKey: string | null;
  slug: string;
  name: string;
  imagePath: string | null;
  rarity: string | null;
  /** Chance (0..1) at the session's refinement, for the live odds readout. */
  chance: number | null;
  recommendedExitPrice: number | null;
  /** Forma (and anything else worthless to us) is logged for run-count accuracy only —
   *  it never touches the parts inventory. */
  isFiller: boolean;
}

/** A logged run within a farming session. */
export interface FarmingSessionRun {
  /** Which relic in the cycle this run came from, so per-relic counts survive cycling. */
  relicSlug: string;
  dropSlug: string;
  dropName: string;
  isFiller: boolean;
  at: string;
}

/** One relic the user can cycle to within a session. */
export interface FarmingSessionRelic {
  relicSlug: string;
  relicName: string;
  relicImagePath: string | null;
  tier: string;
  code: string;
  /** The refinement you'll actually run: the best one you currently hold copies of. Drop chances
   *  in `drops` are computed at THIS refinement, because it reflects reality. */
  refinement: string;
  /** The refinement that would give the best shot at the goal, owned or not. Shown alongside
   *  `refinement` so an upgrade opportunity is visible without silently faking the odds. */
  recommendedRefinement: string;
  /** Copies held at the refinement being run. */
  refinementOwnedCount: number;
  drops: FarmingSessionDrop[];
  /** Copies held across all refinements. */
  ownedCount: number;
  /** Chance of the targeted drop at `refinement` (0..1); null when not item-targeted. */
  targetChance: number | null;
  /** Real odds of pulling the target from every copy owned (0..1) — the auto-pick ranking. */
  targetOdds: number | null;
}

/**
 * "Now farming" session: the user declares what they're running so logging a reward is a single
 * tap. Carries an ordered `cycle` of candidate relics — frozen at selection time so later filter
 * changes can't reorder it underneath the user — plus the active index.
 *
 * Persisted so it survives tab switches and restarts; the relics are still in their inventory.
 */
export interface FarmingSession {
  cycle: FarmingSessionRelic[];
  activeIndex: number;
  /** Set when started from a specific item ("Farm this item"), so the card can show its odds. */
  targetDropSlug: string | null;
  targetDropName: string | null;
  startedAt: string;
  runs: FarmingSessionRun[];
}

export interface SetCompletionOwnedItem {
  itemKey: string | null;
  slug: string;
  name: string;
  imagePath: string | null;
  quantity: number;
  updatedAt: string;
}

export interface OwnedRelicRefinementCounts {
  intact: number;
  exceptional: number;
  flawless: number;
  radiant: number;
  total: number;
}

export interface OwnedRelicDropEntry {
  itemKey: string | null;
  slug: string;
  name: string;
  imagePath: string | null;
  rarity: string | null;
}

export interface OwnedRelicEntry {
  relicItemId: string | null;
  slug: string | null;
  name: string;
  tier: string;
  code: string;
  imagePath: string | null;
  counts: OwnedRelicRefinementCounts;
  drops: OwnedRelicDropEntry[];
}

export interface OwnedRelicInventoryCache {
  entries: OwnedRelicEntry[];
  updatedAt: string | null;
}

export interface QuickViewSelection {
  selectedItem: WfmAutocompleteItem | null;
  sellOrders: WfmTopSellOrder[];
  sparklinePoints: number[];
  sparklineLoading: boolean;
  apiVersion: string | null;
  loading: boolean;
  errorMessage: string | null;
}

export interface PersistedWorldStateCacheEntry {
  payload: unknown;
  fetchedAt: string;
  nextRefreshAt: string | null;
}

export interface ItemQuickViewTarget {
  itemId?: number | null;
  wfmId?: string | null;
  name: string;
  slug?: string | null;
  maxRank?: number | null;
  itemFamily?: string | null;
  imagePath?: string | null;
}

export interface NavigationSnapshot {
  activePage: PageId;
  marketSubTab: 'analysis' | 'analytics';
}

export type AppToastTone = 'success' | 'error' | 'info';

/** A toast's one button, e.g. Undo. Running it also dismisses the toast. */
export interface AppToastAction {
  label: string;
  run: () => void;
}

export interface AppToast {
  id: string;
  tone: AppToastTone;
  message: string;
  action?: AppToastAction;
}

export interface BacktestBucketStats {
  label: string;
  tradeCount: number;
  hitRate: number | null;
  medianReturnPct: number | null;
  medianDaysHeld: number | null;
  p25ReturnPct: number | null;
  p75ReturnPct: number | null;
}

export interface BacktestSummary {
  totalGraded: number;
  totalPending: number;
  totalOpen: number;
  buyTradeStats: BacktestBucketStats[];
  rolling30dHitRate: number | null;
  rolling30dTradeCount: number;
  generatedAt: string;
}

/** Why an on-disk source (Warframe's EE.log, AlecaFrame's inventory) can't be read.
 *  Kept distinct so the UI never tells a user to install something they already have. */
export type SourceUnavailableReason = 'unsupportedPlatform' | 'notInstalled' | 'fileMissing';

export type SourceStatus =
  | { status: 'available'; path: string }
  | { status: 'unavailable'; reason: SourceUnavailableReason };

export interface LocalSourceAvailability {
  warframeLog: SourceStatus;
  alecaframeInventory: SourceStatus;
  /** True when an env override points at a copy rather than the live install. */
  usingOverride: boolean;
}

/** A private-message tab opening in-game, parsed from Warframe's EE.log.
 *  The log never carries message text — only that a conversation opened. */
export interface EeLogDirectMessageEvent {
  kind: 'directMessage';
  user: string;
  /** Seconds since the game launched — the log's own clock. */
  elapsedS: number;
  /** Wall clock, when a session anchor was seen; null if we attached mid-session. */
  occurredAt: string | null;
  /** Stable per session+timestamp, so replays don't duplicate. */
  key: string;
}

export interface EeLogTradedItem {
  name: string;
  quantity: number;
  /** Current rank — the number of FILLED rank pips (U+E0CB) on the log line. */
  rank: number | null;
  /** Max rank — the TOTAL pip count, filled plus empty (U+E0A6). */
  maxRank: number | null;
}

/** A completed trade parsed from EE.log. Only emitted after the game confirms success —
 *  a cancelled dialog produces nothing. */
export interface EeLogTradeEvent {
  kind: 'trade';
  partner: string;
  giving: EeLogTradedItem[];
  getting: EeLogTradedItem[];
  /** The log gives a platinum total per trade, never per item. */
  platinumIn: number;
  platinumOut: number;
  elapsedS: number;
  occurredAt: string | null;
  key: string;
}

export type EeLogEvent = EeLogDirectMessageEvent | EeLogTradeEvent;

export type AlecaframeItemCategory =
  | 'relic' | 'arcane' | 'mod' | 'blueprint'
  | 'gem' | 'fish' | 'resource' | 'equipment' | 'other';

export interface AlecaframeAccount {
  platinum: number;
  credits: number;
  /** Endo. */
  fusionPoints: number;
  /** Regal Aya. */
  primeTokens: number;
  masteryRank: number;
  /** Counts down from the daily cap of 20; also cross-checks trade detection. */
  tradesRemaining: number;
}

export interface AlecaframeItem {
  uniqueName: string;
  /** WFM's display name — same naming as Market, watchlist and the trade log. */
  name: string;
  /** WFM slug; the hook a future price lookup hangs off. */
  slug: string;
  /** WFM item id, for the same reason. */
  itemKey: string;
  /** How many at THIS rank — ranks are never merged into one row. */
  count: number;
  /** Current rank; null where rank is meaningless (prime parts). */
  rank: number | null;
  /** Max rank for this item. Mods cap at different levels, so 5/5 outranks 7/10. */
  maxRank: number | null;
  /** Relic refinement; null for everything that isn't a relic. */
  refinement: 'intact' | 'exceptional' | 'flawless' | 'radiant' | null;
  /** Warframe.Market art. Components resolve to our own part icon via the slug instead. */
  imagePath: string | null;
  /** Source list. Arcanes appear in both RawUpgrades (unranked) and Upgrades (ranked). */
  bucket: string;
  category: AlecaframeItemCategory;
}

/**
 * Which rung of the price ladder a valuation came from — see `price_book.rs`. Ordered by how
 * much it should be trusted, and never flattened away, because "23p, traded in the last two
 * days" and "23p, because that is the standing bid" are not the same claim.
 */
export type PriceBasis = 'recentTrades' | 'historicalTrades' | 'standingBids';

/** One item's durable valuation: what a holder could realistically expect to receive. */
export interface PriceBookEntry {
  itemKey: string;
  variantKey: string;
  slug: string;
  /** Platinum per unit. Never zero — an unpriceable item has no row at all. */
  exitPrice: number;
  basis: PriceBasis;
  /** Trades (closed rungs) or orders (bid rung) behind the median. */
  sampleVolume: number;
  /** When the market observation was made — not when the book was last recomputed. */
  observedAt: string;
}

/**
 * What bulk daily price history the app holds locally. Ingested in the background from
 * WSHistory, which republishes relics.run's daily archive — see `price_history.rs`.
 */
export interface PriceHistoryStatus {
  daysStored: number;
  newestDay: string | null;
  oldestDay: string | null;
  rowCount: number;
  /** Distinct items covered — the number that answers "is my inventory priced?". */
  itemCount: number;
  lastIngestAt: string | null;
}

export interface AlecaframeInventory {
  account: AlecaframeAccount;
  /** Authoritative "as of", unix seconds, decoded from LastInventorySync. Not file mtime. */
  lastInventorySync: number | null;
  items: AlecaframeItem[];
  /** Dropped because WFM has no entry for them — i.e. not tradable. */
  untradableCount: number;
  /** Detected trades replayed on top of AlecaFrame's snapshot. */
  pendingTradeCount: number;
  /** Changes whenever the inventory does, so an identical poll can be ignored. */
  revision: string;
}

/** One set member on the Ducats board. See `src-tauri/src/ducats.rs`. */
export interface DucatBoardPart {
  itemKey: string;
  slug: string;
  name: string;
  imagePath: string | null;
  quantityInSet: number;
  /** Null when Baro does not take this part. */
  ducats: number | null;
  /** What a patient buyer pays. */
  buyPrice: number | null;
  /** What a patient seller receives. */
  sellPrice: number | null;
  /** Live WFM statistics (recent scan or Analysis) rather than the relics.run backfill. */
  livePrice: boolean;
  /** Average closed trades per day over the last week; null before any history has arrived. */
  tradesPerDay: number | null;
  owned: number;
  /** Copies your relics are expected to drop; null when the relic inventory has never synced. */
  relicCopies: number | null;
}

export interface DucatBoardSet {
  itemKey: string;
  slug: string;
  name: string;
  imagePath: string | null;
  buyPrice: number | null;
  sellPrice: number | null;
  livePrice: boolean;
  tradesPerDay: number | null;
  parts: DucatBoardPart[];
}

export interface DucatBoardRelicReward {
  /** Warframe.Market slug of the drop. */
  slug: string;
  /** Per-run chance at this refinement, as a percentage. */
  chance: number;
}

export interface DucatBoardRelicRefinement {
  refinement: 'intact' | 'exceptional' | 'flawless' | 'radiant';
  /** Copies held at this refinement; never 0. */
  count: number;
  rewards: DucatBoardRelicReward[];
}

/** A relic you hold, with the reward table of each refinement you hold it at. */
export interface DucatBoardRelic {
  /** `lith_a1_relic`. */
  slug: string;
  /** `Lith A1`. */
  name: string;
  refinements: DucatBoardRelicRefinement[];
}

export interface DucatBoard {
  computedAt: string;
  sets: DucatBoardSet[];
  /** The relics you hold; null when the relic inventory has never been synced. */
  relics: DucatBoardRelic[] | null;
}

export interface ArcanePrice {
  itemKey: string;
  slug: string;
  name: string;
  imagePath: string | null;
  /** The 7-day median sale at rank 5; null when nothing sold in 30 days. */
  price: number | null;
  soldWeek: number | null;
  /** What dissolving it at rank 5 gives; null for an arcane newer than the app's table. */
  vosfor: number | null;
}

export interface ArcanePriceList {
  /** How recent the sales are; null when nothing is priced. */
  through: string | null;
  /** Cheapest first, unpriced last. */
  arcanes: ArcanePrice[];
}

/** One arcane as Scanners › Vosfor packs needs it. See `src-tauri/src/arcane_packs.rs`. */
export interface PackArcane {
  itemKey: string;
  slug: string;
  name: string;
  imagePath: string | null;
  rarity: 'common' | 'uncommon' | 'rare' | 'legendary';
  maxRank: number;
  /** Unranked copies one at full rank takes. */
  copies: number;
  /** Vosfor for one unranked copy. */
  vosfor: number;
  /** At full rank: what buying one costs and what selling one brings; null when none sold in 30 days. */
  cost: number | null;
  sell: number | null;
  soldWeek: number;
  unrankedSell: number | null;
  unrankedSoldWeek: number;
}

export interface ArcanePack {
  id: string;
  /** The chance that one of the pack's three arcanes is this one. */
  drops: { slug: string; chance: number }[];
}

export interface ArcanePackBoard {
  /** How recent the sales are; null when nothing is priced. */
  through: string | null;
  arcanes: PackArcane[];
  packs: ArcanePack[];
}

/** A world event that touched an item, as `event_history.rs` remembers it (Market › Charts). */
export interface ItemEventRecord {
  kind: 'baro' | 'primeResurgence' | string;
  startedAt: string;
  endedAt: string | null;
}
