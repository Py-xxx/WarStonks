use crate::error_log::{log_feature_error_best_effort, log_feature_event_best_effort};
use crate::item_catalog_v2;
use crate::market_observatory::{
    apply_owned_set_component_deltas, load_cached_trade_health_context,
    load_set_completion_screenshot_import_cutoff, replace_owned_set_component_deltas,
    CachedTradeHealthContext, OwnedSetComponentDelta,
};
use crate::settings::{
    load_settings_for_internal_use, send_trade_detected_discord_notification_inner,
    DiscordTradeDetectedNotificationInput, DiscordTradeNotificationItem,
};
use anyhow::{anyhow, Context, Result};
use keyring::Entry as KeychainEntry;
use futures_util::{SinkExt, StreamExt};
use reqwest::blocking::Client;
use reqwest::Method;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use tauri::{Emitter, Manager};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

use crate::wfm_scheduler::{execute_coalesced_wfm_request, RequestPriority, WfmHttpResponse};

const MARKET_OBSERVATORY_DATABASE_FILE: &str = "market_observatory.sqlite";
const TRADES_DIR_NAME: &str = "trades";
const TRADES_SESSION_FILE_NAME: &str = "wfm-session.json";
const TRADES_CREDENTIALS_FILE_NAME: &str = "wfm-credentials.json";
const TRADES_SIGNIN_COOLDOWN_FILE_NAME: &str = "wfm-signin-cooldown.json";
// Hard floor / ceiling for how long we refuse to touch /auth/signin after a rate-limit.
const SIGNIN_COOLDOWN_MIN_SECONDS: u64 = 30;
const SIGNIN_COOLDOWN_MAX_SECONDS: u64 = 600;
const TRADES_AUTO_SIGNIN_STATE_FILE_NAME: &str = "wfm-auto-signin.json";
// Automatic (non-user-initiated) sign-in stops after this many consecutive failures; the
// user must then sign in manually. Keeps a transient problem from becoming an endless loop.
const MAX_AUTO_SIGNIN_ATTEMPTS: u32 = 3;
const KEYCHAIN_SERVICE: &str = "warstonks";
const KEYCHAIN_WFM_SESSION_KEY: &str = "wfm-session";
const KEYCHAIN_WFM_CREDENTIALS_KEY: &str = "wfm-credentials";
const KEYCHAIN_WFM_DEVICE_ID_KEY: &str = "wfm-device-id";
const TRADES_CACHE_DATABASE_FILE: &str = "trades-cache.sqlite";
const TRADE_SET_COMPONENT_CACHE_RETENTION_DAYS: i64 = 30;
const TRADE_LOG_DERIVED_VERSION: i64 = 3;
const PORTFOLIO_PNL_CHART_BUCKET_LIMIT: usize = 90;
const PORTFOLIO_PROFIT_POINT_LIMIT: usize = 12;
/// How far apart two sources may timestamp one physical trade (the game log, AlecaFrame and a
/// Warframe.Market order close). Rows of one source are never matched by similarity at all.
const TRADE_CROSS_SOURCE_DUPLICATE_WINDOW_SECONDS: i64 = 5 * 60;
/// Horizon the health engine judges "will this sell?" over — a couple of days. Shorter than a
/// Conservative auto-trade horizon: health advice should react before a listing goes truly stale.
const HEALTH_SELL_HORIZON_HOURS: f64 = 48.0;
/// Below this sell-probability at the current price, a listing is genuinely unlikely to move and a
/// reprice is warranted (not just cosmetic queue-jumping).
const HEALTH_LOW_SELL_PROBABILITY: f64 = 0.35;
/// A trim is only worth recommending once we're at least this far above the real market floor —
/// below it, matching would be churn for a 1-2p gain that a lone undercut would erase anyway.
const HEALTH_MEANINGFUL_GAP: i64 = 3;
const PENDING_NOTIFICATION_WINDOW_MINUTES: i64 = 30;
const WFM_API_BASE_URL_V1: &str = "https://api.warframe.market/v1";
const WFM_API_BASE_URL_V2: &str = "https://api.warframe.market/v2";
const WFM_WS_URL: &str = "wss://ws.warframe.market/socket";
// Descriptive, identifying User-Agent as required by Warframe.Market's API rules: a client
// MUST identify itself (project name, version, website/contact) and MUST NOT disguise itself
// as a browser. Format follows their example: `ProjectName/version (+url)`.
const WFM_USER_AGENT: &str =
    concat!("WarStonks/", env!("CARGO_PKG_VERSION"), " (+https://pyth.co.za)");

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeAccountSummary {
    pub user_id: String,
    pub name: String,
    pub status: String,
    pub platform: Option<String>,
    pub reputation: Option<i64>,
    pub avatar_url: Option<String>,
    pub last_updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeSessionState {
    pub connected: bool,
    pub account: Option<TradeAccountSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeSellOrder {
    pub order_id: String,
    pub order_type: String,
    pub wfm_id: String,
    pub item_id: Option<i64>,
    pub name: String,
    pub slug: String,
    pub image_path: Option<String>,
    pub rank: Option<i64>,
    pub max_rank: Option<i64>,
    /// Variant of a subtyped item (relic refinement, mod variant). Two listings that differ only
    /// here are different listings, so a duplicate check needs it.
    #[serde(default)]
    pub subtype: Option<String>,
    pub quantity: i64,
    /// Units exchanged per in-game trade. Only meaningful for bulk-tradable items (e.g.
    /// arcanes); `1` for everything else. WFM requires it on create/update for bulk items.
    pub per_trade: i64,
    pub bulk_tradable: bool,
    pub your_price: i64,
    pub market_low: Option<i64>,
    pub price_gap: Option<i64>,
    pub visible: bool,
    pub updated_at: String,
    /// When the order was first created on WFM (drives listing-age signals). Optional because
    /// older cached shapes and some code paths don't carry it.
    pub created_at: Option<String>,
    pub health_score: Option<i64>,
    pub health_note: Option<String>,
    pub health: Option<TradeListingHealth>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeListingHealth {
    pub refreshed_at: String,
    pub score: i64,
    pub label: String,
    pub tone: String,
    pub action_label: String,
    pub action_tone: String,
    pub outlook_label: String,
    pub posture_label: String,
    pub market_direction: String,
    pub reason: String,
    pub sellers_ahead: i64,
    pub quantity_ahead: i64,
    pub tie_count: i64,
    pub market_low: Option<i64>,
    pub price_gap: Option<i64>,
    pub recommended_price: Option<i64>,
    pub liquidity_score: Option<i64>,
    pub liquidity_label: Option<String>,
    pub pressure_label: Option<String>,
    /// Recent units sold per day for this item (velocity), when known.
    pub daily_volume: Option<f64>,
    /// Estimated hours to sell at the listing's current price (queue ahead ÷ velocity).
    pub est_sell_hours_at_price: Option<f64>,
    /// Estimated hours to sell if repriced to the front of the queue (market low).
    pub est_sell_hours_at_market: Option<f64>,
    /// Your average acquisition cost for this item, from the trade log, when known.
    pub cost_basis: Option<i64>,
    /// True when the recommended action would sell below cost basis.
    pub would_realize_loss: bool,
    /// How long this listing has been live, in hours (from WFM order creation time).
    pub listing_age_hours: Option<f64>,
    /// Human-readable breakdown of what moved the health score, best (positive) first.
    pub score_factors: Vec<TradeHealthScoreFactor>,
    /// Graded confidence in this recommendation ("high" / "medium" / "low") and its label.
    pub confidence_level: String,
    pub confidence_label: String,
    /// Floor undercut rate (steps/hour); high values mean an active price war.
    pub undercut_velocity: Option<f64>,
    /// True when the floor is being undercut fast enough to be a race to the bottom.
    pub is_price_war: bool,
    /// Number of live buyers bidding for this item (demand depth behind a sell listing).
    pub buy_demand: i64,
    /// True when you're the only seller at your rank variant (so "buried" wouldn't apply).
    pub is_only_variant_seller: bool,
    pub is_degraded: bool,
}

/// One contribution to the health score, surfaced so the number is explainable.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeHealthScoreFactor {
    pub label: String,
    /// Signed points this factor added to (or removed from) the score.
    pub delta: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeOverview {
    pub account: TradeAccountSummary,
    pub last_updated_at: String,
    pub active_trade_value: i64,
    pub total_completed_trades: Option<i64>,
    pub open_positions: i64,
    pub sell_orders: Vec<TradeSellOrder>,
    pub buy_orders: Vec<TradeSellOrder>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeSignInInput {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub stay_logged_in: bool,
}

// Manual Debug so a stray `{:?}` (e.g. in an error chain that reaches the on-disk log)
// can never leak the password.
impl std::fmt::Debug for TradeSignInInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TradeSignInInput")
            .field("email", &self.email)
            .field("password", &"<redacted>")
            .field("stay_logged_in", &self.stay_logged_in)
            .finish()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeCreateListingInput {
    pub wfm_id: String,
    pub price: i64,
    pub quantity: i64,
    pub rank: Option<i64>,
    pub visible: bool,
    /// Batch size for bulk-tradable items (arcanes). Ignored for non-bulk items; defaults to
    /// 1 when omitted. Must be 1..=6 and divide `quantity`.
    #[serde(default)]
    pub per_trade: Option<i64>,
    /// WFM subtype for subtyped items (e.g. `regular`/`atragraph` mods, relic refinements).
    /// When omitted, the item's default (first) subtype is used; items without subtypes
    /// ignore this entirely.
    #[serde(default)]
    pub subtype: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeUpdateListingInput {
    pub order_id: String,
    pub price: i64,
    pub quantity: i64,
    pub rank: Option<i64>,
    pub visible: bool,
    /// Item id of the order being edited. Needed to tell whether the item is bulk-tradable
    /// (so `perTrade` is sent only when allowed). Optional for non-bulk callers.
    #[serde(default)]
    pub wfm_id: Option<String>,
    #[serde(default)]
    pub per_trade: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioTradeLogEntry {
    pub id: String,
    pub item_name: String,
    pub slug: String,
    pub image_path: Option<String>,
    pub order_type: String,
    pub source: String,
    pub platinum: i64,
    pub quantity: i64,
    pub rank: Option<i64>,
    pub closed_at: String,
    pub updated_at: String,
    pub profit: Option<i64>,
    pub margin: Option<f64>,
    pub status: Option<String>,
    pub keep_item: bool,
    pub group_id: Option<String>,
    pub group_label: Option<String>,
    pub group_total_platinum: Option<i64>,
    pub group_item_count: Option<i64>,
    pub allocation_total_platinum: Option<i64>,
    pub group_sort_order: Option<i64>,
    pub allocation_mode: Option<String>,
    pub cost_basis_confidence: Option<String>,
    pub cost_basis_label: Option<String>,
    pub matched_cost: Option<i64>,
    pub matched_quantity: Option<i64>,
    pub matched_buy_count: i64,
    pub matched_buy_rows: Vec<PortfolioMatchedBuyRow>,
    pub set_component_rows: Vec<PortfolioSetComponentRow>,
    pub profit_formula: Option<String>,
    pub duplicate_risk: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioTradeLogState {
    pub entries: Vec<PortfolioTradeLogEntry>,
    pub last_updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioPnlMetricPoint {
    pub bucket_at: String,
    pub label: String,
    pub realized_profit: i64,
    pub cumulative_profit: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioTradeProfitPoint {
    pub id: String,
    pub item_name: String,
    pub closed_at: String,
    pub profit: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioBreakdownRow {
    pub label: String,
    pub value: i64,
    pub trade_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioMatchedBuyRow {
    pub order_id: String,
    pub item_name: String,
    pub slug: String,
    pub quantity: i64,
    pub consumed_cost: i64,
    pub closed_at: String,
    pub match_kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioSetComponentRow {
    pub slug: String,
    pub name: String,
    pub required_quantity: i64,
    pub matched_quantity: i64,
    pub missing_quantity: i64,
    pub matched_cost: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioInventoryRow {
    pub id: String,
    pub item_name: String,
    pub slug: String,
    pub image_path: Option<String>,
    pub quantity: i64,
    pub rank: Option<i64>,
    pub status: String,
    pub cost_basis: i64,
    pub estimated_value: i64,
    pub unrealized_pnl: i64,
    pub last_updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioAuditRow {
    pub id: String,
    pub item_name: String,
    pub slug: String,
    pub order_type: String,
    pub source: String,
    pub closed_at: String,
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioPnlSummary {
    pub period: String,
    pub last_updated_at: Option<String>,
    pub realized_profit: i64,
    pub unrealized_value: i64,
    pub unrealized_pnl: i64,
    pub total_pnl: i64,
    pub open_exposure: i64,
    pub turnover_bought: i64,
    pub turnover_sold: i64,
    pub total_trades: i64,
    pub closed_trades: i64,
    pub open_buys: i64,
    pub kept_items: i64,
    pub cost_basis_coverage_pct: f64,
    pub current_value_coverage_pct: f64,
    pub win_rate: f64,
    pub average_margin: Option<f64>,
    pub average_profit_per_trade: f64,
    pub average_hold_hours: Option<f64>,
    pub sold_as_set_profit: i64,
    pub flip_profit: i64,
    pub unmatched_sell_revenue: i64,
    pub partial_cost_basis_revenue: i64,
    pub kept_inventory_value: i64,
    pub partial_set_profit: i64,
    pub best_trade_item: Option<String>,
    pub best_trade_profit: Option<i64>,
    pub worst_trade_item: Option<String>,
    pub worst_trade_profit: Option<i64>,
    pub previous_realized_profit: Option<i64>,
    pub item_breakdown: Vec<PortfolioBreakdownRow>,
    pub inventory_rows: Vec<PortfolioInventoryRow>,
    pub audit_rows: Vec<PortfolioAuditRow>,
    pub category_breakdown: Vec<PortfolioBreakdownRow>,
    pub source_breakdown: Vec<PortfolioBreakdownRow>,
    pub cumulative_profit_points: Vec<PortfolioPnlMetricPoint>,
    pub profit_per_trade_points: Vec<PortfolioTradeProfitPoint>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
struct PortfolioCatalogMeta {
    item_key: Option<String>,
    item_family: Option<String>,
}

#[derive(Debug, Clone)]
struct ConsumedBuyMatch {
    order_id: String,
    item_name: String,
    slug: String,
    quantity: i64,
    consumed_cost: i64,
    buy_closed_at: String,
    match_kind: String,
}

#[derive(Debug, Clone)]
struct DerivedSetComponentDetail {
    slug: String,
    required_quantity: i64,
    matched_quantity: i64,
    matched_cost: i64,
}

#[derive(Debug, Clone, Default)]
struct DerivedSellDetail {
    revenue: i64,
    matched_quantity: i64,
    matched_cost: i64,
    flip_quantity: i64,
    flip_cost: i64,
    sold_as_set_quantity: i64,
    sold_as_set_cost: i64,
    matches: Vec<ConsumedBuyMatch>,
    set_component_details: Vec<DerivedSetComponentDetail>,
}

#[derive(Debug, Clone)]
struct DerivedTradeLedger {
    entries: Vec<PortfolioTradeLogEntry>,
    sell_details: HashMap<String, DerivedSellDetail>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeGroupAllocationInput {
    pub order_id: String,
    pub total_platinum: i64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredTradeSession {
    #[serde(default)]
    warstonks_version: Option<String>,
    token: String,
    device_id: String,
    account: TradeAccountSummary,
}

// Manual Debug: never expose the session JWT.
impl std::fmt::Debug for StoredTradeSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredTradeSession")
            .field("warstonks_version", &self.warstonks_version)
            .field("token", &"<redacted>")
            .field("device_id", &self.device_id)
            .field("account", &self.account)
            .finish()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredTradeCredentials {
    #[serde(default)]
    warstonks_version: Option<String>,
    email: String,
    password: String,
    saved_at: String,
}

// Manual Debug: never expose the stored password.
impl std::fmt::Debug for StoredTradeCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredTradeCredentials")
            .field("warstonks_version", &self.warstonks_version)
            .field("email", &self.email)
            .field("password", &"<redacted>")
            .field("saved_at", &self.saved_at)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WfmWsMessage {
    route: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    payload: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(rename = "refId", skip_serializing_if = "Option::is_none")]
    ref_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WfmMyOrdersResponse {
    data: Vec<WfmOwnOrder>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WfmOwnOrder {
    id: String,
    #[serde(rename = "type")]
    order_type: String,
    // v2 currently serializes these as integers, but the v1 statistics endpoint
    // silently switched platinum to floats — accept either here to stay robust.
    #[serde(deserialize_with = "deserialize_lenient_i64")]
    platinum: i64,
    #[serde(deserialize_with = "deserialize_lenient_i64")]
    quantity: i64,
    #[serde(default, deserialize_with = "deserialize_lenient_optional_i64")]
    rank: Option<i64>,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    visible: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_lenient_optional_i64")]
    per_trade: Option<i64>,
    #[serde(rename = "itemId")]
    item_id: String,
    #[serde(rename = "updatedAt")]
    updated_at: String,
    #[serde(rename = "createdAt", default)]
    created_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct WfmProfileStatisticsResponse {
    payload: WfmProfileStatisticsPayload,
}

#[derive(Debug, Clone, Deserialize)]
struct WfmProfileStatisticsPayload {
    closed_orders: Vec<WfmProfileClosedOrder>,
}

#[derive(Debug, Clone, Deserialize)]
struct WfmProfileClosedOrder {
    id: String,
    item: WfmProfileClosedOrderItem,
    updated_at: String,
    #[serde(deserialize_with = "deserialize_lenient_i64")]
    quantity: i64,
    closed_date: String,
    order_type: String,
    // WFM serializes platinum (and other numeric trade fields) as JSON floats
    // (e.g. `30.0`) as of mid-2026; they were previously integers. Accept either
    // representation so a number-type change in the API doesn't break parsing.
    #[serde(deserialize_with = "deserialize_lenient_i64")]
    platinum: i64,
    #[serde(default, deserialize_with = "deserialize_lenient_optional_i64")]
    mod_rank: Option<i64>,
}

/// Deserialize a JSON number into i64, accepting both integer (`30`) and float
/// (`30.0`) encodings. Warframe trade values are always whole numbers; WFM started
/// serializing them as floats, which a plain `i64` field rejects.
fn deserialize_lenient_i64<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = f64::deserialize(deserializer)?;
    lenient_f64_to_i64::<D>(value)
}

/// Optional variant of [`deserialize_lenient_i64`] — tolerates absent/null and both
/// integer and float number encodings.
fn deserialize_lenient_optional_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<f64>::deserialize(deserializer)? {
        Some(value) => Ok(Some(lenient_f64_to_i64::<D>(value)?)),
        None => Ok(None),
    }
}

/// Rounds a JSON float to i64, but rejects non-finite (`NaN`/`±inf`) or out-of-range values
/// instead of letting an `as i64` cast silently launder them into garbage (NaN→0,
/// inf→i64::MAX, huge floats→saturated). A malformed WFM number then surfaces as a parse
/// error rather than corrupting a platinum/quantity figure that feeds P&L sums.
fn lenient_f64_to_i64<'de, D>(value: f64) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    if !value.is_finite() {
        return Err(serde::de::Error::custom(
            "expected a finite number, got NaN or infinity",
        ));
    }
    let rounded = value.round();
    if rounded < i64::MIN as f64 || rounded > i64::MAX as f64 {
        return Err(serde::de::Error::custom("number is out of the supported range"));
    }
    Ok(rounded as i64)
}

#[derive(Debug, Clone, Deserialize)]
struct WfmProfileClosedOrderItem {
    #[serde(rename = "url_name")]
    url_name: String,
    #[serde(default)]
    thumb: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    en: WfmProfileClosedOrderItemName,
}

#[derive(Debug, Clone, Deserialize)]
struct WfmProfileClosedOrderItemName {
    #[serde(rename = "item_name")]
    item_name: String,
}

#[derive(Debug, Clone)]
pub(crate) struct StoredTradeLogRecord {
    pub(crate) id: String,
    pub(crate) item_name: String,
    pub(crate) slug: String,
    pub(crate) image_path: Option<String>,
    pub(crate) order_type: String,
    pub(crate) source: String,
    pub(crate) platinum: i64,
    pub(crate) quantity: i64,
    pub(crate) rank: Option<i64>,
    pub(crate) closed_at: String,
    pub(crate) updated_at: String,
    pub(crate) keep_item: bool,
    pub(crate) group_id: Option<String>,
    pub(crate) group_label: Option<String>,
    pub(crate) group_total_platinum: Option<i64>,
    pub(crate) group_item_count: Option<i64>,
    pub(crate) allocation_total_platinum: Option<i64>,
    pub(crate) group_sort_order: Option<i64>,
    /// `Some("manual")` only when the user priced this row in the allocation editor. `None` is
    /// an automatic split — including every row the EE.log converter produces, which carries an
    /// exact `allocation_total_platinum` purely so a group's parts reconcile under rounding.
    pub(crate) allocation_mode: Option<String>,
}

#[derive(Debug, Clone)]
struct TradeSetComponentRecord {
    component_slug: String,
    quantity_in_set: i64,
    fetched_at: String,
}

#[derive(Debug, Clone)]
struct TradeNotificationCandidate {
    fingerprint: String,
    source: String,
    order_type: String,
    total_platinum: i64,
    closed_at: String,
    summary_label: String,
    items: Vec<DiscordTradeNotificationItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeSetMapSummary {
    pub ready: bool,
    pub refreshed: bool,
    pub api_version: Option<String>,
    pub set_count: i64,
    pub file_path: String,
}

#[derive(Debug, Clone)]
struct TradeSetRootRecord {
    slug: String,
    name: String,
    image_path: Option<String>,
}

#[derive(Debug, Clone)]
struct MatchedTradeSet {
    slug: String,
    name: String,
    image_path: Option<String>,
    quantity: i64,
}

#[derive(Debug, Clone, Default)]
struct BuyConsumptionState {
    flipped_quantity: i64,
    sold_as_set_quantity: i64,
}

#[derive(Debug, Clone)]
struct CatalogTradeItemMeta {
    item_id: Option<i64>,
    wfm_id: String,
    slug: String,
    name: String,
    image_path: Option<String>,
    max_rank: Option<i64>,
    bulk_tradable: bool,
}

fn now_utc() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

fn format_timestamp(value: OffsetDateTime) -> Result<String> {
    value.format(&Rfc3339).context("failed to format timestamp")
}

fn normalize_status_label(value: &str) -> String {
    match value.trim().to_lowercase().as_str() {
        "in_game" | "ingame" => "ingame".to_string(),
        "online" => "online".to_string(),
        "invisible" => "offline".to_string(),
        _ => "offline".to_string(),
    }
}

fn shared_wfm_client() -> Result<Client> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    match CLIENT.get_or_init(|| {
        // Mirror the reference WFM client's defaults: language + platform headers, no
        // browser emulation and no cookie store.
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("language", reqwest::header::HeaderValue::from_static("en"));
        headers.insert("platform", reqwest::header::HeaderValue::from_static("pc"));
        Client::builder()
            .timeout(Duration::from_secs(30))
            .default_headers(headers)
            .build()
            .map_err(|error| format!("failed to build WFM trades client: {error}"))
    }) {
        Ok(client) => Ok(client.clone()),
        Err(error) => Err(anyhow!(error.clone())),
    }
}


fn session_cache() -> &'static Mutex<Option<StoredTradeSession>> {
    static CACHE: OnceLock<Mutex<Option<StoredTradeSession>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn get_session_from_cache() -> Option<StoredTradeSession> {
    session_cache().lock().ok().and_then(|g| g.clone())
}

fn set_session_in_cache(session: &StoredTradeSession) {
    if let Ok(mut guard) = session_cache().lock() {
        *guard = Some(session.clone());
    }
}

fn clear_session_cache() {
    if let Ok(mut guard) = session_cache().lock() {
        *guard = None;
    }
    clear_own_orders_cache();
}

// ── Sign-in rate-limit cooldown ────────────────────────────────────────────────
//
// Warframe.Market's login endpoint is Cloudflare rate-limited (HTTP 429 / "error code:
// 1015"). When we get rate-limited we must STOP calling /auth/signin until the cooldown
// lapses — otherwise every retry resets Cloudflare's window and the block becomes
// effectively permanent (the exact failure mode we hit: a background loop re-signing-in
// kept an account throttled for 24h+). The cooldown is held in memory and mirrored to disk
// so it also survives an app restart.

struct SigninCooldown {
    until: OffsetDateTime,
    consecutive: u32,
}

fn signin_cooldown() -> &'static Mutex<Option<SigninCooldown>> {
    static COOLDOWN: OnceLock<Mutex<Option<SigninCooldown>>> = OnceLock::new();
    COOLDOWN.get_or_init(|| Mutex::new(None))
}

fn signin_cooldown_file_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    Some(
        app.path()
            .app_data_dir()
            .ok()?
            .join(TRADES_DIR_NAME)
            .join(TRADES_SIGNIN_COOLDOWN_FILE_NAME),
    )
}

/// Remaining sign-in cooldown, if any. Checks the in-memory value first, then falls back to
/// the persisted file (covers a fresh process that just launched into an active cooldown).
fn signin_cooldown_remaining(app: &tauri::AppHandle) -> Option<Duration> {
    let now = now_utc();

    if let Ok(guard) = signin_cooldown().lock() {
        if let Some(state) = guard.as_ref() {
            if state.until > now {
                return (state.until - now).try_into().ok();
            }
        }
    }

    // Fall back to the persisted cooldown (e.g. right after a restart, before any in-memory
    // state exists).
    let path = signin_cooldown_file_path(app)?;
    let text = fs::read_to_string(path).ok()?;
    let value = serde_json::from_str::<Value>(&text).ok()?;
    let until = parse_timestamp(value.get("until")?.as_str()?)?;
    if until > now {
        (until - now).try_into().ok()
    } else {
        None
    }
}

/// Records a sign-in rate-limit. The wait escalates on consecutive hits (the server's
/// `retry_after`, doubled each time) within sane bounds, and is persisted so a restart
/// doesn't immediately re-hit the login endpoint.
fn note_signin_rate_limited(app: &tauri::AppHandle, server_retry_after: Option<Duration>) {
    let base = server_retry_after
        .map(|d| d.as_secs())
        .unwrap_or(SIGNIN_COOLDOWN_MIN_SECONDS)
        .max(SIGNIN_COOLDOWN_MIN_SECONDS);

    // Capture both the cooldown deadline and the consecutive count while holding the lock once,
    // so the values mirrored to disk below are guaranteed to be the pair we just committed —
    // a second lock read could otherwise observe a different writer's state (TOCTOU).
    let (until, consecutive) = {
        let mut guard = match signin_cooldown().lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let next = guard.as_ref().map(|s| s.consecutive + 1).unwrap_or(1);
        let wait = base
            .saturating_mul(1u64 << (next - 1).min(5))
            .min(SIGNIN_COOLDOWN_MAX_SECONDS);
        let until = now_utc() + Duration::from_secs(wait);
        *guard = Some(SigninCooldown { until, consecutive: next });
        (until, next)
    };

    // Mirror to disk (best-effort) using the values captured above — no second lock read.
    if let Some(path) = signin_cooldown_file_path(app) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(until) = format_timestamp(until) {
            let _ = fs::write(
                &path,
                json!({ "until": until, "consecutive": consecutive }).to_string(),
            );
        }
    }
}

/// Clears the cooldown after a successful sign-in.
fn clear_signin_cooldown(app: &tauri::AppHandle) {
    if let Ok(mut guard) = signin_cooldown().lock() {
        *guard = None;
    }
    if let Some(path) = signin_cooldown_file_path(app) {
        let _ = fs::remove_file(path);
    }
}

// ── Automatic sign-in governor ─────────────────────────────────────────────────
//
// The app keeps a persistent presence connection that holds the session alive, so we no
// longer need an aggressive auto-reauth. Automatic (non-user-initiated) sign-in is now
// fail-stop: after MAX_AUTO_SIGNIN_ATTEMPTS consecutive failures it suspends itself and the
// user must sign in manually. A successful manual sign-in resets it. The state is persisted
// so a restart can't bypass the suspension and resume hammering the login endpoint.

#[derive(Clone, Default)]
struct AutoSigninState {
    failures: u32,
    suspended: bool,
}

fn auto_signin_state() -> &'static Mutex<Option<AutoSigninState>> {
    static STATE: OnceLock<Mutex<Option<AutoSigninState>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(None))
}

fn auto_signin_state_file_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    Some(
        app.path()
            .app_data_dir()
            .ok()?
            .join(TRADES_DIR_NAME)
            .join(TRADES_AUTO_SIGNIN_STATE_FILE_NAME),
    )
}

fn load_auto_signin_state_from_file(app: &tauri::AppHandle) -> AutoSigninState {
    let Some(path) = auto_signin_state_file_path(app) else {
        return AutoSigninState::default();
    };
    let Ok(text) = fs::read_to_string(path) else {
        return AutoSigninState::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return AutoSigninState::default();
    };
    AutoSigninState {
        failures: value.get("failures").and_then(Value::as_u64).unwrap_or(0) as u32,
        suspended: value.get("suspended").and_then(Value::as_bool).unwrap_or(false),
    }
}

/// Reads the current governor state (memory cache, loading from disk on first access).
fn read_auto_signin_state(app: &tauri::AppHandle) -> AutoSigninState {
    let mut guard = match auto_signin_state().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if guard.is_none() {
        *guard = Some(load_auto_signin_state_from_file(app));
    }
    guard.clone().unwrap_or_default()
}

fn write_auto_signin_state(app: &tauri::AppHandle, state: AutoSigninState) {
    if let Ok(mut guard) = auto_signin_state().lock() {
        *guard = Some(state.clone());
    }
    if let Some(path) = auto_signin_state_file_path(app) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(
            &path,
            json!({ "failures": state.failures, "suspended": state.suspended }).to_string(),
        );
    }
}

fn is_auto_signin_suspended(app: &tauri::AppHandle) -> bool {
    read_auto_signin_state(app).suspended
}

/// Records an automatic sign-in failure. Returns the new consecutive-failure count; sets the
/// suspended flag once it reaches the cap.
fn record_auto_signin_failure(app: &tauri::AppHandle) -> u32 {
    let mut state = read_auto_signin_state(app);
    state.failures = state.failures.saturating_add(1);
    if state.failures >= MAX_AUTO_SIGNIN_ATTEMPTS {
        state.suspended = true;
    }
    let failures = state.failures;
    write_auto_signin_state(app, state);
    failures
}

/// Resets the governor — called after any successful sign-in (manual or automatic).
fn reset_auto_signin_state(app: &tauri::AppHandle) {
    write_auto_signin_state(app, AutoSigninState::default());
}

fn build_market_observatory_path(app: &tauri::AppHandle) -> Result<PathBuf> {
    let app_data_dir = app
        .path()
        .app_data_dir()
        .context("failed to resolve app data directory")?;
    Ok(app_data_dir.join(MARKET_OBSERVATORY_DATABASE_FILE))
}

fn build_trades_cache_database_path(app: &tauri::AppHandle) -> Result<PathBuf> {
    let app_data_dir = app
        .path()
        .app_data_dir()
        .context("failed to resolve app data directory")?;
    Ok(app_data_dir
        .join(TRADES_DIR_NAME)
        .join(TRADES_CACHE_DATABASE_FILE))
}

fn load_trade_credentials(app: &tauri::AppHandle) -> Result<Option<StoredTradeCredentials>> {
    let entry = KeychainEntry::new(KEYCHAIN_SERVICE, KEYCHAIN_WFM_CREDENTIALS_KEY)
        .context("failed to open keychain for WFM credentials")?;
    match entry.get_password() {
        Ok(json) => {
            let creds = serde_json::from_str::<StoredTradeCredentials>(&json)
                .context("failed to parse WFM credentials from keychain")?;
            Ok(Some(creds))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => {
            log_feature_error_best_effort(
                app,
                "trades-session",
                "load-credentials-keychain",
                "Failed to read WFM credentials from the OS keychain — user will need to sign in again.",
                &anyhow!("{error}"),
            );
            Ok(None)
        }
    }
}

fn save_trade_credentials(_app: &tauri::AppHandle, creds: &StoredTradeCredentials) -> Result<()> {
    let entry = KeychainEntry::new(KEYCHAIN_SERVICE, KEYCHAIN_WFM_CREDENTIALS_KEY)
        .context("failed to open keychain for WFM credentials")?;
    let mut updated = creds.clone();
    updated.warstonks_version = Some(env!("CARGO_PKG_VERSION").to_string());
    let json =
        serde_json::to_string(&updated).context("failed to serialize WFM credentials")?;
    entry
        .set_password(&json)
        .context("failed to save WFM credentials to the OS keychain")
}

fn clear_trade_credentials(_app: &tauri::AppHandle) -> Result<()> {
    let entry = KeychainEntry::new(KEYCHAIN_SERVICE, KEYCHAIN_WFM_CREDENTIALS_KEY)
        .context("failed to open keychain for WFM credentials")?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(anyhow!("failed to clear WFM credentials from keychain: {error}")),
    }
}

fn placeholder_trade_account_summary() -> TradeAccountSummary {
    TradeAccountSummary {
        user_id: String::new(),
        name: String::new(),
        status: "offline".to_string(),
        platform: None,
        reputation: None,
        avatar_url: None,
        last_updated_at: String::new(),
    }
}

fn load_session(app: &tauri::AppHandle) -> Result<Option<StoredTradeSession>> {
    let entry = KeychainEntry::new(KEYCHAIN_SERVICE, KEYCHAIN_WFM_SESSION_KEY)
        .context("failed to open keychain for WFM session")?;
    match entry.get_password() {
        Ok(json) => {
            // Accept both the new minimal payload (token + deviceId) and the legacy full
            // payload (which embedded the whole account). The account is re-fetched via
            // /me on restore, so only the token + device id are persisted now — that keeps
            // the blob small enough for Windows Credential Manager's ~2560-byte limit.
            let value = serde_json::from_str::<serde_json::Value>(&json)
                .context("failed to parse WFM session from keychain")?;
            let token = value
                .get("token")
                .and_then(|entry| entry.as_str())
                .unwrap_or_default()
                .to_string();
            let device_id = value
                .get("deviceId")
                .and_then(|entry| entry.as_str())
                .unwrap_or_default()
                .to_string();
            if token.is_empty() || device_id.is_empty() {
                return Ok(None);
            }
            let account = value
                .get("account")
                .and_then(|account| {
                    serde_json::from_value::<TradeAccountSummary>(account.clone()).ok()
                })
                .unwrap_or_else(placeholder_trade_account_summary);
            Ok(Some(StoredTradeSession {
                warstonks_version: Some(env!("CARGO_PKG_VERSION").to_string()),
                token,
                device_id,
                account,
            }))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => {
            log_feature_error_best_effort(
                app,
                "trades-session",
                "load-session-keychain",
                "Failed to read WFM session from the OS keychain.",
                &anyhow!("{error}"),
            );
            Ok(None)
        }
    }
}

fn save_session(_app: &tauri::AppHandle, session: &StoredTradeSession) -> Result<()> {
    let entry = KeychainEntry::new(KEYCHAIN_SERVICE, KEYCHAIN_WFM_SESSION_KEY)
        .context("failed to open keychain for WFM session")?;
    // Persist only the token + device id. The account summary is re-fetched via /me on
    // restore, and omitting it keeps the blob under Windows Credential Manager's
    // ~2560-byte (UTF-16) limit, which a full JWT + account object would blow past.
    let payload = json!({
        "warstonksVersion": env!("CARGO_PKG_VERSION"),
        "token": session.token,
        "deviceId": session.device_id,
    });
    entry
        .set_password(&payload.to_string())
        .context("failed to save WFM session to the OS keychain")
}

fn clear_session(_app: &tauri::AppHandle) -> Result<()> {
    let entry = KeychainEntry::new(KEYCHAIN_SERVICE, KEYCHAIN_WFM_SESSION_KEY)
        .context("failed to open keychain for WFM session")?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(anyhow!("failed to clear WFM session from keychain: {error}")),
    }
}

fn cleanup_legacy_trade_files(app: &tauri::AppHandle) {
    let Ok(app_data_dir) = app.path().app_data_dir() else {
        return;
    };
    for name in [TRADES_SESSION_FILE_NAME, TRADES_CREDENTIALS_FILE_NAME] {
        let path = app_data_dir.join(TRADES_DIR_NAME).join(name);
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
    }
}

fn open_market_observatory_database(app: &tauri::AppHandle) -> Result<Connection> {
    let db_path = build_market_observatory_path(app)?;
    let connection = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .context("failed to open market observatory")?;
    connection
        .busy_timeout(Duration::from_secs(5))
        .context("failed to set market observatory busy timeout")?;
    Ok(connection)
}

pub(crate) fn open_trades_cache_database(app: &tauri::AppHandle) -> Result<Connection> {
    let db_path = build_trades_cache_database_path(app)?;
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create trades cache directory {}",
                parent.display()
            )
        })?;
    }

    let connection = Connection::open(db_path).context("failed to open trades cache database")?;
    connection
        .busy_timeout(Duration::from_secs(5))
        .context("failed to set trades cache busy timeout")?;
    initialize_trades_cache_schema(&connection)?;
    Ok(connection)
}

fn initialize_trades_cache_schema(connection: &Connection) -> Result<()> {
    connection
        .execute_batch(
            "
            CREATE TABLE IF NOT EXISTS portfolio_trade_log_cache (
              username TEXT NOT NULL,
              order_id TEXT NOT NULL,
              item_name TEXT NOT NULL,
              slug TEXT NOT NULL,
              image_path TEXT,
              order_type TEXT NOT NULL,
              source TEXT NOT NULL DEFAULT 'wfm',
              platinum INTEGER NOT NULL,
              quantity INTEGER NOT NULL,
              rank INTEGER,
              closed_at TEXT NOT NULL,
              updated_at TEXT NOT NULL,
              group_id TEXT,
              group_label TEXT,
              group_total_platinum INTEGER,
              group_item_count INTEGER,
              allocation_total_platinum INTEGER,
              group_sort_order INTEGER NOT NULL DEFAULT 0,
              PRIMARY KEY (username, order_id)
            );

            CREATE TABLE IF NOT EXISTS portfolio_trade_log_overrides (
              username TEXT NOT NULL,
              order_id TEXT NOT NULL,
              keep_item INTEGER NOT NULL DEFAULT 0,
              PRIMARY KEY (username, order_id)
            );

            CREATE TABLE IF NOT EXISTS portfolio_trade_log_cache_meta (
              username TEXT PRIMARY KEY,
              last_updated_at TEXT NOT NULL,
              entry_count INTEGER NOT NULL,
              alecaframe_baseline_date TEXT
            );

            CREATE TABLE IF NOT EXISTS portfolio_trade_log_derived (
              username TEXT NOT NULL,
              order_id TEXT NOT NULL,
              profit INTEGER,
              margin REAL,
              status TEXT,
              derived_version INTEGER NOT NULL DEFAULT 0,
              derived_at TEXT NOT NULL,
              PRIMARY KEY (username, order_id)
            );

            CREATE TABLE IF NOT EXISTS trade_set_component_cache (
              set_slug TEXT NOT NULL,
              component_slug TEXT NOT NULL,
              quantity_in_set INTEGER NOT NULL,
              sort_order INTEGER NOT NULL,
              fetched_at TEXT NOT NULL,
              PRIMARY KEY (set_slug, component_slug)
            );

            CREATE TABLE IF NOT EXISTS portfolio_trade_log_notifications (
              username TEXT NOT NULL,
              fingerprint TEXT NOT NULL,
              source TEXT NOT NULL,
              notified_at TEXT NOT NULL,
              closed_at TEXT NOT NULL,
              PRIMARY KEY (username, fingerprint)
            );

            -- #14 First health prediction captured for a live listing, so we can later check it
            -- against reality. One row per open order (the earliest prediction we saw).
            CREATE TABLE IF NOT EXISTS health_prediction (
              username TEXT NOT NULL,
              order_id TEXT NOT NULL,
              slug TEXT NOT NULL,
              predicted_at TEXT NOT NULL,
              est_sell_hours REAL,
              outlook_label TEXT NOT NULL,
              PRIMARY KEY (username, order_id)
            );

            -- Smart Manage: per-listing auto-manage opt-in, keyed so it survives order recreation.
            -- A row present means the user explicitly set it; absent means use the global default.
            -- Manual price edits write an explicit disabled row (user took control).
            CREATE TABLE IF NOT EXISTS smart_manage_state (
              username TEXT NOT NULL,
              wfm_id TEXT NOT NULL,
              variant_key TEXT NOT NULL,
              enabled INTEGER NOT NULL DEFAULT 0,
              updated_at TEXT NOT NULL,
              -- Per-listing strategy overrides. NULL = inherit the global setting.
              aggressiveness TEXT,
              min_price INTEGER,
              max_price INTEGER,
              PRIMARY KEY (username, wfm_id, variant_key)
            );

            -- Smart Manage audit log: every intended/applied price change, for the activity feed.
            CREATE TABLE IF NOT EXISTS smart_manage_log (
              log_id INTEGER PRIMARY KEY AUTOINCREMENT,
              username TEXT NOT NULL,
              order_id TEXT,
              wfm_id TEXT NOT NULL,
              variant_key TEXT NOT NULL,
              slug TEXT NOT NULL,
              item_name TEXT NOT NULL,
              at TEXT NOT NULL,
              old_price INTEGER NOT NULL,
              new_price INTEGER NOT NULL,
              action TEXT NOT NULL,
              reason_code TEXT NOT NULL,
              applied INTEGER NOT NULL,
              preview INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_smart_manage_log_user
              ON smart_manage_log (username, at DESC);

            -- Phase 2 self-calibration: what a Smart-Manage-touched listing actually sold for,
            -- against the price it sat at before Smart Manage first moved it. This is the honest
            -- scoreboard — did auto-repricing actually earn plat, or not.
            CREATE TABLE IF NOT EXISTS smart_manage_outcome (
              outcome_id INTEGER PRIMARY KEY AUTOINCREMENT,
              username TEXT NOT NULL,
              order_id TEXT NOT NULL,
              slug TEXT NOT NULL,
              closed_at TEXT NOT NULL,
              baseline_price INTEGER NOT NULL,
              sold_price INTEGER NOT NULL,
              quantity INTEGER NOT NULL,
              delta_plat INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_smart_manage_outcome_user
              ON smart_manage_outcome (username, closed_at DESC);

            -- Resolved outcomes: how a predicted listing actually performed once it sold.
            CREATE TABLE IF NOT EXISTS health_prediction_outcome (
              outcome_id INTEGER PRIMARY KEY AUTOINCREMENT,
              username TEXT NOT NULL,
              slug TEXT NOT NULL,
              predicted_at TEXT NOT NULL,
              est_sell_hours REAL,
              actual_hours REAL NOT NULL,
              within_eta INTEGER NOT NULL,
              recorded_at TEXT NOT NULL
            );
            ",
        )
        .context("failed to initialize trades cache schema")?;

    migrate_trades_cache_schema(connection)
}

fn migrate_trades_cache_schema(connection: &Connection) -> Result<()> {
    // Smart Manage outcome attribution needs to tie a closed sale back to the price changes made
    // on that order, so existing installs get the column added in place (legacy rows stay NULL
    // and are simply not attributable).
    if let Ok(mut stmt) = connection.prepare("PRAGMA table_info(smart_manage_log)") {
        let has_order_id = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map(|rows| {
                rows.filter_map(|r| r.ok()).any(|column| column == "order_id")
            })
            .unwrap_or(false);
        if !has_order_id {
            let _ = connection.execute("ALTER TABLE smart_manage_log ADD COLUMN order_id TEXT", []);
        }
    }

    // Per-listing strategy overrides, added after the table shipped.
    if let Ok(mut stmt) = connection.prepare("PRAGMA table_info(smart_manage_state)") {
        let existing: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default();
        for (column, ddl) in [
            ("aggressiveness", "ALTER TABLE smart_manage_state ADD COLUMN aggressiveness TEXT"),
            ("min_price", "ALTER TABLE smart_manage_state ADD COLUMN min_price INTEGER"),
            ("max_price", "ALTER TABLE smart_manage_state ADD COLUMN max_price INTEGER"),
        ] {
            if !existing.iter().any(|name| name == column) {
                let _ = connection.execute(ddl, []);
            }
        }
    }

    let mut statement = connection
        .prepare("PRAGMA table_info(portfolio_trade_log_cache)")
        .context("failed to inspect trade log cache schema")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))
        .context("failed to query trade log cache columns")?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to collect trade log cache columns")?;

    if !columns.iter().any(|column| column == "keep_item") {
        connection
            .execute(
                "ALTER TABLE portfolio_trade_log_cache ADD COLUMN keep_item INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .context("failed to add keep_item column to trade log cache")?;
    }

    for (column, sql, error_label) in [
        (
            "source",
            "ALTER TABLE portfolio_trade_log_cache ADD COLUMN source TEXT NOT NULL DEFAULT 'wfm'",
            "failed to add source column to trade log cache",
        ),
        (
            "group_id",
            "ALTER TABLE portfolio_trade_log_cache ADD COLUMN group_id TEXT",
            "failed to add group_id column to trade log cache",
        ),
        (
            "group_label",
            "ALTER TABLE portfolio_trade_log_cache ADD COLUMN group_label TEXT",
            "failed to add group_label column to trade log cache",
        ),
        (
            "group_total_platinum",
            "ALTER TABLE portfolio_trade_log_cache ADD COLUMN group_total_platinum INTEGER",
            "failed to add group_total_platinum column to trade log cache",
        ),
        (
            "group_item_count",
            "ALTER TABLE portfolio_trade_log_cache ADD COLUMN group_item_count INTEGER",
            "failed to add group_item_count column to trade log cache",
        ),
        (
            "allocation_total_platinum",
            "ALTER TABLE portfolio_trade_log_cache ADD COLUMN allocation_total_platinum INTEGER",
            "failed to add allocation_total_platinum column to trade log cache",
        ),
        (
            "group_sort_order",
            "ALTER TABLE portfolio_trade_log_cache ADD COLUMN group_sort_order INTEGER NOT NULL DEFAULT 0",
            "failed to add group_sort_order column to trade log cache",
        ),
        // Whether the user set this row's share themselves. Previously inferred from
        // `allocation_total_platinum` being present, which stopped meaning "the user priced
        // it" the moment the EE.log converter began stamping an exact share on every row for
        // reconciliation — silently marking every detected group as already-priced. NULL
        // means auto, which is the correct reading for every row written before this column.
        (
            "allocation_mode",
            "ALTER TABLE portfolio_trade_log_cache ADD COLUMN allocation_mode TEXT",
            "failed to add allocation_mode column to trade log cache",
        ),
    ] {
        if !columns.iter().any(|existing| existing == column) {
            connection
                .execute(sql, [])
                .with_context(|| error_label.to_string())?;
        }
    }

    let mut derived_statement = connection
        .prepare("PRAGMA table_info(portfolio_trade_log_derived)")
        .context("failed to inspect derived trade log schema")?;
    let derived_columns = derived_statement
        .query_map([], |row| row.get::<_, String>(1))
        .context("failed to query derived trade log columns")?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to collect derived trade log columns")?;

    if !derived_columns
        .iter()
        .any(|column| column == "derived_version")
    {
        connection
            .execute(
                "ALTER TABLE portfolio_trade_log_derived ADD COLUMN derived_version INTEGER NOT NULL DEFAULT 0",
                [],
            )
            .context("failed to add derived_version column to derived trade log")?;
    }

    let mut meta_statement = connection
        .prepare("PRAGMA table_info(portfolio_trade_log_cache_meta)")
        .context("failed to inspect trade log cache metadata schema")?;
    let meta_columns = meta_statement
        .query_map([], |row| row.get::<_, String>(1))
        .context("failed to query trade log cache metadata columns")?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to collect trade log cache metadata columns")?;

    if !meta_columns
        .iter()
        .any(|column| column == "alecaframe_baseline_date")
    {
        connection
            .execute(
                "ALTER TABLE portfolio_trade_log_cache_meta ADD COLUMN alecaframe_baseline_date TEXT",
                [],
            )
            .context("failed to add alecaframe_baseline_date column to trade log cache metadata")?;
    }

    Ok(())
}

fn generate_device_id() -> String {
    let seed = format!(
        "{}:{}:{}:{}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::process::id(),
        now_utc().unix_timestamp_nanos()
    );
    let digest = sha2::Sha256::digest(seed.as_bytes());
    hex::encode(&digest[..16])
}

/// Returns a stable per-install device id, persisted in the OS keychain and cached for the
/// process lifetime.
///
/// WFM associates a `device_id` with each login. Previously a fresh id was minted on every
/// sign-in, so each automatic re-auth looked like a brand-new device — which can trip
/// security heuristics and rate limits. We now generate the id once, persist it, and reuse
/// it for all subsequent sign-ins. If the keychain is unavailable we fall back to a
/// process-stable id (still better than regenerating per request).
fn get_or_create_device_id() -> String {
    static DEVICE_ID: OnceLock<String> = OnceLock::new();
    DEVICE_ID
        .get_or_init(|| {
            if let Ok(entry) = KeychainEntry::new(KEYCHAIN_SERVICE, KEYCHAIN_WFM_DEVICE_ID_KEY) {
                if let Ok(existing) = entry.get_password() {
                    let trimmed = existing.trim();
                    if !trimmed.is_empty() {
                        return trimmed.to_string();
                    }
                }
                let fresh = generate_device_id();
                // Best-effort persistence: a write failure just means we mint a new id next
                // launch, which is no worse than the old behaviour.
                let _ = entry.set_password(&fresh);
                return fresh;
            }
            generate_device_id()
        })
        .clone()
}

pub(crate) fn parse_timestamp(value: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(value, &Rfc3339).ok()
}

fn extract_string(value: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(candidate) = value.get(*key).and_then(Value::as_str) {
            let trimmed = candidate.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }

    None
}

fn extract_i64(value: &Value, keys: &[&str]) -> Option<i64> {
    for key in keys {
        if let Some(candidate) = value.get(*key).and_then(Value::as_i64) {
            return Some(candidate);
        }
    }

    None
}

fn normalize_alias_lookup_value(value: &str) -> String {
    value.trim().to_lowercase()
}

fn normalize_avatar_url(value: Option<String>) -> Option<String> {
    value.and_then(|entry| {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return None;
        }

        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return Some(trimmed.to_string());
        }

        let normalized_path = trimmed.trim_start_matches('/');
        if normalized_path.starts_with("user/avatar/") {
            return Some(format!(
                "https://warframe.market/static/assets/{normalized_path}"
            ));
        }

        Some(format!("https://warframe.market/{normalized_path}"))
    })
}

fn parse_account_summary(data: &Value, fetched_at: &str) -> Result<TradeAccountSummary> {
    let user_id = extract_string(data, &["id"]).ok_or_else(|| anyhow!("missing user id"))?;
    let name = extract_string(data, &["ingame_name", "ingameName", "name"])
        .ok_or_else(|| anyhow!("missing ingame name"))?;
    let status = normalize_status_label(
        &extract_string(data, &["status", "status_type"]).unwrap_or_else(|| "offline".to_string()),
    );

    Ok(TradeAccountSummary {
        user_id,
        name,
        status,
        platform: extract_string(data, &["platform"]),
        reputation: extract_i64(data, &["reputation"]),
        avatar_url: normalize_avatar_url(extract_string(
            data,
            &[
                "avatar",
                "avatar_url",
                "avatarUrl",
                "profile_image",
                "profileImage",
            ],
        )),
        last_updated_at: fetched_at.to_string(),
    })
}

fn auth_header_value(token: &str) -> String {
    format!("Bearer {token}")
}

fn send_wfm_request(
    client: &Client,
    method: Method,
    url: String,
    token: Option<&str>,
) -> reqwest::blocking::RequestBuilder {
    let builder = client
        .request(method, url)
        .header("User-Agent", WFM_USER_AGENT)
        .header("Accept", "application/json");

    if let Some(token) = token {
        builder.header("Authorization", auth_header_value(token))
    } else {
        builder
    }
}

fn parse_retry_after_seconds(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

fn execute_wfm_bytes_request(
    builder: reqwest::blocking::RequestBuilder,
    priority: RequestPriority,
    action_label: &str,
    coalesce_key: Option<String>,
) -> Result<WfmHttpResponse> {
    let action_label_owned = action_label.to_string();
    execute_coalesced_wfm_request(
        priority,
        action_label,
        coalesce_key,
        None,
        || false,
        move || {
            let response = builder
                .send()
                .with_context(|| format!("failed to {}", action_label_owned))?;
            let status = response.status();
            let retry_after = parse_retry_after_seconds(response.headers());
            let headers = response
                .headers()
                .iter()
                .filter_map(|(name, value)| {
                    value
                        .to_str()
                        .ok()
                        .map(|value| (name.as_str().to_ascii_lowercase(), value.to_string()))
                })
                .collect();
            let body = response
                .bytes()
                .with_context(|| format!("failed to read {} response body", action_label_owned))?
                .to_vec();
            Ok(WfmHttpResponse {
                status: status.as_u16(),
                body,
                retry_after,
                headers,
            })
        },
    )
}

fn execute_wfm_request_with_priority(
    builder: reqwest::blocking::RequestBuilder,
    action_label: &str,
    priority: RequestPriority,
) -> Result<WfmHttpResponse> {
    let response = execute_wfm_bytes_request(builder, priority, action_label, None)?;
    if response.status >= 200 && response.status < 300 {
        return Ok(response);
    }
    Err(extract_wfm_bytes_error(action_label, &response))
}

fn extract_wfm_bytes_error(action_label: &str, response: &WfmHttpResponse) -> anyhow::Error {
    let body = String::from_utf8_lossy(&response.body);
    let trimmed_body = body.trim();
    if trimmed_body.is_empty() {
        anyhow!("{action_label} failed with status {}", response.status)
    } else {
        anyhow!(
            "{action_label} failed with status {}: {}",
            response.status,
            trimmed_body
        )
    }
}

/// Pulls the HTTP status code out of an error message produced by [`extract_wfm_bytes_error`]
/// (which always formats "... failed with status {code} ..."). Returns `None` for errors that
/// don't carry an HTTP status (network failures, our own validation messages).
fn extract_wfm_status_code(message: &str) -> Option<u16> {
    const MARKER: &str = "failed with status ";
    let start = message.find(MARKER)? + MARKER.len();
    message[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse::<u16>()
        .ok()
}

/// Maps an order-mutation failure (create / update / close / delete / visibility) to a clear,
/// user-facing message so a raw `"create sell order failed with status 400: {json}"` never
/// reaches the UI. Mirrors [`friendly_sign_in_error`] for the order paths. Session-expiry text
/// keeps the literal "session expired" so the frontend's re-sign-in prompt still triggers.
fn friendly_order_error(error: &anyhow::Error) -> String {
    if should_attempt_trade_session_reauth(error) {
        return "Your Warframe.Market session expired. Please sign in again.".to_string();
    }
    if is_rate_limit_error(error) {
        return "Warframe.Market is rate-limiting requests right now. Wait a moment, then try again."
            .to_string();
    }

    let message = error.to_string();
    match extract_wfm_status_code(&message) {
        Some(400) => "Warframe.Market rejected this order. Double-check the price, quantity, and rank, then try again.".to_string(),
        Some(403) => "Warframe.Market refused this action. Try signing in again, then retry.".to_string(),
        Some(404) => "That order no longer exists on Warframe.Market. Refresh your listings and try again.".to_string(),
        Some(code) if (500..=599).contains(&code) => "Warframe.Market is having trouble right now. Please try again in a moment.".to_string(),
        Some(_) => "Couldn’t complete that order on Warframe.Market. Please try again.".to_string(),
        None => {
            let lower = message.to_ascii_lowercase();
            if lower.contains("error sending request")
                || lower.contains("timed out")
                || lower.contains("timeout")
                || lower.contains("dns")
                || lower.contains("connection")
            {
                "Couldn’t reach Warframe.Market. Check your connection and try again.".to_string()
            } else {
                // No HTTP status and not a network error → an already-friendly validation
                // message from create_order_inner (e.g. the perTrade / price checks). Pass through.
                message
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Trade market low helpers
// ---------------------------------------------------------------------------

/// Minimal response structs for the WFM V2 item orders endpoint.
/// Only the fields needed to derive the lowest sell price are parsed.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TradeMarketOrderUser {
    #[serde(default)]
    ingame_name: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TradeMarketOrder {
    #[serde(rename = "type")]
    order_type: String,
    platinum: f64,
    #[serde(default)]
    quantity: Option<i64>,
    #[serde(default)]
    rank: Option<i64>,
    #[serde(default)]
    visible: Option<bool>,
    user: TradeMarketOrderUser,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TradeMarketOrdersResponse {
    #[serde(default)]
    data: Vec<TradeMarketOrder>,
}

#[derive(Debug, Clone)]
struct TradeHealthOrder {
    price: f64,
    quantity: i64,
    username: String,
}

#[derive(Debug, Clone)]
struct TradeHealthLiveContext {
    sell_orders: Vec<TradeHealthOrder>,
    market_low: Option<i64>,
    buy_orders: Vec<TradeHealthOrder>,
    /// Highest visible buy bid in the current seller-mode scope.
    top_bid: Option<i64>,
}

#[derive(Debug, Clone)]
struct TradeHealthDecision {
    score: i64,
    label: &'static str,
    tone: &'static str,
    action_label: &'static str,
    action_tone: &'static str,
    outlook_label: &'static str,
    posture_label: &'static str,
    recommended_price: Option<i64>,
    would_realize_loss: bool,
    is_price_war: bool,
    score_factors: Vec<TradeHealthScoreFactor>,
}

fn seller_mode_allows_status(status: Option<&str>, seller_mode: &str) -> bool {
    match status {
        Some("ingame") => true,
        Some("online") => seller_mode == "ingame-online",
        _ => false,
    }
}

fn trade_health_variant_matches(rank: Option<i64>, required_rank: Option<i64>) -> bool {
    match required_rank {
        Some(value) => rank == Some(value),
        None => rank.is_none() || rank == Some(0),
    }
}

fn trade_health_variant_key(rank: Option<i64>) -> String {
    match rank {
        Some(value) => format!("rank:{value}"),
        None => "base".to_string(),
    }
}

fn normalize_trade_health_order(order: TradeMarketOrder) -> Option<TradeHealthOrder> {
    Some(TradeHealthOrder {
        price: order.platinum,
        quantity: order.quantity.unwrap_or(1).max(1),
        username: order.user.ingame_name?,
    })
}

fn count_queue_ahead(
    sell_orders: &[TradeHealthOrder],
    your_price: i64,
    account_name: &str,
) -> (i64, i64, i64) {
    let normalized_account_name = account_name.trim().to_ascii_lowercase();
    let target_price = your_price as f64;
    let mut sellers_ahead = 0_i64;
    let mut quantity_ahead = 0_i64;
    let mut tie_count = 0_i64;

    for order in sell_orders {
        if order.username.trim().to_ascii_lowercase() == normalized_account_name {
            continue;
        }
        // Platinum prices are whole numbers; use a 0.5 tolerance so float rounding can't make a
        // genuinely-equal price read as "cheaper". f64::EPSILON (~2.2e-16) was far too tight.
        if order.price < target_price - 0.5 {
            sellers_ahead += 1;
            quantity_ahead += order.quantity;
        } else if (order.price - target_price).abs() < 0.5 {
            tie_count += 1;
        }
    }

    (sellers_ahead, quantity_ahead, tie_count)
}

/// Compute the health score and, alongside it, the signed factors that produced it so the UI
/// can explain the number. Base starts at 84 ("healthy by default"); each factor pushes it.
/// Average recent acquisition cost (platinum per unit) for an item, from the user's own logged
/// buy trades. Recency-weighted by taking only the most recent buys so an old cheap purchase
/// doesn't misrepresent today's cost basis. Best-effort — returns None on any failure or when
/// there are no logged buys for the slug.
/// Returns `(avg_cost, sample_count)` from the most recent logged buys. The count lets callers
/// judge confidence: a single cheap buy shouldn't drive a "you'd sell at a loss" warning.
fn load_avg_buy_cost(connection: &Connection, username: &str, slug: &str) -> Option<(i64, i64)> {
    let trimmed = slug.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(direct) = load_direct_avg_buy_cost(connection, username, trimmed) {
        return Some(direct);
    }
    // No direct buys — if this is a set, its real cost is what you paid for the parts. Roll the
    // component buys up so an assembled set still gets loss protection (this is where the most
    // capital sits, so it's exactly where the cost floor matters most).
    load_set_component_cost(connection, username, trimmed)
}

/// Cost basis from buys of this exact slug.
fn load_direct_avg_buy_cost(
    connection: &Connection,
    username: &str,
    trimmed: &str,
) -> Option<(i64, i64)> {
    connection
        .query_row(
            "SELECT CAST(ROUND(AVG(platinum)) AS INTEGER), COUNT(*)
             FROM (
               SELECT platinum
               FROM portfolio_trade_log_cache
               WHERE username = ?1 AND slug = ?2 AND order_type = 'buy' AND platinum > 0
               ORDER BY closed_at DESC
               LIMIT 10
             )",
            params![username, trimmed],
            |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, i64>(1)?)),
        )
        .ok()
        .and_then(|(cost, count)| cost.map(|value| (value, count)))
}

/// Cost basis for an assembled set: sum of (average component buy cost x quantity in set).
/// Returns None unless we have a logged buy for EVERY component — a partial roll-up would
/// understate the true cost and weaken the floor rather than protect it. The reported sample
/// count is the weakest component's, so the caller's confidence rule still applies.
fn load_set_component_cost(
    connection: &Connection,
    username: &str,
    set_slug: &str,
) -> Option<(i64, i64)> {
    let mut stmt = connection
        .prepare(
            "SELECT component_slug, quantity_in_set FROM trade_set_component_cache
             WHERE set_slug = ?1",
        )
        .ok()?;
    let components: Vec<(String, i64)> = stmt
        .query_map(params![set_slug], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .ok()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .ok()?;
    if components.is_empty() {
        return None;
    }

    let mut total_cost: i64 = 0;
    let mut weakest_count = i64::MAX;
    for (component_slug, quantity) in components {
        let (cost, count) = load_direct_avg_buy_cost(connection, username, &component_slug)?;
        total_cost = total_cost.saturating_add(cost.saturating_mul(quantity.max(1)));
        weakest_count = weakest_count.min(count);
    }
    if total_cost <= 0 || weakest_count == i64::MAX {
        return None;
    }
    Some((total_cost, weakest_count))
}

/// #14 Record the earliest health prediction we've seen for a live listing (INSERT OR IGNORE
/// keeps the first one, so accuracy reflects the prediction made while the listing was fresh).
/// Best-effort: prediction tracking must never fail a health refresh.
fn record_health_prediction(
    conn: &Connection,
    username: &str,
    order_id: &str,
    slug: &str,
    est_sell_hours: Option<f64>,
    outlook_label: &str,
) {
    let _ = conn.execute(
        "INSERT OR IGNORE INTO health_prediction
           (username, order_id, slug, predicted_at, est_sell_hours, outlook_label)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            username,
            order_id,
            slug,
            format_timestamp(now_utc()).unwrap_or_default(),
            est_sell_hours,
            outlook_label,
        ],
    );
}

/// #14 When a sell order closes, turn its stored prediction into a resolved outcome (how long
/// it actually took vs the ETA), then drop the open prediction. Best-effort.
fn resolve_health_prediction(conn: &Connection, username: &str, order_id: &str) {
    let row = conn
        .query_row(
            "SELECT slug, predicted_at, est_sell_hours FROM health_prediction
             WHERE username = ?1 AND order_id = ?2",
            params![username, order_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<f64>>(2)?,
                ))
            },
        )
        .ok();
    let Some((slug, predicted_at, est_sell_hours)) = row else {
        return;
    };
    let Some(actual_hours) = hours_since(Some(&predicted_at)) else {
        return;
    };
    // "Hit" if it sold within 1.5× the estimate (or if there was no estimate, we can't judge).
    let within_eta = match est_sell_hours {
        Some(est) if est > 0.0 => actual_hours <= est * 1.5,
        _ => false,
    };
    let _ = conn.execute(
        "INSERT INTO health_prediction_outcome
           (username, slug, predicted_at, est_sell_hours, actual_hours, within_eta, recorded_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            username,
            slug,
            predicted_at,
            est_sell_hours,
            actual_hours,
            i64::from(within_eta),
            format_timestamp(now_utc()).unwrap_or_default(),
        ],
    );
    let _ = conn.execute(
        "DELETE FROM health_prediction WHERE username = ?1 AND order_id = ?2",
        params![username, order_id],
    );
}

// ---- Smart Manage: per-listing state + audit log ----

/// RAII in-flight lock so only one health loop can evaluate+apply a given listing at a time.
/// The key is `username|wfm_id|variant`. Dropping the guard releases the listing.
fn smart_apply_inflight() -> &'static Mutex<HashSet<String>> {
    static INFLIGHT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    INFLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

struct SmartApplyGuard {
    key: String,
}

impl SmartApplyGuard {
    fn acquire(key: String) -> Option<Self> {
        let mut set = smart_apply_inflight().lock().ok()?;
        if set.contains(&key) {
            return None;
        }
        set.insert(key.clone());
        Some(SmartApplyGuard { key })
    }
}

impl Drop for SmartApplyGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = smart_apply_inflight().lock() {
            set.remove(&self.key);
        }
    }
}

/// One row of the Smart Manage activity feed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartManageLogEntry {
    pub log_id: i64,
    pub wfm_id: String,
    pub variant_key: String,
    pub slug: String,
    pub item_name: String,
    pub at: String,
    pub old_price: i64,
    pub new_price: i64,
    pub action: String,
    pub reason_code: String,
    pub applied: bool,
    pub preview: bool,
}

/// Explicitly set (or clear) a listing's auto-manage opt-in. `enabled = None` deletes the row so
/// the listing falls back to the global default.
fn set_smart_manage_state(
    conn: &Connection,
    username: &str,
    wfm_id: &str,
    variant_key: &str,
    enabled: Option<bool>,
) -> Result<()> {
    match enabled {
        Some(value) => {
            conn.execute(
                "INSERT INTO smart_manage_state (username, wfm_id, variant_key, enabled, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(username, wfm_id, variant_key)
                 DO UPDATE SET enabled = excluded.enabled, updated_at = excluded.updated_at",
                params![username, wfm_id, variant_key, i64::from(value), format_timestamp(now_utc())?],
            )?;
        }
        None => {
            conn.execute(
                "DELETE FROM smart_manage_state WHERE username = ?1 AND wfm_id = ?2 AND variant_key = ?3",
                params![username, wfm_id, variant_key],
            )?;
        }
    }
    Ok(())
}

/// Whether a listing is auto-managed: an explicit state row wins; otherwise the global default.
fn is_listing_smart_managed(
    conn: &Connection,
    username: &str,
    wfm_id: &str,
    variant_key: &str,
    global_default: bool,
) -> bool {
    conn.query_row(
        "SELECT enabled FROM smart_manage_state WHERE username = ?1 AND wfm_id = ?2 AND variant_key = ?3",
        params![username, wfm_id, variant_key],
        |row| row.get::<_, i64>(0),
    )
    .optional()
    .ok()
    .flatten()
    .map(|value| value == 1)
    .unwrap_or(global_default)
}

#[allow(clippy::too_many_arguments)]
fn insert_smart_manage_log(
    conn: &Connection,
    username: &str,
    order_id: &str,
    wfm_id: &str,
    variant_key: &str,
    slug: &str,
    item_name: &str,
    old_price: i64,
    new_price: i64,
    action: &str,
    reason_code: &str,
    applied: bool,
    preview: bool,
) {
    let _ = conn.execute(
        "INSERT INTO smart_manage_log
           (username, order_id, wfm_id, variant_key, slug, item_name, at, old_price, new_price, action, reason_code, applied, preview)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            username, order_id, wfm_id, variant_key, slug, item_name,
            format_timestamp(now_utc()).unwrap_or_default(),
            old_price, new_price, action, reason_code,
            i64::from(applied), i64::from(preview),
        ],
    );
    // Keep the log bounded (most-recent 500 rows per user).
    let _ = conn.execute(
        "DELETE FROM smart_manage_log WHERE username = ?1 AND log_id NOT IN (
           SELECT log_id FROM smart_manage_log WHERE username = ?1 ORDER BY at DESC LIMIT 500
         )",
        params![username],
    );
}

fn load_smart_manage_log(
    conn: &Connection,
    username: &str,
    limit: i64,
) -> Result<Vec<SmartManageLogEntry>> {
    let mut stmt = conn.prepare(
        "SELECT log_id, wfm_id, variant_key, slug, item_name, at, old_price, new_price, action, reason_code, applied, preview
         FROM smart_manage_log WHERE username = ?1 ORDER BY at DESC LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![username, limit.clamp(1, 500)], |row| {
            Ok(SmartManageLogEntry {
                log_id: row.get(0)?,
                wfm_id: row.get(1)?,
                variant_key: row.get(2)?,
                slug: row.get(3)?,
                item_name: row.get(4)?,
                at: row.get(5)?,
                old_price: row.get(6)?,
                new_price: row.get(7)?,
                action: row.get(8)?,
                reason_code: row.get(9)?,
                applied: row.get::<_, i64>(10)? == 1,
                preview: row.get::<_, i64>(11)? == 1,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Phase 2 self-calibration: when a Smart-Manage-touched listing sells, record what it actually
/// sold for against the price it sat at *before* Smart Manage first moved it. That baseline is
/// the honest counterfactual — "what you'd have sold at if you'd left it alone" — so the running
/// total answers the only question that matters: did auto-repricing actually earn plat?
///
/// Best-effort; a listing Smart Manage never touched simply produces no outcome row.
fn resolve_smart_manage_outcome(
    conn: &Connection,
    username: &str,
    order_id: &str,
    quantity: i64,
) {
    // First applied change gives the pre-Smart-Manage baseline; the last gives the selling price.
    let baseline = conn
        .query_row(
            "SELECT old_price, slug FROM smart_manage_log
             WHERE username = ?1 AND order_id = ?2 AND applied = 1
             ORDER BY at ASC LIMIT 1",
            params![username, order_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .ok()
        .flatten();
    let Some((baseline_price, slug)) = baseline else {
        return;
    };
    let sold_price = conn
        .query_row(
            "SELECT new_price FROM smart_manage_log
             WHERE username = ?1 AND order_id = ?2 AND applied = 1
             ORDER BY at DESC LIMIT 1",
            params![username, order_id],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .ok()
        .flatten();
    let Some(sold_price) = sold_price else {
        return;
    };

    let units = quantity.max(1);
    let delta = (sold_price - baseline_price).saturating_mul(units);
    let _ = conn.execute(
        "INSERT INTO smart_manage_outcome
           (username, order_id, slug, closed_at, baseline_price, sold_price, quantity, delta_plat)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            username,
            order_id,
            slug,
            format_timestamp(now_utc()).unwrap_or_default(),
            baseline_price,
            sold_price,
            units,
            delta,
        ],
    );
}

/// Per-listing strategy overrides. Every field is optional; `None` inherits the global setting.
#[derive(Debug, Clone, Default)]
struct SmartListingOverrides {
    aggressiveness: Option<String>,
    min_price: Option<i64>,
    max_price: Option<i64>,
}

fn load_smart_listing_overrides(
    conn: &Connection,
    username: &str,
    wfm_id: &str,
    variant_key: &str,
) -> SmartListingOverrides {
    conn.query_row(
        "SELECT aggressiveness, min_price, max_price FROM smart_manage_state
         WHERE username = ?1 AND wfm_id = ?2 AND variant_key = ?3",
        params![username, wfm_id, variant_key],
        |row| {
            Ok(SmartListingOverrides {
                aggressiveness: row.get(0)?,
                min_price: row.get(1)?,
                max_price: row.get(2)?,
            })
        },
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or_default()
}

/// Minimum resolved predictions before we let realized sell times bend the pricing model.
const MIN_CALIBRATION_SAMPLES: i64 = 8;
/// Consecutive failed applies on one listing before Smart Manage stops retrying it.
const SMART_FAILURE_STREAK_LIMIT: i64 = 3;

/// Learns how wrong our sell-time estimates have been for this user: median(actual / predicted)
/// over resolved predictions. Feeds `SmartInputs::sell_time_calibration` so the pricing model is
/// corrected by reality instead of trusting its own curve forever. `None` until the sample is big
/// enough to mean anything.
fn sell_time_calibration(conn: &Connection, username: &str) -> Option<f64> {
    let mut ratios: Vec<f64> = conn
        .prepare(
            "SELECT actual_hours / est_sell_hours FROM health_prediction_outcome
             WHERE username = ?1 AND est_sell_hours IS NOT NULL AND est_sell_hours > 0
               AND actual_hours > 0",
        )
        .and_then(|mut stmt| {
            stmt.query_map(params![username], |row| row.get::<_, f64>(0))
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        })
        .unwrap_or_default();
    if (ratios.len() as i64) < MIN_CALIBRATION_SAMPLES {
        return None;
    }
    ratios.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(ratios[ratios.len() / 2])
}

/// How many times in a row we've tried and failed to apply a change to this listing since the
/// last success. Drives the circuit breaker: a listing WFM keeps rejecting (expired session, a
/// payload it won't accept) must stop being retried every cycle and start being visible instead.
fn smart_failure_streak(
    conn: &Connection,
    username: &str,
    wfm_id: &str,
    variant_key: &str,
) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM smart_manage_log
         WHERE username = ?1 AND wfm_id = ?2 AND variant_key = ?3
           AND applied = 0 AND new_price <> old_price
           AND at > COALESCE((SELECT MAX(at) FROM smart_manage_log
                              WHERE username = ?1 AND wfm_id = ?2 AND variant_key = ?3
                                AND applied = 1), '')",
        params![username, wfm_id, variant_key],
        |row| row.get::<_, i64>(0),
    )
    .unwrap_or(0)
}

/// Rate-limit inputs: (applied changes today, timestamp of the last applied change) for a listing.
fn smart_change_rate_state(
    conn: &Connection,
    username: &str,
    wfm_id: &str,
    variant_key: &str,
) -> (i64, Option<String>) {
    let since = format_timestamp(now_utc() - time::Duration::hours(24)).unwrap_or_default();
    let count = conn
        .query_row(
            "SELECT COUNT(*) FROM smart_manage_log
             WHERE username = ?1 AND wfm_id = ?2 AND variant_key = ?3 AND applied = 1 AND at >= ?4",
            params![username, wfm_id, variant_key, since],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0);
    let last = conn
        .query_row(
            "SELECT at FROM smart_manage_log
             WHERE username = ?1 AND wfm_id = ?2 AND variant_key = ?3 AND applied = 1
             ORDER BY at DESC LIMIT 1",
            params![username, wfm_id, variant_key],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten();
    (count, last)
}

/// Emitted when Smart Manage changes (or, in preview mode, would change) a listing's price.
const SMART_MANAGE_EVENT: &str = "wfm-smart-manage-change";

/// Runs the Smart Manage decision for one listing, piggybacking on the live-context already
/// fetched for health (no extra WFM calls). In preview mode it logs the intended change and
/// notifies; live, it also applies the new price via the order-update path. All guardrails
/// (rate limits, cost floor, price-war brake) are enforced here + in `smart_target`.
#[allow(clippy::too_many_arguments)]
fn maybe_run_smart_manage(
    app: &tauri::AppHandle,
    session: &StoredTradeSession,
    order_id: &str,
    wfm_id: &str,
    slug: &str,
    rank: Option<i64>,
    your_price: i64,
    quantity: i64,
    per_trade: i64,
    bulk_tradable: bool,
    visible: bool,
    live_context: &TradeHealthLiveContext,
    cached_context: Option<&crate::market_observatory::CachedTradeHealthContext>,
    cost_basis: Option<i64>,
    seller_mode: &str,
) {
    let settings = match load_settings_for_internal_use(app) {
        Ok(s) => s.smart_manage,
        Err(_) => return,
    };
    let Ok(conn) = open_trades_cache_database(app) else {
        return;
    };
    let username = &session.account.name;
    let variant = crate::recommended_prices::variant_key_for_rank(rank);

    // Global master OR a per-listing opt-in must be on; manual-override rows win.
    if !is_listing_smart_managed(&conn, username, wfm_id, &variant, settings.enabled) {
        return;
    }

    // Competitor prices: everyone but us, outlier-filtered, ascending.
    let normalized_me = username.trim().to_ascii_lowercase();
    let mut competitor_prices: Vec<i64> = live_context
        .sell_orders
        .iter()
        .filter(|order| order.username.trim().to_ascii_lowercase() != normalized_me)
        .map(|order| order.price.round() as i64)
        .filter(|&price| crate::order_flow::is_plausible_price(wfm_id, &variant, price as f64))
        .collect();
    competitor_prices.sort_unstable();

    let is_only_seller = competitor_prices.is_empty();
    let overrides = load_smart_listing_overrides(&conn, username, wfm_id, &variant);
    // A per-listing aggressiveness beats the global one: a cheap fast-moving part and an
    // expensive slow set genuinely want different behaviour.
    let aggressiveness = crate::smart_manage::Aggressiveness::from_wire(
        overrides
            .aggressiveness
            .as_deref()
            .unwrap_or(&settings.aggressiveness),
    );

    // Who holds the floor, and how hard do they defend it? Undercutting a seller who re-lists
    // every few minutes buys a lead that's gone before it can earn anything.
    let floor_defender_rate = live_context
        .sell_orders
        .iter()
        .filter(|order| order.username.trim().to_ascii_lowercase() != normalized_me)
        .min_by(|a, b| a.price.partial_cmp(&b.price).unwrap_or(std::cmp::Ordering::Equal))
        .and_then(|order| {
            crate::order_flow::seller_repricing_rate(wfm_id, &variant, &order.username)
        });

    // Live demand, highest bid first.
    let mut buy_prices: Vec<i64> = live_context
        .buy_orders
        .iter()
        .map(|order| order.price.round() as i64)
        .filter(|&price| price > 0)
        .collect();
    buy_prices.sort_unstable_by(|a, b| b.cmp(a));
    let params =
        crate::smart_manage::SmartParams::from_settings(aggressiveness, settings.min_margin_pct);

    let inputs = crate::smart_manage::SmartInputs {
        your_price,
        // The cost floor is not optional: Smart Manage never prices a listing below what it
        // cost, so a known cost basis always applies.
        cost_basis,
        competitor_prices,
        exit_zone_low: cached_context.and_then(|c| c.exit_zone_low),
        exit_zone_high: cached_context.and_then(|c| c.exit_zone_high),
        daily_volume: cached_context.and_then(|c| c.daily_volume),
        undercut_velocity: cached_context.and_then(|c| c.undercut_velocity),
        buy_depth: live_context.buy_orders.len() as i64,
        confidence_level: cached_context
            .map(|c| c.confidence_level.clone())
            .unwrap_or_else(|| "low".to_string()),
        is_only_seller,
        sell_time_calibration: sell_time_calibration(&conn, username),
        floor_defender_rate,
        buy_prices,
        price_floor_override: overrides.min_price,
        price_ceiling_override: overrides.max_price,
    };

    let decision = crate::smart_manage::smart_target(&inputs, &params);
    let actionable = decision.auto_allowed && decision.should_change;

    // Observability: log the listing's latest conclusion — a real "would/did change", or why it's
    // holding / lacks data — deduped so an unchanged conclusion isn't re-logged every refresh.
    // This keeps the activity feed meaningful even when the engine is (correctly) holding, and
    // runs whether or not we go on to apply below.
    let already_logged = conn
        .query_row(
            "SELECT new_price, action FROM smart_manage_log
             WHERE username = ?1 AND wfm_id = ?2 AND variant_key = ?3
             ORDER BY at DESC LIMIT 1",
            params![username, wfm_id, variant],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .ok()
        .flatten()
        .map(|(price, action)| {
            if actionable {
                price == decision.target_price && action == decision.action.as_str()
            } else {
                // Non-actionable rows are logged as a hold at the current price.
                price == your_price && (action == "hold" || action == "insufficient_data")
            }
        })
        .unwrap_or(false);

    // A non-actionable decision is feed-only: record it once and stop. Log it as a *hold at the
    // current price* rather than as a phantom move — otherwise a sub-threshold "trim 101→71" row
    // is indistinguishable from a change that was attempted and failed, which is exactly how a
    // silently-blocked listing ends up looking like a broken WFM request.
    if !actionable {
        if !already_logged {
            let blocked_reason = if decision.action == crate::smart_manage::SmartAction::InsufficientData {
                decision.reason_code.clone()
            } else if !decision.should_change {
                "below_threshold".to_string()
            } else {
                "blocked_no_data".to_string()
            };
            let log_action = if decision.action == crate::smart_manage::SmartAction::InsufficientData {
                "insufficient_data"
            } else {
                "hold"
            };
            insert_smart_manage_log(
                &conn, username, order_id, wfm_id, &variant, slug, slug,
                your_price, your_price, log_action,
                &blocked_reason, false, false,
            );
            let _ = app.emit(
                SMART_MANAGE_EVENT,
                json!({
                    "wfmId": wfm_id, "slug": slug, "oldPrice": your_price,
                    "newPrice": your_price, "action": log_action,
                    "reasonCode": blocked_reason, "applied": false, "preview": false,
                }),
            );
        }
        return;
    }

    // Concurrency guard: the foreground and background health loops can both evaluate the same
    // listing at once. Hold an in-flight lock across the rate-limit read + apply so two passes
    // can't race the read-before-write and double-reprice. If we can't get it, another pass owns
    // this listing right now — skip.
    let inflight_key = format!("{username}|{wfm_id}|{variant}");
    let _apply_guard = match SmartApplyGuard::acquire(inflight_key) {
        Some(guard) => guard,
        None => return,
    };

    // Circuit breaker: if WFM has rejected this listing repeatedly, stop hammering it. Retrying
    // a request that fails deterministically just burns rate-limit budget and buries the real
    // problem; the listing is reported as stuck instead so the user can see and fix it.
    if smart_failure_streak(&conn, username, wfm_id, &variant) >= SMART_FAILURE_STREAK_LIMIT {
        return;
    }

    // Rate limits are PER ITEM: cap changes/day and enforce a minimum interval between changes on
    // this specific listing (not a global total).
    let (count_today, last_at) = smart_change_rate_state(&conn, username, wfm_id, &variant);
    if count_today >= settings.max_changes_per_day {
        return;
    }
    if let Some(last) = last_at {
        if let Some(ts) = parse_timestamp(&last) {
            if (now_utc() - ts).whole_minutes() < settings.min_interval_minutes {
                return;
            }
        }
    }

    let mut applied = false;
    let update = TradeUpdateListingInput {
        order_id: order_id.to_string(),
        price: decision.target_price,
        quantity,
        rank,
        visible,
        wfm_id: Some(wfm_id.to_string()),
        per_trade: if bulk_tradable { Some(per_trade) } else { None },
    };
    // Verify rather than assume. `update_order_inner` returns the rebuilt overview, so confirming
    // that WFM actually holds the new price is free — and a silently coerced or ignored write is
    // exactly the kind of failure that would otherwise look like a success forever.
    let mut item_name = slug.to_string();
    let mut reason_code = decision.reason_code.clone();
    match update_order_inner(app, &update, "sell", seller_mode, RequestPriority::High) {
        Ok(overview) => {
            let confirmed = overview.sell_orders.iter().find(|o| o.order_id == order_id);
            if let Some(order) = confirmed {
                item_name = order.name.clone();
                applied = order.your_price == decision.target_price;
            } else {
                // The order vanished from the book — treat as unconfirmed rather than applied.
                applied = false;
            }
            if !applied {
                reason_code = format!("{reason_code}+unconfirmed");
                log_feature_error_best_effort(
                    app,
                    "smart-manage",
                    "verify-price",
                    "Smart Manage sent a price change but WFM did not confirm the new price.",
                    &anyhow::anyhow!(
                        "order {order_id} expected {} after update",
                        decision.target_price
                    ),
                );
            }
        }
        Err(error) => {
            log_feature_error_best_effort(
                app,
                "smart-manage",
                "apply-price",
                "Smart Manage failed to apply an auto price change.",
                &error,
            );
        }
    }

    insert_smart_manage_log(
        &conn,
        username,
        order_id,
        wfm_id,
        &variant,
        slug,
        &item_name,
        your_price,
        decision.target_price,
        decision.action.as_str(),
        &reason_code,
        applied,
        false,
    );

    // Surface it: an event for the in-app activity feed + notification/Discord if enabled.
    let _ = app.emit(
        SMART_MANAGE_EVENT,
        json!({
            "wfmId": wfm_id,
            "slug": slug,
            "oldPrice": your_price,
            "newPrice": decision.target_price,
            "action": decision.action.as_str(),
            "reasonCode": reason_code,
            "applied": applied,
            "preview": false,
        }),
    );
    // Whether this actually reaches Discord is decided by the webhook settings alone
    // (Settings -> Discord), so there is no second on/off switch for the same thing here.
    notify_smart_manage_change(
        app,
        slug,
        your_price,
        decision.target_price,
        decision.action.as_str(),
        applied,
        false,
    );
}

/// Backend side of a smart price-change notification: fire the Discord webhook. The in-app /
/// desktop notification is handled on the frontend via the `SMART_MANAGE_EVENT` listener.
fn notify_smart_manage_change(
    app: &tauri::AppHandle,
    slug: &str,
    old_price: i64,
    new_price: i64,
    action: &str,
    applied: bool,
    preview: bool,
) {
    let _ = crate::settings::send_smart_manage_discord_notification_inner(
        app, slug, old_price, new_price, action, applied, preview,
    );
}

/// Estimated hours to sell `quantity` units given a daily sales velocity. None when velocity is
/// unknown or effectively zero (avoids dividing by ~0 and reporting "sells in 4000 hours").
fn estimate_sell_hours(units_ahead: i64, daily_volume: Option<f64>) -> Option<f64> {
    let velocity = daily_volume?;
    if velocity < 0.25 {
        return None;
    }
    // +1: your own unit still has to clear after everything ahead of it.
    let units = (units_ahead.max(0) as f64) + 1.0;
    Some((units / velocity) * 24.0)
}

/// Whole hours between an ISO timestamp and now, if parseable.
fn hours_since(timestamp: Option<&str>) -> Option<f64> {
    let parsed = timestamp.and_then(parse_timestamp)?;
    Some(((now_utc() - parsed).whole_minutes() as f64 / 60.0).max(0.0))
}

fn calculate_trade_health_score(
    price_gap: Option<i64>,
    sellers_ahead: i64,
    quantity_ahead: i64,
    tie_count: i64,
    market_direction: &str,
    liquidity_score: Option<i64>,
    listing_age_hours: Option<f64>,
) -> (i64, Vec<TradeHealthScoreFactor>) {
    let mut score = 84.0;
    let mut factors: Vec<TradeHealthScoreFactor> = Vec::new();
    let mut push = |label: &str, delta: f64| {
        if delta.round() != 0.0 {
            factors.push(TradeHealthScoreFactor {
                label: label.to_string(),
                delta: delta.round() as i64,
            });
        }
    };

    let queue_delta = -(sellers_ahead.min(8) as f64) * 5.0;
    score += queue_delta;
    push("Sellers ahead of you", queue_delta);

    let depth_delta = -(quantity_ahead.min(24) as f64) * 1.4;
    score += depth_delta;
    push("Units queued ahead", depth_delta);

    let tie_delta = -(tie_count.min(5) as f64) * 2.0;
    score += tie_delta;
    push("Sellers tied at your price", tie_delta);

    let gap_delta = match price_gap {
        Some(value) if value <= 0 => 0.0,
        Some(value) => -(value.min(10) as f64) * 3.0,
        None => -10.0,
    };
    score += gap_delta;
    push(
        if price_gap.is_none() { "No live market price" } else { "Priced above market" },
        gap_delta,
    );

    let trend_delta = match market_direction {
        "Rising" => 10.0,
        "Falling" => -8.0,
        _ => 0.0,
    };
    score += trend_delta;
    push(if trend_delta >= 0.0 { "Rising market" } else { "Falling market" }, trend_delta);

    let liquidity_delta = match liquidity_score {
        Some(value) if value >= 75 => 10.0,
        Some(value) if value >= 55 => 4.0,
        Some(value) if value < 35 => -10.0,
        Some(value) if value < 55 => -4.0,
        _ => 0.0,
    };
    score += liquidity_delta;
    push(if liquidity_delta >= 0.0 { "Healthy liquidity" } else { "Thin liquidity" }, liquidity_delta);

    // Stale-listing penalty: an order that has sat unsold for days despite the market moving is
    // less healthy than a fresh one at the same price. Ramps to -12 by ~10 days.
    let age_delta = match listing_age_hours {
        Some(hours) if hours >= 24.0 => -((hours / 24.0).min(10.0) * 1.2),
        _ => 0.0,
    };
    score += age_delta;
    push("Listing sitting unsold", age_delta);

    factors.sort_by(|a, b| b.delta.cmp(&a.delta));
    (score.round().clamp(0.0, 100.0) as i64, factors)
}

fn derive_trade_health_reason(
    decision: &TradeHealthDecision,
    sellers_ahead: i64,
    quantity_ahead: i64,
    context: Option<&CachedTradeHealthContext>,
) -> String {
    let queue_summary = if sellers_ahead <= 0 {
        "You are already sitting at the front of the visible sell queue.".to_string()
    } else if quantity_ahead > 0 {
        format!(
            "{sellers_ahead} cheaper seller{} and {quantity_ahead} unit{} are still ahead of your listing.",
            if sellers_ahead == 1 { "" } else { "s" },
            if quantity_ahead == 1 { "" } else { "s" }
        )
    } else {
        format!(
            "{sellers_ahead} cheaper seller{} are still ahead of your listing.",
            if sellers_ahead == 1 { "" } else { "s" }
        )
    };

    let market_summary = context
        .map(|entry| entry.trend_summary.clone())
        .unwrap_or_else(|| "WarStonks is using live orderbook data only for this listing right now.".to_string());

    if decision.action_label == "Wait for normalization" {
        format!("{market_summary} {queue_summary}")
    } else if decision.action_label == "Reprice to market" {
        format!("{queue_summary} {market_summary}")
    } else {
        format!("{queue_summary} {market_summary}")
    }
}

fn decide_trade_health(
    your_price: i64,
    market_low: Option<i64>,
    competitor_prices: &[i64],
    sellers_ahead: i64,
    quantity_ahead: i64,
    tie_count: i64,
    context: Option<&CachedTradeHealthContext>,
    cost_basis: Option<i64>,
    listing_age_hours: Option<f64>,
    buy_depth: i64,
    per_trade: i64,
) -> TradeHealthDecision {
    // Read the listing's standing once, using the same shared brain as Smart Manage. The key is
    // the *cluster* floor (where the market really holds) rather than the single cheapest listing,
    // so a lone undercut can't tank the score or trigger a pointless "trim to market".
    let posture = crate::smart_manage::assess_market_posture(
        your_price,
        competitor_prices,
        context.and_then(|entry| entry.exit_zone_low),
        context.and_then(|entry| entry.exit_zone_high),
        context.and_then(|entry| entry.daily_volume),
        HEALTH_SELL_HORIZON_HOURS,
        crate::smart_manage::MIN_CLUSTER_DEPTH,
    );
    // Everything below scores/recommends against the cluster floor, not the raw floor.
    let effective_floor = posture.cluster_floor.or(market_low);
    let price_gap = effective_floor.map(|value| your_price - value);
    let market_direction = context
        .map(|entry| entry.trend_direction.as_str())
        .unwrap_or("Flat");
    let liquidity_score = context.and_then(|entry| entry.liquidity_score.map(|value| value.round() as i64));
    // #13 Bulk items (arcanes) clear `per_trade` units per trade, so units-ahead overstates the
    // real wait — a buyer takes a whole batch at once. Deflate the queue depth accordingly.
    let effective_quantity_ahead = if per_trade > 1 {
        (quantity_ahead + per_trade - 1) / per_trade
    } else {
        quantity_ahead
    };
    let (base_score, mut score_factors) = calculate_trade_health_score(
        price_gap,
        sellers_ahead,
        effective_quantity_ahead,
        tie_count,
        market_direction,
        liquidity_score,
        listing_age_hours,
    );
    let mut score = base_score as f64;

    // #10 Buy-side demand: buyers waiting behind the book make a sale likelier even when you're
    // queued; no demand at all is a real red flag the sell-only view can't see.
    let demand_delta: f64 = if buy_depth >= 8 {
        8.0
    } else if buy_depth >= 3 {
        4.0
    } else if buy_depth == 0 {
        -8.0
    } else {
        0.0
    };
    if demand_delta.round() != 0.0 {
        score += demand_delta;
        score_factors.push(TradeHealthScoreFactor {
            label: if demand_delta >= 0.0 { "Buyers waiting" } else { "No live buyers" }.to_string(),
            delta: demand_delta.round() as i64,
        });
    }

    // #11 Price-war detection: a floor being undercut fast is a race to the bottom you usually
    // want to step out of, not chase into.
    let undercut_velocity = context.and_then(|entry| entry.undercut_velocity);
    let is_price_war = undercut_velocity.unwrap_or(0.0) >= 0.45;
    if is_price_war {
        score -= 6.0;
        score_factors.push(TradeHealthScoreFactor {
            label: "Active price war".to_string(),
            delta: -6,
        });
    }

    let score = score.round().clamp(0.0, 100.0) as i64;
    score_factors.sort_by(|a, b| b.delta.cmp(&a.delta));
    let posture_label = if price_gap.unwrap_or_default() < 0 {
        "Leading"
    } else if price_gap == Some(0) && sellers_ahead == 0 {
        "At market"
    } else if price_gap.unwrap_or(99) <= 2 && sellers_ahead <= 2 {
        "Competitive"
    } else if price_gap.unwrap_or(99) <= 5 && sellers_ahead <= 6 {
        "Slightly above"
    } else {
        "Buried"
    };

    // The realistic price to reprice *to* when a move is warranted: the real market floor
    // (the cluster), not a lone undercut. We match the wall rather than chase a troll's price.
    let reprice_target = posture.cluster_floor.filter(|&floor| floor < your_price);
    // Would repricing to the real market lock in a loss vs what we paid?
    let reprice_target_loss =
        matches!((cost_basis, reprice_target), (Some(cost), Some(target)) if target < cost);
    let cluster_gap = price_gap.unwrap_or_default(); // your_price - cluster floor
    let unlikely_to_sell = posture.sell_probability < HEALTH_LOW_SELL_PROBABILITY;
    // The real market floor has dipped below the fair-value zone: the whole market is temporarily
    // underpriced, so chasing it down just locks in the dip. Wait for it to normalize instead.
    let floor_below_fair_value = matches!(
        (context.and_then(|entry| entry.exit_zone_low), posture.cluster_floor),
        (Some(zone_low), Some(floor)) if (floor as f64) + 3.0 < zone_low
    );

    let (action_label, action_tone, outlook_label, recommended_price) = if market_low.is_none() {
        ("Reprice to market", "amber", "Needs a refresh", None)
    } else if is_price_war && cluster_gap > 0 && market_direction != "Rising" {
        // A live race to the bottom: don't chase the floor down — sit out the war.
        ("Wait out price war", "amber", "Floor is dropping fast", None)
    } else if cluster_gap <= 0 {
        // At or below where the market really holds — a healthy, reliable spot. A cheaper listing
        // may exist, but it's a lone undercut that reverts; jumping under it is pure churn.
        if posture.is_lone_undercut {
            ("Hold", "green", "Lone undercut — price reverts", None)
        } else if posture.in_exit_zone {
            ("Hold", "green", "Sells reliably here", None)
        } else {
            ("Hold", "green", "At the market floor", None)
        }
    } else if floor_below_fair_value && market_direction != "Rising" {
        // The market dipped below fair value — don't chase it down, wait for it to recover.
        ("Wait for normalization", "amber", "Do not chase a dip", None)
    } else if reprice_target_loss && market_direction != "Falling" {
        // The market genuinely sits below us, but matching it locks a loss and it isn't actively
        // falling — hold for a better exit rather than sell at a loss.
        ("Hold above cost", "amber", "Repricing would lock a loss", None)
    } else if posture.zone_shifted_below || unlikely_to_sell || cluster_gap >= 6 {
        // The market really moved: the whole fair-value zone is now below us, or we're unlikely to
        // sell at this price, or we're well above the real floor. This is what "reprice" is for.
        ("Reprice to market", "red", "Market moved — unlikely to sell", reprice_target)
    } else if cluster_gap >= HEALTH_MEANINGFUL_GAP {
        // Modestly above the real market (not a lone undercut): a realistic trim to compete —
        // toward the cluster floor, never toward a troll's price.
        ("Trim to compete", "amber", "Above the real market", reprice_target)
    } else if liquidity_score.unwrap_or(60) < 35 {
        ("Low priority listing", "amber", "Thin market", None)
    } else {
        // A hair above the floor (1-2p) with a healthy book: not worth churning over.
        ("Hold", "blue", "Close enough — hold", None)
    };

    let would_realize_loss =
        matches!((cost_basis, recommended_price), (Some(cost), Some(target)) if target < cost);

    let (label, tone) = if score >= 78 {
        ("Strong", "green")
    } else if score >= 62 {
        ("Healthy", "blue")
    } else if score >= 42 {
        ("Watch", "amber")
    } else if score >= 22 {
        ("Weak", "red")
    } else {
        ("Action Needed", "red")
    };

    TradeHealthDecision {
        score,
        label,
        tone,
        action_label,
        action_tone,
        outlook_label,
        posture_label,
        recommended_price,
        would_realize_loss,
        is_price_war,
        score_factors,
    }
}

/// Buy-side mirror of `count_queue_ahead`: how many other buyers are bidding strictly higher
/// than you (ahead of you in the fill queue), plus how many are tied at your bid.
fn count_bids_ahead(
    buy_orders: &[TradeHealthOrder],
    your_bid: i64,
    account_name: &str,
) -> (i64, i64) {
    let normalized_account_name = account_name.trim().to_ascii_lowercase();
    let target = your_bid as f64;
    let mut bids_ahead = 0_i64;
    let mut tie_count = 0_i64;
    for order in buy_orders {
        if order.username.trim().to_ascii_lowercase() == normalized_account_name {
            continue;
        }
        if order.price > target + 0.5 {
            bids_ahead += 1;
        } else if (order.price - target).abs() < 0.5 {
            tie_count += 1;
        }
    }
    (bids_ahead, tie_count)
}

/// Decides health for a BUY order. The logic mirrors sell health but inverts direction: a buy
/// wants to be the *highest* bid, so "outbid" is the buy-side equivalent of "buried". Returns a
/// decision reusing the sell shape (recommended_price = the bid to place to lead the book).
fn decide_buy_health(
    your_bid: i64,
    top_bid: Option<i64>,
    bids_ahead: i64,
    tie_count: i64,
    context: Option<&CachedTradeHealthContext>,
) -> TradeHealthDecision {
    // How far below the leading bid you are (positive = outbid by that many plat).
    let bid_gap = top_bid.map(|top| top - your_bid);
    let market_direction = context
        .map(|entry| entry.trend_direction.as_str())
        .unwrap_or("Flat");
    let liquidity_score = context.and_then(|entry| entry.liquidity_score.map(|value| value.round() as i64));

    let mut score = 84.0;
    let mut factors: Vec<TradeHealthScoreFactor> = Vec::new();
    let mut push = |label: &str, delta: f64| {
        if delta.round() != 0.0 {
            factors.push(TradeHealthScoreFactor { label: label.to_string(), delta: delta.round() as i64 });
        }
    };
    let ahead_delta = -(bids_ahead.min(8) as f64) * 6.0;
    score += ahead_delta;
    push("Buyers bidding higher", ahead_delta);
    let tie_delta = -(tie_count.min(5) as f64) * 2.0;
    score += tie_delta;
    push("Buyers tied at your bid", tie_delta);
    let gap_delta = match bid_gap {
        Some(value) if value <= 0 => 0.0,
        Some(value) => -(value.min(10) as f64) * 3.0,
        None => -10.0,
    };
    score += gap_delta;
    push(if bid_gap.is_none() { "No live bids" } else { "Bidding below the top" }, gap_delta);
    // A falling market is good for a buyer (you may not need to raise); rising is bad.
    let trend_delta = match market_direction {
        "Falling" => 8.0,
        "Rising" => -8.0,
        _ => 0.0,
    };
    score += trend_delta;
    push(if trend_delta >= 0.0 { "Softening prices" } else { "Rising prices" }, trend_delta);
    let liquidity_delta = match liquidity_score {
        Some(value) if value >= 75 => 8.0,
        Some(value) if value < 35 => -8.0,
        _ => 0.0,
    };
    score += liquidity_delta;
    push(if liquidity_delta >= 0.0 { "Healthy liquidity" } else { "Thin liquidity" }, liquidity_delta);
    factors.sort_by(|a, b| b.delta.cmp(&a.delta));
    let score = score.round().clamp(0.0, 100.0) as i64;

    let (action_label, action_tone, outlook_label, recommended_price, posture_label) =
        if top_bid.is_none() {
            ("Hold", "green", "You lead the book", None, "Leading")
        } else if bids_ahead == 0 && bid_gap.unwrap_or_default() >= 0 {
            ("Hold", "green", "Top bid — fills first", None, "Leading")
        } else if bids_ahead <= 2 && bid_gap.unwrap_or(99) <= 2 {
            (
                "Raise by 1-2p",
                "blue",
                "Competitive, close to the top",
                top_bid.map(|top| top.saturating_add(1)),
                "Competitive",
            )
        } else {
            (
                "Match top bid",
                "amber",
                "Outbid — unlikely to fill soon",
                top_bid.map(|top| top.saturating_add(1)),
                "Outbid",
            )
        };

    let (label, tone) = if score >= 78 {
        ("Strong", "green")
    } else if score >= 62 {
        ("Healthy", "blue")
    } else if score >= 42 {
        ("Watch", "amber")
    } else {
        ("Action Needed", "red")
    };

    TradeHealthDecision {
        score,
        label,
        tone,
        action_label,
        action_tone,
        outlook_label,
        posture_label,
        recommended_price,
        would_realize_loss: false,
        is_price_war: false,
        score_factors: factors,
    }
}

/// Fetches the lowest visible sell price for `slug` (optionally filtered by `rank`)
/// from online/ingame sellers, using the given scheduler priority.
fn fetch_trade_health_live_context_inner(
    slug: &str,
    rank: Option<i64>,
    seller_mode: &str,
    priority: RequestPriority,
) -> Result<TradeHealthLiveContext> {
    let client = shared_wfm_client()?;
    let priority_label = match priority {
        RequestPriority::High => "high",
        RequestPriority::Medium => "medium",
        RequestPriority::Low => "low",
        RequestPriority::Instant => "instant",
    };
    let coalesce_key = format!(
        "trade-market-low:{}:{}:{}",
        priority_label,
        slug,
        rank.map_or_else(|| "none".to_string(), |r| r.to_string()),
    );
    let response = execute_wfm_bytes_request(
        client
            .get(format!("{WFM_API_BASE_URL_V2}/orders/item/{slug}"))
            .header("User-Agent", WFM_USER_AGENT)
            .header("Language", "en")
            .header("Platform", "pc")
            .header("Crossplay", "true"),
        priority,
        "request trade market low",
        Some(coalesce_key),
    )?;
    if response.status < 200 || response.status >= 300 {
        return Err(extract_wfm_bytes_error("request trade market low", &response));
    }
    let payload = serde_json::from_slice::<TradeMarketOrdersResponse>(&response.body)
        .context("failed to parse trade market orders response")?;
    let sell_orders = payload
        .data
        .iter()
        .filter(|order| order.order_type == "sell")
        .filter(|order| order.visible.unwrap_or(true))
        .filter(|order| seller_mode_allows_status(order.user.status.as_deref(), seller_mode))
        .filter(|order| trade_health_variant_matches(order.rank, rank))
        .cloned()
        .filter_map(normalize_trade_health_order)
        .collect::<Vec<_>>();

    let market_low = sell_orders
        .iter()
        .map(|order| order.price.round() as i64)
        .min();

    let buy_orders = payload
        .data
        .iter()
        .filter(|order| order.order_type == "buy")
        .filter(|order| order.visible.unwrap_or(true))
        .filter(|order| seller_mode_allows_status(order.user.status.as_deref(), seller_mode))
        .filter(|order| trade_health_variant_matches(order.rank, rank))
        .cloned()
        .filter_map(normalize_trade_health_order)
        .collect::<Vec<_>>();

    let top_bid = buy_orders
        .iter()
        .map(|order| order.price.round() as i64)
        .max();

    Ok(TradeHealthLiveContext {
        sell_orders,
        market_low,
        buy_orders,
        top_bid,
    })
}

fn fetch_sell_order_market_low_inner(
    slug: &str,
    rank: Option<i64>,
    seller_mode: &str,
    priority: RequestPriority,
) -> Result<Option<i64>> {
    Ok(fetch_trade_health_live_context_inner(slug, rank, seller_mode, priority)?.market_low)
}

#[tauri::command]
pub async fn get_trade_sell_order_market_low(
    slug: String,
    rank: Option<i64>,
    seller_mode: String,
    priority: String,
) -> Result<Option<i64>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let priority = RequestPriority::from_wire(Some(priority.trim()), RequestPriority::Low);
        fetch_sell_order_market_low_inner(slug.trim(), rank, seller_mode.trim(), priority)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_trade_sell_order_health(
    app: tauri::AppHandle,
    item_key: Option<String>,
    slug: String,
    rank: Option<i64>,
    your_price: i64,
    seller_mode: String,
    priority: String,
    created_at: Option<String>,
    per_trade: Option<i64>,
    order_id: Option<String>,
    wfm_id: Option<String>,
    quantity: Option<i64>,
    visible: Option<bool>,
    bulk_tradable: Option<bool>,
) -> Result<TradeListingHealth, String> {
    let app_for_work = app.clone();
    let health_order_id = order_id;
    let health_wfm_id = wfm_id;
    let health_quantity = quantity.unwrap_or(1).max(1);
    let health_visible = visible.unwrap_or(true);
    let health_bulk = bulk_tradable.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        let per_trade = per_trade.unwrap_or(1).max(1);
        let priority = RequestPriority::from_wire(Some(priority.trim()), RequestPriority::Low);
        let seller_mode = seller_mode.trim().to_string();
        let live_context =
            fetch_trade_health_live_context_inner(slug.trim(), rank, &seller_mode, priority)?;
        let session = ensure_authenticated_session(&app_for_work)?;
        let observatory = open_market_observatory_database(&app_for_work)?;
        let variant_key = trade_health_variant_key(rank);
        let mut cached_context = item_key.as_deref()
            .map(|value| load_cached_trade_health_context(&observatory, value, &variant_key, &seller_mode))
            .transpose()?
            .flatten();
        // #20 Prefer real-time order-flow undercut velocity (from the firehose) over the
        // snapshot-diff estimate when we have live flow for this item — it reacts to price wars
        // the moment they start, not on the next tracked-snapshot cadence.
        if let Some(wfm_id) = health_wfm_id.as_deref() {
            let flow_variant = crate::recommended_prices::variant_key_for_rank(rank);
            if let Some(flow) = crate::order_flow::flow_stats(wfm_id, &flow_variant) {
                // Require a little history so a single arrival can't fake a price war.
                if flow.sample_seconds >= 300.0 {
                    if let Some(context) = cached_context.as_mut() {
                        context.undercut_velocity = Some(flow.undercut_per_hour);
                    }
                }
            }
        }
        // Cost basis is best-effort: a missing trades cache must not fail health.
        let cost_basis_sample = open_trades_cache_database(&app_for_work)
            .ok()
            .and_then(|conn| load_avg_buy_cost(&conn, &session.account.name, slug.trim()));
        let cost_basis = cost_basis_sample.map(|(cost, _)| cost);
        // #9 Only let cost basis drive a "would lose money" decision when it's backed by more
        // than one logged buy — a single cheap/farmed acquisition isn't a reliable basis.
        let cost_basis_for_decision =
            cost_basis_sample.filter(|(_, count)| *count >= 2).map(|(cost, _)| cost);
        let listing_age_hours = hours_since(created_at.as_deref());
        let (sellers_ahead, quantity_ahead, tie_count) =
            count_queue_ahead(&live_context.sell_orders, your_price, &session.account.name);
        let buy_depth = live_context.buy_orders.len() as i64;
        // Competitor ask prices — own listing excluded, outlier-filtered, ascending — so the
        // decision can reason about the price *cluster*, not just the single cheapest listing.
        let normalized_me = session.account.name.trim().to_ascii_lowercase();
        let health_variant = crate::recommended_prices::variant_key_for_rank(rank);
        let mut competitor_prices: Vec<i64> = live_context
            .sell_orders
            .iter()
            .filter(|order| order.username.trim().to_ascii_lowercase() != normalized_me)
            .map(|order| order.price.round() as i64)
            .filter(|&price| {
                health_wfm_id
                    .as_deref()
                    .map(|wfm_id| {
                        crate::order_flow::is_plausible_price(wfm_id, &health_variant, price as f64)
                    })
                    .unwrap_or(true)
            })
            .collect();
        competitor_prices.sort_unstable();
        let decision = decide_trade_health(
            your_price,
            live_context.market_low,
            &competitor_prices,
            sellers_ahead,
            quantity_ahead,
            tie_count,
            cached_context.as_ref(),
            cost_basis_for_decision,
            listing_age_hours,
            buy_depth,
            per_trade,
        );
        let market_direction = cached_context
            .as_ref()
            .map(|entry| entry.trend_direction.clone())
            .unwrap_or_else(|| "Flat".to_string());
        let price_gap = live_context.market_low.map(|value| your_price - value);
        let reason =
            derive_trade_health_reason(&decision, sellers_ahead, quantity_ahead, cached_context.as_ref());
        let daily_volume = cached_context.as_ref().and_then(|entry| entry.daily_volume);
        // #7 Time-of-day: scale the "now at your price" estimate by the current hour's activity
        // relative to the item's own average, so a 3am estimate isn't quoted at midday pace.
        let hour_factor = cached_context
            .as_ref()
            .and_then(|entry| entry.current_hour_volume_factor);
        let effective_now_volume = match (daily_volume, hour_factor) {
            (Some(volume), Some(factor)) => Some(volume * factor),
            (volume, _) => volume,
        };
        let est_sell_hours_at_price = estimate_sell_hours(quantity_ahead, effective_now_volume);
        // At market low you jump to the front of the queue → nothing ahead of you.
        let est_sell_hours_at_market = estimate_sell_hours(0, effective_now_volume);
        // #12 Rank/variant: you're the sole seller at your variant when nobody is cheaper or tied.
        let is_only_variant_seller = sellers_ahead == 0 && tie_count == 0 && !live_context.sell_orders.is_empty();

        // Smart Manage: reuse the live context we just fetched to (optionally) auto-reprice this
        // listing. No extra WFM calls — it rides on the same health refresh, foreground or the
        // always-on background pass. Best-effort; a smart-manage failure never fails health.
        if let Some(wfm_id) = health_wfm_id.as_deref() {
            if let Some(order_id) = health_order_id.as_deref() {
                maybe_run_smart_manage(
                    &app_for_work,
                    &session,
                    order_id,
                    wfm_id,
                    slug.trim(),
                    rank,
                    your_price,
                    health_quantity,
                    per_trade,
                    health_bulk,
                    health_visible,
                    &live_context,
                    cached_context.as_ref(),
                    cost_basis_for_decision,
                    &seller_mode,
                );
            }
        }

        // #14 Capture this prediction so we can later grade it against the real sale time. Keyed
        // by order_id via the caller — here we only have slug, so record under a slug-scoped id
        // is insufficient; the frontend passes the order_id through `created_at`-adjacent context.
        if let (Some(order_id), Ok(conn)) =
            (health_order_id.as_deref(), open_trades_cache_database(&app_for_work))
        {
            record_health_prediction(
                &conn,
                &session.account.name,
                order_id,
                slug.trim(),
                est_sell_hours_at_price,
                decision.outlook_label,
            );
        }

        Ok::<_, anyhow::Error>(TradeListingHealth {
            refreshed_at: format_timestamp(now_utc())?,
            score: decision.score,
            label: decision.label.to_string(),
            tone: decision.tone.to_string(),
            action_label: decision.action_label.to_string(),
            action_tone: decision.action_tone.to_string(),
            outlook_label: decision.outlook_label.to_string(),
            posture_label: decision.posture_label.to_string(),
            market_direction,
            reason,
            sellers_ahead,
            quantity_ahead,
            tie_count,
            market_low: live_context.market_low,
            price_gap,
            recommended_price: decision.recommended_price,
            liquidity_score: cached_context
                .as_ref()
                .and_then(|entry| entry.liquidity_score.map(|value| value.round() as i64)),
            liquidity_label: cached_context.as_ref().map(|entry| entry.liquidity_label.clone()),
            pressure_label: cached_context.as_ref().map(|entry| entry.pressure_label.clone()),
            daily_volume,
            est_sell_hours_at_price,
            est_sell_hours_at_market,
            cost_basis,
            would_realize_loss: decision.would_realize_loss,
            listing_age_hours,
            score_factors: decision.score_factors.clone(),
            confidence_level: cached_context
                .as_ref()
                .map(|entry| entry.confidence_level.clone())
                .unwrap_or_else(|| "low".to_string()),
            confidence_label: cached_context
                .as_ref()
                .map(|entry| entry.confidence_label.clone())
                .unwrap_or_else(|| "Low confidence".to_string()),
            undercut_velocity: cached_context.as_ref().and_then(|entry| entry.undercut_velocity),
            is_price_war: decision.is_price_war,
            buy_demand: buy_depth,
            is_only_variant_seller,
            is_degraded: cached_context
                .as_ref()
                .map(|entry| entry.is_degraded)
                .unwrap_or(true),
        })
    })
    .await
    .map_err(|error| {
        let error = anyhow!("failed to join trade listing health worker: {error}");
        log_feature_error_best_effort(
            &app,
            "trades-health",
            "refresh-listing-health-join",
            "Failed to join the trade listing health refresh worker.",
            &error,
        );
        "Couldn’t refresh listing health right now.".to_string()
    })?
    .map_err(|error| {
        log_feature_error_best_effort(
            &app,
            "trades-health",
            "refresh-listing-health",
            "Failed to refresh the live trade listing health context.",
            &error,
        );
        "Couldn’t refresh listing health right now.".to_string()
    })
}

#[tauri::command]
pub async fn get_trade_buy_order_health(
    app: tauri::AppHandle,
    item_key: Option<String>,
    slug: String,
    rank: Option<i64>,
    your_price: i64,
    seller_mode: String,
    priority: String,
) -> Result<TradeListingHealth, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let priority = RequestPriority::from_wire(Some(priority.trim()), RequestPriority::Low);
        let seller_mode = seller_mode.trim().to_string();
        let live_context =
            fetch_trade_health_live_context_inner(slug.trim(), rank, &seller_mode, priority)?;
        let session = ensure_authenticated_session(&app_for_work)?;
        let observatory = open_market_observatory_database(&app_for_work)?;
        let variant_key = trade_health_variant_key(rank);
        let cached_context = item_key.as_deref()
            .map(|value| load_cached_trade_health_context(&observatory, value, &variant_key, &seller_mode))
            .transpose()?
            .flatten();
        let (bids_ahead, tie_count) =
            count_bids_ahead(&live_context.buy_orders, your_price, &session.account.name);
        let decision = decide_buy_health(
            your_price,
            live_context.top_bid,
            bids_ahead,
            tie_count,
            cached_context.as_ref(),
        );
        let market_direction = cached_context
            .as_ref()
            .map(|entry| entry.trend_direction.clone())
            .unwrap_or_else(|| "Flat".to_string());
        // For a buy, "price gap" is how far you are below the top bid (positive = outbid).
        let bid_gap = live_context.top_bid.map(|top| top - your_price);
        let queue_summary = if bids_ahead == 0 {
            "You hold the top bid, so you fill before other buyers.".to_string()
        } else {
            format!(
                "{bids_ahead} buyer{} {} bidding above you.",
                if bids_ahead == 1 { "" } else { "s" },
                if bids_ahead == 1 { "is" } else { "are" },
            )
        };
        let market_summary = cached_context
            .as_ref()
            .map(|entry| entry.trend_summary.clone())
            .unwrap_or_else(|| "WarStonks is using live orderbook data only for this bid right now.".to_string());

        Ok::<_, anyhow::Error>(TradeListingHealth {
            refreshed_at: format_timestamp(now_utc())?,
            score: decision.score,
            label: decision.label.to_string(),
            tone: decision.tone.to_string(),
            action_label: decision.action_label.to_string(),
            action_tone: decision.action_tone.to_string(),
            outlook_label: decision.outlook_label.to_string(),
            posture_label: decision.posture_label.to_string(),
            market_direction,
            reason: format!("{queue_summary} {market_summary}"),
            sellers_ahead: bids_ahead,
            quantity_ahead: 0,
            tie_count,
            market_low: live_context.top_bid,
            price_gap: bid_gap,
            recommended_price: decision.recommended_price,
            liquidity_score: cached_context
                .as_ref()
                .and_then(|entry| entry.liquidity_score.map(|value| value.round() as i64)),
            liquidity_label: cached_context.as_ref().map(|entry| entry.liquidity_label.clone()),
            pressure_label: cached_context.as_ref().map(|entry| entry.pressure_label.clone()),
            daily_volume: cached_context.as_ref().and_then(|entry| entry.daily_volume),
            est_sell_hours_at_price: None,
            est_sell_hours_at_market: None,
            cost_basis: None,
            would_realize_loss: false,
            listing_age_hours: None,
            score_factors: decision.score_factors.clone(),
            confidence_level: cached_context
                .as_ref()
                .map(|entry| entry.confidence_level.clone())
                .unwrap_or_else(|| "low".to_string()),
            confidence_label: cached_context
                .as_ref()
                .map(|entry| entry.confidence_label.clone())
                .unwrap_or_else(|| "Low confidence".to_string()),
            undercut_velocity: cached_context.as_ref().and_then(|entry| entry.undercut_velocity),
            is_price_war: false,
            buy_demand: live_context.buy_orders.len() as i64,
            is_only_variant_seller: false,
            is_degraded: cached_context
                .as_ref()
                .map(|entry| entry.is_degraded)
                .unwrap_or(true),
        })
    })
    .await
    .map_err(|error| {
        let error = anyhow!("failed to join trade buy health worker: {error}");
        log_feature_error_best_effort(
            &app,
            "trades-health",
            "refresh-buy-health-join",
            "Failed to join the trade buy order health refresh worker.",
            &error,
        );
        "Couldn’t refresh bid health right now.".to_string()
    })?
    .map_err(|error| {
        log_feature_error_best_effort(
            &app,
            "trades-health",
            "refresh-buy-health",
            "Failed to refresh the live trade buy order health context.",
            &error,
        );
        "Couldn’t refresh bid health right now.".to_string()
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartManageStateEntry {
    pub wfm_id: String,
    pub variant_key: String,
    pub enabled: bool,
    /// Per-listing strategy overrides; `None` means the listing follows the global setting.
    pub aggressiveness: Option<String>,
    pub min_price: Option<i64>,
    pub max_price: Option<i64>,
}

/// Sets (or clears, with `None`) the per-listing strategy overrides. Kept separate from the
/// enable toggle so changing a bound never silently flips auto-manage on or off.
#[tauri::command]
pub async fn set_smart_manage_overrides(
    app: tauri::AppHandle,
    wfm_id: String,
    variant_key: String,
    aggressiveness: Option<String>,
    min_price: Option<i64>,
    max_price: Option<i64>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let session = ensure_authenticated_session(&app)?;
        let conn = open_trades_cache_database(&app)?;
        let username = &session.account.name;
        // A ceiling below the floor is unsatisfiable — reject rather than quietly clamp, so the
        // user finds out at the point they set it instead of wondering why nothing happens.
        if let (Some(min), Some(max)) = (min_price, max_price) {
            if max < min {
                return Err(anyhow::anyhow!(
                    "max price ({max}) cannot be below min price ({min})"
                ));
            }
        }
        conn.execute(
            "INSERT INTO smart_manage_state
               (username, wfm_id, variant_key, enabled, updated_at, aggressiveness, min_price, max_price)
             VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7)
             ON CONFLICT(username, wfm_id, variant_key) DO UPDATE SET
               updated_at = excluded.updated_at,
               aggressiveness = excluded.aggressiveness,
               min_price = excluded.min_price,
               max_price = excluded.max_price",
            params![
                username,
                wfm_id,
                variant_key,
                format_timestamp(now_utc())?,
                aggressiveness,
                min_price,
                max_price,
            ],
        )?;
        Ok::<_, anyhow::Error>(())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Set (or clear) a listing's explicit auto-manage opt-in. `enabled = None` clears the override
/// so the listing follows the global default again.
#[tauri::command]
pub async fn set_smart_manage_for_listing(
    app: tauri::AppHandle,
    wfm_id: String,
    rank: Option<i64>,
    enabled: Option<bool>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let session = ensure_authenticated_session(&app)?;
        let conn = open_trades_cache_database(&app)?;
        let variant = crate::recommended_prices::variant_key_for_rank(rank);
        set_smart_manage_state(&conn, &session.account.name, wfm_id.trim(), &variant, enabled)?;
        Ok::<_, anyhow::Error>(())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// All explicit per-listing smart-manage overrides for the signed-in user (the frontend applies
/// the global default to any listing not present here).
#[tauri::command]
pub async fn get_smart_manage_states(
    app: tauri::AppHandle,
) -> Result<Vec<SmartManageStateEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let session = ensure_authenticated_session(&app)?;
        let conn = open_trades_cache_database(&app)?;
        let mut stmt = conn.prepare(
            "SELECT wfm_id, variant_key, enabled, aggressiveness, min_price, max_price
               FROM smart_manage_state WHERE username = ?1",
        )?;
        let rows = stmt
            .query_map(params![session.account.name], |row| {
                Ok(SmartManageStateEntry {
                    wfm_id: row.get(0)?,
                    variant_key: row.get(1)?,
                    enabled: row.get::<_, i64>(2)? == 1,
                    aggressiveness: row.get(3)?,
                    min_price: row.get(4)?,
                    max_price: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok::<_, anyhow::Error>(rows)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// The Smart Manage activity feed (most recent first).
#[tauri::command]
pub async fn get_smart_manage_log(
    app: tauri::AppHandle,
    limit: Option<i64>,
) -> Result<Vec<SmartManageLogEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let session = ensure_authenticated_session(&app)?;
        let conn = open_trades_cache_database(&app)?;
        load_smart_manage_log(&conn, &session.account.name, limit.unwrap_or(50))
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Realized impact of Smart Manage: how the prices it set compare to what the listings sat at
/// before it touched them, across closed sales.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SmartManageImpact {
    pub sample_count: i64,
    pub total_delta_plat: i64,
    pub avg_delta_plat: f64,
    pub wins: i64,
    pub losses: i64,
    /// Listings the circuit breaker has given up on. Surfaced so a persistently failing write
    /// becomes visible instead of quietly retrying forever.
    pub stuck: Vec<SmartManageStuckListing>,
    /// The learned sell-time correction currently bending the model, once enough sales resolved.
    pub sell_time_calibration: Option<f64>,
}

/// A listing Smart Manage has stopped trying to update after repeated failures.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartManageStuckListing {
    pub wfm_id: String,
    pub variant_key: String,
    pub slug: String,
    pub item_name: String,
    pub failures: i64,
    pub last_reason: String,
    pub last_at: String,
}

#[tauri::command]
pub async fn get_smart_manage_impact(
    app: tauri::AppHandle,
) -> Result<SmartManageImpact, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let session = ensure_authenticated_session(&app)?;
        let conn = open_trades_cache_database(&app)?;
        let (sample_count, total_delta): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(delta_plat), 0) FROM smart_manage_outcome
                 WHERE username = ?1",
                params![session.account.name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap_or((0, 0));
        let wins: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM smart_manage_outcome WHERE username = ?1 AND delta_plat > 0",
                params![session.account.name],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let losses: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM smart_manage_outcome WHERE username = ?1 AND delta_plat < 0",
                params![session.account.name],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let avg_delta_plat = if sample_count > 0 {
            total_delta as f64 / sample_count as f64
        } else {
            0.0
        };
        // Listings whose failure streak has hit the breaker limit.
        let stuck = conn
            .prepare(
                "SELECT wfm_id, variant_key, slug, item_name, COUNT(*) AS failures,
                        MAX(at) AS last_at,
                        (SELECT reason_code FROM smart_manage_log inner_log
                          WHERE inner_log.username = outer_log.username
                            AND inner_log.wfm_id = outer_log.wfm_id
                            AND inner_log.variant_key = outer_log.variant_key
                          ORDER BY at DESC LIMIT 1) AS last_reason
                   FROM smart_manage_log outer_log
                  WHERE username = ?1 AND applied = 0 AND new_price <> old_price
                    AND at > COALESCE((SELECT MAX(at) FROM smart_manage_log ok_log
                                        WHERE ok_log.username = outer_log.username
                                          AND ok_log.wfm_id = outer_log.wfm_id
                                          AND ok_log.variant_key = outer_log.variant_key
                                          AND ok_log.applied = 1), '')
                  GROUP BY wfm_id, variant_key
                 HAVING failures >= ?2
                  ORDER BY last_at DESC",
            )
            .and_then(|mut stmt| {
                stmt.query_map(params![session.account.name, SMART_FAILURE_STREAK_LIMIT], |row| {
                    Ok(SmartManageStuckListing {
                        wfm_id: row.get(0)?,
                        variant_key: row.get(1)?,
                        slug: row.get(2)?,
                        item_name: row.get(3)?,
                        failures: row.get(4)?,
                        last_at: row.get(5)?,
                        last_reason: row.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    })
                })
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            })
            .unwrap_or_default();

        Ok::<_, anyhow::Error>(SmartManageImpact {
            sample_count,
            total_delta_plat: total_delta,
            avg_delta_plat,
            wins,
            losses,
            stuck,
            sell_time_calibration: sell_time_calibration(&conn, &session.account.name),
        })
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Resets the circuit breaker for one listing so Smart Manage will try it again. Clears the
/// failure rows themselves rather than faking a success, so the streak restarts honestly and the
/// per-day change budget isn't consumed by a retry.
#[tauri::command]
pub async fn clear_smart_manage_failures(
    app: tauri::AppHandle,
    wfm_id: String,
    variant_key: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let session = ensure_authenticated_session(&app)?;
        let conn = open_trades_cache_database(&app)?;
        conn.execute(
            "DELETE FROM smart_manage_log
              WHERE username = ?1 AND wfm_id = ?2 AND variant_key = ?3
                AND applied = 0 AND new_price <> old_price
                AND at > COALESCE((SELECT MAX(at) FROM smart_manage_log ok_log
                                    WHERE ok_log.username = ?1 AND ok_log.wfm_id = ?2
                                      AND ok_log.variant_key = ?3 AND ok_log.applied = 1), '')",
            params![session.account.name, wfm_id, variant_key],
        )?;
        Ok::<_, anyhow::Error>(())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

fn fetch_me_with_token(client: &Client, token: &str) -> Result<TradeAccountSummary> {
    let response = execute_wfm_bytes_request(
        send_wfm_request(
            client,
            Method::GET,
            format!("{WFM_API_BASE_URL_V2}/me"),
            Some(token),
        ),
        RequestPriority::Instant,
        "request WFM profile",
        Some("profile:me".to_string()),
    )?;
    if response.status < 200 || response.status >= 300 {
        return Err(extract_wfm_bytes_error("request WFM profile", &response));
    }

    let payload = serde_json::from_slice::<Value>(&response.body)
        .context("failed to parse WFM profile response")?;
    let fetched_at = format_timestamp(now_utc())?;
    parse_account_summary(
        payload
            .get("data")
            .ok_or_else(|| anyhow!("missing WFM profile data"))?,
        &fetched_at,
    )
}

fn resolve_catalog_trade_item_by_slug(
    connection: &Connection,
    slug: &str,
) -> Result<Option<CatalogTradeItemMeta>> {
    let trimmed = slug.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    Ok(item_catalog_v2::lookup_item_v2_inner(connection, trimmed)
        .context("failed to resolve catalog item by slug")?
        .map(catalog_trade_item_meta_from_v2))
}

/// `item_id` (the old catalog's own renumbered rowid) has no v2 equivalent — `item_key` is the
/// stable identity now and lives in `wfm_id` below, same as everywhere else in this module. Left
/// `None` rather than a fabricated number; every caller already treats it as optional.
fn catalog_trade_item_meta_from_v2(item: item_catalog_v2::ItemV2Lookup) -> CatalogTradeItemMeta {
    CatalogTradeItemMeta {
        item_id: None,
        wfm_id: item.item_key,
        slug: item.slug,
        name: item.name_en,
        image_path: item.thumb.or(item.icon),
        max_rank: item.max_rank,
        bulk_tradable: item.bulk_tradable,
    }
}

fn observatory_contains_set_component_slug(connection: &Connection, slug: &str) -> Result<bool> {
    connection
        .query_row(
            "SELECT 1
             FROM set_component_cache
             WHERE component_slug = ?1
             LIMIT 1",
            params![slug],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map(|value| value.is_some())
        .context("failed to check observatory set component membership")
}

fn build_trade_log_entries_from_statistics(
    payload: WfmProfileStatisticsPayload,
) -> Vec<PortfolioTradeLogEntry> {
    let mut entries = payload
        .closed_orders
        .into_iter()
        .filter(|order| matches!(order.order_type.as_str(), "buy" | "sell"))
        .map(|order| PortfolioTradeLogEntry {
            id: order.id,
            item_name: order.item.en.item_name,
            slug: order.item.url_name,
            image_path: order.item.thumb.or(order.item.icon),
            order_type: order.order_type.to_lowercase(),
            source: "wfm".to_string(),
            platinum: order.platinum,
            quantity: order.quantity,
            rank: order.mod_rank,
            closed_at: order.closed_date,
            updated_at: order.updated_at,
            profit: None,
            margin: None,
            status: None,
            keep_item: false,
            group_id: None,
            group_label: None,
            group_total_platinum: None,
            group_item_count: None,
            allocation_total_platinum: None,
            group_sort_order: None,
            allocation_mode: None,
            cost_basis_confidence: None,
            cost_basis_label: None,
            matched_cost: None,
            matched_quantity: None,
            matched_buy_count: 0,
            matched_buy_rows: Vec::new(),
            set_component_rows: Vec::new(),
            profit_formula: None,
            duplicate_risk: false,
        })
        .collect::<Vec<_>>();

    entries.sort_by(|left, right| right.closed_at.cmp(&left.closed_at));
    entries
}

fn build_trade_notification_minute_bucket(value: &str) -> String {
    parse_timestamp(value)
        .and_then(|timestamp| {
            timestamp
                .replace_second(0)
                .ok()
                .and_then(|candidate| candidate.replace_nanosecond(0).ok())
        })
        .and_then(|timestamp| format_timestamp(timestamp).ok())
        .unwrap_or_else(|| value.trim().to_string())
}

fn build_trade_notification_fingerprint(
    order_type: &str,
    total_platinum: i64,
    closed_at: &str,
    items: &[DiscordTradeNotificationItem],
) -> String {
    let mut item_parts = items
        .iter()
        .map(|item| {
            format!(
                "{}:{}:{}",
                normalize_alias_lookup_value(&item.item_name),
                item.quantity.max(1),
                item.rank.unwrap_or(-1)
            )
        })
        .collect::<Vec<_>>();
    item_parts.sort();

    format!(
        "{}|{}|{}|{}",
        order_type.trim().to_lowercase(),
        total_platinum,
        build_trade_notification_minute_bucket(closed_at),
        item_parts.join("|")
    )
}

fn build_trade_owned_sync_key(record: &StoredTradeLogRecord) -> String {
    let total_platinum = record
        .allocation_total_platinum
        .unwrap_or(record.platinum.saturating_mul(record.quantity.max(1)));
    let items = [DiscordTradeNotificationItem {
        item_name: record.item_name.clone(),
        quantity: record.quantity.max(1),
        rank: record.rank,
        image_path: record.image_path.clone(),
    }];

    build_trade_notification_fingerprint(
        &record.order_type,
        total_platinum,
        &record.closed_at,
        &items,
    )
}

fn build_trade_notification_items_from_entry(
    entry: &PortfolioTradeLogEntry,
) -> Vec<DiscordTradeNotificationItem> {
    vec![DiscordTradeNotificationItem {
        item_name: entry.item_name.clone(),
        quantity: entry.quantity.max(1),
        rank: entry.rank,
        image_path: entry.image_path.clone(),
    }]
}

fn build_trade_notification_items_for_wfm_entry(
    app: &tauri::AppHandle,
    entry: &PortfolioTradeLogEntry,
) -> Result<Vec<DiscordTradeNotificationItem>> {
    if !entry.slug.ends_with("_set") {
        return Ok(build_trade_notification_items_from_entry(entry));
    }

    let mut components = load_trade_set_components_for_slug(app, &entry.slug)?;
    if components.is_empty() {
        components = load_trade_set_components_from_map(app, &entry.slug)?;
    }
    if components.is_empty() {
        return Ok(build_trade_notification_items_from_entry(entry));
    }

    let catalog = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let trade_quantity = entry.quantity.max(1);
    let mut items = Vec::new();

    for component in components {
        let meta = resolve_catalog_trade_item_by_slug(&catalog, &component.component_slug)?;
        let name = meta
            .as_ref()
            .map(|entry| entry.name.clone())
            .unwrap_or_else(|| component.component_slug.clone());
        let image_path = meta.and_then(|entry| entry.image_path);
        let quantity = component
            .quantity_in_set
            .max(1)
            .saturating_mul(trade_quantity);

        items.push(DiscordTradeNotificationItem {
            item_name: name,
            quantity,
            rank: None,
            image_path,
        });
    }

    if items.is_empty() {
        return Ok(build_trade_notification_items_from_entry(entry));
    }

    Ok(items)
}

/// Builds notification candidates for stored trade-log entries.
///
/// `source` is carried onto the candidate rather than hardcoded: the same entry shape now
/// arrives from EE.log detection and from a manual WFM import, and the notification
/// bookkeeping (fingerprint dedup, per-source pending retry) keys off it.
fn build_trade_notification_candidates_for_entries(
    app: &tauri::AppHandle,
    entries: &[PortfolioTradeLogEntry],
    source: &str,
) -> Result<Vec<TradeNotificationCandidate>> {
    let mut candidates = Vec::with_capacity(entries.len());

    // One candidate per *trade*, not per row.
    //
    // Rows sharing a `group_id` are one exchange. Normally a set collapses into a single row
    // before this runs, but collapse depends on the catalog knowing the set's components — and
    // when it doesn't, the parts arrive here separately and each fired its own notification.
    // Grouping here makes "one trade, one notification" true regardless of whether the collapse
    // found anything, which is the guarantee that actually matters to the user.
    for group in group_entries_by_trade(entries) {
        let lead = &group[0];
        let mut items = Vec::new();
        for entry in &group {
            items.extend(build_trade_notification_items_for_wfm_entry(app, entry)?);
        }

        let total_platinum: i64 = group
            .iter()
            .map(|entry| {
                entry
                    .allocation_total_platinum
                    .unwrap_or(entry.platinum.saturating_mul(entry.quantity.max(1)))
            })
            .sum();

        let verb = if lead.order_type == "buy" { "Bought" } else { "Sold" };
        let summary_label = if group.len() == 1 {
            format!(
                "{verb} {} x{} for {total_platinum}p",
                lead.item_name,
                lead.quantity.max(1)
            )
        } else {
            let unit_count: i64 = group.iter().map(|entry| entry.quantity.max(1)).sum();
            format!("{verb} {unit_count} items for {total_platinum}p")
        };

        candidates.push(TradeNotificationCandidate {
            fingerprint: build_trade_notification_fingerprint(
                &lead.order_type,
                total_platinum,
                &lead.closed_at,
                &items,
            ),
            source: source.to_string(),
            order_type: lead.order_type.clone(),
            total_platinum,
            closed_at: lead.closed_at.clone(),
            summary_label,
            items,
        });
    }

    Ok(candidates)
}

/// Groups rows into the trades they came from, preserving order.
///
/// Ungrouped rows are their own trade. Rows carrying a `group_id` belong together — that id is
/// the EE.log trade key, so it identifies one physical exchange.
fn group_entries_by_trade(
    entries: &[PortfolioTradeLogEntry],
) -> Vec<Vec<PortfolioTradeLogEntry>> {
    let mut groups: Vec<Vec<PortfolioTradeLogEntry>> = Vec::new();
    let mut index_by_group: HashMap<String, usize> = HashMap::new();

    for entry in entries {
        match &entry.group_id {
            Some(group_id) => match index_by_group.get(group_id) {
                Some(index) => groups[*index].push(entry.clone()),
                None => {
                    index_by_group.insert(group_id.clone(), groups.len());
                    groups.push(vec![entry.clone()]);
                }
            },
            None => groups.push(vec![entry.clone()]),
        }
    }

    groups
}

fn trade_happened_after_session_start(
    candidate: &TradeNotificationCandidate,
    session_started_at: Option<&OffsetDateTime>,
) -> bool {
    let Some(session_started_at) = session_started_at else {
        return false;
    };

    parse_timestamp(&candidate.closed_at)
        .map(|closed_at| closed_at >= *session_started_at)
        .unwrap_or(false)
}

fn send_trade_notification_candidates_inner(
    app: &tauri::AppHandle,
    connection: &Connection,
    username: &str,
    candidates: &[TradeNotificationCandidate],
    _source: &str,
    session_started_at: Option<&OffsetDateTime>,
) -> Result<i64> {
    let mut sent_count = 0_i64;

    for candidate in candidates {
        if !trade_happened_after_session_start(candidate, session_started_at) {
            continue;
        }

        if trade_notification_fingerprint_exists_inner(
            connection,
            username,
            &candidate.fingerprint,
        )? {
            continue;
        }

        // Desktop notification: emit for the frontend regardless of Discord config, so a detected
        // trade pops a native alert (opt-in via the tradeDetected event) the same way Discord does.
        let _ = app.emit(
            TRADE_DETECTED_EVENT,
            json!({
                "orderType": candidate.order_type,
                "totalPlatinum": candidate.total_platinum,
                "summary": candidate.summary_label,
                "itemName": candidate.items.first().map(|item| item.item_name.clone()),
                "itemCount": candidate.items.iter().map(|item| item.quantity.max(1)).sum::<i64>(),
                "source": candidate.source,
            }),
        );

        let _sent = send_trade_detected_discord_notification_inner(
            app,
            &DiscordTradeDetectedNotificationInput {
                source: candidate.source.clone(),
                order_type: candidate.order_type.clone(),
                total_platinum: candidate.total_platinum,
                closed_at: candidate.closed_at.clone(),
                summary_label: candidate.summary_label.clone(),
                items: candidate.items.clone(),
            },
        )?;

        // A detected trade is handled once we've notified (desktop always fires), so fingerprint it
        // regardless of whether Discord is configured — otherwise the same trade re-notifies.
        persist_trade_notification_fingerprint_inner(
            connection,
            username,
            &candidate.fingerprint,
            &candidate.source,
            &candidate.closed_at,
        )?;
        sent_count += 1;
    }

    Ok(sent_count)
}

/// Folds an item name for cross-source comparison: case, spacing and punctuation differ between
/// the game log, AlecaFrame and Warframe.Market ("Nova Prime Chassis", "nova_prime_chassis").
fn normalize_trade_item_name(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether two rows name the same item. A shared catalog slug settles it; otherwise the folded
/// names must agree, which is what an unresolved game-log name has to go on.
fn same_traded_item(left_slug: &str, left_name: &str, right_slug: &str, right_name: &str) -> bool {
    let left_slug = left_slug.trim();
    if !left_slug.is_empty() && left_slug.eq_ignore_ascii_case(right_slug.trim()) {
        return true;
    }
    let left_name = normalize_trade_item_name(left_name);
    !left_name.is_empty() && left_name == normalize_trade_item_name(right_name)
}

/// Seconds between a logged row and a trade of `quantity` made at `time`, or `None` when the row
/// cannot stand for it. `claimed` is how many of the row's units already stand for other trades.
///
/// Normally one row is one trade: equal quantity, within the window. The exception is a
/// Warframe.Market order closed bit by bit: WFM keeps **one** record, dated at the first close,
/// and raises its quantity and `updated_at` at each later one (seen 2026-12-11: opened 12:45,
/// 3 sets, updated 19:02). Such a record stands for several trades between those two moments, up
/// to its quantity.
fn logged_trade_distance(
    record: &StoredTradeLogRecord,
    claimed: i64,
    quantity: i64,
    time: &OffsetDateTime,
) -> Option<i64> {
    let closed = parse_timestamp(&record.closed_at)?;
    let seconds = |other: OffsetDateTime| (other - *time).whole_seconds().abs();
    let last_close = (record.source == "wfm" && record.quantity > 1)
        .then(|| parse_timestamp(&record.updated_at))
        .flatten()
        .filter(|updated| *updated > closed);

    if let Some(last_close) = last_close {
        if claimed + quantity > record.quantity {
            return None;
        }
        let distance = seconds(closed).min(seconds(last_close));
        let between = closed <= *time && *time <= last_close;
        return (between || distance <= TRADE_CROSS_SOURCE_DUPLICATE_WINDOW_SECONDS)
            .then_some(distance);
    }
    if claimed > 0 || record.quantity != quantity {
        return None;
    }
    let distance = seconds(closed);
    (distance <= TRADE_CROSS_SOURCE_DUPLICATE_WINDOW_SECONDS).then_some(distance)
}

/// How far an incoming row is from a stored row that could be the same physical trade, or `None`
/// when it cannot be. The distance is (seconds apart, unit-price difference), compared in that
/// order, so the nearest candidate wins and price only breaks ties.
///
/// The rule (plan: `side-session-notes/…/aleca-import-plan.md`):
/// * **Never between two rows of one source.** Each source gives every trade its own id and
///   timestamp, so two look-alike rows from one source are two trades — the same item sold twice
///   at the same price on the same day must both survive. Their ids keep re-imports idempotent.
/// * Across sources: same side, same item, the same rank when both know it, and the quantity and
///   time rule of [`logged_trade_distance`].
/// * **Price is not part of the identity.** Warframe.Market keeps the listing price, the game the
///   platinum actually paid; a haggled sale is still one sale.
fn cross_source_match_distance(
    record: &StoredTradeLogRecord,
    claimed: i64,
    entry: &PortfolioTradeLogEntry,
    entry_time: &OffsetDateTime,
) -> Option<(i64, i64)> {
    if record.source == entry.source || record.order_type != entry.order_type {
        return None;
    }
    if let (Some(left), Some(right)) = (record.rank, entry.rank) {
        if left != right {
            return None;
        }
    }
    if !same_traded_item(&record.slug, &record.item_name, &entry.slug, &entry.item_name) {
        return None;
    }
    logged_trade_distance(record, claimed, entry.quantity, entry_time)
        .map(|seconds_apart| (seconds_apart, (record.platinum - entry.platinum).abs()))
}

/// The user's own listed unit prices, from the cache the trade overview writes.
///
/// Read from disk rather than fetched: this runs inside trade-log reconciliation, which has no
/// business making a network call. An empty map is normal (never signed in, or no listings) and
/// simply means the split falls back to dividing evenly.
fn load_listed_unit_prices(app: &tauri::AppHandle) -> HashMap<(String, Option<i64>), i64> {
    let Ok(Some(json)) = crate::market_observatory::load_trade_sell_orders_json(app) else {
        return HashMap::new();
    };
    let Ok(orders) = serde_json::from_str::<Vec<crate::opportunities::CachedSellOrder>>(&json) else {
        return HashMap::new();
    };

    let mut prices = HashMap::new();
    let mut ambiguous = HashSet::new();
    for order in orders {
        let key = (order.slug.clone(), order.rank);
        // Two listings for one item at different prices state no single price, so they state
        // nothing usable — better to fall back than to pick one arbitrarily.
        if let Some(existing) = prices.insert(key.clone(), order.your_price) {
            if existing != order.your_price {
                ambiguous.insert(key);
            }
        }
    }
    for key in ambiguous {
        prices.remove(&key);
    }
    prices
}

/// A set found *inside* a group, plus how much of each row it consumed.
struct ContainedSetMatch {
    set: MatchedTradeSet,
    /// Units of each slug the set used up. Whatever is left stays an ordinary trade row.
    consumed: HashMap<String, i64>,
}

/// Finds a complete set among a group's rows, ignoring anything extra.
///
/// The exact matcher requires the group to be *precisely* one set, so trading a set together
/// with two unrelated items recorded five loose parts and no set — losing the "sold as set"
/// status and its cost basis. This one matches a set that is merely *contained* in the group
/// and reports what it consumed, so the remainder can carry on as ordinary rows.
///
/// Larger sets are tried first: a 4-part set that contains a 2-part one should collapse as the
/// 4-part set, not leave two of its own parts loose.
fn match_grouped_trade_to_contained_set(
    group: &[StoredTradeLogRecord],
    set_definitions: &[(TradeSetRootRecord, Vec<TradeSetComponentRecord>)],
) -> Option<ContainedSetMatch> {
    if group.len() < 2 {
        return None;
    }

    let mut available = HashMap::<String, i64>::new();
    for record in group {
        if record.slug.trim().is_empty() || record.quantity <= 0 {
            return None;
        }
        *available.entry(record.slug.clone()).or_insert(0) += record.quantity;
    }

    let mut ordered: Vec<&(TradeSetRootRecord, Vec<TradeSetComponentRecord>)> =
        set_definitions.iter().collect();
    ordered.sort_by(|left, right| right.1.len().cmp(&left.1.len()));

    for (set_root, components) in ordered {
        if components.is_empty() {
            continue;
        }

        // How many whole sets the group can supply — the scarcest component decides.
        let mut set_quantity: Option<i64> = None;
        for component in components {
            let quantity_in_set = component.quantity_in_set.max(1);
            let Some(actual) = available.get(&component.component_slug) else {
                set_quantity = None;
                break;
            };
            let possible = actual / quantity_in_set;
            if possible <= 0 {
                set_quantity = None;
                break;
            }
            set_quantity = Some(match set_quantity {
                Some(existing) => existing.min(possible),
                None => possible,
            });
        }

        let Some(set_quantity) = set_quantity.filter(|value| *value > 0) else {
            continue;
        };

        let consumed = components
            .iter()
            .map(|component| {
                (
                    component.component_slug.clone(),
                    component.quantity_in_set.max(1) * set_quantity,
                )
            })
            .collect();

        return Some(ContainedSetMatch {
            set: MatchedTradeSet {
                slug: set_root.slug.clone(),
                name: set_root.name.clone(),
                image_path: set_root.image_path.clone(),
                quantity: set_quantity,
            },
            consumed,
        });
    }

    None
}

/// A unit price the user themselves put on an item — their own active listing.
pub(crate) type ListingPriceLookup<'a> = dyn Fn(&str, Option<i64>) -> Option<i64> + 'a;

/// Splits a group's platinum between the set it contains and the rows left over.
///
/// **A listing is a stated price, so it is used as one.** If the user has the set listed at 60p
/// and the trade came to 70p, the set takes 60 and the extras share the remaining 10 — which is
/// far closer to the truth than dividing 70 evenly across parts of wildly different value. The
/// same applies to any leftover row the user happens to have listed.
///
/// Rows with no listing split whatever is left, weighted by quantity. Two guards keep this
/// honest rather than merely clever:
///
/// * If the listed prices already come to **more** than was actually paid, they are not what
///   this trade was, so the whole thing falls back to an even split. Trusting them would hand
///   the unlisted rows a negative value.
/// * The set's share is always derived by **subtraction**, so the parts reconcile to the total
///   exactly — the allocation editor rejects a group that does not add up.
fn split_platinum_between_set_and_leftovers(
    group: &[StoredTradeLogRecord],
    consumed: &HashMap<String, i64>,
    total_platinum: i64,
    set_slug: &str,
    set_quantity: i64,
    listing_price: &ListingPriceLookup<'_>,
) -> (i64, Vec<(StoredTradeLogRecord, i64, i64)>) {
    let mut remaining_consumption = consumed.clone();
    let mut leftovers = Vec::new();

    for record in group {
        let taken = remaining_consumption
            .get_mut(&record.slug)
            .map(|left| {
                let take = (*left).min(record.quantity);
                *left -= take;
                take
            })
            .unwrap_or(0);

        let left_over = record.quantity - taken;
        if left_over <= 0 {
            continue;
        }
        leftovers.push((record.clone(), left_over));
    }

    // What the user says each side is worth, where they have said anything at all.
    let set_listed = listing_price(set_slug, None).map(|unit| unit * set_quantity.max(1));
    let leftover_listed: Vec<Option<i64>> = leftovers
        .iter()
        .map(|(record, quantity)| listing_price(&record.slug, record.rank).map(|unit| unit * quantity))
        .collect();

    let claimed: i64 = set_listed.unwrap_or(0) + leftover_listed.iter().flatten().sum::<i64>();
    let all_priced = set_listed.is_some() && leftover_listed.iter().all(Option::is_some);
    let use_listings = claimed > 0 && (claimed <= total_platinum || all_priced);

    if !use_listings {
        // No usable listing information: fall back to each row's existing pro-rata share.
        let priced = leftovers
            .into_iter()
            .map(|(record, quantity)| {
                let row_total = record
                    .allocation_total_platinum
                    .unwrap_or_else(|| record_total_platinum(&record));
                let share = if record.quantity > 0 {
                    (row_total * quantity / record.quantity).max(0)
                } else {
                    0
                };
                (record, quantity, share)
            })
            .collect::<Vec<_>>();
        let leftover_total: i64 = priced.iter().map(|(_, _, share)| *share).sum();
        return ((total_platinum - leftover_total).max(0), priced);
    }

    // Anything the trade was worth beyond the listed prices belongs to the rows with no stated
    // price — that is precisely the "and divide the rest between the unlisted items" case.
    let unlisted_units: i64 = leftovers
        .iter()
        .zip(&leftover_listed)
        .filter(|(_, listed)| listed.is_none())
        .map(|((_, quantity), _)| *quantity)
        .sum();
    let surplus = (total_platinum - claimed).max(0);

    let mut distributed = 0_i64;
    let mut unlisted_seen = 0_i64;
    let priced: Vec<(StoredTradeLogRecord, i64, i64)> = leftovers
        .into_iter()
        .zip(leftover_listed)
        .map(|((record, quantity), listed)| {
            let share = match listed {
                Some(value) => value,
                None if unlisted_units > 0 => {
                    unlisted_seen += quantity;
                    // Last unlisted row mops up the rounding, so nothing is lost to division.
                    let running = surplus * unlisted_seen / unlisted_units;
                    let mine = running - distributed;
                    distributed = running;
                    mine
                }
                None => 0,
            };
            (record, quantity, share)
        })
        .collect();

    let leftover_total: i64 = priced.iter().map(|(_, _, share)| *share).sum();
    ((total_platinum - leftover_total).max(0), priced)
}

fn collapse_grouped_trade_sets(
    records: &[StoredTradeLogRecord],
    set_definitions: &[(TradeSetRootRecord, Vec<TradeSetComponentRecord>)],
    listing_price: &ListingPriceLookup<'_>,
) -> (Vec<StoredTradeLogRecord>, bool) {
    let mut grouped_records = HashMap::<String, Vec<StoredTradeLogRecord>>::new();
    for record in records {
        if let Some(group_id) = &record.group_id {
            grouped_records
                .entry(group_id.clone())
                .or_default()
                .push(record.clone());
        }
    }

    if grouped_records.is_empty() {
        return (records.to_vec(), false);
    }

    let mut collapsed = Vec::with_capacity(records.len());
    let mut seen_group_ids = HashMap::<String, bool>::new();
    let mut changed = false;
    // One-to-one, as in `append_trade_entries_counted`: one logged set sale can stand for one
    // collapsed group, never two. Two set sales minutes apart must not both vanish into one row.
    // Counted in units, because one Warframe.Market order can stand for several trades.
    let mut claimed_set_units = HashMap::<String, i64>::new();

    // A collapsed set is persisted under a deterministic id (`af-set-{group_id}`), so a later
    // load sees BOTH that stored row and the original grouped rows it was built from. Collapsing
    // again would emit a second copy of the same set. Anything already present under that id is
    // recorded up front so the group it came from is dropped instead of re-collapsed.
    let persisted_collapsed_ids: HashSet<&str> = records
        .iter()
        .filter(|record| record.group_id.is_none())
        .map(|record| record.id.as_str())
        .collect();

    for record in records {
        let Some(group_id) = &record.group_id else {
            collapsed.push(record.clone());
            continue;
        };

        if seen_group_ids.contains_key(group_id) {
            continue;
        }
        seen_group_ids.insert(group_id.clone(), true);

        let Some(group) = grouped_records.get(group_id) else {
            continue;
        };
        let contained = match_grouped_trade_to_contained_set(group, set_definitions);

        // This group was already collapsed and persisted on an earlier run; that stored row is
        // passing through this same loop, so the group itself must not produce a second one.
        // What is left of the group then is either its old parts (dropped) or the extras that
        // were traded along with the set, which still carry the group id and must stay.
        if persisted_collapsed_ids.contains(format!("af-set-{group_id}").as_str()) {
            if contained.is_none() && group.iter().all(|entry| !entry.slug.trim().is_empty()) {
                collapsed.extend(group.iter().cloned());
            } else {
                changed = true;
            }
            continue;
        }

        let Some(contained) = contained else {
            collapsed.extend(group.iter().cloned());
            continue;
        };
        let matched_set = contained.set;

        let total_platinum = group
            .first()
            .and_then(|entry| entry.group_total_platinum)
            .unwrap_or_else(|| group.iter().map(record_total_platinum).sum::<i64>());

        // A group can contain a set *plus* unrelated items. The set takes its share and the
        // extras stay as ordinary rows rather than being swallowed into it.
        let (set_platinum, leftovers) = split_platinum_between_set_and_leftovers(
            group,
            &contained.consumed,
            total_platinum,
            &matched_set.slug,
            matched_set.quantity,
            listing_price,
        );

        let average_unit_platinum = if matched_set.quantity > 0 {
            (set_platinum + (matched_set.quantity / 2)) / matched_set.quantity
        } else {
            set_platinum
        };

        // Skip adding this collapsed set if the SAME sale was already logged by another source
        // (WFM order close, or a manual "mark as sold" that WFM then reports). This is the
        // cross-source dedup that stops one physical set sale showing up twice.
        //
        // It uses a wider window than the same-source import dedup: WFM's order-close time, the
        // in-game trade time AlecaFrame reports, and a manual mark-sold click can legitimately be
        // minutes apart for one sale. Guarded to a *different* source so two genuine same-source
        // set sales of the same quantity are never merged.
        let group_time = parse_timestamp(&group[0].closed_at);
        let duplicate_of = records
            .iter()
            .filter(|candidate| candidate.group_id.as_deref() != Some(group_id.as_str()))
            .filter(|candidate| candidate.source != group[0].source)
            .filter(|candidate| {
                candidate.order_type == group[0].order_type && candidate.slug == matched_set.slug
            })
            .filter_map(|candidate| {
                let claimed = claimed_set_units.get(&candidate.id).copied().unwrap_or(0);
                logged_trade_distance(candidate, claimed, matched_set.quantity, group_time.as_ref()?)
                    .map(|distance| (distance, candidate))
            })
            // The nearest, not the first: the first may belong to another sale minutes away.
            .min_by_key(|(distance, _)| *distance)
            .map(|(_, candidate)| candidate);

        changed = true;

        // Emitted whether or not the set row survives dedup — they are separate goods that were
        // in the same trade, not part of the set.
        for (record, quantity, share) in leftovers {
            collapsed.push(StoredTradeLogRecord {
                quantity,
                allocation_total_platinum: Some(share),
                platinum: if quantity > 0 { share / quantity } else { share },
                ..record
            });
        }

        if let Some(candidate) = duplicate_of {
            *claimed_set_units.entry(candidate.id.clone()).or_insert(0) += matched_set.quantity;
            continue;
        }

        let keep_item = group.iter().any(|entry| entry.keep_item);
        collapsed.push(StoredTradeLogRecord {
            id: format!("af-set-{group_id}"),
            item_name: matched_set.name,
            slug: matched_set.slug,
            image_path: matched_set.image_path,
            order_type: group[0].order_type.clone(),
            source: group[0].source.clone(),
            platinum: average_unit_platinum,
            quantity: matched_set.quantity,
            rank: None,
            closed_at: group[0].closed_at.clone(),
            updated_at: group[0].updated_at.clone(),
            keep_item,
            group_id: None,
            group_label: None,
            group_total_platinum: None,
            group_item_count: None,
            allocation_total_platinum: Some(set_platinum),
            group_sort_order: None,
            // A collapsed set is one row with no `group_id`, so it is never asked for an
            // allocation mode — the split it replaced is gone.
            allocation_mode: None,
        });
    }

    (collapsed, changed)
}

fn fetch_profile_trade_log_inner_with_priority(
    username: &str,
    priority: RequestPriority,
) -> Result<Vec<PortfolioTradeLogEntry>> {
    let trimmed_username = username.trim();
    if trimmed_username.is_empty() {
        return Err(anyhow!("Username is required to load the trade log."));
    }

    let client = shared_wfm_client()?;
    let mut url = reqwest::Url::parse(&format!("{WFM_API_BASE_URL_V1}/profile/"))
        .context("failed to build WFM trade history url")?;
    url.path_segments_mut()
        .map_err(|_| anyhow!("failed to build WFM trade history path"))?
        .push(trimmed_username)
        .push("statistics");

    let response = execute_wfm_bytes_request(
        client
            .get(url.clone())
            .header("User-Agent", WFM_USER_AGENT)
            .header("Accept", "application/json"),
        priority,
        "request WFM trade history",
        Some(format!("trade-history:{}", url)),
    )?;
    if response.status < 200 || response.status >= 300 {
        let body = String::from_utf8_lossy(&response.body);
        let trimmed = body.trim();
        return Err(if trimmed.is_empty() {
            anyhow!(
                "request WFM trade history failed with status {}",
                response.status
            )
        } else {
            anyhow!(
                "request WFM trade history failed with status {}: {}",
                response.status,
                trimmed
            )
        });
    }
    let payload = serde_json::from_slice::<WfmProfileStatisticsResponse>(&response.body)
        .context("failed to parse WFM trade history response")?;

    Ok(build_trade_log_entries_from_statistics(payload.payload))
}

pub(crate) fn load_stored_trade_log_records_inner(
    connection: &Connection,
    username: &str,
) -> Result<Vec<StoredTradeLogRecord>> {
    let trimmed_username = username.trim();
    if trimmed_username.is_empty() {
        return Err(anyhow!("Username is required to load the trade log."));
    }

    let mut statement = connection
        .prepare(
            "
            SELECT
              cache.order_id,
              cache.item_name,
              cache.slug,
              cache.image_path,
              cache.order_type,
              cache.source,
              cache.platinum,
              cache.quantity,
              cache.rank,
              cache.closed_at,
              cache.updated_at,
              COALESCE(overrides.keep_item, cache.keep_item, 0),
              cache.group_id,
              cache.group_label,
              cache.group_total_platinum,
              cache.group_item_count,
              cache.allocation_total_platinum,
              cache.group_sort_order,
              cache.allocation_mode
            FROM portfolio_trade_log_cache AS cache
            LEFT JOIN portfolio_trade_log_overrides AS overrides
              ON overrides.username = cache.username
             AND overrides.order_id = cache.order_id
            WHERE cache.username = ?1
              -- Orphans: rows with no close time. A trade that cannot be placed in time
              -- cannot be sorted, matched to a buy lot, or counted in a period's P&L, and
              -- one sitting at the bottom of the log with a blank date is worse than absent.
              -- The EE.log tailer used to produce these when it attached mid-session without
              -- reading the log's header; the rows are left in the table rather than deleted,
              -- but they are excluded from every read, so nothing downstream can use them.
              AND TRIM(COALESCE(cache.closed_at, '')) <> ''
            ORDER BY cache.closed_at ASC, cache.updated_at ASC, cache.order_id ASC
            ",
        )
        .context("failed to prepare stored trade log query")?;

    let rows = statement
        .query_map(params![trimmed_username], |row| {
            Ok(StoredTradeLogRecord {
                id: row.get(0)?,
                item_name: row.get(1)?,
                slug: row.get(2)?,
                image_path: row.get(3)?,
                order_type: row.get(4)?,
                source: row.get(5)?,
                platinum: row.get(6)?,
                quantity: row.get(7)?,
                rank: row.get(8)?,
                closed_at: row.get(9)?,
                updated_at: row.get(10)?,
                keep_item: row.get::<_, i64>(11)? != 0,
                group_id: row.get(12)?,
                group_label: row.get(13)?,
                group_total_platinum: row.get(14)?,
                group_item_count: row.get(15)?,
                allocation_total_platinum: row.get(16)?,
                group_sort_order: row.get(17)?,
                allocation_mode: row.get(18)?,
            })
        })
        .context("failed to read stored trade log rows")?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to collect stored trade log rows")?;

    Ok(reresolve_records_against_catalog(rows))
}

/// Re-points every cached row's catalog-derived fields (display name, slug, image) at the item
/// catalog.
///
/// The trade-log cache stores whatever those were at import time. Rows imported before an item
/// could be resolved kept a raw in-game class name and a slug derived from it (e.g.
/// `ZarimanShipFuselageComponent` / `zarimanshipfuselagecomponent`), and nothing ever revisited
/// them — so improved resolution only helped *new* imports while old rows stayed wrong forever,
/// and set-collapsing (which matches on component slugs) kept failing for them.
///
/// Treating these three fields as disposable and re-deriving them on read means the catalog is
/// always the answer, and a resolution fix retroactively repairs existing history with no
/// migration. A row the catalog still can't resolve is left exactly as it was.
fn reresolve_records_against_catalog(
    records: Vec<StoredTradeLogRecord>,
) -> Vec<StoredTradeLogRecord> {
    match crate::item_catalog_v2::open_catalog_v2_from_remembered_path() {
        Some(catalog) => reresolve_records(records, &catalog),
        None => records,
    }
}

fn reresolve_records(
    mut records: Vec<StoredTradeLogRecord>,
    catalog: &Connection,
) -> Vec<StoredTradeLogRecord> {
    // One lookup per distinct identifier, not per row — a long trade log repeats items heavily.
    // The name is part of it: every unresolved row has the same empty slug, and keyed by slug
    // alone the first one's answer would rename all the others.
    let mut resolved =
        HashMap::<(String, String), Option<(String, String, Option<String>)>>::new();
    for record in &mut records {
        // Logged before the app knew the game's written ranks: "Sensate Shot (UNCOMMON RANK 0)".
        if record.slug.trim().is_empty() {
            let (name, rank) = crate::ee_log::split_rank_suffix(&record.item_name);
            if name.len() != record.item_name.len() {
                record.rank = record.rank.or(rank);
                record.item_name = name.to_string();
            }
        }
        let key = (record.slug.clone(), record.item_name.clone());
        let entry = resolved.entry(key).or_insert_with(|| {
            crate::item_catalog_v2::lookup_item_v2_inner(catalog, &record.slug)
                .ok()
                .flatten()
                .or_else(|| {
                    crate::item_catalog_v2::lookup_traded_item(catalog, &record.item_name)
                        .ok()
                        .flatten()
                })
                .map(|item| (item.name_en, item.slug, item.preferred_image))
        });
        if let Some((name, slug, image)) = entry {
            record.item_name = name.clone();
            record.slug = slug.clone();
            record.image_path = image.clone().or_else(|| record.image_path.take());
        }
    }
    records
}

fn load_trade_log_last_updated_at(
    connection: &Connection,
    username: &str,
) -> Result<Option<String>> {
    connection
        .query_row(
            "
            SELECT last_updated_at
            FROM portfolio_trade_log_cache_meta
            WHERE username = ?1
            ",
            params![username.trim()],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .context("failed to read cached trade log metadata")
}

fn trade_notification_fingerprint_exists_inner(
    connection: &Connection,
    username: &str,
    fingerprint: &str,
) -> Result<bool> {
    Ok(connection
        .query_row(
            "
            SELECT 1
            FROM portfolio_trade_log_notifications
            WHERE username = ?1
              AND fingerprint = ?2
            LIMIT 1
            ",
            params![username.trim(), fingerprint.trim()],
            |_row| Ok(()),
        )
        .optional()
        .context("failed to read trade notification fingerprint")?
        .is_some())
}

fn persist_trade_notification_fingerprint_inner(
    connection: &Connection,
    username: &str,
    fingerprint: &str,
    source: &str,
    closed_at: &str,
) -> Result<()> {
    let notified_at = format_timestamp(now_utc())?;
    connection
        .execute(
            "
            INSERT OR IGNORE INTO portfolio_trade_log_notifications (
              username,
              fingerprint,
              source,
              notified_at,
              closed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5)
            ",
            params![
                username.trim(),
                fingerprint.trim(),
                source.trim(),
                notified_at,
                closed_at.trim(),
            ],
        )
        .context("failed to persist trade notification fingerprint")?;
    Ok(())
}

/// What [`append_trade_entries_counted`] did with one batch, counted in **trades** (a
/// multi-item trade is one), for the import's "Imported 12, skipped 40" line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TradeAppendCounts {
    pub(crate) added: i64,
    pub(crate) already_in_log: i64,
    /// Multi-item trades where some items matched a trade already in the log and some did not.
    /// Skipped whole: half a trade, carrying part of the platinum, would be worse than none.
    pub(crate) needs_a_look: i64,
}

/// Test-only door onto the dedup, so `ee_log_shadow` can assert that what its converter emits
/// actually survives into the log. The two halves of the multi-copy bug were each invisible in
/// their own module's tests; only the pair shows it.
#[cfg(test)]
pub(crate) fn append_unique_trade_entries_for_test(
    existing: &[PortfolioTradeLogEntry],
    incoming: &[PortfolioTradeLogEntry],
) -> Vec<PortfolioTradeLogEntry> {
    append_unique_trade_entries(existing, incoming)
}

/// Test-only door for the import scenarios in `alecaframe_trades`, which need the counts.
#[cfg(test)]
pub(crate) fn append_trade_entries_counted_for_test(
    existing: &[PortfolioTradeLogEntry],
    incoming: &[PortfolioTradeLogEntry],
) -> (Vec<PortfolioTradeLogEntry>, TradeAppendCounts) {
    append_trade_entries_counted(existing, incoming)
}

#[cfg(test)]
fn append_unique_trade_entries(
    existing: &[PortfolioTradeLogEntry],
    incoming: &[PortfolioTradeLogEntry],
) -> Vec<PortfolioTradeLogEntry> {
    append_trade_entries_counted(existing, incoming).0
}

/// The unclaimed rows of one trade from another source that moved exactly the same goods as
/// `unit`, only split into rows differently; the nearest in time if there are several.
///
/// AlecaFrame lists one arcane at two ranks as two entries, both without a rank. The game log no
/// longer writes arcane ranks, so it records them as one row of both. Row by row the quantities
/// disagree; as a trade, side, time and goods are identical.
fn same_trade_split_differently(
    pool: &[(StoredTradeLogRecord, i64)],
    unit: &[&PortfolioTradeLogEntry],
) -> Option<Vec<usize>> {
    let first = unit.first()?;
    let unit_time = parse_timestamp(&first.closed_at)?;
    let sells_item_of_unit = |record: &StoredTradeLogRecord| {
        unit.iter()
            .any(|entry| same_traded_item(&record.slug, &record.item_name, &entry.slug, &entry.item_name))
    };

    let mut trades = HashMap::<(&str, &str), Vec<usize>>::new();
    for (index, (record, _)) in pool.iter().enumerate() {
        if record.source != first.source && record.order_type == first.order_type {
            let trade = record.group_id.as_deref().unwrap_or(&record.id);
            trades.entry((record.source.as_str(), trade)).or_default().push(index);
        }
    }

    trades
        .into_values()
        .filter(|rows| {
            // Same row count means the row-by-row rule already had its say.
            rows.len() != unit.len()
                && rows.iter().all(|&index| pool[index].1 == 0 && sells_item_of_unit(&pool[index].0))
                && unit.iter().all(|entry| {
                    let same = |slug: &str, name: &str| {
                        same_traded_item(slug, name, &entry.slug, &entry.item_name)
                    };
                    let stored = rows.iter().map(|&index| &pool[index].0).filter(|record| same(&record.slug, &record.item_name));
                    let incoming = unit.iter().filter(|other| same(&other.slug, &other.item_name));
                    // Two known, different ranks are different goods.
                    let ranks_agree = stored.clone().all(|record| {
                        record.rank.is_none()
                            || incoming.clone().any(|other| other.rank.is_none() || other.rank == record.rank)
                    });
                    ranks_agree
                        && stored.map(|record| record.quantity).sum::<i64>()
                            == incoming.map(|other| other.quantity).sum::<i64>()
                })
        })
        .filter_map(|rows| {
            let seconds = (parse_timestamp(&pool[rows[0]].0.closed_at)? - unit_time).whole_seconds().abs();
            (seconds <= TRADE_CROSS_SOURCE_DUPLICATE_WINDOW_SECONDS).then_some((seconds, rows))
        })
        .min()
        .map(|(_, rows)| rows)
}

/// Appends the incoming rows that are not already in the log. Only ever appends.
///
/// Works on whole trades: a multi-item trade (rows sharing a `group_id`) is one unit.
/// 1. **Exact:** a unit whose row id is stored, or whose group was already collapsed into its
///    `af-set-{group_id}` row, is already in the log. Every source's ids are deterministic, so
///    re-running an import never adds anything.
/// 2. **Cross-source:** each row is matched by [`cross_source_match_distance`], nearest first.
///    **One-to-one**: a stored row absorbs at most one incoming row, so two real sales of the same
///    item minutes apart are not both swallowed by one record of the first. Accepted rows join
///    the pool at once, so a batch cannot duplicate itself either.
/// 3. A unit is a duplicate when every row matched, or when another source's trade moved the same
///    goods split into other rows ([`same_trade_split_differently`]); new when no row matched;
///    and skipped as "needs a look" when only some did.
fn append_trade_entries_counted(
    existing: &[PortfolioTradeLogEntry],
    incoming: &[PortfolioTradeLogEntry],
) -> (Vec<PortfolioTradeLogEntry>, TradeAppendCounts) {
    // Each logged row with how many of its units already stand for an incoming trade.
    let mut pool: Vec<(StoredTradeLogRecord, i64)> = existing
        .iter()
        .map(|entry| (build_stored_trade_record_from_entry(entry), 0))
        .collect();
    let mut ids: HashSet<String> = existing.iter().map(|entry| entry.id.clone()).collect();
    let mut combined = existing.to_vec();
    let mut counts = TradeAppendCounts::default();

    // Units in first-seen order. A group id is only unique within its source.
    let mut units: Vec<Vec<&PortfolioTradeLogEntry>> = Vec::new();
    let mut unit_index = HashMap::<(String, String), usize>::new();
    for entry in incoming {
        match &entry.group_id {
            Some(group_id) => {
                let key = (entry.source.clone(), group_id.clone());
                match unit_index.get(&key) {
                    Some(&index) => units[index].push(entry),
                    None => {
                        unit_index.insert(key, units.len());
                        units.push(vec![entry]);
                    }
                }
            }
            None => units.push(vec![entry]),
        }
    }

    for unit in units {
        let collapsed_id = unit[0]
            .group_id
            .as_ref()
            .map(|group_id| format!("af-set-{group_id}"));
        if unit.iter().any(|entry| ids.contains(&entry.id))
            || collapsed_id.is_some_and(|id| ids.contains(&id))
        {
            counts.already_in_log += 1;
            continue;
        }

        let mut claimed_here: Vec<(usize, i64)> = Vec::new();
        for entry in &unit {
            let Some(entry_time) = parse_timestamp(&entry.closed_at) else {
                continue;
            };
            let best = pool
                .iter()
                .enumerate()
                .filter(|(index, _)| !claimed_here.iter().any(|(taken, _)| taken == index))
                .filter_map(|(index, (record, claimed))| {
                    cross_source_match_distance(record, *claimed, entry, &entry_time)
                        .map(|distance| (distance, index))
                })
                .min();
            if let Some((_, index)) = best {
                claimed_here.push((index, entry.quantity));
            }
        }

        // Row by row first; then the trade as a whole, for sources that split it differently.
        let duplicate_of = if claimed_here.len() == unit.len() {
            Some(std::mem::take(&mut claimed_here))
        } else {
            same_trade_split_differently(&pool, &unit)
                .map(|rows| rows.into_iter().map(|index| (index, pool[index].0.quantity)).collect())
        };

        if let Some(rows) = duplicate_of {
            for (index, quantity) in rows {
                pool[index].1 += quantity;
            }
            counts.already_in_log += 1;
        } else if claimed_here.is_empty() {
            for entry in unit {
                ids.insert(entry.id.clone());
                pool.push((build_stored_trade_record_from_entry(entry), 0));
                combined.push(entry.clone());
            }
            counts.added += 1;
        } else {
            counts.needs_a_look += 1;
        }
    }

    (combined, counts)
}

fn has_complete_derived_trade_log_state(connection: &Connection, username: &str) -> Result<bool> {
    let trimmed_username = username.trim();
    let cached_count = connection
        .query_row(
            "
            SELECT COUNT(*)
            FROM portfolio_trade_log_cache
            WHERE username = ?1
            ",
            params![trimmed_username],
            |row| row.get::<_, i64>(0),
        )
        .context("failed to count cached trade log rows")?;

    if cached_count == 0 {
        return Ok(true);
    }

    let derived_count = connection
        .query_row(
            "
            SELECT COUNT(*)
            FROM portfolio_trade_log_derived
            WHERE username = ?1
            ",
            params![trimmed_username],
            |row| row.get::<_, i64>(0),
        )
        .context("failed to count derived trade log rows")?;

    if cached_count != derived_count {
        return Ok(false);
    }

    let current_version_count = connection
        .query_row(
            "
            SELECT COUNT(*)
            FROM portfolio_trade_log_derived
            WHERE username = ?1
              AND derived_version = ?2
            ",
            params![trimmed_username, TRADE_LOG_DERIVED_VERSION],
            |row| row.get::<_, i64>(0),
        )
        .context("failed to count current-version derived trade log rows")?;

    Ok(cached_count == current_version_count)
}

fn fetch_cached_trade_set_components(
    connection: &Connection,
    set_slug: &str,
) -> Result<Vec<TradeSetComponentRecord>> {
    let mut statement = connection
        .prepare(
            "
            SELECT component_slug, quantity_in_set, fetched_at
            FROM trade_set_component_cache
            WHERE set_slug = ?1
            ORDER BY sort_order ASC, component_slug ASC
            ",
        )
        .context("failed to prepare trades set component cache query")?;

    let rows = statement
        .query_map(params![set_slug], |row| {
            Ok(TradeSetComponentRecord {
                component_slug: row.get(0)?,
                quantity_in_set: row.get::<_, i64>(1)?.max(1),
                fetched_at: row.get(2)?,
            })
        })
        .context("failed to query trades set component cache")?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to collect trades set component cache rows")?;

    Ok(rows)
}

fn trade_set_component_cache_is_fresh(entries: &[TradeSetComponentRecord]) -> bool {
    let Some(fetched_at) = entries
        .first()
        .and_then(|entry| parse_timestamp(&entry.fetched_at))
    else {
        return false;
    };

    (now_utc() - fetched_at) < time::Duration::days(TRADE_SET_COMPONENT_CACHE_RETENTION_DAYS)
}

fn persist_trade_set_component_cache(
    connection: &Connection,
    set_slug: &str,
    components: &[TradeSetComponentRecord],
) -> Result<()> {
    connection
        .execute(
            "DELETE FROM trade_set_component_cache WHERE set_slug = ?1",
            params![set_slug],
        )
        .context("failed to clear trade set component cache")?;

    let mut statement = connection
        .prepare(
            "
            INSERT INTO trade_set_component_cache (
              set_slug,
              component_slug,
              quantity_in_set,
              sort_order,
              fetched_at
            ) VALUES (?1, ?2, ?3, ?4, ?5)
            ",
        )
        .context("failed to prepare trade set component cache insert")?;

    for (index, component) in components.iter().enumerate() {
        statement
            .execute(params![
                set_slug,
                component.component_slug,
                component.quantity_in_set,
                index as i64,
                component.fetched_at,
            ])
            .context("failed to insert trade set component cache row")?;
    }

    Ok(())
}

/// v2 replacement: `set_parts` already carries each component's real `quantity_in_set` directly
/// (sourced live from WFM's own `quantityInSet`), so this is a single join instead of the old
/// catalog's item-id -> wfstat-unique-name -> component-table detour.
fn load_trade_set_components_from_catalog(
    catalog_connection: &Connection,
    set_slug: &str,
) -> Result<Vec<TradeSetComponentRecord>> {
    let fetched_at = format_timestamp(now_utc())?;
    let mut statement = catalog_connection.prepare(
        "SELECT p.slug, sp.quantity_in_set
         FROM set_parts sp
         JOIN items s ON s.item_key = sp.set_key
         JOIN items p ON p.item_key = sp.part_key
         WHERE s.slug = ?1
         ORDER BY p.name_en",
    )?;
    let rows = statement
        .query_map(params![set_slug], |row| {
            Ok(TradeSetComponentRecord {
                component_slug: row.get(0)?,
                quantity_in_set: row.get::<_, i64>(1)?.max(1),
                fetched_at: fetched_at.clone(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to collect catalog set components")?;

    Ok(rows)
}

fn list_trade_set_roots_from_catalog(connection: &Connection) -> Result<Vec<TradeSetRootRecord>> {
    let mut statement = connection
        .prepare(
            "SELECT slug, name_en, preferred_image
             FROM items
             WHERE set_root = 1
             ORDER BY LOWER(name_en) ASC",
        )
        .context("failed to prepare trade set root catalog query")?;

    let rows = statement
        .query_map([], |row| {
            Ok(TradeSetRootRecord {
                slug: row.get(0)?,
                name: row.get(1)?,
                image_path: row.get(2)?,
            })
        })
        .context("failed to query trade set roots from catalog")?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to collect trade set roots from catalog")?;

    Ok(rows)
}

/// Direct-from-catalog fallback used when the trades cache DB doesn't have this set's components
/// yet — replaces the old scanner-set-map-file fallback (see `build_trade_set_map_inner`'s doc
/// comment for why that file is gone entirely).
fn load_trade_set_components_from_map(
    app: &tauri::AppHandle,
    set_slug: &str,
) -> Result<Vec<TradeSetComponentRecord>> {
    let catalog_connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    load_trade_set_components_from_catalog(&catalog_connection, set_slug)
}

/// v2 replacement for the old scanner-set-map snapshot/cache dance: that file existed only to
/// avoid re-deriving the set/component list on every call, which mattered when deriving it meant
/// a live WFStat fetch. Deriving it now is a handful of local SQLite reads against the v2
/// catalog (already rebuilt at every app startup), so there is nothing left worth caching to a
/// file — this rebuilds the trades cache DB's set/component rows straight from the catalog every
/// time and always reports `refreshed: true`.
fn build_trade_set_map_inner(
    app: &tauri::AppHandle,
    _api_version: Option<&str>,
) -> Result<TradeSetMapSummary> {
    let catalog_connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let set_roots = list_trade_set_roots_from_catalog(&catalog_connection)?;
    let cache_connection = open_trades_cache_database(app)?;

    for set_root in &set_roots {
        let components =
            load_trade_set_components_from_catalog(&catalog_connection, &set_root.slug)?;
        persist_trade_set_component_cache(&cache_connection, &set_root.slug, &components)?;
    }

    Ok(TradeSetMapSummary {
        ready: true,
        refreshed: true,
        api_version: None,
        set_count: set_roots.len() as i64,
        file_path: item_catalog_v2::catalog_v2_database_path(app)
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
    })
}

fn load_observatory_trade_set_components(
    app: &tauri::AppHandle,
    set_slug: &str,
) -> Result<Vec<TradeSetComponentRecord>> {
    let observatory_connection = open_market_observatory_database(app)?;
    let mut statement = observatory_connection
        .prepare(
            "
            SELECT component_slug, quantity_in_set, fetched_at
            FROM set_component_cache
            WHERE set_slug = ?1
            ORDER BY sort_order ASC, component_slug ASC
            ",
        )
        .context("failed to prepare observatory set component cache query")?;

    let rows = statement
        .query_map(params![set_slug], |row| {
            Ok(TradeSetComponentRecord {
                component_slug: row.get(0)?,
                quantity_in_set: row.get::<_, i64>(1)?.max(1),
                fetched_at: row.get(2)?,
            })
        })
        .context("failed to query observatory set component cache")?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to collect observatory set component cache rows")?;

    Ok(rows)
}

/// A set's components, from whichever source can answer.
///
/// `load_trade_set_components_for_slug` reads the trades cache and the market observatory, and
/// returns **empty** for any set the observatory has never scanned. The v2 catalog always knows
/// — it is rebuilt at every startup — so it is the fallback rather than an alternative.
///
/// Getting this wrong is not a cosmetic miss: an empty component list means the set is absent
/// from `set_definitions`, so a sale of it never collapses, which sends one notification per
/// part instead of one for the set and leaves settlement hunting for a listing under each part
/// slug when the listing is for the set.
fn load_trade_set_components_anywhere(
    app: &tauri::AppHandle,
    set_slug: &str,
) -> Result<Vec<TradeSetComponentRecord>> {
    let components = load_trade_set_components_for_slug(app, set_slug)?;
    if !components.is_empty() {
        return Ok(components);
    }
    load_trade_set_components_from_map(app, set_slug)
}

fn load_trade_set_components_for_slug(
    app: &tauri::AppHandle,
    set_slug: &str,
) -> Result<Vec<TradeSetComponentRecord>> {
    let cache_connection = open_trades_cache_database(app)?;
    let cached = fetch_cached_trade_set_components(&cache_connection, set_slug)?;
    if !cached.is_empty() && trade_set_component_cache_is_fresh(&cached) {
        return Ok(cached);
    }

    if let Ok(observatory_rows) = load_observatory_trade_set_components(app, set_slug) {
        if !observatory_rows.is_empty() {
            persist_trade_set_component_cache(&cache_connection, set_slug, &observatory_rows)?;
            return Ok(observatory_rows);
        }
    }

    // Last resort: a stale cache still describes the set correctly — a set's component composition
    // never changes once it exists. Returning it (instead of empty) keeps set collapse working
    // when the observatory can't refresh the mapping; otherwise a set trade silently stops
    // collapsing into its set and shows up as loose components + a duplicate sale.
    if !cached.is_empty() {
        return Ok(cached);
    }

    Ok(Vec::new())
}

fn write_trade_log_rows_in_transaction(
    tx: &rusqlite::Transaction<'_>,
    username: &str,
    entries: &[PortfolioTradeLogEntry],
    last_updated_at: &str,
) -> Result<()> {
    let mut insert_statement = tx
        .prepare(
            "
            INSERT INTO portfolio_trade_log_cache (
              username,
              order_id,
              item_name,
              slug,
              image_path,
              order_type,
              source,
              platinum,
              quantity,
              rank,
              closed_at,
              updated_at,
              group_id,
              group_label,
              group_total_platinum,
              group_item_count,
              allocation_total_platinum,
              group_sort_order,
              keep_item,
              allocation_mode
            ) VALUES (
              ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
              COALESCE(
                (SELECT keep_item
                 FROM portfolio_trade_log_overrides
                 WHERE username = ?1 AND order_id = ?2),
                ?19
              ),
              ?20
            )
            ON CONFLICT(username, order_id) DO UPDATE SET
              item_name = excluded.item_name,
              slug = excluded.slug,
              image_path = excluded.image_path,
              order_type = excluded.order_type,
              source = excluded.source,
              platinum = excluded.platinum,
              quantity = excluded.quantity,
              rank = excluded.rank,
              closed_at = excluded.closed_at,
              updated_at = excluded.updated_at,
              group_id = excluded.group_id,
              group_label = excluded.group_label,
              group_total_platinum = excluded.group_total_platinum,
              group_item_count = excluded.group_item_count,
              allocation_total_platinum = excluded.allocation_total_platinum,
              group_sort_order = excluded.group_sort_order,
              -- COALESCE, not a plain overwrite: a re-sync rebuilds every row from the
              -- detected entries, and those carry no mode. Taking `excluded` here would erase
              -- the user's manual split on the next detected trade.
              allocation_mode = COALESCE(excluded.allocation_mode, portfolio_trade_log_cache.allocation_mode)
            ",
        )
        .context("failed to prepare trade log cache upsert")?;

    for entry in entries {
        insert_statement
            .execute(params![
                username,
                entry.id,
                entry.item_name,
                entry.slug,
                entry.image_path,
                entry.order_type,
                entry.source,
                entry.platinum,
                entry.quantity,
                entry.rank,
                entry.closed_at,
                entry.updated_at,
                entry.group_id,
                entry.group_label,
                entry.group_total_platinum,
                entry.group_item_count,
                entry.allocation_total_platinum,
                entry.group_sort_order.unwrap_or(0),
                if entry.keep_item { 1 } else { 0 },
                // Only ever carries "manual" back in, from a row that was read out of the
                // cache; a freshly detected entry has none and must not clear a stored one
                // (see the COALESCE in the conflict clause above).
                entry.allocation_mode.as_deref().filter(|mode| *mode == "manual"),
            ])
            .context("failed to upsert cached trade log row")?;
    }

    tx.execute(
        "
        INSERT INTO portfolio_trade_log_cache_meta (
          username,
          last_updated_at,
          entry_count
        ) VALUES (?1, ?2, ?3)
        ON CONFLICT(username) DO UPDATE SET
          last_updated_at = excluded.last_updated_at,
          entry_count = excluded.entry_count
        ",
        params![username, last_updated_at, entries.len() as i64],
    )
    .context("failed to upsert cached trade log metadata")?;

    Ok(())
}

fn save_trade_log_rows_inner(
    connection: &mut Connection,
    username: &str,
    entries: &[PortfolioTradeLogEntry],
) -> Result<String> {
    let trimmed_username = username.trim();
    if trimmed_username.is_empty() {
        return Err(anyhow!("Username is required to cache the trade log."));
    }

    let last_updated_at = format_timestamp(now_utc())?;
    let tx = connection
        .transaction()
        .context("failed to start trade log cache transaction")?;

    write_trade_log_rows_in_transaction(&tx, trimmed_username, entries, &last_updated_at)?;

    tx.commit()
        .context("failed to commit trade log cache transaction")?;

    Ok(last_updated_at)
}

fn replace_trade_log_rows_inner(
    connection: &mut Connection,
    username: &str,
    entries: &[PortfolioTradeLogEntry],
) -> Result<String> {
    let trimmed_username = username.trim();
    if trimmed_username.is_empty() {
        return Err(anyhow!(
            "Username is required to replace the trade log cache."
        ));
    }

    let last_updated_at = format_timestamp(now_utc())?;
    let tx = connection
        .transaction()
        .context("failed to start trade log replacement transaction")?;

    tx.execute(
        "DELETE FROM portfolio_trade_log_cache WHERE username = ?1",
        params![trimmed_username],
    )
    .context("failed to clear cached trade log rows for replacement")?;

    write_trade_log_rows_in_transaction(&tx, trimmed_username, entries, &last_updated_at)?;

    tx.commit()
        .context("failed to commit trade log replacement transaction")?;

    // NOTE: stale override pruning is intentionally deferred to
    // reconcile_trade_log_state_inner, which runs after
    // normalize_grouped_trade_sets_inner has collapsed Set entries.
    // Pruning here would discard keep-item overrides for Set entries whose
    // collapsed IDs ("af-set-...") don't exist in the cache yet.

    Ok(last_updated_at)
}

fn persist_derived_trade_log_entries_inner(
    connection: &mut Connection,
    username: &str,
    entries: &[PortfolioTradeLogEntry],
) -> Result<()> {
    let trimmed_username = username.trim();
    if trimmed_username.is_empty() {
        return Err(anyhow!(
            "Username is required to persist the derived trade log."
        ));
    }

    let derived_at = format_timestamp(now_utc())?;
    let transaction = connection
        .transaction()
        .context("failed to start derived trade log transaction")?;

    transaction
        .execute(
            "DELETE FROM portfolio_trade_log_derived WHERE username = ?1",
            params![trimmed_username],
        )
        .context("failed to clear derived trade log rows")?;

    {
        let mut insert_statement = transaction
            .prepare(
                "
                INSERT INTO portfolio_trade_log_derived (
                  username,
                  order_id,
                  profit,
                  margin,
                  status,
                  derived_version,
                  derived_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                ",
            )
            .context("failed to prepare derived trade log insert")?;

        for entry in entries {
            insert_statement
                .execute(params![
                    trimmed_username,
                    entry.id,
                    entry.profit,
                    entry.margin,
                    entry.status,
                    TRADE_LOG_DERIVED_VERSION,
                    derived_at,
                ])
                .context("failed to insert derived trade log row")?;
        }
    }

    transaction
        .commit()
        .context("failed to commit derived trade log transaction")?;

    Ok(())
}

fn record_total_platinum(record: &StoredTradeLogRecord) -> i64 {
    record
        .allocation_total_platinum
        .unwrap_or(record.platinum.saturating_mul(record.quantity))
}

/// Whether a grouped row's share was set by the user or split automatically.
///
/// Reads the stored flag rather than inferring from `allocation_total_platinum`. That inference
/// was correct only while a manual edit was the sole thing that wrote an allocation; once the
/// EE.log converter began stamping an exact share on every row — so a group's parts reconcile
/// under rounding — every detected group started reporting "manual", which silently switched
/// off the "needs pricing" prompt for exactly the trades that most needed it.
fn build_trade_allocation_mode(record: &StoredTradeLogRecord) -> Option<String> {
    record.group_id.as_ref()?;
    Some(match record.allocation_mode.as_deref() {
        Some("manual") => "manual".to_string(),
        _ => "auto".to_string(),
    })
}

fn portfolio_display_name_from_slug(slug: &str) -> String {
    slug.split('_')
        .filter(|part| !part.trim().is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn build_cost_basis_confidence(
    order_type: &str,
    quantity: i64,
    matched_quantity: i64,
    matched_cost: i64,
) -> (Option<String>, Option<String>) {
    if order_type != "sell" {
        return (None, None);
    }

    if matched_cost <= 0 || matched_quantity <= 0 {
        return (Some("none".to_string()), Some("No Cost Basis".to_string()));
    }

    if matched_quantity >= quantity.max(1) {
        return (
            Some("full".to_string()),
            Some("Full Cost Basis".to_string()),
        );
    }

    (
        Some("partial".to_string()),
        Some("Partial Cost Basis".to_string()),
    )
}

fn build_profit_formula(revenue: i64, matched_cost: i64, profit: i64) -> String {
    format!(
        "{} sell - {} matched cost = {} profit",
        format_platinum_amount(revenue),
        format_platinum_amount(matched_cost),
        format_platinum_amount(profit)
    )
}

fn format_platinum_amount(value: i64) -> String {
    format!("{value}p")
}

fn build_portfolio_entry_from_stored_record(
    record: &StoredTradeLogRecord,
) -> PortfolioTradeLogEntry {
    PortfolioTradeLogEntry {
        id: record.id.clone(),
        item_name: record.item_name.clone(),
        slug: record.slug.clone(),
        image_path: record.image_path.clone(),
        order_type: record.order_type.clone(),
        source: record.source.clone(),
        platinum: record.platinum,
        quantity: record.quantity,
        rank: record.rank,
        closed_at: record.closed_at.clone(),
        updated_at: record.updated_at.clone(),
        profit: None,
        margin: None,
        status: None,
        keep_item: record.keep_item,
        group_id: record.group_id.clone(),
        group_label: record.group_label.clone(),
        group_total_platinum: record.group_total_platinum,
        group_item_count: record.group_item_count,
        allocation_total_platinum: record.allocation_total_platinum,
        group_sort_order: record.group_sort_order,
        allocation_mode: build_trade_allocation_mode(record),
        cost_basis_confidence: None,
        cost_basis_label: None,
        matched_cost: None,
        matched_quantity: None,
        matched_buy_count: 0,
        matched_buy_rows: Vec::new(),
        set_component_rows: Vec::new(),
        profit_formula: None,
        duplicate_risk: false,
    }
}

fn build_stored_trade_record_from_entry(entry: &PortfolioTradeLogEntry) -> StoredTradeLogRecord {
    StoredTradeLogRecord {
        id: entry.id.clone(),
        item_name: entry.item_name.clone(),
        slug: entry.slug.clone(),
        image_path: entry.image_path.clone(),
        order_type: entry.order_type.clone(),
        source: entry.source.clone(),
        platinum: entry.platinum,
        quantity: entry.quantity,
        rank: entry.rank,
        closed_at: entry.closed_at.clone(),
        updated_at: entry.updated_at.clone(),
        keep_item: entry.keep_item,
        group_id: entry.group_id.clone(),
        group_label: entry.group_label.clone(),
        group_total_platinum: entry.group_total_platinum,
        group_item_count: entry.group_item_count,
        allocation_total_platinum: entry.allocation_total_platinum,
        group_sort_order: entry.group_sort_order,
        // Round-trips the stored flag so re-saving an existing row keeps the user's manual
        // split; a freshly detected entry carries none, which reads as automatic.
        allocation_mode: entry.allocation_mode.clone(),
    }
}

fn load_trade_set_definitions(
    app: &tauri::AppHandle,
) -> Result<Vec<(TradeSetRootRecord, Vec<TradeSetComponentRecord>)>> {
    let catalog = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let set_roots = list_trade_set_roots_from_catalog(&catalog)?;
    let mut set_definitions = Vec::new();
    for set_root in set_roots {
        let components = load_trade_set_components_anywhere(app, &set_root.slug)?;
        if components.is_empty() {
            continue;
        }

        set_definitions.push((set_root, components));
    }

    Ok(set_definitions)
}

fn normalize_trade_entries_for_owned_component_sync(
    app: &tauri::AppHandle,
    entries: &[PortfolioTradeLogEntry],
) -> Result<Vec<StoredTradeLogRecord>> {
    let records = entries
        .iter()
        .map(build_stored_trade_record_from_entry)
        .collect::<Vec<_>>();
    if records.iter().all(|record| record.group_id.is_none()) {
        return Ok(records);
    }

    let set_definitions = load_trade_set_definitions(app)?;
    let listed = load_listed_unit_prices(app);
    let listing_price = |slug: &str, rank: Option<i64>| {
        listed.get(&(slug.to_string(), rank)).copied()
    };
    Ok(collapse_grouped_trade_sets(&records, &set_definitions, &listing_price).0)
}

fn build_owned_set_component_deltas_for_entries(
    app: &tauri::AppHandle,
    entries: &[PortfolioTradeLogEntry],
) -> Result<Vec<OwnedSetComponentDelta>> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }

    let normalized_records = normalize_trade_entries_for_owned_component_sync(app, entries)?;
    let catalog = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let observatory = open_market_observatory_database(app)?;
    let slug_to_item_key = crate::item_catalog_v2::load_slug_to_item_key_map(app).unwrap_or_default();

    // Any trade that closed before the screenshot import is irrelevant — its
    // effect is already captured in the protected baseline.
    let import_cutoff = load_set_completion_screenshot_import_cutoff(app)?;
    let import_cutoff_time = import_cutoff
        .as_deref()
        .and_then(parse_timestamp);

    let mut deltas = Vec::new();

    for record in normalized_records {
        let normalized_order_type = record.order_type.trim().to_lowercase();
        if normalized_order_type == "buy" && record.keep_item {
            continue;
        }

        // Skip trades that were closed before the screenshot import — they're
        // already reflected in the screenshot baseline and must not be counted again.
        if let Some(cutoff) = import_cutoff_time {
            if let Some(closed) = parse_timestamp(&record.closed_at) {
                if closed <= cutoff {
                    continue;
                }
            }
        }

        let direction = match normalized_order_type.as_str() {
            "buy" => 1_i64,
            "sell" => -1_i64,
            _ => continue,
        };
        let trade_quantity = record.quantity.max(1);
        let trade_sync_key = build_trade_owned_sync_key(&record);

        if record.slug.ends_with("_set") {
            let mut components = load_trade_set_components_for_slug(app, &record.slug)?;
            if components.is_empty() {
                components = load_trade_set_components_from_map(app, &record.slug)?;
            }
            for component in components {
                let Some(meta) =
                    resolve_catalog_trade_item_by_slug(&catalog, &component.component_slug)?
                else {
                    continue;
                };
                let quantity_delta = direction
                    .saturating_mul(trade_quantity)
                    .saturating_mul(component.quantity_in_set.max(1));
                if quantity_delta == 0 {
                    continue;
                }

                deltas.push(OwnedSetComponentDelta {
                    sync_key: format!("trade-owned:{trade_sync_key}:{}", component.component_slug),
                    item_key: slug_to_item_key.get(&meta.slug).cloned(),
                    slug: meta.slug,
                    name: meta.name,
                    image_path: meta.image_path,
                    quantity_delta,
                });
            }
            continue;
        }

        if !observatory_contains_set_component_slug(&observatory, &record.slug)? {
            continue;
        }

        let Some(meta) = resolve_catalog_trade_item_by_slug(&catalog, &record.slug)? else {
            continue;
        };
        let quantity_delta = direction.saturating_mul(trade_quantity);
        if quantity_delta == 0 {
            continue;
        }

        deltas.push(OwnedSetComponentDelta {
            sync_key: format!("trade-owned:{trade_sync_key}:{}", record.slug),
            item_key: slug_to_item_key.get(&meta.slug).cloned(),
            slug: meta.slug,
            name: meta.name,
            image_path: meta.image_path,
            quantity_delta,
        });
    }

    Ok(deltas)
}

fn record_consumed_platinum(record: &StoredTradeLogRecord, quantity: i64) -> i64 {
    let normalized_quantity = quantity.max(0);
    if normalized_quantity <= 0 {
        return 0;
    }

    if let Some(total) = record.allocation_total_platinum {
        if record.quantity <= 0 {
            return total;
        }

        // i128 intermediate so the rounding multiply can't overflow i64 before the divide.
        let scaled = ((total as i128 * normalized_quantity as i128) + (record.quantity as i128 / 2))
            / record.quantity as i128;
        return scaled.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
    }

    record.platinum.saturating_mul(normalized_quantity)
}

/// The two trade sources spell "this item has no meaningful rank" differently: WFM omits the
/// field entirely (`None`) for items that aren't rankable, while AlecaFrame always sends a rank
/// and reports those same items as `0`. Comparing the raw `Option`s therefore never matches a
/// WFM buy against an AlecaFrame sell of the same Prime part, leaving the buy permanently open
/// and the sell with no cost basis. Both spellings describe the same variant, so lot matching
/// compares this normalized form — the rule `trade_health_variant_matches` already applies on
/// the listing-health side.
fn normalized_lot_rank(rank: Option<i64>) -> i64 {
    rank.unwrap_or(0)
}

/// Consumes buy lots for one sell. `required_rank` is the normalized rank a lot must have, or
/// `None` to accept any rank. `records` arrives ordered by `closed_at ASC`, so lots are consumed
/// oldest-first (FIFO).
#[allow(clippy::too_many_arguments)]
fn consume_buy_lots_matching(
    records: &[StoredTradeLogRecord],
    consumption: &mut HashMap<String, BuyConsumptionState>,
    slug: &str,
    required_quantity: i64,
    sell_closed_at: &str,
    as_set: bool,
    required_rank: Option<i64>,
    matched_quantity: &mut i64,
    matched_cost: &mut i64,
    matches: &mut Vec<ConsumedBuyMatch>,
) {
    let normalized_slug = slug.trim();

    for record in records {
        if *matched_quantity >= required_quantity {
            break;
        }
        if record.order_type != "buy"
            || record.keep_item
            || record.slug != normalized_slug
            || record.closed_at.as_str() > sell_closed_at
        {
            continue;
        }
        if let Some(required) = required_rank {
            if normalized_lot_rank(record.rank) != required {
                continue;
            }
        }

        let entry = consumption.entry(record.id.clone()).or_default();
        let used_quantity = entry.flipped_quantity + entry.sold_as_set_quantity;
        let available_quantity = (record.quantity - used_quantity).max(0);
        if available_quantity <= 0 {
            continue;
        }

        let quantity_to_consume = (required_quantity - *matched_quantity).min(available_quantity);
        if quantity_to_consume <= 0 {
            continue;
        }

        *matched_quantity += quantity_to_consume;
        let consumed_cost = record_consumed_platinum(record, quantity_to_consume);
        *matched_cost += consumed_cost;

        if as_set {
            entry.sold_as_set_quantity += quantity_to_consume;
        } else {
            entry.flipped_quantity += quantity_to_consume;
        }

        matches.push(ConsumedBuyMatch {
            order_id: record.id.clone(),
            item_name: record.item_name.clone(),
            slug: record.slug.clone(),
            quantity: quantity_to_consume,
            consumed_cost,
            buy_closed_at: record.closed_at.clone(),
            match_kind: if as_set {
                "sold_as_set".to_string()
            } else {
                "flip".to_string()
            },
        });
    }
}

fn consume_matching_buy_lots(
    records: &[StoredTradeLogRecord],
    consumption: &mut HashMap<String, BuyConsumptionState>,
    slug: &str,
    rank: Option<i64>,
    required_quantity: i64,
    sell_closed_at: &str,
    as_set: bool,
) -> (i64, i64, Vec<ConsumedBuyMatch>) {
    let mut matched_quantity = 0_i64;
    let mut matched_cost = 0_i64;
    let mut matches = Vec::new();

    // Same-rank lots first. A rank-5 arcane and a rank-0 one are genuinely different goods, so
    // an exact variant match is always the most honest cost basis available.
    consume_buy_lots_matching(
        records,
        consumption,
        slug,
        required_quantity,
        sell_closed_at,
        as_set,
        Some(normalized_lot_rank(rank)),
        &mut matched_quantity,
        &mut matched_cost,
        &mut matches,
    );

    // Then cover whatever is left from any rank. Buying arcanes unranked, levelling them, and
    // selling at rank 5 is ordinary play; without this fallback that buy lot could never be
    // closed by its own sale and would sit open forever. Cost basis stays truthful either way —
    // it is still what was actually paid, with the ranking-up gain landing in profit.
    if matched_quantity < required_quantity {
        consume_buy_lots_matching(
            records,
            consumption,
            slug,
            required_quantity,
            sell_closed_at,
            as_set,
            None,
            &mut matched_quantity,
            &mut matched_cost,
            &mut matches,
        );
    }

    (matched_quantity, matched_cost, matches)
}

fn consume_set_component_buy_lots(
    records: &[StoredTradeLogRecord],
    consumption: &mut HashMap<String, BuyConsumptionState>,
    components: &[TradeSetComponentRecord],
    sell_quantity: i64,
    sell_closed_at: &str,
) -> (
    i64,
    i64,
    Vec<ConsumedBuyMatch>,
    Vec<DerivedSetComponentDetail>,
) {
    if components.is_empty() || sell_quantity <= 0 {
        return (0, 0, Vec::new(), Vec::new());
    }

    let mut fully_supported_sets = sell_quantity;
    for component in components {
        let available_quantity = records
            .iter()
            .filter(|record| {
                record.order_type == "buy"
                    && !record.keep_item
                    && record.slug == component.component_slug
                    && record.closed_at.as_str() <= sell_closed_at
            })
            .map(|record| {
                let used = consumption
                    .get(&record.id)
                    .map(|entry| entry.flipped_quantity + entry.sold_as_set_quantity)
                    .unwrap_or(0);
                (record.quantity - used).max(0)
            })
            .sum::<i64>();

        fully_supported_sets =
            fully_supported_sets.min(available_quantity / component.quantity_in_set);
    }

    let mut total_cost = 0_i64;
    let mut all_matches = Vec::new();
    let mut component_details = Vec::new();
    for component in components {
        let (component_matched_quantity, component_cost, component_matches) =
            consume_matching_buy_lots(
                records,
                consumption,
                &component.component_slug,
                None,
                component.quantity_in_set * sell_quantity,
                sell_closed_at,
                true,
            );
        total_cost += component_cost;
        all_matches.extend(component_matches);
        component_details.push(DerivedSetComponentDetail {
            slug: component.component_slug.clone(),
            required_quantity: component.quantity_in_set * sell_quantity,
            matched_quantity: component_matched_quantity,
            matched_cost: component_cost,
        });
    }

    (
        fully_supported_sets.max(0),
        total_cost,
        all_matches,
        component_details,
    )
}

fn derive_trade_ledger_with_components<F>(
    records: &[StoredTradeLogRecord],
    mut load_components: F,
) -> DerivedTradeLedger
where
    F: FnMut(&str) -> Vec<TradeSetComponentRecord>,
{
    let mut consumption = HashMap::<String, BuyConsumptionState>::new();
    let mut derived = Vec::with_capacity(records.len());
    let mut sell_details = HashMap::<String, DerivedSellDetail>::new();

    for record in records {
        if record.order_type == "buy" {
            continue;
        }

        let mut remaining_quantity = record.quantity;
        let mut matched_quantity = 0_i64;
        let mut matched_cost = 0_i64;
        let mut detail = DerivedSellDetail::default();

        if record.slug.ends_with("_set") {
            let components = load_components(&record.slug);
            if !components.is_empty() {
                let (set_quantity, set_cost, set_matches, component_details) =
                    consume_set_component_buy_lots(
                        records,
                        &mut consumption,
                        &components,
                        remaining_quantity,
                        &record.closed_at,
                    );
                matched_quantity += set_quantity;
                matched_cost += set_cost;
                remaining_quantity -= set_quantity;
                detail.sold_as_set_quantity = set_quantity;
                detail.sold_as_set_cost = set_cost;
                detail.matches.extend(set_matches);
                detail.set_component_details = component_details;
            }
        }

        if remaining_quantity > 0 {
            let (flip_quantity, flip_cost, flip_matches) = consume_matching_buy_lots(
                records,
                &mut consumption,
                &record.slug,
                record.rank,
                remaining_quantity,
                &record.closed_at,
                false,
            );
            matched_quantity += flip_quantity;
            matched_cost += flip_cost;
            detail.flip_quantity = flip_quantity;
            detail.flip_cost = flip_cost;
            detail.matches.extend(flip_matches);
        }

        let revenue = record_total_platinum(record);
        let profit = revenue - matched_cost;
        let margin = if matched_cost > 0 && revenue > 0 {
            Some((profit as f64 / revenue as f64) * 100.0)
        } else {
            None
        };
        let (cost_basis_confidence, cost_basis_label) =
            build_cost_basis_confidence("sell", record.quantity, matched_quantity, matched_cost);
        let profit_formula = Some(build_profit_formula(revenue, matched_cost, profit));
        let matched_buy_rows = detail
            .matches
            .iter()
            .map(|matched| PortfolioMatchedBuyRow {
                order_id: matched.order_id.clone(),
                item_name: matched.item_name.clone(),
                slug: matched.slug.clone(),
                quantity: matched.quantity,
                consumed_cost: matched.consumed_cost,
                closed_at: matched.buy_closed_at.clone(),
                match_kind: matched.match_kind.clone(),
            })
            .collect::<Vec<_>>();
        let set_component_rows = detail
            .set_component_details
            .iter()
            .map(|component| PortfolioSetComponentRow {
                slug: component.slug.clone(),
                name: portfolio_display_name_from_slug(&component.slug),
                required_quantity: component.required_quantity,
                matched_quantity: component.matched_quantity,
                missing_quantity: (component.required_quantity - component.matched_quantity).max(0),
                matched_cost: component.matched_cost,
            })
            .collect::<Vec<_>>();

        derived.push(PortfolioTradeLogEntry {
            id: record.id.clone(),
            item_name: record.item_name.clone(),
            slug: record.slug.clone(),
            image_path: record.image_path.clone(),
            order_type: "sell".to_string(),
            source: record.source.clone(),
            platinum: record.allocation_total_platinum.unwrap_or(record.platinum),
            quantity: record.quantity,
            rank: record.rank,
            closed_at: record.closed_at.clone(),
            updated_at: record.updated_at.clone(),
            profit: Some(profit),
            margin,
            status: None,
            keep_item: false,
            group_id: record.group_id.clone(),
            group_label: record.group_label.clone(),
            group_total_platinum: record.group_total_platinum,
            group_item_count: record.group_item_count,
            allocation_total_platinum: record.allocation_total_platinum,
            group_sort_order: record.group_sort_order,
            allocation_mode: build_trade_allocation_mode(record),
            cost_basis_confidence,
            cost_basis_label,
            matched_cost: Some(matched_cost),
            matched_quantity: Some(matched_quantity),
            matched_buy_count: matched_buy_rows.len() as i64,
            matched_buy_rows,
            set_component_rows,
            profit_formula,
            duplicate_risk: false,
        });

        detail.revenue = revenue;
        detail.matched_quantity = matched_quantity;
        detail.matched_cost = matched_cost;
        sell_details.insert(record.id.clone(), detail);
    }

    for record in records {
        if record.order_type != "buy" {
            continue;
        }

        let buy_state = consumption.get(&record.id).cloned().unwrap_or_default();
        // A multi-quantity lot (6 arcanes bought in one trade) is normally sold off a few at a
        // time. Summing both consumption counters matters: selling some loose and some into a
        // set still fully closes the lot.
        let sold_quantity = buy_state.flipped_quantity + buy_state.sold_as_set_quantity;
        let status = if record.keep_item {
            Some("Kept".to_string())
        } else if buy_state.sold_as_set_quantity >= record.quantity {
            Some("Sold As Set".to_string())
        } else if sold_quantity >= record.quantity {
            Some("Flip".to_string())
        } else if sold_quantity > 0 {
            // Part of the lot is gone. Without this the row is indistinguishable from one where
            // nothing has sold yet, so a half-flipped stack reads as untouched.
            Some("Partial".to_string())
        } else {
            Some("Open".to_string())
        };

        derived.push(PortfolioTradeLogEntry {
            id: record.id.clone(),
            item_name: record.item_name.clone(),
            slug: record.slug.clone(),
            image_path: record.image_path.clone(),
            order_type: "buy".to_string(),
            source: record.source.clone(),
            platinum: record.allocation_total_platinum.unwrap_or(record.platinum),
            quantity: record.quantity,
            rank: record.rank,
            closed_at: record.closed_at.clone(),
            updated_at: record.updated_at.clone(),
            profit: None,
            margin: None,
            status,
            keep_item: record.keep_item,
            group_id: record.group_id.clone(),
            group_label: record.group_label.clone(),
            group_total_platinum: record.group_total_platinum,
            group_item_count: record.group_item_count,
            allocation_total_platinum: record.allocation_total_platinum,
            group_sort_order: record.group_sort_order,
            allocation_mode: build_trade_allocation_mode(record),
            cost_basis_confidence: None,
            cost_basis_label: None,
            matched_cost: None,
            // On a buy row this is how much of the lot has since been sold, so the UI can show
            // "3/6" next to a Partial badge rather than just the badge.
            matched_quantity: Some(sold_quantity),
            matched_buy_count: 0,
            matched_buy_rows: Vec::new(),
            set_component_rows: Vec::new(),
            profit_formula: None,
            duplicate_risk: false,
        });
    }

    derived.sort_by(|left, right| {
        right
            .closed_at
            .cmp(&left.closed_at)
            .then_with(|| right.updated_at.cmp(&left.updated_at))
            .then_with(|| right.id.cmp(&left.id))
    });

    DerivedTradeLedger {
        entries: derived,
        sell_details,
    }
}

fn derive_trade_log_entries_with_components<F>(
    records: &[StoredTradeLogRecord],
    load_components: F,
) -> Vec<PortfolioTradeLogEntry>
where
    F: FnMut(&str) -> Vec<TradeSetComponentRecord>,
{
    derive_trade_ledger_with_components(records, load_components).entries
}

fn derive_trade_log_entries(
    app: &tauri::AppHandle,
    records: &[StoredTradeLogRecord],
) -> Vec<PortfolioTradeLogEntry> {
    derive_trade_log_entries_with_components(records, |set_slug| {
        load_trade_set_components_for_slug(app, set_slug).unwrap_or_default()
    })
}

fn load_cached_trade_log_state_inner(
    app: &tauri::AppHandle,
    connection: &Connection,
    username: &str,
) -> Result<PortfolioTradeLogState> {
    let last_updated_at = load_trade_log_last_updated_at(connection, username)?;
    let records = load_stored_trade_log_records_inner(connection, username)?;
    let entries = derive_trade_log_entries(app, &records);

    Ok(PortfolioTradeLogState {
        entries,
        last_updated_at,
    })
}

fn normalize_grouped_trade_sets_inner(
    app: &tauri::AppHandle,
    connection: &mut Connection,
    username: &str,
) -> Result<bool> {
    let records = load_stored_trade_log_records_inner(connection, username)?;
    if records.iter().all(|record| record.group_id.is_none()) {
        return Ok(false);
    }

    let catalog = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let set_roots = list_trade_set_roots_from_catalog(&catalog)?;
    let mut set_definitions = Vec::new();
    for set_root in set_roots {
        let components = load_trade_set_components_anywhere(app, &set_root.slug)?;
        if components.is_empty() {
            continue;
        }

        set_definitions.push((set_root, components));
    }

    let listed = load_listed_unit_prices(app);
    let listing_price =
        |slug: &str, rank: Option<i64>| listed.get(&(slug.to_string(), rank)).copied();
    let (collapsed_records, changed) =
        collapse_grouped_trade_sets(&records, &set_definitions, &listing_price);
    if !changed {
        return Ok(false);
    }

    let collapsed_entries = collapsed_records
        .iter()
        .map(build_portfolio_entry_from_stored_record)
        .collect::<Vec<_>>();
    replace_trade_log_rows_inner(connection, username, &collapsed_entries)?;

    Ok(true)
}

fn prune_stale_trade_log_overrides_inner(
    connection: &Connection,
    username: &str,
) -> Result<()> {
    connection
        .execute(
            "
            DELETE FROM portfolio_trade_log_overrides
            WHERE username = ?1
              AND order_id NOT IN (
                SELECT order_id
                FROM portfolio_trade_log_cache
                WHERE username = ?1
              )
            ",
            params![username],
        )
        .context("failed to prune stale trade log overrides")?;
    Ok(())
}

fn reconcile_trade_log_state_inner(
    app: &tauri::AppHandle,
    connection: &mut Connection,
    username: &str,
) -> Result<PortfolioTradeLogState> {
    let _ = normalize_grouped_trade_sets_inner(app, connection, username)?;
    // Prune stale overrides only after normalization so that collapsed Set
    // entries ("af-set-...") are already present in the cache.
    prune_stale_trade_log_overrides_inner(connection, username)?;
    let records = load_stored_trade_log_records_inner(connection, username)?;
    let entries = derive_trade_log_entries(app, &records);
    persist_derived_trade_log_entries_inner(connection, username, &entries)?;
    load_cached_trade_log_state_inner(app, connection, username)
}

fn ensure_trade_log_state_inner(
    app: &tauri::AppHandle,
    connection: &mut Connection,
    username: &str,
) -> Result<PortfolioTradeLogState> {
    if has_complete_derived_trade_log_state(connection, username)? {
        return load_cached_trade_log_state_inner(app, connection, username);
    }

    reconcile_trade_log_state_inner(app, connection, username)
}

fn set_trade_log_keep_item_inner(
    app: &tauri::AppHandle,
    username: &str,
    order_id: &str,
    keep_item: bool,
) -> Result<PortfolioTradeLogState> {
    let trimmed_username = username.trim();
    let trimmed_order_id = order_id.trim();
    if trimmed_username.is_empty() {
        return Err(anyhow!("Username is required to update trade log state."));
    }
    if trimmed_order_id.is_empty() {
        return Err(anyhow!("Order id is required to update trade log state."));
    }

    let mut connection = open_trades_cache_database(app)?;
    connection
        .execute(
            "
            INSERT INTO portfolio_trade_log_overrides (username, order_id, keep_item)
            VALUES (?1, ?2, ?3)
            ON CONFLICT(username, order_id) DO UPDATE SET
              keep_item = excluded.keep_item
            ",
            params![
                trimmed_username,
                trimmed_order_id,
                if keep_item { 1 } else { 0 }
            ],
        )
        .context("failed to update trade log keep override")?;

    let next_state = reconcile_trade_log_state_inner(app, &mut connection, trimmed_username)?;
    let owned_part_deltas = build_owned_set_component_deltas_for_entries(app, &next_state.entries)?;
    replace_owned_set_component_deltas(app, &owned_part_deltas)?;
    Ok(next_state)
}

fn update_trade_group_allocations_inner(
    app: &tauri::AppHandle,
    username: &str,
    group_id: &str,
    allocations: &[TradeGroupAllocationInput],
) -> Result<PortfolioTradeLogState> {
    let trimmed_username = username.trim();
    let trimmed_group_id = group_id.trim();
    if trimmed_username.is_empty() {
        return Err(anyhow!(
            "Username is required to update grouped trade allocations."
        ));
    }
    if trimmed_group_id.is_empty() {
        return Err(anyhow!("Trade group id is required to update allocations."));
    }
    if allocations.is_empty() {
        return Err(anyhow!("Provide at least one child trade allocation."));
    }

    let mut connection = open_trades_cache_database(app)?;
    let existing_rows = {
        let mut statement = connection
            .prepare(
                "
                SELECT order_id, group_total_platinum
                FROM portfolio_trade_log_cache
                WHERE username = ?1
                  AND group_id = ?2
                ORDER BY group_sort_order ASC, order_id ASC
                ",
            )
            .context("failed to prepare grouped trade allocation query")?;

        let rows = statement
            .query_map(params![trimmed_username, trimmed_group_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))
            })
            .context("failed to query grouped trade allocation rows")?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to collect grouped trade allocation rows")?;

        rows
    };

    if existing_rows.is_empty() {
        return Err(anyhow!("The selected grouped trade could not be found."));
    }

    let expected_total = existing_rows
        .first()
        .and_then(|row| row.1)
        .ok_or_else(|| anyhow!("The grouped trade is missing its total platinum value."))?;
    let expected_ids = existing_rows
        .iter()
        .map(|row| row.0.as_str())
        .collect::<Vec<_>>();

    if expected_ids.len() != allocations.len()
        || allocations
            .iter()
            .any(|allocation| !expected_ids.contains(&allocation.order_id.as_str()))
    {
        return Err(anyhow!(
            "Allocation rows do not match the stored grouped trade items."
        ));
    }

    let supplied_total = allocations
        .iter()
        .map(|allocation| allocation.total_platinum)
        .sum::<i64>();
    if supplied_total != expected_total {
        return Err(anyhow!(
            "Adjusted totals must add up to {expected_total} platinum."
        ));
    }
    if allocations
        .iter()
        .any(|allocation| allocation.total_platinum < 0)
    {
        return Err(anyhow!("Adjusted trade totals cannot be negative."));
    }

    let transaction = connection
        .transaction()
        .context("failed to start grouped trade allocation transaction")?;
    {
        let mut update_statement = transaction
            .prepare(
                "
                UPDATE portfolio_trade_log_cache
                SET allocation_total_platinum = ?3,
                    platinum = ?3,
                    -- The only place a row is promoted to a manual allocation. Everything
                    -- else that writes a share is an automatic split, however exact.
                    allocation_mode = 'manual'
                WHERE username = ?1
                  AND order_id = ?2
                ",
            )
            .context("failed to prepare grouped trade allocation update")?;

        for allocation in allocations {
            update_statement
                .execute(params![
                    trimmed_username,
                    allocation.order_id,
                    allocation.total_platinum,
                ])
                .context("failed to update grouped trade allocation")?;
        }
    }
    transaction
        .commit()
        .context("failed to commit grouped trade allocation transaction")?;

    reconcile_trade_log_state_inner(app, &mut connection, trimmed_username)
}

fn load_cached_trade_log_state_for_app(
    app: &tauri::AppHandle,
    username: &str,
) -> Result<PortfolioTradeLogState> {
    let mut connection = open_trades_cache_database(app)?;
    ensure_trade_log_state_inner(app, &mut connection, username)
}

fn load_recent_trade_records_by_source(
    connection: &Connection,
    username: &str,
    source: &str,
    closed_at_cutoff: &str,
) -> Result<Vec<StoredTradeLogRecord>> {
    let mut statement = connection
        .prepare(
            "
            SELECT
              cache.order_id,
              cache.item_name,
              cache.slug,
              cache.image_path,
              cache.order_type,
              cache.source,
              cache.platinum,
              cache.quantity,
              cache.rank,
              cache.closed_at,
              cache.updated_at,
              COALESCE(overrides.keep_item, cache.keep_item, 0),
              cache.group_id,
              cache.group_label,
              cache.group_total_platinum,
              cache.group_item_count,
              cache.allocation_total_platinum,
              cache.group_sort_order,
              cache.allocation_mode
            FROM portfolio_trade_log_cache AS cache
            LEFT JOIN portfolio_trade_log_overrides AS overrides
              ON overrides.username = cache.username
             AND overrides.order_id = cache.order_id
            WHERE cache.username = ?1
              AND cache.source = ?2
              AND cache.closed_at >= ?3
            ORDER BY cache.closed_at DESC
            ",
        )
        .context("failed to prepare recent trade records query")?;

    let rows = statement
        .query_map(params![username, source, closed_at_cutoff], |row| {
            Ok(StoredTradeLogRecord {
                id: row.get(0)?,
                item_name: row.get(1)?,
                slug: row.get(2)?,
                image_path: row.get(3)?,
                order_type: row.get(4)?,
                source: row.get(5)?,
                platinum: row.get(6)?,
                quantity: row.get(7)?,
                rank: row.get(8)?,
                closed_at: row.get(9)?,
                updated_at: row.get(10)?,
                keep_item: row.get::<_, i64>(11)? != 0,
                group_id: row.get(12)?,
                group_label: row.get(13)?,
                group_total_platinum: row.get(14)?,
                group_item_count: row.get(15)?,
                allocation_total_platinum: row.get(16)?,
                group_sort_order: row.get(17)?,
                allocation_mode: row.get(18)?,
            })
        })
        .context("failed to query recent trade records")?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to collect recent trade records")?;
    Ok(rows)
}

/// Scans the last `PENDING_NOTIFICATION_WINDOW_MINUTES` of trade history and
/// sends Discord notifications for any trades that don't yet have a fingerprint.
/// This acts as a retry mechanism: if a webhook call failed (or was blocked by a
/// filter) during an earlier poll, the notification is re-attempted here.
fn check_pending_trade_notifications_inner(
    app: &tauri::AppHandle,
    connection: &Connection,
    username: &str,
    source: &str,
    session_started_at: Option<&OffsetDateTime>,
) -> Result<i64> {
    let cutoff =
        format_timestamp(now_utc() - time::Duration::minutes(PENDING_NOTIFICATION_WINDOW_MINUTES))
            .context("failed to compute pending notification cutoff")?;

    let records = load_recent_trade_records_by_source(connection, username, source, &cutoff)?;
    if records.is_empty() {
        return Ok(0);
    }

    let entries: Vec<PortfolioTradeLogEntry> = records
        .iter()
        .map(build_portfolio_entry_from_stored_record)
        .collect();

    let candidates = build_trade_notification_candidates_for_entries(app, &entries, source)?;

    send_trade_notification_candidates_inner(
        app,
        connection,
        username,
        &candidates,
        source,
        session_started_at,
    )
}

/// What `apply_detected_trade_entries` did, so callers can report it without re-querying.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedTradeOutcome {
    /// Trades (a multi-item trade counts once) that are in the log now and were not before.
    pub added: i64,
    pub notification_count: i64,
    pub last_updated_at: Option<String>,
    /// Trades the log already held, from this source or another.
    #[serde(default)]
    pub already_in_log: i64,
    /// Multi-item trades that partly matched a logged trade and were skipped whole.
    #[serde(default)]
    pub needs_a_look: i64,
    /// Purchases this import marked as kept. `None` when it was not asked to.
    #[serde(default)]
    pub marked_kept: Option<i64>,
}

/// How many of the batch's trades the reconciled log still holds. A multi-item trade the set
/// collapse folded away as another source's sale of the same set is no longer there, so the
/// import must report it as already logged, not as added.
fn count_surviving_trades(
    reconciled: &[PortfolioTradeLogEntry],
    new_entries: &[PortfolioTradeLogEntry],
) -> i64 {
    let present: HashSet<&str> = reconciled.iter().map(|entry| entry.id.as_str()).collect();
    let mut seen_groups = HashSet::<(String, String)>::new();
    let mut surviving = 0_i64;
    for entry in new_entries {
        let survives = match &entry.group_id {
            Some(group_id) => {
                if !seen_groups.insert((entry.source.clone(), group_id.clone())) {
                    continue;
                }
                let collapsed_id = format!("af-set-{group_id}");
                present.contains(collapsed_id.as_str())
                    || new_entries.iter().any(|row| {
                        row.source == entry.source
                            && row.group_id.as_deref() == Some(group_id.as_str())
                            && present.contains(row.id.as_str())
                    })
            }
            None => present.contains(entry.id.as_str()),
        };
        if survives {
            surviving += 1;
        }
    }
    surviving
}

/// Persists newly detected trades and runs everything that must follow from them.
///
/// This is the single write path into the trade log now that EE.log is the only live source
/// (plan §7.1). Appending alone is not enough — a trade also moves owned set components and
/// should notify — so those side effects live here rather than in the detector, which keeps
/// the manual WFM import (§7.1 rule 3) on exactly the same path.
///
/// De-duplication is `append_unique_trade_entries`', i.e. **cross-source only**: two real
/// trades of the same item minutes apart both survive, and an imported row that matches a
/// stored EE.log row is dropped — EE.log always wins because it is already stored.
/// What a batch of detected rows became once the trade log had its say.
///
/// A multi-item trade arrives as one row per item, but reconciliation collapses the parts of a
/// complete set into a single `af-set-…` row — and that row, not its parts, is the trade. Using
/// the raw rows downstream is what sent four notifications for a Parallax set and then a fifth
/// for the set itself, and what looked for a listing under each part slug when the listing was
/// for the set.
///
/// Rows that were *not* collapsed keep their own id and come back unchanged, so a group of a set
/// plus extras yields the set row and the extras.
fn entries_representing_batch(
    reconciled: &[PortfolioTradeLogEntry],
    new_entries: &[PortfolioTradeLogEntry],
) -> Vec<PortfolioTradeLogEntry> {
    let mut wanted: HashSet<String> = new_entries.iter().map(|entry| entry.id.clone()).collect();
    for entry in new_entries {
        if let Some(group_id) = &entry.group_id {
            wanted.insert(format!("af-set-{group_id}"));
        }
    }

    let represented: Vec<PortfolioTradeLogEntry> = reconciled
        .iter()
        .filter(|entry| wanted.contains(&entry.id))
        .cloned()
        .collect();

    // Reconciliation can be a no-op (nothing grouped, or the set map isn't loaded yet). Falling
    // back to the rows we started with keeps the batch from silently vanishing.
    if represented.is_empty() {
        return new_entries.to_vec();
    }
    represented
}

/// The purchases a batch added that nothing has been sold from, by row id.
///
/// `reconciled` must carry statuses derived before any of these rows is flagged: `keep_item`
/// outranks every other status, so afterwards a flipped purchase would read `Kept` too.
fn open_purchases_from_batch(
    reconciled: &[PortfolioTradeLogEntry],
    new_entries: &[PortfolioTradeLogEntry],
) -> Vec<String> {
    entries_representing_batch(reconciled, new_entries)
        .into_iter()
        .filter(|entry| entry.order_type == "buy" && entry.status.as_deref() == Some("Open"))
        .map(|entry| entry.id)
        .collect()
}

/// Flags an import's open purchases as kept and returns how many. Call it once the batch is
/// saved and reconciled, then reconcile again.
///
/// An open purchase has had nothing consumed from it, so taking it out of the matching cannot
/// change what any other row was matched with.
fn mark_open_purchases_kept<F>(
    connection: &mut Connection,
    username: &str,
    new_entries: &[PortfolioTradeLogEntry],
    load_components: F,
) -> Result<i64>
where
    F: FnMut(&str) -> Vec<TradeSetComponentRecord>,
{
    let records = load_stored_trade_log_records_inner(connection, username)?;
    let reconciled = derive_trade_log_entries_with_components(&records, load_components);
    let order_ids = open_purchases_from_batch(&reconciled, new_entries);

    let transaction = connection
        .transaction()
        .context("failed to start keep override transaction")?;
    for order_id in &order_ids {
        transaction
            .execute(
                "
                INSERT INTO portfolio_trade_log_overrides (username, order_id, keep_item)
                VALUES (?1, ?2, 1)
                ON CONFLICT(username, order_id) DO UPDATE SET
                  keep_item = excluded.keep_item
                ",
                params![username, order_id],
            )
            .context("failed to mark an imported purchase as kept")?;
    }
    transaction
        .commit()
        .context("failed to commit keep overrides")?;
    Ok(order_ids.len() as i64)
}

fn trade_log_write_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub(crate) fn apply_detected_trade_entries(
    app: &tauri::AppHandle,
    username: &str,
    incoming: &[PortfolioTradeLogEntry],
    source: &str,
    session_started_at: Option<&OffsetDateTime>,
    // The import dialogs' "Mark open buys as kept". Live detection always passes `false`.
    mark_open_kept: bool,
) -> Result<DetectedTradeOutcome> {
    let trimmed_username = username.trim();
    if trimmed_username.is_empty() {
        return Err(anyhow!("Username is required to record trades."));
    }
    if incoming.is_empty() {
        return Ok(DetectedTradeOutcome::default());
    }

    // Read, de-duplicate and write as one step. Without it two writers (an import clicked while
    // another runs, or a live trade landing mid-import) each read a log holding neither's rows,
    // and one physical trade is written twice. Held only until the rows are saved.
    let write_guard = trade_log_write_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut connection = open_trades_cache_database(app)?;
    let existing = load_stored_trade_log_records_inner(&connection, trimmed_username)?
        .iter()
        .map(build_portfolio_entry_from_stored_record)
        .collect::<Vec<_>>();

    let before = existing.len();
    let (combined, counts) = append_trade_entries_counted(&existing, incoming);
    if counts.needs_a_look > 0 {
        crate::error_log::log_feature_event_best_effort(
            app,
            "trade-log",
            "partial-duplicate-skipped",
            &format!(
                "{} {source} trade(s) skipped: some of their items matched a logged trade, some did not",
                counts.needs_a_look
            ),
        );
    }
    // `append_trade_entries_counted` only ever appends, so everything past the original
    // length is new. Taking the tail avoids re-deriving which rows were accepted.
    let new_entries = combined.get(before..).unwrap_or_default().to_vec();
    if new_entries.is_empty() {
        return Ok(DetectedTradeOutcome {
            already_in_log: counts.already_in_log,
            needs_a_look: counts.needs_a_look,
            marked_kept: mark_open_kept.then_some(0),
            ..DetectedTradeOutcome::default()
        });
    }

    let updated_at = save_trade_log_rows_inner(&mut connection, trimmed_username, &combined)?;
    drop(write_guard);
    let mut state = reconcile_trade_log_state_inner(app, &mut connection, trimmed_username)?;

    // Before the owned-component deltas below, which leave kept purchases out.
    let mut marked_kept = None;
    if mark_open_kept {
        // The catalog fallback matters here: without a set's components its sold parts look open.
        let marked = {
            let _write_guard = trade_log_write_lock()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            mark_open_purchases_kept(&mut connection, trimmed_username, &new_entries, |set_slug| {
                load_trade_set_components_anywhere(app, set_slug).unwrap_or_default()
            })
        };
        // The trades are already saved, so a failure here must not fail the import.
        let marked = marked.unwrap_or_else(|error| {
            crate::error_log::log_feature_error_best_effort(
                app,
                "trade-log",
                "mark-imported-kept",
                "Imported trades were saved, but could not be marked as kept.",
                &error,
            );
            0
        });
        if marked > 0 {
            state = reconcile_trade_log_state_inner(app, &mut connection, trimmed_username)?;
        }
        marked_kept = Some(marked);
    }

    let added = count_surviving_trades(&state.entries, &new_entries);

    // Everything downstream works from what the trade log actually holds, not from the rows we
    // handed it: one sale of a set is one row, one notification and one listing to close.
    let recorded = entries_representing_batch(&state.entries, &new_entries);

    let owned_part_deltas = build_owned_set_component_deltas_for_entries(app, &recorded)?;
    apply_owned_set_component_deltas(app, &owned_part_deltas)?;

    let candidates = build_trade_notification_candidates_for_entries(app, &recorded, source)?;
    let mut notification_count = send_trade_notification_candidates_inner(
        app,
        &connection,
        trimmed_username,
        &candidates,
        source,
        session_started_at,
    )?;

    // Retry notifications for any recent trades whose webhook call previously
    // failed or was otherwise missed (webhook down, transient error, etc.).
    notification_count += check_pending_trade_notifications_inner(
        app,
        &connection,
        trimmed_username,
        source,
        session_started_at,
    )?;

    // Last, and deliberately after everything that persists: the trade is recorded whatever
    // happens to the listing. Only for trades seen live: an import is history, and settling it
    // would close or shrink a listing the user has up *today* for the same item.
    if session_started_at.is_some() {
        let bought = watchlist_bought_items(&recorded, session_started_at);
        settle_listings_for_detected_trades(app, &recorded, bought);
    }

    Ok(DetectedTradeOutcome {
        added,
        notification_count,
        last_updated_at: Some(updated_at),
        already_in_log: counts.already_in_log + (counts.added - added),
        needs_a_look: counts.needs_a_look,
        marked_kept,
    })
}

/// Rebuilds `owned_set_components` as *baseline + trade deltas*.
///
/// Call after the owned baseline is replaced by a fresh AlecaFrame snapshot. The replace wipes
/// the applied-trade log, so without this every trade detected **after** the snapshot's own
/// `last_inventory_sync` would vanish: it is neither in the snapshot nor re-applied. That is
/// exactly the pending layer §5.1 describes, and the deltas machinery already implements it —
/// `build_owned_set_component_deltas_for_entries` skips anything at or before the stored
/// cutoff, so only genuinely-newer trades are layered back on.
///
/// A no-op when nobody is signed in: there is no trade log to layer.
pub(crate) fn rebuild_owned_set_components_from_trade_log(app: &tauri::AppHandle) -> Result<()> {
    let Some(session) = load_session(app)? else {
        return Ok(());
    };
    let username = session.account.name.trim().to_string();
    if username.is_empty() {
        return Ok(());
    }

    let state = load_cached_trade_log_state_for_app(app, &username)?;
    let deltas = build_owned_set_component_deltas_for_entries(app, &state.entries)?;
    replace_owned_set_component_deltas(app, &deltas)
}

/// Settles the Warframe.Market listings behind freshly detected trades (plan §4.5, step 9).
///
/// Runs on its own thread and never reports back. Two reasons: these are network writes that
/// would otherwise stall the one-second EE.log poll, and the trade is *already recorded* by the
/// time this runs — an unclosed listing is a nuisance, a blocked detector is data loss.
///
/// Always on. Matching is strict enough that the failure mode is "nothing happened", and the
/// user then closes the listing by hand exactly as before — so there is nothing to opt out of.
/// Reads the user's live listings once for the whole batch rather than per row.
///
/// `bought` goes to the watchlist once the listings are settled (or could not be): emitting after
/// the buy order is closed means a watchlist refresh that follows cannot read the old order back.
fn settle_listings_for_detected_trades(
    app: &tauri::AppHandle,
    entries: &[PortfolioTradeLogEntry],
    bought: Vec<WatchlistBoughtItem>,
) {
    let emit_bought = |app: &tauri::AppHandle, bought: &[WatchlistBoughtItem]| {
        if !bought.is_empty() {
            let _ = app.emit(WATCHLIST_BOUGHT_EVENT, bought);
        }
    };
    if entries.is_empty() {
        return;
    }

    // Only rows that name an item and carry a price can be matched to a listing.
    let candidates: Vec<(String, String, Option<i64>, i64, i64)> = entries
        .iter()
        .filter(|entry| !entry.slug.trim().is_empty() && entry.platinum > 0)
        .map(|entry| {
            (
                entry.slug.clone(),
                entry.order_type.clone(),
                entry.rank,
                entry.quantity.max(1),
                entry.platinum,
            )
        })
        .collect();
    // Every exit below used to be silent, which made "the listing stayed open" impossible to
    // diagnose after the fact. Each now leaves one line in the error log.
    let describe = |entry: &PortfolioTradeLogEntry| {
        // The name is what the game logged; an empty slug beside it shows which names the
        // catalog failed to resolve.
        format!(
            "{} {} \"{}\" rank={:?} qty={} @{}p",
            entry.order_type,
            entry.slug,
            entry.item_name,
            entry.rank,
            entry.quantity,
            entry.platinum
        )
    };
    if candidates.is_empty() {
        crate::error_log::log_feature_event_best_effort(
            app,
            "trades",
            "listing-auto-close-no-candidates",
            &format!(
                "no detected row was usable for settling (needs a slug and a price): [{}]",
                entries.iter().map(describe).collect::<Vec<_>>().join("; ")
            ),
        );
        emit_bought(app, &bought);
        return;
    }
    crate::error_log::log_feature_event_best_effort(
        app,
        "trades",
        "listing-auto-close-start",
        &format!(
            "settling {} detected row(s): [{}]",
            entries.len(),
            entries.iter().map(describe).collect::<Vec<_>>().join("; ")
        ),
    );

    let app = app.clone();
    std::thread::spawn(move || {
        let seller_mode = watchlist_seller_mode()
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|_| "ingame".to_string());
        let overview = match build_trade_overview_inner(&app, &seller_mode) {
            Ok(overview) => overview,
            Err(error) => {
                // Signed out, or WFM unreachable. The listing stays open.
                crate::error_log::log_feature_error_best_effort(
                    &app,
                    "trades",
                    "listing-auto-close-overview",
                    "could not load your listings to settle detected trades",
                    &error,
                );
                emit_bought(&app, &bought);
                return;
            }
        };
        let listings: Vec<TradeSellOrder> = overview
            .sell_orders
            .iter()
            .chain(overview.buy_orders.iter())
            .cloned()
            .collect();

        for (slug, order_type, rank, quantity, unit_price) in candidates {
            crate::listing_close::settle_listing_for_trade(
                &app,
                &crate::listing_close::DetectedTrade {
                    slug: &slug,
                    order_type: &order_type,
                    rank,
                    quantity,
                    unit_price,
                },
                &listings,
                &seller_mode,
            );
        }
        emit_bought(&app, &bought);
    });
}

/// Manual, user-triggered backfill from Warframe.Market (plan §7.1 rule 3).
///
/// WFM is never polled for trades any more — it has no trade detection of its own, it only
/// holds listings we mark sold. This exists for the gap case: trades made while WarStonks was
/// closed, which EE.log cannot recover because the game truncates the log on every launch.
fn import_wfm_trade_log_inner(
    app: &tauri::AppHandle,
    username: &str,
    mark_open_kept: bool,
) -> Result<DetectedTradeOutcome> {
    let trimmed_username = username.trim();
    if trimmed_username.is_empty() {
        return Err(anyhow!(
            "Username is required to import trades from Warframe.Market."
        ));
    }

    let fetched_entries =
        fetch_profile_trade_log_inner_with_priority(trimmed_username, RequestPriority::Instant)?;

    // No session start: an import is backfill, so its rows are historical by definition and
    // must not fire notifications for trades the user already knows about.
    apply_detected_trade_entries(
        app,
        trimmed_username,
        &fetched_entries,
        "wfm",
        None,
        mark_open_kept,
    )
}

fn normalize_portfolio_pnl_period(value: &str) -> String {
    match value.trim() {
        "7d" => "7d".to_string(),
        "30d" => "30d".to_string(),
        "90d" => "90d".to_string(),
        _ => "all".to_string(),
    }
}

fn portfolio_pnl_cutoff(period: &str) -> Option<OffsetDateTime> {
    match period {
        "7d" => Some(now_utc() - time::Duration::days(7)),
        "30d" => Some(now_utc() - time::Duration::days(30)),
        "90d" => Some(now_utc() - time::Duration::days(90)),
        _ => None,
    }
}

fn month_short_label(month: time::Month) -> &'static str {
    match month {
        time::Month::January => "Jan",
        time::Month::February => "Feb",
        time::Month::March => "Mar",
        time::Month::April => "Apr",
        time::Month::May => "May",
        time::Month::June => "Jun",
        time::Month::July => "Jul",
        time::Month::August => "Aug",
        time::Month::September => "Sep",
        time::Month::October => "Oct",
        time::Month::November => "Nov",
        time::Month::December => "Dec",
    }
}

fn build_portfolio_bucket_label(bucket_at: &str) -> String {
    parse_timestamp(bucket_at)
        .map(|timestamp| {
            format!(
                "{} {}",
                timestamp.day(),
                month_short_label(timestamp.month())
            )
        })
        .unwrap_or_else(|| bucket_at.to_string())
}

fn average(values: &[f64]) -> Option<f64> {
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

fn compute_cost_basis_coverage(
    total_sell_revenue: i64,
    full_cost_basis_revenue: i64,
    partial_cost_basis_revenue: i64,
) -> f64 {
    if total_sell_revenue <= 0 {
        return 100.0;
    }

    (((full_cost_basis_revenue as f64) + ((partial_cost_basis_revenue as f64) * 0.5))
        / total_sell_revenue as f64)
        * 100.0
}

fn compute_current_value_coverage(open_exposure: i64, current_value_covered_cost: i64) -> f64 {
    if open_exposure <= 0 {
        return 100.0;
    }

    (current_value_covered_cost as f64 / open_exposure as f64) * 100.0
}

fn round_money(value: f64) -> i64 {
    value.round() as i64
}

fn build_trade_variant_key(rank: Option<i64>) -> String {
    rank.map(|value| format!("rank:{value}"))
        .unwrap_or_else(|| "base".to_string())
}

fn query_latest_statistics_reference_price(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    domain_key: &str,
    source_kind: &str,
) -> Result<Option<f64>> {
    connection
        .query_row(
            "SELECT
               min_price,
               median,
               avg_price,
               wa_price,
               closed_price,
               open_price
             FROM statistics_cache
             WHERE item_key = ?1
               AND variant_key = ?2
               AND domain_key = ?3
               AND source_kind = ?4
             ORDER BY bucket_at DESC
             LIMIT 1",
            params![item_key, variant_key, domain_key, source_kind],
            |row| {
                let min_price = row.get::<_, Option<f64>>(0)?;
                let median = row.get::<_, Option<f64>>(1)?;
                let avg_price = row.get::<_, Option<f64>>(2)?;
                let wa_price = row.get::<_, Option<f64>>(3)?;
                let closed_price = row.get::<_, Option<f64>>(4)?;
                let open_price = row.get::<_, Option<f64>>(5)?;
                Ok(min_price
                    .or(median)
                    .or(avg_price)
                    .or(wa_price)
                    .or(closed_price)
                    .or(open_price))
            },
        )
        .optional()
        .map(|value| value.flatten())
        .map_err(Into::into)
}

/// Bulk slug -> metadata resolution for portfolio grouping — the exact use case
/// `item_catalog_v2::lookup_items_v2_batch` was built for (one connection, one pass over every
/// distinct slug in the trade log, instead of a query per row).
fn load_portfolio_catalog_meta_map(
    app: &tauri::AppHandle,
    records: &[StoredTradeLogRecord],
) -> Result<HashMap<String, PortfolioCatalogMeta>> {
    let connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let unique_slugs = records
        .iter()
        .map(|record| record.slug.trim().to_string())
        .filter(|slug| !slug.is_empty())
        .collect::<Vec<_>>();

    let resolved = item_catalog_v2::lookup_items_v2_batch(&connection, &unique_slugs)
        .context("failed to resolve portfolio catalog metadata")?;

    Ok(resolved
        .into_iter()
        .map(|(slug, item)| {
            (
                slug,
                PortfolioCatalogMeta {
                    item_key: Some(item.item_key),
                    item_family: Some(item.item_family),
                },
            )
        })
        .collect())
}

fn classify_portfolio_category(
    metadata: Option<&PortfolioCatalogMeta>,
    slug: &str,
    item_name: &str,
) -> String {
    let normalized_slug = slug.trim().to_lowercase();
    let normalized_name = item_name.trim().to_lowercase();
    let family = metadata
        .and_then(|entry| entry.item_family.as_deref())
        .unwrap_or_default()
        .trim()
        .to_lowercase();

    if normalized_slug.ends_with("_set")
        || family.contains("set")
        || normalized_name.ends_with(" set")
    {
        "Sets".to_string()
    } else if normalized_name.contains("arcane") || family.contains("arcane") {
        "Arcanes".to_string()
    } else if normalized_name.contains("relic") || family.contains("relic") {
        "Relics".to_string()
    } else if family.contains("mod") {
        "Mods".to_string()
    } else if family.contains("weapon") {
        "Weapons".to_string()
    } else if family.contains("warframe") || family.contains("frame") {
        "Warframes".to_string()
    } else {
        "Components".to_string()
    }
}

fn latest_local_market_estimate(
    connection: &Connection,
    prices: &mut crate::sale_price::SalePrices<'_>,
    item_key: &str,
    rank: Option<i64>,
) -> Result<Option<i64>> {
    let variant_key = build_trade_variant_key(rank);

    // What it really sells for, the same figure as everywhere else. The single-bucket reference
    // chain below stays as the fallback for items nothing sold of in 30 days.
    if let Some(price) = prices.get(item_key, &variant_key) {
        return Ok(Some(round_money(price.sell)));
    }

    for (domain_key, source_kind) in [
        ("48hours", "live_sell"),
        ("48hours", "closed"),
        ("90days", "closed"),
    ] {
        if let Some(value) = query_latest_statistics_reference_price(
            connection,
            item_key,
            &variant_key,
            domain_key,
            source_kind,
        )? {
            return Ok(Some(round_money(value)));
        }
    }

    Ok(None)
}

fn record_matches_cutoff(record: &StoredTradeLogRecord, cutoff: Option<OffsetDateTime>) -> bool {
    let Some(cutoff) = cutoff else {
        return true;
    };

    parse_timestamp(&record.closed_at)
        .map(|timestamp| timestamp >= cutoff)
        .unwrap_or(false)
}

fn breakdown_rows_from_map(
    mut values: HashMap<String, (i64, i64)>,
    limit: usize,
) -> Vec<PortfolioBreakdownRow> {
    let mut rows = values
        .drain()
        .map(|(label, (value, trade_count))| PortfolioBreakdownRow {
            label,
            value,
            trade_count,
        })
        .collect::<Vec<_>>();
    rows.sort_by(|left, right| {
        right
            .value
            .cmp(&left.value)
            .then_with(|| right.trade_count.cmp(&left.trade_count))
            .then_with(|| left.label.cmp(&right.label))
    });
    rows.truncate(limit);
    rows
}

fn build_portfolio_pnl_summary_inner(
    app: &tauri::AppHandle,
    username: &str,
    period: &str,
) -> Result<PortfolioPnlSummary> {
    let normalized_period = normalize_portfolio_pnl_period(period);
    let cutoff = portfolio_pnl_cutoff(&normalized_period);
    let mut trades_connection = open_trades_cache_database(app)?;
    let trade_log_state = ensure_trade_log_state_inner(app, &mut trades_connection, username)?;
    let records = load_stored_trade_log_records_inner(&trades_connection, username)?;
    let derived_ledger = derive_trade_ledger_with_components(&records, |set_slug| {
        load_trade_set_components_for_slug(app, set_slug).unwrap_or_default()
    });
    let last_updated_at = trade_log_state.last_updated_at.clone();

    let mut derived_by_id = HashMap::<String, PortfolioTradeLogEntry>::new();
    for entry in derived_ledger.entries.iter().cloned() {
        derived_by_id.insert(entry.id.clone(), entry);
    }

    let metadata_by_slug = load_portfolio_catalog_meta_map(app, &records)?;
    let market_connection = open_market_observatory_database(app).ok();
    let mut sale_prices =
        market_connection.as_ref().map(crate::sale_price::SalePrices::new);

    let mut realized_profit = 0_i64;
    let mut turnover_bought = 0_i64;
    let mut turnover_sold = 0_i64;
    let mut closed_trades = 0_i64;
    let mut total_trades = 0_i64;
    let mut win_count = 0_i64;
    let mut positive_margin_values = Vec::<f64>::new();
    let mut average_hold_values = Vec::<f64>::new();
    let mut sold_as_set_profit = 0_i64;
    let mut flip_profit = 0_i64;
    let mut unmatched_sell_revenue = 0_i64;
    let mut partial_cost_basis_revenue = 0_i64;
    let mut total_sell_revenue = 0_i64;
    let mut full_cost_basis_revenue = 0_i64;
    let mut best_trade: Option<(String, i64)> = None;
    let mut worst_trade: Option<(String, i64)> = None;
    let mut category_breakdown_map = HashMap::<String, (i64, i64)>::new();
    let mut item_breakdown_map = HashMap::<String, (i64, i64)>::new();
    let mut previous_realized_profit = 0_i64;
    // Previous window of the same length as the selected period, for the hero delta.
    let previous_window = cutoff.map(|cut| (cut - (now_utc() - cut), cut));
    let mut source_breakdown_map = HashMap::<String, (i64, i64)>::new();
    let mut cumulative_bucket_map = std::collections::BTreeMap::<String, i64>::new();
    let mut profit_points = Vec::<PortfolioTradeProfitPoint>::new();
    let mut unrealized_value = 0_i64;
    let mut unrealized_pnl = 0_i64;
    let mut open_exposure = 0_i64;
    let mut open_buys = 0_i64;
    let mut kept_items = 0_i64;
    let mut current_value_covered_cost = 0_i64;
    let mut kept_inventory_value = 0_i64;
    let mut partial_set_profit = 0_i64;
    let mut inventory_rows = Vec::<PortfolioInventoryRow>::new();
    // Market estimates now come from the 30-day zone model, which is far heavier than the old
    // single-row lookup — memoize per (item, rank) since holdings repeat items constantly.
    let mut market_estimate_cache = HashMap::<(String, Option<i64>), Option<i64>>::new();
    let mut audit_rows = Vec::<PortfolioAuditRow>::new();
    let mut ambiguous_group_ids = HashSet::<String>::new();
    let mut alecaframe_audit_ids = HashSet::<String>::new();
    let mut unmatched_sell_audit_ids = HashSet::<String>::new();

    for record in &records {
        let Some(derived_entry) = derived_by_id.get(&record.id) else {
            continue;
        };
        let total_platinum = record_total_platinum(record);

        if record.order_type == "buy" {
            if matches!(
                derived_entry.status.as_deref(),
                Some("Open" | "Partial" | "Kept")
            ) {
                let is_open = matches!(
                    derived_entry.status.as_deref(),
                    Some("Open" | "Partial")
                );
                // Only the part of the lot still on hand represents live exposure. A x6 buy with
                // 5 already sold ties up one unit of capital, not six, so every figure below is
                // measured against the unsold remainder rather than the original trade. For a
                // fully unsold lot the remainder is the whole lot, leaving those rows unchanged.
                let sold_quantity = derived_entry.matched_quantity.unwrap_or(0).max(0);
                let remaining_quantity = (record.quantity - sold_quantity).max(0);
                let remaining_cost = record_consumed_platinum(record, remaining_quantity);

                // "Open Buys" is capital tied up in buys still awaiting sale. Items the
                // user has marked "Kept" are deliberately pulled out of trading, so they
                // must NOT count toward open exposure (or its coverage ratio).
                if is_open {
                    open_exposure += remaining_cost;
                    open_buys += 1;
                }
                if derived_entry.status.as_deref() == Some("Kept") {
                    kept_items += 1;
                }

                let maybe_estimate = metadata_by_slug
                    .get(record.slug.as_str())
                    .and_then(|meta| meta.item_key.clone())
                    .and_then(|item_key| {
                        *market_estimate_cache
                            .entry((item_key.clone(), record.rank))
                            .or_insert_with(|| {
                                market_connection
                                    .as_ref()
                                    .zip(sale_prices.as_mut())
                                    .and_then(|(connection, prices)| {
                                        latest_local_market_estimate(
                                            connection,
                                            prices,
                                            &item_key,
                                            record.rank,
                                        )
                                        .ok()
                                    })
                                    .flatten()
                            })
                    });

                let estimated_total = maybe_estimate
                    .map(|unit_price| unit_price.saturating_mul(remaining_quantity))
                    .unwrap_or(remaining_cost);
                // Same rule as `open_exposure` above: an item marked "Kept" has been pulled out
                // of trading, so it is inventory rather than an open position and must not move
                // the unrealized figures. Its value is reported separately as
                // `kept_inventory_value`, and the Portfolio table lists only open positions, so
                // the headline number and the rows under it now describe the same set.
                if is_open {
                    unrealized_value += estimated_total;
                    unrealized_pnl += estimated_total - remaining_cost;
                } else {
                    kept_inventory_value += estimated_total;
                }

                if maybe_estimate.is_some() && is_open {
                    current_value_covered_cost += remaining_cost;
                }

                inventory_rows.push(PortfolioInventoryRow {
                    id: record.id.clone(),
                    item_name: record.item_name.clone(),
                    slug: record.slug.clone(),
                    image_path: record.image_path.clone(),
                    quantity: remaining_quantity,
                    rank: record.rank,
                    status: if derived_entry.status.as_deref() == Some("Kept") {
                        "kept".to_string()
                    } else {
                        "open".to_string()
                    },
                    cost_basis: remaining_cost,
                    estimated_value: estimated_total,
                    unrealized_pnl: estimated_total - remaining_cost,
                    last_updated_at: record.updated_at.clone(),
                });
            }

            if !record_matches_cutoff(record, cutoff) {
                continue;
            }

            total_trades += 1;
            turnover_bought += total_platinum;

            continue;
        }

        if let Some((previous_start, previous_end)) = previous_window {
            if let Some(closed_ts) = parse_timestamp(&record.closed_at) {
                if closed_ts >= previous_start && closed_ts < previous_end {
                    previous_realized_profit += derived_entry.profit.unwrap_or(0);
                }
            }
        }

        if !record_matches_cutoff(record, cutoff) {
            continue;
        }

        total_trades += 1;
        turnover_sold += total_platinum;
        total_sell_revenue += total_platinum;
        closed_trades += 1;

        let profit = derived_entry.profit.unwrap_or(0);
        realized_profit += profit;
        {
            let entry = item_breakdown_map
                .entry(record.item_name.clone())
                .or_insert((0, 0));
            entry.0 += profit;
            entry.1 += 1;
        }
        if profit > 0 {
            win_count += 1;
        }
        if let Some(margin) = derived_entry.margin {
            positive_margin_values.push(margin);
        }

        let detail = derived_ledger.sell_details.get(&record.id);
        let matched_cost = detail.map(|value| value.matched_cost).unwrap_or(0);
        match derived_entry.cost_basis_confidence.as_deref() {
            Some("full") => {
                full_cost_basis_revenue += total_platinum;
            }
            Some("partial") => {
                partial_cost_basis_revenue += total_platinum;
            }
            _ => {}
        }
        if matched_cost <= 0 {
            unmatched_sell_revenue += total_platinum;
            if unmatched_sell_audit_ids.insert(record.id.clone()) {
                audit_rows.push(PortfolioAuditRow {
                    id: record.id.clone(),
                    item_name: record.item_name.clone(),
                    slug: record.slug.clone(),
                    order_type: record.order_type.clone(),
                    source: record.source.clone(),
                    closed_at: record.closed_at.clone(),
                    label: "Unmatched Sell".to_string(),
                    detail: "No local buy cost basis was matched for this sell yet.".to_string(),
                });
            }
        }

        let source_label = if detail.map(|value| value.sold_as_set_cost).unwrap_or(0) > 0 {
            sold_as_set_profit += profit;
            if derived_entry.cost_basis_confidence.as_deref() == Some("partial") {
                partial_set_profit += profit;
            }
            "Sold As Set"
        } else if matched_cost > 0 {
            flip_profit += profit;
            "Flip"
        } else {
            "Direct Sell"
        };
        {
            let entry = source_breakdown_map
                .entry(source_label.to_string())
                .or_insert((0, 0));
            entry.0 += profit;
            entry.1 += 1;
        }

        let category_label = classify_portfolio_category(
            metadata_by_slug.get(record.slug.as_str()),
            &record.slug,
            &record.item_name,
        );
        {
            let entry = category_breakdown_map
                .entry(category_label)
                .or_insert((0, 0));
            entry.0 += profit;
            entry.1 += 1;
        }

        if let Some(detail) = detail {
            let mut weighted_hold_hours = 0_f64;
            let mut weighted_units = 0_f64;
            for matched_buy in &detail.matches {
                if let (Some(sell_at), Some(buy_at)) = (
                    parse_timestamp(&record.closed_at),
                    parse_timestamp(&matched_buy.buy_closed_at),
                ) {
                    let hold_hours = (sell_at - buy_at).whole_minutes().max(0) as f64 / 60.0;
                    weighted_hold_hours += hold_hours * matched_buy.quantity as f64;
                    weighted_units += matched_buy.quantity as f64;
                }
            }
            if weighted_units > 0.0 {
                average_hold_values.push(weighted_hold_hours / weighted_units);
            }
        }

        match best_trade {
            Some((_, value)) if value >= profit => {}
            _ => best_trade = Some((record.item_name.clone(), profit)),
        }
        match worst_trade {
            Some((_, value)) if value <= profit => {}
            _ => worst_trade = Some((record.item_name.clone(), profit)),
        }

        let bucket_key = parse_timestamp(&record.closed_at)
            .and_then(|timestamp| {
                let date = timestamp.date();
                let midnight = date.with_hms(0, 0, 0).ok()?;
                format_timestamp(midnight.assume_utc()).ok()
            })
            .unwrap_or_else(|| record.closed_at.clone());
        *cumulative_bucket_map.entry(bucket_key).or_insert(0) += profit;

        profit_points.push(PortfolioTradeProfitPoint {
            id: record.id.clone(),
            item_name: record.item_name.clone(),
            closed_at: record.closed_at.clone(),
            profit,
        });

        if record.source == "alecaframe" && alecaframe_audit_ids.insert(record.id.clone()) {
            audit_rows.push(PortfolioAuditRow {
                id: record.id.clone(),
                item_name: record.item_name.clone(),
                slug: record.slug.clone(),
                order_type: record.order_type.clone(),
                source: record.source.clone(),
                closed_at: record.closed_at.clone(),
                label: "Alecaframe Import".to_string(),
                detail:
                    "This row was imported from Alecaframe and merged into the permanent trade ledger."
                        .to_string(),
            });
        }

        if let Some(group_id) = record.group_id.as_ref() {
            if ambiguous_group_ids.insert(group_id.clone()) {
                audit_rows.push(PortfolioAuditRow {
                    id: group_id.clone(),
                    item_name: record
                        .group_label
                        .clone()
                        .unwrap_or_else(|| "Grouped Trade".to_string()),
                    slug: record.slug.clone(),
                    order_type: record.order_type.clone(),
                    source: record.source.clone(),
                    closed_at: record.closed_at.clone(),
                    label: "Ambiguous Group".to_string(),
                    detail:
                        "Grouped trade still contains multiple child items and may need allocation review."
                            .to_string(),
                });
            }
        }
    }

    let average_margin = average(&positive_margin_values);
    let average_hold_hours = average(&average_hold_values);
    let average_profit_per_trade = if closed_trades > 0 {
        realized_profit as f64 / closed_trades as f64
    } else {
        0.0
    };
    let win_rate = if closed_trades > 0 {
        (win_count as f64 / closed_trades as f64) * 100.0
    } else {
        0.0
    };
    let cost_basis_coverage_pct = compute_cost_basis_coverage(
        total_sell_revenue,
        full_cost_basis_revenue,
        partial_cost_basis_revenue,
    );
    let current_value_coverage_pct =
        compute_current_value_coverage(open_exposure, current_value_covered_cost);

    let mut cumulative_profit = 0_i64;
    let mut cumulative_profit_points = cumulative_bucket_map
        .into_iter()
        .map(|(bucket_at, realized_profit_bucket)| {
            cumulative_profit += realized_profit_bucket;
            PortfolioPnlMetricPoint {
                label: build_portfolio_bucket_label(&bucket_at),
                bucket_at,
                realized_profit: realized_profit_bucket,
                cumulative_profit,
            }
        })
        .collect::<Vec<_>>();
    if cumulative_profit_points.len() > PORTFOLIO_PNL_CHART_BUCKET_LIMIT {
        let start = cumulative_profit_points.len() - PORTFOLIO_PNL_CHART_BUCKET_LIMIT;
        cumulative_profit_points = cumulative_profit_points.split_off(start);
    }

    profit_points.sort_by(|left, right| right.closed_at.cmp(&left.closed_at));
    profit_points.truncate(PORTFOLIO_PROFIT_POINT_LIMIT);
    profit_points.reverse();

    let mut notes = Vec::new();
    if closed_trades == 0 {
        notes.push("No closed sell trades were found for the selected period.".to_string());
    }
    if cost_basis_coverage_pct < 99.9 {
        notes.push(format!(
            "Profit coverage is {:.0}% because some sells do not have a full local cost basis yet.",
            cost_basis_coverage_pct
        ));
    }
    if current_value_coverage_pct < 99.9 {
        notes.push(format!(
            "Unrealized value coverage is {:.0}% because some held items do not have cached market statistics yet.",
            current_value_coverage_pct
        ));
    }
    if kept_items > 0 {
        notes.push(format!(
            "{kept_items} kept buy {} excluded from set/flip matching.",
            if kept_items == 1 {
                "entry is"
            } else {
                "entries are"
            }
        ));
    }

    inventory_rows.sort_by(|left, right| {
        right
            .unrealized_pnl
            .cmp(&left.unrealized_pnl)
            .then_with(|| right.estimated_value.cmp(&left.estimated_value))
            .then_with(|| left.item_name.cmp(&right.item_name))
    });
    audit_rows.sort_by(|left, right| {
        right
            .closed_at
            .cmp(&left.closed_at)
            .then_with(|| left.label.cmp(&right.label))
            .then_with(|| left.item_name.cmp(&right.item_name))
    });
    audit_rows.truncate(40);

    Ok(PortfolioPnlSummary {
        period: normalized_period,
        last_updated_at,
        realized_profit,
        unrealized_value,
        unrealized_pnl,
        total_pnl: realized_profit + unrealized_pnl,
        open_exposure,
        turnover_bought,
        turnover_sold,
        total_trades,
        closed_trades,
        open_buys,
        kept_items,
        cost_basis_coverage_pct,
        current_value_coverage_pct,
        win_rate,
        average_margin,
        average_profit_per_trade,
        average_hold_hours,
        sold_as_set_profit,
        flip_profit,
        unmatched_sell_revenue,
        partial_cost_basis_revenue,
        kept_inventory_value,
        partial_set_profit,
        best_trade_item: best_trade.as_ref().map(|value| value.0.clone()),
        best_trade_profit: best_trade.as_ref().map(|value| value.1),
        worst_trade_item: worst_trade.as_ref().map(|value| value.0.clone()),
        worst_trade_profit: worst_trade.as_ref().map(|value| value.1),
        inventory_rows,
        audit_rows,
        previous_realized_profit: cutoff.map(|_| previous_realized_profit),
        item_breakdown: breakdown_rows_from_map(item_breakdown_map, 8),
        category_breakdown: breakdown_rows_from_map(category_breakdown_map, 6),
        source_breakdown: breakdown_rows_from_map(source_breakdown_map, 6),
        cumulative_profit_points,
        profit_per_trade_points: profit_points,
        notes,
    })
}

fn parse_status_from_payload(payload: &Value) -> Option<String> {
    payload
        .get("status")
        .and_then(Value::as_str)
        .map(normalize_status_label)
}

type WfmWsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Opens the single WFM websocket connection. Connecting requires no authentication — auth
/// (and the newOrders subscription) are applied as separate messages by the connection
/// manager, so the subscription can run logged-out and auth piggybacks when signed in.
async fn connect_wfm_websocket() -> Result<WfmWsStream> {
    let mut request = WFM_WS_URL
        .into_client_request()
        .context("failed to build WFM websocket request")?;
    let headers = request.headers_mut();
    // Static, known-valid header values; expect (not a bare unwrap) documents that the only way
    // these fail is an invalid edit to the constants themselves.
    headers.append(
        "Sec-WebSocket-Protocol",
        "wfm".parse().expect("static WS subprotocol header is valid"),
    );
    headers.append(
        "User-Agent",
        WFM_USER_AGENT
            .parse()
            .expect("static WFM user-agent header is valid"),
    );

    let (ws_stream, _) = timeout(Duration::from_secs(10), connect_async(request))
        .await
        .context("timed out while connecting to WFM websocket")?
        .context("failed to connect to WFM websocket")?;

    Ok(ws_stream)
}

/// Serializes and sends one envelope on the websocket.
async fn ws_send_message(ws: &mut WfmWsStream, route: &str, payload: Value) -> Result<()> {
    let message = WfmWsMessage {
        route: route.to_string(),
        payload: Some(payload),
        id: Some(uuid::Uuid::new_v4().to_string()),
        ref_id: None,
    };
    ws.send(Message::Text(
        serde_json::to_string(&message)
            .with_context(|| format!("failed to serialize websocket message {route}"))?
            .into(),
    ))
    .await
    .with_context(|| format!("failed to send websocket message {route}"))
}

async fn ws_send_auth(ws: &mut WfmWsStream, token: &str, device_id: &str) -> Result<()> {
    ws_send_message(
        ws,
        "@wfm|cmd/auth/signIn",
        json!({ "token": token, "deviceId": device_id }),
    )
    .await
}

async fn ws_send_status_set(ws: &mut WfmWsStream, status: &str) -> Result<()> {
    let normalized = normalize_status_set_request(status).unwrap_or("invisible");
    ws_send_message(ws, "@wfm|cmd/status/set", json!({ "status": normalized })).await
}

async fn ws_send_subscribe_new_orders(ws: &mut WfmWsStream) -> Result<()> {
    ws_send_message(ws, "@wfm|cmd/subscribe/newOrders", json!({ "platform": "pc" })).await
}

async fn ws_send_unsubscribe_new_orders(ws: &mut WfmWsStream) -> Result<()> {
    ws_send_message(ws, "@wfm|cmd/unsubscribe/newOrders", json!({ "platform": "pc" })).await
}

fn normalize_status_set_request(status: &str) -> Result<&'static str> {
    match status.trim().to_lowercase().as_str() {
        "ingame" | "in_game" => Ok("ingame"),
        "online" => Ok("online"),
        "invisible" | "offline" => Ok("invisible"),
        _ => Err(anyhow!("Unsupported presence state.")),
    }
}

// ─── Persistent presence keeper ───────────────────────────────────────────────
//
// On Warframe.Market your online/ingame presence only lasts while a WebSocket stays
// connected — the moment it drops, WFM marks you offline after its heartbeat grace
// window. The transient connect→set→disconnect calls used elsewhere therefore can't
// hold presence (which is why a browser tab was needed). This keeper holds a single
// long-lived connection that re-applies the desired status, answers pings, and
// reconnects automatically — including after a session re-auth, picking up the fresh
// token each time.

const TRADES_PRESENCE_FILE_NAME: &str = "wfm-presence.json";
const PRESENCE_CHANGED_EVENT: &str = "wfm-presence-changed";
/// Emitted whenever the websocket's connection/auth state changes, so the UI can distinguish
/// "socket down" from "auth failed" from "WFM demoted us" — all three previously looked
/// identical (a bare "offline"), which is exactly what made this hard to diagnose.
const PRESENCE_CONNECTION_EVENT: &str = "wfm-presence-connection";
/// Emitted to the frontend when a tracked watchlist item gets a matching sell ≤ target via
/// the realtime newOrders feed.
const WATCHLIST_ORDER_EVENT: &str = "wfm-watchlist-order";
/// Emitted when a live `newOrders` sell listing is priced well below its recommended entry
/// price (the "underpriced listings" radar on the Opportunities tab).
const UNDERPRICED_LISTING_EVENT: &str = "wfm-underpriced-listing";
/// Emitted when the firehose sees a live undercut on an item the user has a listing on, so the
/// frontend can refresh that listing's health immediately instead of waiting for the poll.
const TRADE_HEALTH_STALE_EVENT: &str = "wfm-trade-health-stale";
const TRADE_DETECTED_EVENT: &str = "wfm-trade-detected";
/// Emitted once a detected purchase's buy order has been settled, so the watchlist can lower
/// what it still wants of that item (or drop it). The watchlist lives in the frontend, so the
/// backend can only say what was bought.
const WATCHLIST_BOUGHT_EVENT: &str = "wfm-watchlist-bought";

/// One item a detected purchase brought in, as the watchlist needs it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WatchlistBoughtItem {
    slug: String,
    rank: Option<i64>,
    quantity: i64,
    unit_price: i64,
}

/// The purchases among freshly detected rows that the watchlist should count. Only trades made
/// during this session: an import backfills history the watchlist has already lived through, so
/// it must not take units off a watchlist entry a second time.
fn watchlist_bought_items(
    entries: &[PortfolioTradeLogEntry],
    session_started_at: Option<&OffsetDateTime>,
) -> Vec<WatchlistBoughtItem> {
    let Some(session_started_at) = session_started_at else {
        return Vec::new();
    };
    entries
        .iter()
        .filter(|entry| entry.order_type.trim().eq_ignore_ascii_case("buy"))
        .filter(|entry| !entry.slug.trim().is_empty())
        .filter(|entry| {
            parse_timestamp(&entry.closed_at)
                .map(|closed_at| closed_at >= *session_started_at)
                .unwrap_or(false)
        })
        .map(|entry| WatchlistBoughtItem {
            slug: entry.slug.trim().to_string(),
            rank: entry.rank,
            quantity: entry.quantity.max(1),
            unit_price: entry.platinum.max(0),
        })
        .collect()
}

/// The discount needed to flag a listing scales with the item's value: cheap items must be
/// discounted hard before they're worth a ping, while expensive items fire on a shallower
/// discount because the absolute plat saved is large. Returns the maximum `listed / recommended`
/// ratio that still triggers an alert for a given recommended price.
///
/// `0.88 - 2.5/rec` (clamped to `[0, 0.88]`) yields, by recommended price:
/// 5p → fire ≤ ~1.9p · 10p → ≤ ~6p · 20p → ≤ ~15p · 30p → ≤ ~24p · 50p → ≤ ~41p · 100p → ≤ ~85p.
const UNDERPRICED_TRIGGER_BASE_RATIO: f64 = 0.88;
const UNDERPRICED_TRIGGER_PRICE_OFFSET: f64 = 2.5;
/// Listings priced below this are ignored — almost always accidental/typo prices (e.g. 1p),
/// not real opportunities.
const UNDERPRICED_MIN_LISTED_PLAT: f64 = 3.0;

fn underpriced_trigger_ratio(recommended_price: f64) -> f64 {
    if !recommended_price.is_finite() || recommended_price <= 0.0 {
        return 0.0;
    }
    (UNDERPRICED_TRIGGER_BASE_RATIO - UNDERPRICED_TRIGGER_PRICE_OFFSET / recommended_price)
        .clamp(0.0, UNDERPRICED_TRIGGER_BASE_RATIO)
}

/// Whether a listing at `listed` still counts as underpriced against `recommended`.
///
/// Shared by the live firehose and by re-verification, so a seller who edits their price
/// is judged by exactly the same rule that surfaced the listing in the first place —
/// duplicating this would let the card and the radar quietly disagree.
fn is_listing_underpriced(listed: f64, recommended: f64) -> bool {
    if !listed.is_finite() || listed < UNDERPRICED_MIN_LISTED_PLAT {
        return false;
    }
    if !recommended.is_finite() || recommended <= 0.0 {
        return false;
    }
    let ratio = listed / recommended;
    let trigger_ratio = underpriced_trigger_ratio(recommended);
    ratio.is_finite() && trigger_ratio > 0.0 && ratio < trigger_ratio
}
const PRESENCE_STARTUP_DELAY_SECONDS: u64 = 8;

// ─── Connection liveness ──────────────────────────────────────────────────────
//
// A TCP connection can go half-open (Wi-Fi flap, sleep, NAT rebind) without either side
// noticing: `send` still succeeds into the local kernel buffer and reads simply never
// arrive. The OS retransmit timeout is minutes — and on a NAT rebind, never. WFM drops
// presence within its own grace window long before that, which is how the app ends up
// "offline forever" on a socket it believes is fine. So we never trust the socket: we
// prove liveness ourselves and tear down the moment the proof stops arriving.

/// Send a keepalive ping after this much inbound silence. Two probes fit comfortably
/// inside any plausible server-side grace window.
const PRESENCE_PING_IDLE_SECONDS: u64 = 15;
/// Unanswered pings tolerated before the socket is declared dead (~30s of silence).
const PRESENCE_MAX_PENDING_PINGS: u8 = 2;
/// Hard ceiling on inbound silence regardless of ping accounting.
const PRESENCE_MAX_SILENCE_SECONDS: u64 = 60;
/// Re-send `status/set` this often so a server-side idle demotion can't stick.
const PRESENCE_REASSERT_SECONDS: u64 = 240;
/// Give up on a `signIn` handshake that never gets a reply, instead of sitting
/// unauthenticated (and therefore invisible) forever on a healthy-looking socket.
const PRESENCE_AUTH_DEADLINE_SECONDS: u64 = 10;
/// Wall-clock running this far ahead of monotonic time means the machine slept; the
/// socket is dead by definition, so reconnect at once rather than waiting to notice.
const PRESENCE_SLEEP_SKEW_SECONDS: u64 = 90;
/// Minimum spacing between corrective `status/set` pushes, so a server that refuses a
/// status can't turn reconciliation into a set/observe ping-pong loop.
const PRESENCE_RECONCILE_DEBOUNCE_SECONDS: u64 = 10;
/// How often the connection loop evaluates liveness.
const PRESENCE_TICK_MILLIS: u64 = 1_000;

/// Why the liveness tracker wants the connection torn down. Carried into the error log so
/// a recurring failure mode is identifiable from the log file alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReconnectReason {
    /// Keepalive pings went unanswered.
    PingsUnanswered,
    /// No inbound frame of any kind for too long.
    Silent,
    /// The `signIn` handshake never completed.
    AuthTimeout,
    /// Wall-clock jumped — the host slept and resumed.
    SleepResume,
}

impl ReconnectReason {
    fn as_str(self) -> &'static str {
        match self {
            ReconnectReason::PingsUnanswered => "pings-unanswered",
            ReconnectReason::Silent => "silent",
            ReconnectReason::AuthTimeout => "auth-timeout",
            ReconnectReason::SleepResume => "sleep-resume",
        }
    }

    fn detail(self) -> &'static str {
        match self {
            ReconnectReason::PingsUnanswered => {
                "Keepalive pings went unanswered — socket is half-open. Reconnecting to restore presence."
            }
            ReconnectReason::Silent => {
                "No inbound websocket traffic within the silence ceiling. Reconnecting to restore presence."
            }
            ReconnectReason::AuthTimeout => {
                "Websocket sign-in was never acknowledged. Reconnecting to retry authentication."
            }
            ReconnectReason::SleepResume => {
                "Wall-clock jump detected (host slept). Reconnecting immediately to restore presence."
            }
        }
    }
}

/// What the connection loop should do on this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LivenessAction {
    Idle,
    Ping,
    ReassertStatus,
    ForceReconnect(ReconnectReason),
}

/// Pure liveness bookkeeping for one websocket connection.
///
/// Deliberately owns no socket and does no I/O, so every timing rule above is unit-testable
/// without a network — these thresholds are the difference between recovering in 30 seconds
/// and staying silently offline, and they need to stay verifiable.
#[derive(Debug, Clone)]
struct PresenceLiveness {
    last_inbound: Instant,
    last_inbound_wall: SystemTime,
    pending_pings: u8,
    last_ping: Option<Instant>,
    last_status_set: Option<Instant>,
    auth_sent_at: Option<Instant>,
    authenticated: bool,
}

impl PresenceLiveness {
    fn new(now: Instant, wall: SystemTime) -> Self {
        Self {
            last_inbound: now,
            last_inbound_wall: wall,
            pending_pings: 0,
            last_ping: None,
            last_status_set: None,
            auth_sent_at: None,
            authenticated: false,
        }
    }

    /// Any frame at all — text, pong, ping, binary — is proof the path is alive.
    fn on_inbound(&mut self, now: Instant, wall: SystemTime) {
        self.last_inbound = now;
        self.last_inbound_wall = wall;
        self.pending_pings = 0;
    }

    fn on_auth_sent(&mut self, now: Instant) {
        self.auth_sent_at = Some(now);
        self.authenticated = false;
    }

    fn on_authenticated(&mut self, now: Instant) {
        self.authenticated = true;
        self.auth_sent_at = None;
        self.last_status_set = Some(now);
    }

    fn on_ping_sent(&mut self, now: Instant) {
        self.pending_pings = self.pending_pings.saturating_add(1);
        self.last_ping = Some(now);
    }

    fn on_status_set(&mut self, now: Instant) {
        self.last_status_set = Some(now);
    }

    /// Seconds since the last inbound frame — surfaced to the UI and the log.
    fn silence_seconds(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.last_inbound).as_secs()
    }

    /// Detects a sleep/resume by comparing wall-clock progress against monotonic progress.
    /// Only a suspended host makes wall-clock outrun the monotonic clock materially.
    fn slept(&self, now: Instant, wall: SystemTime) -> bool {
        let monotonic = now.saturating_duration_since(self.last_inbound);
        let Ok(elapsed_wall) = wall.duration_since(self.last_inbound_wall) else {
            // Clock stepped backwards (NTP correction); not evidence of sleep.
            return false;
        };
        elapsed_wall.saturating_sub(monotonic) > Duration::from_secs(PRESENCE_SLEEP_SKEW_SECONDS)
    }

    fn tick(&self, now: Instant, wall: SystemTime) -> LivenessAction {
        // Ordered by severity: a dead connection must win over any work we'd do on it.
        if self.slept(now, wall) {
            return LivenessAction::ForceReconnect(ReconnectReason::SleepResume);
        }
        if !self.authenticated {
            if let Some(sent) = self.auth_sent_at {
                if now.saturating_duration_since(sent)
                    > Duration::from_secs(PRESENCE_AUTH_DEADLINE_SECONDS)
                {
                    return LivenessAction::ForceReconnect(ReconnectReason::AuthTimeout);
                }
            }
        }
        let silence = now.saturating_duration_since(self.last_inbound);
        if silence > Duration::from_secs(PRESENCE_MAX_SILENCE_SECONDS) {
            return LivenessAction::ForceReconnect(ReconnectReason::Silent);
        }
        if self.pending_pings >= PRESENCE_MAX_PENDING_PINGS {
            return LivenessAction::ForceReconnect(ReconnectReason::PingsUnanswered);
        }
        if self.authenticated {
            let due = match self.last_status_set {
                None => true,
                Some(at) => {
                    now.saturating_duration_since(at)
                        >= Duration::from_secs(PRESENCE_REASSERT_SECONDS)
                }
            };
            if due {
                return LivenessAction::ReassertStatus;
            }
        }
        if silence >= Duration::from_secs(PRESENCE_PING_IDLE_SECONDS) {
            // Space probes out so one silent stretch yields probes, not a flood.
            let ready = match self.last_ping {
                None => true,
                Some(at) => {
                    now.saturating_duration_since(at)
                        >= Duration::from_secs(PRESENCE_PING_IDLE_SECONDS)
                }
            };
            if ready {
                return LivenessAction::Ping;
            }
        }
        LivenessAction::Idle
    }
}

// ─── Single persistent websocket: commands + tracked-item registry ─────────────
//
// One long-lived connection serves both purposes: the `newOrders` subscription (which
// works logged-out and only runs when we have items to match) and, when signed in,
// presence/status. Other parts of the app talk to that connection through this command
// channel instead of opening their own sockets.

/// Commands sent to the persistent websocket task.
#[derive(Debug, Clone)]
pub(crate) enum WsCommand {
    /// Desired presence changed — apply it on the live connection.
    SetStatus,
    /// A session token became available (sign-in) — reconnect to authenticate.
    SignedIn,
    /// User signed out — drop presence/auth.
    SignedOut,
    /// Tracked-item set changed — (un)subscribe to newOrders as needed.
    RefreshSubscription,
}

fn ws_command_sender() -> &'static Mutex<Option<tokio::sync::mpsc::UnboundedSender<WsCommand>>> {
    static TX: OnceLock<Mutex<Option<tokio::sync::mpsc::UnboundedSender<WsCommand>>>> =
        OnceLock::new();
    TX.get_or_init(|| Mutex::new(None))
}

/// Sends a command to the persistent websocket task, if it is running. Best-effort: if the
/// task isn't up yet, the command is dropped (the task reconciles from shared state on its
/// next loop anyway).
pub(crate) fn send_ws_command(command: WsCommand) {
    if let Ok(guard) = ws_command_sender().lock() {
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(command);
        }
    }
}

/// A watchlist target the realtime feed matches incoming orders against.
#[derive(Debug, Clone)]
struct WatchlistTarget {
    watchlist_id: String,
    slug: String,
    target_price: f64,
    rank: Option<i64>,
}

/// Items the user is actively tracking, keyed by their Warframe.Market item id (the `itemId`
/// carried on each newOrder event). The newOrders subscription only runs while this is
/// non-empty, so we never pull the global firehose with nothing to match against. Synced
/// from the frontend watchlist via `set_watchlist_targets`.
fn watchlist_targets() -> &'static Mutex<std::collections::HashMap<String, WatchlistTarget>> {
    static TARGETS: OnceLock<Mutex<std::collections::HashMap<String, WatchlistTarget>>> =
        OnceLock::new();
    TARGETS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Seller-mode filter applied to realtime matches (`ingame` or `ingame-online`).
fn watchlist_seller_mode() -> &'static Mutex<String> {
    static MODE: OnceLock<Mutex<String>> = OnceLock::new();
    MODE.get_or_init(|| Mutex::new("ingame".to_string()))
}

fn has_tracked_items() -> bool {
    watchlist_targets()
        .lock()
        .map(|guard| !guard.is_empty())
        .unwrap_or(false)
}

/// True when the underpriced-listings radar has recommended prices to match against — in which
/// case the WS connection + `newOrders` subscription should stay up even with no watchlist
/// items, so the radar keeps running in the background.
fn radar_active() -> bool {
    crate::recommended_prices::tracked_count() > 0
}

/// Whether the `newOrders` subscription should be active: needed for watchlist alerts and/or the
/// underpriced-listings radar.
fn wants_new_orders_subscription() -> bool {
    has_tracked_items() || radar_active()
}

/// Whether an order from a user with `status` is acceptable under the current seller mode.
/// The newOrders feed already excludes offline users; `ingame` mode further restricts to
/// players actually in-game.
fn seller_status_allowed(status: Option<&str>, seller_mode: &str) -> bool {
    match seller_mode {
        "ingame" => matches!(status, Some("ingame")),
        // "ingame-online" / anything else: any non-offline status the feed delivers.
        _ => matches!(status, Some("ingame") | Some("online")),
    }
}

fn presence_desired_status() -> &'static Mutex<Option<String>> {
    static DESIRED: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DESIRED.get_or_init(|| Mutex::new(None))
}

fn get_desired_presence() -> Option<String> {
    presence_desired_status().lock().ok().and_then(|guard| guard.clone())
}

fn set_desired_presence(status: Option<String>) {
    if let Ok(mut guard) = presence_desired_status().lock() {
        *guard = status;
    }
}

/// The presence status the keeper should currently be holding. We hold a connection
/// whenever the user is signed in (keeping the WFM session alive the way a browser tab
/// does); the chosen presence only decides what status to set. An unset/invisible choice
/// is held as `invisible` — connected and logged in, but appearing offline to others.
fn effective_presence_status() -> &'static str {
    match get_desired_presence().as_deref() {
        Some("ingame") => "ingame",
        Some("online") => "online",
        _ => "invisible",
    }
}

fn presence_file_path(app: &tauri::AppHandle) -> Result<PathBuf> {
    Ok(app
        .path()
        .app_data_dir()
        .context("failed to resolve app data directory")?
        .join(TRADES_DIR_NAME)
        .join(TRADES_PRESENCE_FILE_NAME))
}

fn load_persisted_desired_presence(app: &tauri::AppHandle) -> Option<String> {
    let path = presence_file_path(app).ok()?;
    let text = fs::read_to_string(path).ok()?;
    let value = serde_json::from_str::<Value>(&text).ok()?;
    value
        .get("desiredStatus")
        .and_then(Value::as_str)
        .map(|status| status.to_string())
}

fn save_persisted_desired_presence(app: &tauri::AppHandle, status: Option<&str>) {
    let Ok(path) = presence_file_path(app) else {
        return;
    };
    match status {
        Some(status) => {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(serialized) = serde_json::to_string(&json!({ "desiredStatus": status })) {
                let _ = fs::write(path, serialized);
            }
        }
        None => {
            let _ = fs::remove_file(path);
        }
    }
}

/// Records the desired presence in memory, persists it across restarts, and makes sure
/// the keeper task is running so it gets applied and held.
fn apply_desired_presence(app: &tauri::AppHandle, status: Option<&str>) {
    set_desired_presence(status.map(|value| value.to_string()));
    save_persisted_desired_presence(app, status);
    start_ws_manager(app.clone());
}

fn ws_manager_started() -> &'static AtomicBool {
    static STARTED: AtomicBool = AtomicBool::new(false);
    &STARTED
}

/// Spawns the single persistent websocket manager exactly once, wiring up its command
/// channel. Loads any persisted desired presence so it is restored after a restart.
pub fn start_ws_manager(app: tauri::AppHandle) {
    if ws_manager_started().swap(true, Ordering::SeqCst) {
        return;
    }
    if get_desired_presence().is_none() {
        if let Some(persisted) = load_persisted_desired_presence(&app) {
            set_desired_presence(Some(persisted));
        }
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<WsCommand>();
    if let Ok(mut guard) = ws_command_sender().lock() {
        *guard = Some(tx);
    }
    tauri::async_runtime::spawn(run_order_flow_flusher(app.clone()));
    tauri::async_runtime::spawn(run_ws_manager(app, rx));
}

/// Periodically persists stream-derived order-flow samples so the firehose builds real history
/// for the items the user uses. Runs for the app's lifetime; a flush failure is non-fatal.
async fn run_order_flow_flusher(app: tauri::AppHandle) {
    const FLUSH_INTERVAL: Duration = Duration::from_secs(5 * 60);
    loop {
        tokio::time::sleep(FLUSH_INTERVAL).await;
        let samples = crate::order_flow::collect_samples();
        if samples.is_empty() {
            continue;
        }
        let app_for_persist = app.clone();
        let _ = tauri::async_runtime::spawn_blocking(move || {
            crate::market_observatory::persist_order_flow_samples(&app_for_persist, &samples)
        })
        .await;
    }
}

/// The persistent websocket manager. Holds at most one connection, opened whenever we are
/// signed in (for presence) or have tracked items (for the newOrders subscription), and
/// reconnects with capped backoff. It never performs an HTTP credential sign-in — WS auth
/// uses the cached JWT — so it can never hammer the login endpoint.
async fn run_ws_manager(
    app: tauri::AppHandle,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<WsCommand>,
) {
    tokio::time::sleep(Duration::from_secs(PRESENCE_STARTUP_DELAY_SECONDS)).await;

    let reset_backoff = Duration::from_secs(2);
    // Presence is the product's whole value while trading, so cap the wait low; the
    // flap guard below is what actually protects WFM from a reconnect storm.
    let max_backoff = Duration::from_secs(30);
    let mut backoff = reset_backoff;
    let mut attempts: u32 = 0;
    let mut auth_refreshes: u32 = 0;

    loop {
        let session = get_session_from_cache();
        let want_connection = session.is_some() || wants_new_orders_subscription();

        if !want_connection {
            // Nothing to hold open. Wait for a command (sign-in / new tracked item) or
            // re-check periodically. No network, no login — purely idle.
            tokio::select! {
                _ = rx.recv() => {}
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
            }
            backoff = reset_backoff;
            continue;
        }

        // A connection that ends almost immediately is "flapping" — apply backoff even on a
        // clean close so a socket WFM keeps closing can never become a tight reconnect loop
        // (the WS handshake bypasses the HTTP rate limiter, so this guard is essential).
        const MIN_HEALTHY_CONNECTION: Duration = Duration::from_secs(10);
        let connected_at = std::time::Instant::now();

        let outcome = run_ws_connection(&app, &mut rx, session).await;
        let held_for = connected_at.elapsed();

        match outcome {
            // A deliberate command (status change / sign-in / sign-out) — reconnect promptly.
            Ok(WsOutcome::CommandReconnect) => {
                backoff = reset_backoff;
                attempts = 0;
                auth_refreshes = 0;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            // Socket closed: reset only if it held for a while; otherwise treat as flapping.
            Ok(WsOutcome::Closed) => {
                if held_for >= MIN_HEALTHY_CONNECTION {
                    backoff = reset_backoff;
                    attempts = 0;
                    auth_refreshes = 0;
                    log_feature_event_best_effort(
                        &app,
                        "trades-ws",
                        "reconnect",
                        &format!(
                            "Websocket closed after {}s of healthy uptime; reconnecting immediately.",
                            held_for.as_secs()
                        ),
                    );
                    emit_presence_disconnected(&app, attempts, Duration::from_secs(1));
                    tokio::time::sleep(Duration::from_secs(1)).await;
                } else {
                    attempts = attempts.saturating_add(1);
                    let wait = jittered_backoff(backoff);
                    log_feature_error_best_effort(
                        &app,
                        "trades-ws",
                        "flapping",
                        "Websocket closed almost immediately after connecting; backing off to avoid a reconnect storm.",
                        &anyhow!(
                            "heldForMs={} attempt={} retryInSeconds={}",
                            held_for.as_millis(),
                            attempts,
                            wait.as_secs()
                        ),
                    );
                    emit_presence_disconnected(&app, attempts, wait);
                    tokio::time::sleep(wait).await;
                    backoff = (backoff * 2).min(max_backoff);
                }
            }
            // The cached JWT was rejected. Refresh it off this task, then reconnect — a few
            // attempts only, so genuinely bad credentials can't loop against WFM's login.
            Ok(WsOutcome::AuthExpired) => {
                const MAX_AUTH_REFRESHES: u32 = 3;
                if auth_refreshes >= MAX_AUTH_REFRESHES {
                    let wait = jittered_backoff(max_backoff);
                    log_feature_error_best_effort(
                        &app,
                        "trades-ws",
                        "auth-refresh-exhausted",
                        "Websocket sign-in kept being rejected after repeated session refreshes. Presence will stay off until you sign in again.",
                        &anyhow!("refreshAttempts={auth_refreshes}"),
                    );
                    emit_presence_disconnected(&app, attempts, wait);
                    tokio::time::sleep(wait).await;
                } else {
                    auth_refreshes = auth_refreshes.saturating_add(1);
                    log_feature_event_best_effort(
                        &app,
                        "trades-ws",
                        "auth-refresh",
                        &format!(
                            "Refreshing the WFM session after a rejected websocket sign-in (attempt {auth_refreshes})."
                        ),
                    );
                    let app_for_refresh = app.clone();
                    let refreshed = tauri::async_runtime::spawn_blocking(move || {
                        ensure_authenticated_session(&app_for_refresh)
                    })
                    .await;
                    match refreshed {
                        Ok(Ok(_)) => {
                            log_feature_event_best_effort(
                                &app,
                                "trades-ws",
                                "auth-refresh",
                                "Session refreshed; reconnecting the websocket with the new token.",
                            );
                            backoff = reset_backoff;
                        }
                        Ok(Err(error)) => {
                            log_feature_error_best_effort(
                                &app,
                                "trades-ws",
                                "auth-refresh",
                                "Could not refresh the WFM session after a rejected websocket sign-in.",
                                &error,
                            );
                        }
                        Err(error) => {
                            log_feature_error_best_effort(
                                &app,
                                "trades-ws",
                                "auth-refresh",
                                "Session refresh task failed after a rejected websocket sign-in.",
                                &anyhow!("{error}"),
                            );
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            Err(error) => {
                attempts = attempts.saturating_add(1);
                let wait = jittered_backoff(backoff);
                log_feature_error_best_effort(
                    &app,
                    "trades-ws",
                    "connection",
                    &format!(
                        "WFM websocket dropped after {}s; retrying in {}s (attempt {attempts}, auth session left intact).",
                        held_for.as_secs(),
                        wait.as_secs()
                    ),
                    &error,
                );
                emit_presence_disconnected(&app, attempts, wait);
                tokio::time::sleep(wait).await;
                backoff = (backoff * 2).min(max_backoff);
            }
        }
    }
}

/// Spreads reconnects by ±20% so a WFM-side blip can't sync every client into the same
/// retry instant. Deterministic source (nanos) — no rng dependency needed for this.
fn jittered_backoff(base: Duration) -> Duration {
    let millis = base.as_millis() as u64;
    if millis == 0 {
        return base;
    }
    let spread = (millis / 5).max(1);
    let noise = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|value| value.subsec_nanos() as u64)
        .unwrap_or(0);
    let offset = noise % (spread * 2 + 1);
    Duration::from_millis(millis.saturating_add(offset).saturating_sub(spread))
}

/// Opens and services one websocket connection until it should be torn down (so the
/// manager can reconnect). Subscribes first (works logged-out), then authenticates if a
/// session token is available, then multiplexes inbound events and outbound commands.
/// Why a websocket connection ended — lets the manager reconnect promptly on a deliberate
/// command but back off on a socket close, so it can never tight-loop reconnects.
enum WsOutcome {
    /// A SetStatus/SignedIn/SignedOut/subscription command asked us to reconnect.
    CommandReconnect,
    /// The socket closed (clean close, EOF, or failed a liveness check).
    Closed,
    /// The server rejected our cached JWT — refresh the session before reconnecting.
    AuthExpired,
}

async fn run_ws_connection(
    app: &tauri::AppHandle,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<WsCommand>,
    session: Option<StoredTradeSession>,
) -> Result<WsOutcome> {
    let mut ws = connect_wfm_websocket().await?;
    let mut live = PresenceLiveness::new(Instant::now(), SystemTime::now());
    let mut subscribed = false;
    let mut auth_failed = false;

    emit_presence_connection(app, &live, Instant::now());

    if wants_new_orders_subscription() {
        ws_send_subscribe_new_orders(&mut ws).await?;
        subscribed = true;
        log_feature_event_best_effort(
            app,
            "trades-ws",
            "subscribe",
            "Subscribed to newOrders feed (watchlist and/or underpriced-listings radar).",
        );
    }

    if let Some(session) = session.as_ref() {
        ws_send_auth(&mut ws, &session.token, &session.device_id).await?;
        live.on_auth_sent(Instant::now());
        log_feature_event_best_effort(
            app,
            "trades-ws",
            "auth",
            "Websocket connected; sign-in sent, awaiting acknowledgement.",
        );
    }

    let mut ticker = tokio::time::interval(Duration::from_millis(PRESENCE_TICK_MILLIS));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        // Tear down when there's nothing left to hold the connection for.
        if get_session_from_cache().is_none() && !wants_new_orders_subscription() {
            return Ok(WsOutcome::CommandReconnect);
        }

        tokio::select! {
            command = rx.recv() => {
                match command {
                    None => return Ok(WsOutcome::Closed),
                    Some(WsCommand::SetStatus) => {
                        if live.authenticated {
                            ws_send_status_set(&mut ws, effective_presence_status()).await?;
                            live.on_status_set(Instant::now());
                        } else {
                            // Previously dropped silently, which left a presence toggle doing
                            // nothing at all whenever auth hadn't landed. Reconnecting is the
                            // only way to get authenticated, so do that instead.
                            log_feature_event_best_effort(
                                app,
                                "trades-ws",
                                "status",
                                "Presence change requested while unauthenticated; reconnecting to apply it.",
                            );
                            return Ok(WsOutcome::CommandReconnect);
                        }
                    }
                    // Reconnect to (re)authenticate or drop auth cleanly.
                    Some(WsCommand::SignedIn) | Some(WsCommand::SignedOut) => {
                        return Ok(WsOutcome::CommandReconnect)
                    }
                    Some(WsCommand::RefreshSubscription) => {
                        let want = wants_new_orders_subscription();
                        if want && !subscribed {
                            ws_send_subscribe_new_orders(&mut ws).await?;
                            subscribed = true;
                        } else if !want && subscribed {
                            ws_send_unsubscribe_new_orders(&mut ws).await?;
                            subscribed = false;
                        }
                    }
                }
            }
            _ = ticker.tick() => {
                let now = Instant::now();
                match live.tick(now, SystemTime::now()) {
                    LivenessAction::Idle => {}
                    LivenessAction::Ping => {
                        ws.send(Message::Ping(Vec::new().into()))
                            .await
                            .context("failed to send websocket keepalive ping")?;
                        live.on_ping_sent(now);
                    }
                    LivenessAction::ReassertStatus => {
                        // Idempotent heartbeat: defeats any server-side idle demotion without
                        // waiting for someone to notice the account went quiet.
                        ws_send_status_set(&mut ws, effective_presence_status()).await?;
                        live.on_status_set(now);
                    }
                    LivenessAction::ForceReconnect(reason) => {
                        log_feature_error_best_effort(
                            app,
                            "trades-ws",
                            reason.as_str(),
                            reason.detail(),
                            &anyhow!(
                                "silence={}s pendingPings={} authenticated={} subscribed={}",
                                live.silence_seconds(now),
                                live.pending_pings,
                                live.authenticated,
                                subscribed
                            ),
                        );
                        live.authenticated = false;
                        emit_presence_connection(app, &live, now);
                        return Ok(WsOutcome::Closed);
                    }
                }
            }
            next = ws.next() => {
                let now = Instant::now();
                match next {
                    None => return Ok(WsOutcome::Closed),
                    Some(message) => {
                        // Record liveness before dispatch: any frame proves the path is alive,
                        // even one we don't otherwise care about.
                        live.on_inbound(now, SystemTime::now());
                        match message.context("failed to read websocket message")? {
                            Message::Ping(payload) => {
                                ws.send(Message::Pong(payload))
                                    .await
                                    .context("failed to answer websocket ping")?;
                            }
                            Message::Close(_) => return Ok(WsOutcome::Closed),
                            Message::Text(text) => {
                                let was_authenticated = live.authenticated;
                                handle_ws_text(app, &mut ws, &text, &mut live, &mut auth_failed)
                                    .await?;
                                if live.authenticated != was_authenticated {
                                    emit_presence_connection(app, &live, now);
                                }
                                if auth_failed {
                                    // The cached JWT is no longer good. Re-auth happens off this
                                    // task (it does blocking keychain/HTTP work), then the
                                    // manager reconnects with the fresh token.
                                    return Ok(WsOutcome::AuthExpired);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}

/// Publishes the connection's real state so the UI can show "reconnecting" rather than a
/// bare "offline", and so the log and the UI agree on what failed.
fn emit_presence_connection(app: &tauri::AppHandle, live: &PresenceLiveness, now: Instant) {
    let _ = app.emit(
        PRESENCE_CONNECTION_EVENT,
        json!({
            "connected": true,
            "authenticated": live.authenticated,
            "lastInboundSecondsAgo": live.silence_seconds(now),
            "pendingPings": live.pending_pings,
        }),
    );
}

/// Publishes a fully-down connection (no socket at all), with how long until the next try.
fn emit_presence_disconnected(app: &tauri::AppHandle, attempts: u32, retry_in: Duration) {
    let _ = app.emit(
        PRESENCE_CONNECTION_EVENT,
        json!({
            "connected": false,
            "authenticated": false,
            "reconnectAttempts": attempts,
            "retryInSeconds": retry_in.as_secs(),
        }),
    );
}

/// Routes one inbound text frame. Unexpected/error paths are logged so the connection never
/// fails silently.
async fn handle_ws_text(
    app: &tauri::AppHandle,
    ws: &mut WfmWsStream,
    text: &str,
    live: &mut PresenceLiveness,
    auth_failed: &mut bool,
) -> Result<()> {
    let Ok(message) = serde_json::from_str::<WfmWsMessage>(text) else {
        return Ok(());
    };
    let route = message
        .route
        .split('|')
        .nth(1)
        .unwrap_or(message.route.as_str());

    match route {
        "cmd/auth/signIn:ok" => {
            live.on_authenticated(Instant::now());
            log_feature_event_best_effort(
                app,
                "trades-ws",
                "auth",
                "Websocket authenticated; applying presence.",
            );
            ws_send_status_set(ws, effective_presence_status()).await?;
        }
        "cmd/auth/signIn:error" => {
            // Previously this was logged and then abandoned: the connection lived on
            // unauthenticated, so presence never applied and never recovered. Flag it so the
            // manager can refresh the token and reconnect.
            *auth_failed = true;
            live.authenticated = false;
            log_feature_error_best_effort(
                app,
                "trades-ws",
                "auth-rejected",
                "Websocket sign-in was rejected (cached token likely expired); refreshing the session and reconnecting.",
                &anyhow!("{}", message.payload.clone().unwrap_or(Value::Null)),
            );
        }
        "cmd/subscribe/newOrders:error" => {
            log_feature_error_best_effort(
                app,
                "trades-ws",
                "subscribe",
                "newOrders subscription was rejected by the server.",
                &anyhow!("{}", message.payload.clone().unwrap_or(Value::Null)),
            );
        }
        "event/subscriptions/newOrder" => {
            if let Some(order) = message.payload.as_ref() {
                handle_new_order_event(app, order);
            }
        }
        "event/status/set" | "cmd/status/set:ok" => {
            if let Some(status) = message.payload.as_ref().and_then(parse_status_from_payload) {
                record_observed_presence(app, &status);
            }
        }
        "cmd/status/set:error" => {
            log_feature_error_best_effort(
                app,
                "trades-ws",
                "status",
                "Failed to set presence status over the websocket.",
                &anyhow!("{}", message.payload.clone().unwrap_or(Value::Null)),
            );
        }
        _ => {}
    }
    Ok(())
}

/// Minimal newOrder event payload (an `Order` shape) — only the fields we match on.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewOrderEventUser {
    #[serde(default)]
    ingame_name: Option<String>,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewOrderEvent {
    id: String,
    #[serde(rename = "type")]
    order_type: String,
    platinum: f64,
    #[serde(default)]
    quantity: Option<i64>,
    #[serde(default)]
    rank: Option<i64>,
    #[serde(default)]
    visible: Option<bool>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    item_id: Option<String>,
    #[serde(default)]
    user: Option<NewOrderEventUser>,
}

/// Handles a pushed newOrder event. Only acts on items the user tracks (the global firehose
/// is otherwise discarded). For a tracked item, a matching **sell ≤ target** from an
/// acceptable seller emits a realtime watchlist alert to the frontend. (Order-flow activity
/// recording is added in the next step.)
fn handle_new_order_event(app: &tauri::AppHandle, payload: &Value) {
    let Ok(order) = serde_json::from_value::<NewOrderEvent>(payload.clone()) else {
        return;
    };
    let Some(item_id) = order.item_id.as_deref() else {
        return;
    };

    // Count every firehose order we examine — a simple "the subscription is flowing" signal.
    crate::recommended_prices::increment_scanned();

    // Order-flow intelligence: for items the user actually uses, record the arrival (after
    // outlier filtering) so the stream builds real supply/demand + undercut velocity. This is
    // removal-agnostic by design — we only ever learn from arrivals, never removals.
    if order.platinum.is_finite() && order.platinum > 0.0 && crate::order_flow::is_used(item_id) {
        let variant_key = crate::recommended_prices::variant_key_for_rank(order.rank);
        let side = if order.order_type == "buy" {
            crate::order_flow::FlowSide::Buy
        } else {
            crate::order_flow::FlowSide::Sell
        };
        // A visible sell that undercuts an item we have a live listing on → nudge its health to
        // refresh now rather than waiting for the next poll.
        let was_undercut =
            crate::order_flow::record_order(
                item_id,
                &variant_key,
                side,
                order.platinum,
                order.user.as_ref().and_then(|user| user.ingame_name.as_deref()),
            );
        if was_undercut && order.order_type == "sell" && order.visible != Some(false) {
            let _ = app.emit(TRADE_HEALTH_STALE_EVENT, json!({ "itemId": item_id }));
        }
    }

    // Underpriced-listings radar — runs for the WHOLE firehose (any item with a recommended
    // price), independent of the watchlist branch below.
    check_underpriced_listing(app, &order, item_id);

    // Look up the tracked target; discard untracked items immediately.
    let Some(target) = watchlist_targets()
        .lock()
        .ok()
        .and_then(|guard| guard.get(item_id).cloned())
    else {
        return;
    };

    // Watchlist alerts are buying opportunities: a new visible SELL at or below target.
    if order.order_type != "sell" || order.visible == Some(false) {
        return;
    }
    if order.rank != target.rank {
        return;
    }
    if order.platinum > target.target_price {
        return;
    }

    let seller_mode = watchlist_seller_mode()
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_else(|_| "ingame".to_string());
    let status = order.user.as_ref().and_then(|user| user.status.as_deref());
    if !seller_status_allowed(status, &seller_mode) {
        return;
    }

    let Some(username) = order
        .user
        .as_ref()
        .and_then(|user| user.ingame_name.clone())
    else {
        // Can't whisper a seller we can't name.
        return;
    };

    let _ = app.emit(
        WATCHLIST_ORDER_EVENT,
        json!({
            "watchlistId": target.watchlist_id,
            "itemId": item_id,
            "slug": target.slug,
            "orderId": order.id,
            "username": username,
            "userSlug": order.user.as_ref().and_then(|user| user.slug.clone()),
            "platinum": order.platinum,
            "quantity": order.quantity.unwrap_or(1),
            "rank": order.rank,
            "createdAt": order.created_at,
        }),
    );
}

/// Flags a live sell listing that is priced well below its recommended entry price. Looks up the
/// item's recommended price (populated by the scanner / analysis), and on a strong-enough
/// discount from an acceptable seller emits an `UNDERPRICED_LISTING_EVENT` for the Opportunities
/// radar. Respects the user's seller mode, same as watchlist alerts.
fn check_underpriced_listing(app: &tauri::AppHandle, order: &NewOrderEvent, item_id: &str) {
    // Buying opportunities only: a new, visible SELL listing with a sane price.
    if order.order_type != "sell" || order.visible == Some(false) {
        return;
    }
    if !order.platinum.is_finite() || order.platinum <= 0.0 {
        return;
    }
    // Ignore very cheap listings — these are almost always accidental/typo prices
    // (e.g. someone listing for 1p) rather than a real underpriced opportunity.
    if order.platinum < UNDERPRICED_MIN_LISTED_PLAT {
        return;
    }

    let variant_key = crate::recommended_prices::variant_key_for_rank(order.rank);
    let Some(recommended) = crate::recommended_prices::recommended_price(item_id, &variant_key)
    else {
        return;
    };
    if recommended.price <= 0.0 {
        return;
    }

    if !is_listing_underpriced(order.platinum, recommended.price) {
        return;
    }
    let ratio = order.platinum / recommended.price;
    let trigger_ratio = underpriced_trigger_ratio(recommended.price);

    // Same seller-mode gate as watchlist alerts — only surface sellers you can trade with now.
    let seller_mode = watchlist_seller_mode()
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_else(|_| "ingame".to_string());
    let status = order.user.as_ref().and_then(|user| user.status.as_deref());
    if !seller_status_allowed(status, &seller_mode) {
        return;
    }

    let Some(username) = order.user.as_ref().and_then(|user| user.ingame_name.clone()) else {
        // Can't whisper a seller we can't name.
        return;
    };

    // Colour by how deep into the trigger zone the listing sits, not by an absolute discount —
    // since the trigger ratio now scales with price, a fixed band would peg high-value items to
    // "normal" forever. depth 0 = just qualified, 1 = nearly free.
    let depth = ((trigger_ratio - ratio) / trigger_ratio).clamp(0.0, 1.0);
    let tier = if depth >= 0.6 {
        "red"
    } else if depth >= 0.3 {
        "yellow"
    } else {
        "normal"
    };

    // Snipe-completes-set: if this underpriced part finishes a set the user is close to, attach the
    // context so the radar card can flag it as a buy-to-complete play.
    let completes_set = crate::opportunities::owned_set_part_hint(&recommended.slug).map(|hint| {
        json!({
            "setSlug": hint.set_slug,
            "setName": hint.set_name,
            "ownedDistinct": hint.owned_distinct,
            "neededDistinct": hint.needed_distinct,
        })
    });

    let _ = app.emit(
        UNDERPRICED_LISTING_EVENT,
        json!({
            "itemId": item_id,
            "slug": recommended.slug,
            "itemName": recommended.name,
            "orderId": order.id,
            "username": username,
            "userSlug": order.user.as_ref().and_then(|user| user.slug.clone()),
            "rank": order.rank,
            "quantity": order.quantity.unwrap_or(1),
            "listedPrice": order.platinum,
            "recommendedPrice": recommended.price,
            "pctBelow": (1.0 - ratio) * 100.0,
            "tier": tier,
            "completesSet": completes_set,
        }),
    );
}

/// Updates the cached session's status and notifies the frontend so the UI reflects the
/// presence WFM is actually reporting.
fn record_observed_presence(app: &tauri::AppHandle, status: &str) {
    // Update the cache and, only when the status actually changed, persist it so the on-disk
    // session converges to the server-confirmed value — the optimistic write in
    // set_wfm_trade_status may have stored an unconfirmed/normalized-away status. Guarding on a
    // real change avoids a keychain write on every (often unchanged) presence event.
    let updated_session = match session_cache().lock() {
        Ok(mut guard) => guard.as_mut().and_then(|session| {
            if session.account.status == status {
                None
            } else {
                session.account.status = status.to_string();
                Some(session.clone())
            }
        }),
        Err(_) => None,
    };
    if let Some(session) = updated_session {
        let _ = save_session(app, &session);
    }
    let _ = app.emit(PRESENCE_CHANGED_EVENT, status.to_string());

    // Reconciliation: WFM can demote us server-side (its own idle timer, another session, a
    // browser tab). Recording that as truth is how the app used to get stuck offline while
    // still "connected" — so push the desired status back instead of just believing it.
    let desired = effective_presence_status();
    if status != desired && desired != "invisible" && reconcile_due() {
        log_feature_event_best_effort(
            app,
            "trades-ws",
            "presence-reconcile",
            &format!(
                "WFM reported presence '{status}' but '{desired}' is desired; re-asserting."
            ),
        );
        send_ws_command(WsCommand::SetStatus);
    }
}

/// Rate-limits corrective presence pushes. Without this, a server that refuses the desired
/// status would turn `set → observe → set` into a hot loop against WFM.
fn reconcile_due() -> bool {
    static LAST: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    let cell = LAST.get_or_init(|| Mutex::new(None));
    let Ok(mut guard) = cell.lock() else {
        return false;
    };
    let now = Instant::now();
    let due = match *guard {
        None => true,
        Some(at) => {
            now.saturating_duration_since(at)
                >= Duration::from_secs(PRESENCE_RECONCILE_DEBOUNCE_SECONDS)
        }
    };
    if due {
        *guard = Some(now);
    }
    due
}

fn sign_in_inner(app: &tauri::AppHandle, input: &TradeSignInInput) -> Result<StoredTradeSession> {
    let client = shared_wfm_client()?;
    let trimmed_email = input.email.trim();
    let trimmed_password = input.password.trim();
    if trimmed_email.is_empty() || trimmed_password.is_empty() {
        return Err(anyhow!(
            "Enter both your Warframe Market email and password."
        ));
    }

    // Honour an active rate-limit cooldown WITHOUT touching the network. Re-hitting
    // /auth/signin while Cloudflare is rate-limiting us just resets its window and keeps the
    // account blocked, so we refuse locally until the cooldown lapses.
    if let Some(remaining) = signin_cooldown_remaining(app) {
        return Err(anyhow!(
            "Warframe.Market is rate-limiting sign-in (Cloudflare 1015). Wait about {}s before trying again.",
            remaining.as_secs().max(1)
        ));
    }

    let device_id = get_or_create_device_id();
    let response = execute_wfm_bytes_request(
        client
            .post(format!("{WFM_API_BASE_URL_V1}/auth/signin"))
            .header("User-Agent", WFM_USER_AGENT)
            .header("Authorization", "JWT")
            .header("Accept", "application/json")
            .json(&json!({
                "auth_type": "header",
                "email": trimmed_email,
                "password": trimmed_password,
                "device_id": device_id,
            })),
        RequestPriority::Instant,
        "request WFM sign-in",
        None,
    )?;

    // Rate-limited: record a cooldown (using the server's retry_after when present) so no
    // path re-attempts sign-in until it lapses, then surface the error.
    if response.status == 429 || response_body_is_rate_limited(&response.body) {
        note_signin_rate_limited(app, response.retry_after);
        return Err(extract_wfm_bytes_error("request WFM sign-in", &response));
    }

    if response.status < 200 || response.status >= 300 {
        return Err(extract_wfm_bytes_error("request WFM sign-in", &response));
    }

    let auth_header = response
        .headers
        .get("authorization")
        .map(String::as_str)
        .ok_or_else(|| anyhow!("WFM sign-in succeeded but did not return an auth token"))?
        .to_string();

    let jwt = auth_header
        .strip_prefix("JWT ")
        .or_else(|| auth_header.strip_prefix("Bearer "))
        .unwrap_or(&auth_header)
        .trim()
        .to_string();
    if jwt.is_empty() {
        return Err(anyhow!("WFM sign-in returned an empty auth token"));
    }

    let account = fetch_me_with_token(&client, &jwt)?;

    // A clean sign-in clears any prior rate-limit cooldown.
    clear_signin_cooldown(app);

    Ok(StoredTradeSession {
        warstonks_version: None,
        token: jwt,
        device_id,
        account,
    })
}

/// True when a response body is a Cloudflare 1015 rate-limit payload (defensive: some edge
/// responses arrive with a non-429 status but the 1015 body).
fn response_body_is_rate_limited(body: &[u8]) -> bool {
    let text = String::from_utf8_lossy(body);
    text.contains("1015") || text.to_ascii_lowercase().contains("rate limited")
}

/// Decides whether an error means the WFM session has genuinely expired and we should
/// re-authenticate.
///
/// Scoped deliberately tight. A real JWT expiry is an HTTP **401**. We do NOT treat the
/// following as expiry, because doing so destroys a still-valid session and can trigger a
/// re-login storm (which is exactly how the sign-in endpoint gets Cloudflare-rate-limited):
/// - **403 Forbidden** — typically a Cloudflare block / "error code: 1015" / permission
///   issue, not an expired token. Clearing the session won't help and re-login makes it
///   worse.
/// - Bare substrings like "auth" or "token" — far too broad (they match unrelated error
///   text and request labels), causing spurious re-auths.
fn should_attempt_trade_session_reauth(error: &anyhow::Error) -> bool {
    let message = error.to_string().to_ascii_lowercase();

    // A rate-limit / Cloudflare block is never an expiry — never re-auth on it.
    if is_rate_limit_error(error) {
        return false;
    }

    message.contains("failed with status 401")
        || message.contains("session expired")
        || message.contains("token expired")
        || message.contains("invalid token")
        || message.contains("unauthorized")
}

/// True when an error is a Warframe.Market / Cloudflare rate-limit response — HTTP 429,
/// commonly surfaced by Cloudflare as "error code: 1015" on the sign-in endpoint.
fn is_rate_limit_error(error: &anyhow::Error) -> bool {
    let message = error.to_string().to_ascii_lowercase();
    message.contains("failed with status 429") || message.contains("1015")
}

/// Maps a sign-in failure to a user-facing message. Rate limits get a clear, actionable
/// explanation instead of the raw Cloudflare status code, which is otherwise opaque.
fn friendly_sign_in_error(error: &anyhow::Error) -> String {
    let message = error.to_string();

    // Our own cooldown/suspension messages are already user-friendly (and carry a precise
    // wait time) — pass them through unchanged rather than flattening to the generic text.
    if message.contains("Wait about")
        || message.contains("automatic retry is paused")
        || message.contains("Automatic sign-in is paused")
    {
        return message;
    }

    if is_rate_limit_error(error) {
        return "Warframe.Market is temporarily rate-limiting sign-in requests \
(Cloudflare \"error code: 1015\"). This is a limit on their end, not a problem with your \
credentials. Please wait a minute or two before trying again, and avoid repeated sign-in \
attempts until then."
            .to_string();
    }
    message
}

/// Automatic (non-user-initiated) credential sign-in, governed and fully logged.
///
/// Fail-stop policy: each call makes at most ONE sign-in attempt. After
/// [`MAX_AUTO_SIGNIN_ATTEMPTS`] consecutive failures the governor suspends automatic
/// sign-in entirely — the user must then sign in manually (which resets the governor). This
/// replaces the old exponential-backoff retry that, combined with background callers, could
/// hammer WFM's login endpoint indefinitely. Rate-limit cooldowns are honoured WITHOUT
/// consuming an attempt. Every branch leaves a log breadcrumb so the flow is never silent.
fn restore_saved_trade_session(app: &tauri::AppHandle) -> Result<Option<StoredTradeSession>> {
    let Some(creds) = load_trade_credentials(app)? else {
        log_feature_event_best_effort(
            app,
            "trades-session",
            "auto-signin",
            "No saved credentials; automatic sign-in skipped (user must sign in).",
        );
        return Ok(None);
    };

    // Suspended after repeated failures — never auto-attempt again until a manual sign-in.
    if is_auto_signin_suspended(app) {
        log_feature_event_best_effort(
            app,
            "trades-session",
            "auto-signin",
            "Automatic sign-in is suspended after repeated failures; manual sign-in required.",
        );
        return Err(anyhow!(
            "Automatic sign-in is paused after repeated failures. Please sign in to Warframe Market again."
        ));
    }

    // Respect an active rate-limit cooldown without consuming an attempt.
    if let Some(remaining) = signin_cooldown_remaining(app) {
        log_feature_event_best_effort(
            app,
            "trades-session",
            "auto-signin",
            &format!(
                "Automatic sign-in skipped; rate-limit cooldown active ({}s remaining).",
                remaining.as_secs()
            ),
        );
        return Err(anyhow!(
            "Warframe.Market sign-in is rate-limited; automatic retry is paused for {}s.",
            remaining.as_secs()
        ));
    }

    let input = TradeSignInInput {
        email: creds.email.trim().to_string(),
        password: creds.password.trim().to_string(),
        stay_logged_in: true,
    };

    let attempt_so_far = read_auto_signin_state(app).failures + 1;
    log_feature_event_best_effort(
        app,
        "trades-session",
        "auto-signin",
        &format!(
            "Attempting automatic sign-in from saved credentials (attempt {attempt_so_far}/{MAX_AUTO_SIGNIN_ATTEMPTS})."
        ),
    );

    match sign_in_inner(app, &input) {
        Ok(session) => {
            reset_auto_signin_state(app);
            // Persistence is best-effort: a keychain write failure must not break the live
            // session, but we log it loudly because it forces a re-auth next launch.
            if let Err(error) = save_session(app, &session) {
                log_feature_error_best_effort(
                    app,
                    "trades-session",
                    "auto-signin-save",
                    "Automatic sign-in succeeded but persisting the session token failed — a re-auth will be needed next launch.",
                    &error,
                );
            }
            set_session_in_cache(&session);
            log_feature_event_best_effort(
                app,
                "trades-session",
                "auto-signin",
                "Automatic sign-in succeeded.",
            );
            Ok(Some(session))
        }
        Err(error) => {
            // A rate-limit isn't a credential failure — don't burn an attempt on it.
            if is_rate_limit_error(&error) {
                log_feature_error_best_effort(
                    app,
                    "trades-session",
                    "auto-signin",
                    "Automatic sign-in was rate-limited (no attempt consumed; cooldown applied).",
                    &error,
                );
                return Err(error);
            }

            let failures = record_auto_signin_failure(app);
            if failures >= MAX_AUTO_SIGNIN_ATTEMPTS {
                log_feature_error_best_effort(
                    app,
                    "trades-session",
                    "auto-signin",
                    &format!(
                        "Automatic sign-in failed ({failures}/{MAX_AUTO_SIGNIN_ATTEMPTS}) — suspending automatic sign-in; manual sign-in now required."
                    ),
                    &error,
                );
            } else {
                log_feature_error_best_effort(
                    app,
                    "trades-session",
                    "auto-signin",
                    &format!(
                        "Automatic sign-in failed (attempt {failures}/{MAX_AUTO_SIGNIN_ATTEMPTS})."
                    ),
                    &error,
                );
            }
            Err(error)
        }
    }
}

fn ensure_authenticated_session(app: &tauri::AppHandle) -> Result<StoredTradeSession> {
    // Return the in-memory cached session without any network call. The token is
    // trusted until an actual WFM API call returns 401, at which point the caller
    // clears the cache and this function re-auths from credentials.
    if let Some(session) = get_session_from_cache() {
        return Ok(session);
    }

    // Cache miss: try the keychain-persisted session token first to avoid a full
    // credential re-auth (which counts against WFM login rate limits).
    if let Some(session) = load_session(app)? {
        set_session_in_cache(&session);
        return Ok(session);
    }

    // No persisted token: sign in with saved credentials.
    if let Some(session) = restore_saved_trade_session(app)? {
        return Ok(session); // restore_saved_trade_session populates the cache
    }

    Err(anyhow!("Sign in to Warframe Market first."))
}

fn reauth_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Clears the in-memory and persisted session, then re-authenticates from saved
/// credentials. Called when a real WFM API call returns a 401.
///
/// Single-flighted: when several in-flight requests get a 401 at once, only the first
/// actually signs in; the others wait on the lock and then reuse the freshly cached
/// session (detected by the token differing from the `stale_token` they failed with).
/// This prevents a burst of concurrent sign-ins from tripping WFM's login rate limit.
fn reauth_session(app: &tauri::AppHandle, stale_token: &str) -> Result<StoredTradeSession> {
    let _guard = reauth_lock().lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    // Another thread may have already re-authenticated while we waited for the lock.
    if let Some(session) = get_session_from_cache() {
        if session.token != stale_token {
            return Ok(session);
        }
    }

    clear_session_cache();
    let _ = clear_session(app);
    if let Some(session) = restore_saved_trade_session(app)? {
        return Ok(session);
    }
    Err(anyhow!("Warframe Market session expired. Please sign in again."))
}

fn ensure_presence_connection(app: &tauri::AppHandle) {
    // Make sure the persistent websocket is running and authenticated. The live status is
    // delivered asynchronously via PRESENCE_CHANGED_EVENT — we no longer open a transient
    // socket here just to read it (that was wasteful and is what the manager exists for).
    start_ws_manager(app.clone());
    send_ws_command(WsCommand::SignedIn);
}

fn build_connected_trade_session_state(
    app: &tauri::AppHandle,
    session: StoredTradeSession,
) -> Result<TradeSessionState> {
    ensure_presence_connection(app);
    Ok(TradeSessionState {
        connected: true,
        account: Some(session.account),
    })
}

/// Validate the current session (in-memory cache, then keychain) with a live `/me`
/// call and, if it has expired, transparently re-authenticate from saved credentials.
///
/// This is the user-facing restore path (Trades tab open, startup auto-sign-in). Unlike
/// [`ensure_authenticated_session`] — which trusts the cached token for high-frequency
/// internal calls and relies on a later 401 to trigger re-auth — this path proactively
/// confirms the session is live so the UI never shows a stale "logged out" state while a
/// valid set of saved credentials could log the user straight back in.
///
/// Returns `Ok(None)` only when there is no usable session and no saved credentials.
fn restore_or_reauth_validated_session(
    app: &tauri::AppHandle,
) -> Result<Option<StoredTradeSession>> {
    let client = shared_wfm_client()?;

    // Trust the in-memory cached session as-is: it was established/refreshed during this
    // run, so validating it with another /me call only risks a false logout if that call
    // hits a transient 401/403/rate-limit. If the cached token has actually expired, the
    // real order/overview API calls return 401 and trigger re-auth on their own.
    if let Some(session) = get_session_from_cache() {
        return Ok(Some(session));
    }

    // Cold start: only a keychain-loaded session (which may have expired since last run)
    // gets a live /me validation before we trust it.
    let candidate = load_session(app)?;

    if let Some(mut session) = candidate {
        match fetch_me_with_token(&client, &session.token) {
            Ok(account) => {
                session.account = account;
                set_session_in_cache(&session);
                let _ = save_session(app, &session);
                return Ok(Some(session));
            }
            Err(error) if should_attempt_trade_session_reauth(&error) => {
                // Genuine expiry/auth failure — drop the dead session and fall through
                // to a credential re-auth below.
                log_feature_error_best_effort(
                    app,
                    "trades-session",
                    "validate-session",
                    "Saved Warframe Market session is no longer valid; re-authenticating from saved credentials.",
                    &error,
                );
                clear_session_cache();
                let _ = clear_session(app);
            }
            Err(error) => {
                // Transient/network error (not an auth failure): keep trusting the
                // cached session rather than flipping the user to a logged-out state
                // on a connectivity blip.
                log_feature_error_best_effort(
                    app,
                    "trades-session",
                    "validate-session",
                    "Couldn't reach Warframe Market to validate the session; keeping the current session.",
                    &error,
                );
                return Ok(Some(session));
            }
        }
    }

    // No usable session (or it just expired): re-auth from saved credentials.
    // Returns Ok(None) when no credentials are stored.
    restore_saved_trade_session(app)
}

fn load_or_restore_trade_session_state(app: &tauri::AppHandle) -> Result<TradeSessionState> {
    match restore_or_reauth_validated_session(app)? {
        Some(session) => build_connected_trade_session_state(app, session),
        None => Ok(TradeSessionState {
            connected: false,
            account: None,
        }),
    }
}

fn try_restore_trade_session_state(app: &tauri::AppHandle) -> Result<TradeSessionState> {
    match load_or_restore_trade_session_state(app) {
        Ok(state) => Ok(state),
        Err(error) => {
            if load_trade_credentials(app)?.is_none() {
                return Ok(TradeSessionState {
                    connected: false,
                    account: None,
                });
            }

            log_feature_error_best_effort(
                app,
                "trades-session",
                "restore-session",
                "Failed to restore the remembered Warframe Market session automatically.",
                &error,
            );
            Ok(TradeSessionState {
                connected: false,
                account: None,
            })
        }
    }
}

/// `wfm_id` here IS the v2 catalog's `item_key` (WFM's own item id) — same identity, no mapping
/// needed.
fn resolve_catalog_trade_item_meta(
    connection: &Connection,
    wfm_id: &str,
) -> Result<Option<CatalogTradeItemMeta>> {
    connection
        .query_row(
            "SELECT
                item_key,
                slug,
                COALESCE(NULLIF(name_en, ''), slug),
                preferred_image,
                max_rank,
                bulk_tradable
             FROM items
             WHERE item_key = ?1
             LIMIT 1",
            params![wfm_id],
            |row| {
                Ok(CatalogTradeItemMeta {
                    item_id: None,
                    wfm_id: row.get(0)?,
                    slug: row.get(1)?,
                    name: row.get(2)?,
                    image_path: row.get(3)?,
                    max_rank: row.get(4)?,
                    bulk_tradable: row.get::<_, i64>(5)? != 0,
                })
            },
        )
        .optional()
        .context("failed to resolve catalog item")
}

fn fetch_my_orders(client: &Client, token: &str) -> Result<Vec<WfmOwnOrder>> {
    let response = execute_wfm_bytes_request(
        send_wfm_request(
            client,
            Method::GET,
            format!("{WFM_API_BASE_URL_V2}/orders/my"),
            Some(token),
        ),
        RequestPriority::Instant,
        "load own orders",
        // Keyed by the write count, so a fetch asked for after a write never joins one that was
        // already in flight before it — that one may not hold the write yet.
        Some(format!("orders:my:{}", own_orders_write_count())),
    )?;
    if response.status < 200 || response.status >= 300 {
        return Err(extract_wfm_bytes_error("load own orders", &response));
    }

    let payload = serde_json::from_slice::<WfmMyOrdersResponse>(&response.body)
        .context("failed to parse own orders response")?;

    Ok(payload.data)
}

#[derive(Debug, Deserialize)]
struct WfmUserOrdersResponse {
    #[serde(default)]
    data: Vec<WfmUserOrder>,
}

/// A compact order from `GET /v2/orders/user/{slug}`. All fields optional/lenient so a shape
/// change can't break the verify call.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WfmUserOrder {
    #[serde(default)]
    id: Option<String>,
    #[serde(rename = "type", default)]
    order_type: Option<String>,
    #[serde(default, deserialize_with = "deserialize_lenient_optional_i64")]
    platinum: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_lenient_optional_i64")]
    rank: Option<i64>,
    #[serde(default)]
    visible: Option<bool>,
    #[serde(default)]
    item_id: Option<String>,
}

/// Result of re-checking whether an underpriced listing is still live on Warframe.Market.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyMarketListingResult {
    pub still_listed: bool,
    pub current_price: Option<i64>,
    /// Whether the listing is *still* a genuine opportunity at its current price. `None` when
    /// we have no recommended price to judge against. Computed here rather than on the
    /// frontend so it uses the same rule that surfaced the listing.
    pub still_underpriced: Option<bool>,
}

fn verify_market_listing_inner(
    user_slug: &str,
    order_id: &str,
    item_id: &str,
    rank: Option<i64>,
    expected_price: i64,
    token: Option<&str>,
) -> Result<VerifyMarketListingResult> {
    if user_slug.is_empty() {
        return Err(anyhow!("That listing has no seller to re-check."));
    }

    let client = shared_wfm_client()?;
    // The v2 user-orders endpoint rejects anonymous callers, so send the cached session JWT when
    // we have one (the radar only runs while signed in, so we normally do).
    let response = execute_wfm_bytes_request(
        send_wfm_request(
            &client,
            Method::GET,
            format!("{WFM_API_BASE_URL_V2}/orders/user/{user_slug}"),
            token,
        ),
        RequestPriority::Instant,
        "verify market listing",
        Some(format!("orders:user:{user_slug}")),
    )?;
    if response.status < 200 || response.status >= 300 {
        return Err(extract_wfm_bytes_error("verify market listing", &response));
    }

    let payload = serde_json::from_slice::<WfmUserOrdersResponse>(&response.body)
        .context("failed to parse user orders response")?;

    let is_buyable_sell = |order: &WfmUserOrder| {
        order.order_type.as_deref() == Some("sell") && order.visible != Some(false)
    };

    // Primary: the exact listing by order id (a price edit keeps the same id).
    if let Some(order) = payload
        .data
        .iter()
        .find(|order| order.id.as_deref() == Some(order_id))
    {
        if is_buyable_sell(order) {
            return Ok(VerifyMarketListingResult {
                still_listed: true,
                current_price: order.platinum,
                still_underpriced: None,
            });
        }
        return Ok(VerifyMarketListingResult {
            still_listed: false,
            current_price: None,
            still_underpriced: None,
        });
    }

    // Fallback: any visible sell for the same item + rank still at or below the price we saw.
    let fallback = payload.data.iter().find(|order| {
        is_buyable_sell(order)
            && order.item_id.as_deref() == Some(item_id)
            && order.rank == rank
            && order.platinum.map(|price| price <= expected_price).unwrap_or(false)
    });
    Ok(match fallback {
        Some(order) => VerifyMarketListingResult {
            still_listed: true,
            current_price: order.platinum,
            still_underpriced: None,
        },
        None => VerifyMarketListingResult {
            still_listed: false,
            current_price: None,
            still_underpriced: None,
        },
    })
}

#[tauri::command]
pub async fn verify_market_listing(
    order_id: String,
    user_slug: String,
    item_id: String,
    rank: Option<i64>,
    expected_price: i64,
    recommended_price: Option<f64>,
) -> Result<VerifyMarketListingResult, String> {
    let mut result = tauri::async_runtime::spawn_blocking(move || {
        let token = get_session_from_cache().map(|session| session.token);
        verify_market_listing_inner(
            user_slug.trim(),
            order_id.trim(),
            item_id.trim(),
            rank,
            expected_price,
            token.as_deref(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| friendly_order_error(&error))?;

    // A seller can edit their price after we surfaced the listing. Re-judge it against the
    // same threshold the radar used, so the card can tell "cheaper than we said", "still a
    // deal but worse", and "no longer a deal" apart instead of silently swapping the number.
    if result.still_listed {
        if let (Some(current), Some(recommended)) = (result.current_price, recommended_price) {
            result.still_underpriced = Some(is_listing_underpriced(current as f64, recommended));
        }
    }

    Ok(result)
}

/// All-time count of completed sells for an account, read straight from the trade-log cache.
///
/// The overview used to hardcode this to `None`, so the "Completed trades" tile has never shown a
/// number — the data was there the whole time, in the same table the Trade Log renders from.
///
/// This deliberately does **not** call `build_portfolio_pnl_summary_inner`, which derives the whole
/// ledger, loads catalog metadata and opens the market database. The overview is polled; a count
/// is one indexed `COUNT(*)`, and `closed_trades` for the all-time period is exactly "sell records
/// with a close time" — the same rows that loop counts, minus the cutoff filter that all-time
/// never applies. The empty-`closed_at` exclusion mirrors `load_stored_trade_log_records_inner`:
/// an orphan row with no close time is excluded from every other read, so it must not be counted
/// here either.
///
/// Best-effort by design. A missing or unreadable trade-log database must never fail the overview,
/// so this returns `None` and the tile falls back to an em dash.
fn count_completed_trades_best_effort(app: &tauri::AppHandle, username: &str) -> Option<i64> {
    let trimmed = username.trim();
    if trimmed.is_empty() {
        return None;
    }
    let connection = open_trades_cache_database(app).ok()?;
    connection
        .query_row(
            "
            SELECT COUNT(*)
            FROM portfolio_trade_log_cache
            WHERE username = ?1
              AND order_type = 'sell'
              AND TRIM(COALESCE(closed_at, '')) <> ''
            ",
            params![trimmed],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .ok()
        .flatten()
}

pub(crate) fn build_trade_overview_inner(app: &tauri::AppHandle, _seller_mode: &str) -> Result<TradeOverview> {
    let mut session = ensure_authenticated_session(app)?;
    let client = shared_wfm_client()?;
    let writes_before = own_orders_write_count();
    let orders = match fetch_my_orders(&client, &session.token) {
        Ok(orders) => orders,
        Err(ref error) if should_attempt_trade_session_reauth(error) => {
            log_feature_error_best_effort(
                app,
                "trades-session",
                "reauth-on-401",
                "WFM orders fetch returned an auth error — re-authenticating automatically.",
                error,
            );
            session = reauth_session(app, &session.token)?;
            fetch_my_orders(&client, &session.token)?
        }
        Err(error) => return Err(error),
    };
    // A write that landed while this was in flight has already patched the cache with something
    // newer than this answer; replacing it would undo that write for every later patch.
    if own_orders_write_count() == writes_before {
        store_own_orders(&session.account.name, &orders);
    }
    build_trade_overview_from_orders(app, &session, orders)
}

/// The account's own orders as of the last fetch, kept so a write can be answered without asking
/// Warframe.Market for the list again. Every full fetch replaces it; a write patches it in place.
///
/// Only the user-facing order commands read it (see `overview_after_write`). Smart Manage and
/// listing auto-close still go through the `*_inner` functions, which re-fetch — they *verify*
/// their own write against the rebuilt overview, so a locally patched one would defeat the check.
struct CachedOwnOrders {
    account: String,
    orders: Vec<WfmOwnOrder>,
}

/// Writes to the account's orders (create, update, close, delete, bulk visibility) so far. A fetch
/// of the orders that started before a write may not include it, so it must not replace the cache.
static OWN_ORDERS_WRITES: AtomicU64 = AtomicU64::new(0);

fn note_own_orders_write() {
    OWN_ORDERS_WRITES.fetch_add(1, Ordering::SeqCst);
}

fn own_orders_write_count() -> u64 {
    OWN_ORDERS_WRITES.load(Ordering::SeqCst)
}

fn own_orders_cache() -> &'static Mutex<Option<CachedOwnOrders>> {
    static CACHE: OnceLock<Mutex<Option<CachedOwnOrders>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn store_own_orders(account: &str, orders: &[WfmOwnOrder]) {
    if let Ok(mut guard) = own_orders_cache().lock() {
        *guard = Some(CachedOwnOrders {
            account: account.to_string(),
            orders: orders.to_vec(),
        });
    }
}

fn clear_own_orders_cache() {
    if let Ok(mut guard) = own_orders_cache().lock() {
        *guard = None;
    }
}

/// Applies `patch` to the cached list for `account` and stores the result, atomically — two writes
/// to different orders must not both patch the same base and lose one. `None` when there is no
/// cache for this account, or when the patch declines (its order isn't in the cache, which means
/// the cache is out of date); the caller then falls back to a real fetch.
fn patch_own_orders(
    account: &str,
    patch: impl FnOnce(&[WfmOwnOrder]) -> Option<Vec<WfmOwnOrder>>,
) -> Option<Vec<WfmOwnOrder>> {
    let mut guard = own_orders_cache().lock().ok()?;
    let cached = guard.as_mut()?;
    if cached.account != account {
        return None;
    }
    let patched = patch(&cached.orders)?;
    cached.orders = patched.clone();
    Some(patched)
}

/// What `POST /order` and `PATCH /order/{id}` answer with: `{ "data": <order> }`.
#[derive(Debug, Deserialize)]
struct WfmOrderEnvelope {
    data: WfmOwnOrder,
}

fn parse_order_response(response: &WfmHttpResponse) -> Option<WfmOwnOrder> {
    serde_json::from_slice::<WfmOrderEnvelope>(&response.body)
        .ok()
        .map(|envelope| envelope.data)
}

/// A created order, in place of a refetch. Fields the response leaves out fall back to what was
/// sent, so a terse answer can't flip an order to hidden or drop its rank.
fn with_created_order(
    orders: &[WfmOwnOrder],
    created: WfmOwnOrder,
    input: &TradeCreateListingInput,
) -> Vec<WfmOwnOrder> {
    let created = WfmOwnOrder {
        visible: created.visible.or(Some(input.visible)),
        rank: created.rank.or(input.rank),
        subtype: created.subtype.or_else(|| input.subtype.clone()),
        per_trade: created.per_trade.or(input.per_trade),
        created_at: created.created_at.or_else(|| Some(created.updated_at.clone())),
        ..created
    };
    let mut next: Vec<WfmOwnOrder> = orders
        .iter()
        .filter(|order| order.id != created.id)
        .cloned()
        .collect();
    next.push(created);
    next
}

/// An updated order. `None` when it isn't in the cache — the cache is stale, so refetch.
fn with_updated_order(orders: &[WfmOwnOrder], updated: WfmOwnOrder) -> Option<Vec<WfmOwnOrder>> {
    let existing = orders.iter().find(|order| order.id == updated.id)?;
    let merged = WfmOwnOrder {
        visible: updated.visible.or(existing.visible),
        rank: updated.rank.or(existing.rank),
        subtype: updated.subtype.or_else(|| existing.subtype.clone()),
        per_trade: updated.per_trade.or(existing.per_trade),
        created_at: updated.created_at.or_else(|| existing.created_at.clone()),
        ..updated
    };
    Some(
        orders
            .iter()
            .map(|order| if order.id == merged.id { merged.clone() } else { order.clone() })
            .collect(),
    )
}

/// A partial or full close: the docs say a full close deletes the order and a partial close leaves
/// the remainder, and that a quantity above what remains closes what remains.
fn with_closed_quantity(
    orders: &[WfmOwnOrder],
    order_id: &str,
    quantity: i64,
) -> Option<Vec<WfmOwnOrder>> {
    let existing = orders.iter().find(|order| order.id == order_id)?;
    let remaining = existing.quantity - quantity;
    Some(
        orders
            .iter()
            .filter_map(|order| {
                if order.id != order_id {
                    Some(order.clone())
                } else if remaining <= 0 {
                    None
                } else {
                    Some(WfmOwnOrder { quantity: remaining, ..order.clone() })
                }
            })
            .collect(),
    )
}

fn without_order(orders: &[WfmOwnOrder], order_id: &str) -> Option<Vec<WfmOwnOrder>> {
    orders.iter().any(|order| order.id == order_id).then(|| {
        orders
            .iter()
            .filter(|order| order.id != order_id)
            .cloned()
            .collect()
    })
}

fn with_group_visibility(
    orders: &[WfmOwnOrder],
    visible: bool,
    order_type: Option<&str>,
) -> Vec<WfmOwnOrder> {
    orders
        .iter()
        .map(|order| {
            if order_type.map_or(true, |kind| kind == order.order_type) {
                WfmOwnOrder { visible: Some(visible), ..order.clone() }
            } else {
                order.clone()
            }
        })
        .collect()
}

/// The overview after a successful write, built from the cached order list with `patch` applied —
/// no second round trip to Warframe.Market. Falls back to a real fetch when there is nothing to
/// patch (first call of the session, a different account, a patch that declined). The caller is
/// expected to reconcile with a real fetch off the critical path, which also corrects any drift.
fn overview_after_write(
    app: &tauri::AppHandle,
    seller_mode: &str,
    patch: impl FnOnce(&[WfmOwnOrder]) -> Option<Vec<WfmOwnOrder>>,
) -> Result<TradeOverview> {
    let session = ensure_authenticated_session(app)?;
    if let Some(orders) = patch_own_orders(&session.account.name, patch) {
        return build_trade_overview_from_orders(app, &session, orders);
    }
    build_trade_overview_inner(app, seller_mode)
}

fn build_trade_overview_from_orders(
    app: &tauri::AppHandle,
    session: &StoredTradeSession,
    orders: Vec<WfmOwnOrder>,
) -> Result<TradeOverview> {
    let connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let mut sell_orders = Vec::new();
    let mut buy_orders = Vec::new();

    for order in orders
        .into_iter()
        .filter(|entry| matches!(entry.order_type.as_str(), "sell" | "buy"))
    {
        let Some(meta) = resolve_catalog_trade_item_meta(&connection, &order.item_id)? else {
            // Not silent: a listing missing here is missing from every page, and the planner
            // then offers to list a set that is already up.
            crate::error_log::log_feature_event_best_effort(
                app,
                "trades",
                "overview-order-unresolved",
                &format!(
                    "{} order {} skipped: item {} is not in the catalog",
                    order.order_type, order.id, order.item_id
                ),
            );
            continue;
        };

        let trade_order = TradeSellOrder {
            order_id: order.id,
            order_type: order.order_type.clone(),
            wfm_id: meta.wfm_id,
            item_id: meta.item_id,
            name: meta.name,
            slug: meta.slug,
            image_path: meta.image_path,
            rank: order.rank,
            max_rank: meta.max_rank,
            subtype: order.subtype,
            quantity: order.quantity,
            per_trade: order.per_trade.unwrap_or(1).max(1),
            bulk_tradable: meta.bulk_tradable,
            your_price: order.platinum,
            market_low: None,
            price_gap: None,
            visible: order.visible.unwrap_or(true),
            updated_at: order.updated_at,
            created_at: order.created_at,
            health_score: None,
            health_note: None,
            health: None,
        };

        if order.order_type == "sell" {
            sell_orders.push(trade_order);
        } else {
            buy_orders.push(trade_order);
        }
    }

    sell_orders.sort_by(|left, right| left.name.to_lowercase().cmp(&right.name.to_lowercase()));
    buy_orders.sort_by(|left, right| left.name.to_lowercase().cmp(&right.name.to_lowercase()));

    // Register the items we have live orders on as "used" so the firehose records their flow.
    let listing_item_ids: Vec<String> = sell_orders
        .iter()
        .chain(buy_orders.iter())
        .map(|order| order.wfm_id.clone())
        .filter(|id| !id.is_empty())
        .collect();
    crate::order_flow::set_used_items("listings", &listing_item_ids);

    // Active trade value reflects only visible SELL orders — it's the plat you have
    // listed for sale, not what you're bidding to buy.
    let active_trade_value = sell_orders
        .iter()
        .filter(|order| order.visible)
        .map(|order| order.your_price.saturating_mul(order.quantity))
        .sum::<i64>();

    // Cache a slim snapshot of the active sell orders so the opportunities engine can flag
    // overpriced listings without a live WFM fetch (best-effort; never fails the overview).
    // Buy orders are cached alongside: pricing a detected purchase from the user's own buy
    // listing needs them, and reconcile has no way to make a network call.
    let cached_orders: Vec<crate::opportunities::CachedSellOrder> = sell_orders
        .iter()
        .chain(buy_orders.iter())
        .map(|order| crate::opportunities::CachedSellOrder {
            order_type: order.order_type.clone(),
            order_id: order.order_id.clone(),
            slug: order.slug.clone(),
            name: order.name.clone(),
            image_path: order.image_path.clone(),
            item_id: order.item_id,
            rank: order.rank,
            your_price: order.your_price,
            visible: order.visible,
        })
        .collect();
    if let Ok(json) = serde_json::to_string(&cached_orders) {
        if crate::market_observatory::persist_trade_sell_orders(app, &json).is_ok() {
            crate::opportunities::signal_stale(app); // Active listings changed → board is stale.
        }
    }

    Ok(TradeOverview {
        account: session.account.clone(),
        last_updated_at: format_timestamp(now_utc())?,
        active_trade_value,
        total_completed_trades: count_completed_trades_best_effort(app, &session.account.name),
        open_positions: (sell_orders.len() + buy_orders.len()) as i64,
        sell_orders,
        buy_orders,
    })
}

/// Looks up whether an item is bulk-tradable (e.g. arcanes) from the local catalog. `wfm_id` is
/// the v2 catalog's `item_key`.
fn catalog_item_is_bulk_tradable(connection: &Connection, wfm_id: &str) -> Result<bool> {
    let value = connection
        .query_row(
            "SELECT bulk_tradable FROM items WHERE item_key = ?1 LIMIT 1",
            params![wfm_id],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .context("failed to look up the item's bulk-tradable flag")?;
    Ok(value.unwrap_or(0) == 1)
}

/// The item's WFM subtypes in catalog order (index 0 is WFM's default — "regular" for
/// Atragraph-variant mods, "intact" for relics). WFM rejects order creation for subtyped items
/// when the payload omits `subtype`; items without subtypes return an empty list and the field
/// must be omitted (sending it for those is equally rejected).
pub(crate) fn catalog_item_subtypes(connection: &Connection, wfm_id: &str) -> Result<Vec<String>> {
    let mut statement = connection
        .prepare("SELECT subtype FROM item_subtypes WHERE item_key = ?1 ORDER BY ord ASC")
        .context("failed to prepare the item subtype lookup")?;
    let subtypes = statement
        .query_map(params![wfm_id], |row| row.get::<_, String>(0))
        .context("failed to look up the item's subtypes")?
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("failed to read the item's subtypes")?;
    Ok(subtypes)
}

/// Resolves the `perTrade` value to send with an order. WFM requires `perTrade` for
/// bulk-tradable items and forbids it otherwise, so this returns `None` for non-bulk items
/// (omit the field) and a validated batch size for bulk items (1..=6 that divides quantity,
/// defaulting to 1 when the caller doesn't specify one).
fn resolve_per_trade(
    bulk_tradable: bool,
    per_trade: Option<i64>,
    quantity: i64,
) -> Result<Option<i64>> {
    if !bulk_tradable {
        return Ok(None);
    }
    let value = per_trade.unwrap_or(1);
    if !(1..=6).contains(&value) {
        return Err(anyhow!(
            "Per-trade quantity must be between 1 and 6 for bulk-tradable items."
        ));
    }
    if quantity % value != 0 {
        return Err(anyhow!(
            "Per-trade quantity ({value}) must divide the listing quantity ({quantity}) evenly."
        ));
    }
    Ok(Some(value))
}

pub(crate) fn create_order_inner(
    app: &tauri::AppHandle,
    input: &TradeCreateListingInput,
    order_type: &str,
    seller_mode: &str,
) -> Result<TradeOverview> {
    create_order_write(app, input, order_type)?;
    build_trade_overview_inner(app, seller_mode)
}

/// The user-facing create: answers from the response instead of re-fetching the order list.
fn create_order_fast(
    app: &tauri::AppHandle,
    input: &TradeCreateListingInput,
    order_type: &str,
    seller_mode: &str,
) -> Result<TradeOverview> {
    let response = create_order_write(app, input, order_type)?;
    let created = parse_order_response(&response);
    overview_after_write(app, seller_mode, |orders| {
        created.map(|order| with_created_order(orders, order, input))
    })
}

fn create_order_write(
    app: &tauri::AppHandle,
    input: &TradeCreateListingInput,
    order_type: &str,
) -> Result<WfmHttpResponse> {
    let session = ensure_authenticated_session(app)?;
    let client = shared_wfm_client()?;
    if !matches!(order_type, "sell" | "buy") {
        return Err(anyhow!("Unsupported order type."));
    }
    if input.price <= 0 || input.quantity <= 0 {
        return Err(anyhow!(
            "Price and quantity must both be greater than zero."
        ));
    }

    let mut payload = json!({
        "itemId": input.wfm_id,
        "type": order_type,
        "platinum": input.price,
        "quantity": input.quantity,
        "visible": input.visible,
    });
    if let Some(rank) = input.rank {
        payload["rank"] = json!(rank);
    }
    // Bulk-tradable items (e.g. arcanes) require `perTrade`; non-bulk items forbid it.
    let catalog = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let bulk_tradable = catalog_item_is_bulk_tradable(&catalog, &input.wfm_id)?;
    if let Some(per_trade) = resolve_per_trade(bulk_tradable, input.per_trade, input.quantity)? {
        payload["perTrade"] = json!(per_trade);
    }
    // Subtyped items (relics, Atragraph-variant mods like Archon Vitality) are rejected by WFM
    // unless the order carries a `subtype`. Honour an explicit caller choice (validated against
    // the catalog so a stale UI value can't produce an opaque WFM 400), else the item default.
    let subtypes = catalog_item_subtypes(&catalog, &input.wfm_id)?;
    if let Some(first_subtype) = subtypes.first() {
        let requested = input
            .subtype
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let subtype = match requested {
            Some(value) => {
                if !subtypes.iter().any(|entry| entry == value) {
                    return Err(anyhow!("“{value}” isn't a valid variant for this item."));
                }
                value.to_string()
            }
            None => first_subtype.clone(),
        };
        payload["subtype"] = json!(subtype);
    }

    let result = execute_wfm_request_with_priority(
        send_wfm_request(
            &client,
            Method::POST,
            format!("{WFM_API_BASE_URL_V2}/order"),
            Some(&session.token),
        )
        .json(&payload),
        &format!("create {order_type} order"),
        RequestPriority::Instant,
    );
    note_own_orders_write();
    if let Err(ref error) = result {
        if should_attempt_trade_session_reauth(error) {
            // Clear the stale cached token so the next call re-authenticates automatically.
            // Don't silently retry mutations — let the caller surface the error.
            log_feature_error_best_effort(
                app,
                "trades-session",
                "order-auth-error",
                "An order request hit an auth error (401) — clearing the cached session so the next call re-authenticates.",
                error,
            );
            clear_session_cache();
            if let Err(clear_error) = clear_session(app) {
                log_feature_error_best_effort(
                    app,
                    "trades-session",
                    "order-auth-error",
                    "Failed to clear the persisted session after an order auth error.",
                    &clear_error,
                );
            }
        } else {
            // The UI only ever shows the friendly summary, so persist the raw WFM response
            // (status + body, e.g. which payload field it objected to) for diagnosis.
            log_feature_error_best_effort(
                app,
                "trades-order",
                "create-order-failed",
                &format!(
                    "Warframe.Market refused a create-{order_type} order (item {}, payload {}).",
                    input.wfm_id, payload
                ),
                error,
            );
        }
    }
    result
}

/// Applies a price/quantity/visibility update to a WFM order.
///
/// `priority` separates human intent from automation: a user click passes `Instant` so it never
/// queues behind background work, while Smart Manage passes `High` — prompt, but always yielding
/// to the user. (Priority only orders the queue; the scheduler's 3 req/s ceiling applies to every
/// tier, so this can't be used to push more throughput.)
pub(crate) fn update_order_inner(
    app: &tauri::AppHandle,
    input: &TradeUpdateListingInput,
    order_type: &str,
    seller_mode: &str,
    priority: RequestPriority,
) -> Result<TradeOverview> {
    update_order_write(app, input, order_type, priority)?;
    build_trade_overview_inner(app, seller_mode)
}

/// The user-facing update: answers from the response instead of re-fetching the order list.
fn update_order_fast(
    app: &tauri::AppHandle,
    input: &TradeUpdateListingInput,
    order_type: &str,
    seller_mode: &str,
) -> Result<TradeOverview> {
    let response = update_order_write(app, input, order_type, RequestPriority::Instant)?;
    let updated = parse_order_response(&response);
    overview_after_write(app, seller_mode, |orders| {
        updated.and_then(|order| with_updated_order(orders, order))
    })
}

fn update_order_write(
    app: &tauri::AppHandle,
    input: &TradeUpdateListingInput,
    order_type: &str,
    priority: RequestPriority,
) -> Result<WfmHttpResponse> {
    let session = ensure_authenticated_session(app)?;
    let client = shared_wfm_client()?;
    if !matches!(order_type, "sell" | "buy") {
        return Err(anyhow!("Unsupported order type."));
    }
    if input.price <= 0 || input.quantity <= 0 {
        return Err(anyhow!(
            "Price and quantity must both be greater than zero."
        ));
    }

    let mut payload = json!({
        "platinum": input.price,
        "quantity": input.quantity,
        "visible": input.visible,
    });
    if let Some(rank) = input.rank {
        payload["rank"] = json!(rank);
    }
    // `perTrade` is allowed only for bulk-tradable items. We can only tell when the caller
    // passes the item id, so non-bulk / id-less updates simply omit it.
    let bulk_tradable = match input.wfm_id.as_deref() {
        Some(wfm_id) if !wfm_id.is_empty() => {
            catalog_item_is_bulk_tradable(&item_catalog_v2::open_catalog_v2_readonly(app)?, wfm_id)?
        }
        _ => false,
    };
    if let Some(per_trade) = resolve_per_trade(bulk_tradable, input.per_trade, input.quantity)? {
        payload["perTrade"] = json!(per_trade);
    }

    let result = execute_wfm_request_with_priority(
        send_wfm_request(
            &client,
            Method::PATCH,
            format!("{WFM_API_BASE_URL_V2}/order/{}", input.order_id),
            Some(&session.token),
        )
        .json(&payload),
        &format!("update {order_type} order"),
        priority,
    );
    note_own_orders_write();
    if let Err(ref error) = result {
        if should_attempt_trade_session_reauth(error) {
            clear_session_cache();
            let _ = clear_session(app);
        } else {
            // Mirror create: keep the raw WFM response in the error log for diagnosis.
            log_feature_error_best_effort(
                app,
                "trades-order",
                "update-order-failed",
                &format!(
                    "Warframe.Market refused an update-{order_type} order (order {}, payload {}).",
                    input.order_id, payload
                ),
                error,
            );
        }
    }
    result
}

/// The update that adds `add` units to a listing, keeping its price, rank and batch size.
///
/// `expected_quantity` is what the user was looking at. If the listing has since sold, been edited
/// or already been topped up (a double click), adding to it would list stock they may not have.
fn quantity_increase_input(
    order: &TradeSellOrder,
    add: i64,
    expected_quantity: i64,
    show: bool,
) -> Result<TradeUpdateListingInput> {
    if add <= 0 {
        return Err(anyhow!("Couldn’t add that quantity. It must be at least 1."));
    }
    if order.quantity != expected_quantity {
        return Err(anyhow!(
            "Warframe.Market shows a different quantity now. Check the listing and try again."
        ));
    }
    Ok(TradeUpdateListingInput {
        order_id: order.order_id.clone(),
        price: order.your_price,
        quantity: order.quantity.saturating_add(add),
        rank: order.rank,
        visible: order.visible || show,
        wfm_id: Some(order.wfm_id.clone()),
        per_trade: order.bulk_tradable.then_some(order.per_trade),
    })
}

/// Reads the listing fresh from Warframe.Market, then raises its quantity.
fn add_order_quantity(
    app: &tauri::AppHandle,
    order_id: &str,
    order_type: &str,
    add: i64,
    expected_quantity: i64,
    show: bool,
    seller_mode: &str,
) -> Result<TradeOverview> {
    let overview = build_trade_overview_inner(app, seller_mode)?;
    let orders = if order_type == "buy" {
        &overview.buy_orders
    } else {
        &overview.sell_orders
    };
    let order = orders
        .iter()
        .find(|order| order.order_id == order_id)
        .ok_or_else(|| anyhow!("Couldn’t find that listing on Warframe.Market any more."))?;
    let input = quantity_increase_input(order, add, expected_quantity, show)?;
    update_order_fast(app, &input, order_type, seller_mode)
}

/// Deliberately not `update_wfm_sell_order`: that one reads a manual edit as taking over the
/// price and switches Smart Manage off. Adding stock does not touch the price.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn add_wfm_order_quantity(
    app: tauri::AppHandle,
    order_id: String,
    order_type: String,
    add: i64,
    expected_quantity: i64,
    show: bool,
    seller_mode: String,
) -> Result<TradeOverview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        add_order_quantity(
            &app,
            order_id.trim(),
            order_type.trim(),
            add,
            expected_quantity,
            show,
            seller_mode.trim(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| friendly_order_error(&error))
}

/// Bulk-toggles the visibility of all the user's orders (the `all` virtual group), optionally
/// restricted to one order type. Backs the "hide/show all my listings" control.
fn set_orders_group_visibility_inner(
    app: &tauri::AppHandle,
    visible: bool,
    order_type: Option<&str>,
    seller_mode: &str,
) -> Result<TradeOverview> {
    set_orders_group_visibility_write(app, visible, order_type)?;
    build_trade_overview_inner(app, seller_mode)
}

fn set_orders_group_visibility_fast(
    app: &tauri::AppHandle,
    visible: bool,
    order_type: Option<&str>,
    seller_mode: &str,
) -> Result<TradeOverview> {
    set_orders_group_visibility_write(app, visible, order_type)?;
    overview_after_write(app, seller_mode, |orders| {
        Some(with_group_visibility(orders, visible, order_type))
    })
}

fn set_orders_group_visibility_write(
    app: &tauri::AppHandle,
    visible: bool,
    order_type: Option<&str>,
) -> Result<()> {
    let session = ensure_authenticated_session(app)?;
    let client = shared_wfm_client()?;
    if let Some(order_type) = order_type {
        if !matches!(order_type, "sell" | "buy") {
            return Err(anyhow!("Unsupported order type."));
        }
    }

    let mut payload = json!({ "visible": visible });
    if let Some(order_type) = order_type {
        payload["type"] = json!(order_type);
    }

    let result = execute_wfm_request_with_priority(
        send_wfm_request(
            &client,
            Method::PATCH,
            format!("{WFM_API_BASE_URL_V2}/orders/group/all"),
            Some(&session.token),
        )
        .json(&payload),
        "update orders group visibility",
        RequestPriority::Instant,
    );
    note_own_orders_write();
    if let Err(ref error) = result {
        if should_attempt_trade_session_reauth(error) {
            clear_session_cache();
            let _ = clear_session(app);
        }
    }
    result?;
    Ok(())
}

pub(crate) fn close_order_inner(
    app: &tauri::AppHandle,
    order_id: &str,
    quantity: i64,
    order_type: &str,
    seller_mode: &str,
) -> Result<TradeOverview> {
    close_order_write(app, order_id, quantity, order_type)?;
    build_trade_overview_inner(app, seller_mode)
}

/// The user-facing close: answers from the cached order list instead of re-fetching it.
fn close_order_fast(
    app: &tauri::AppHandle,
    order_id: &str,
    quantity: i64,
    order_type: &str,
    seller_mode: &str,
) -> Result<TradeOverview> {
    close_order_write(app, order_id, quantity, order_type)?;
    overview_after_write(app, seller_mode, |orders| {
        with_closed_quantity(orders, order_id, quantity)
    })
}

fn close_order_write(
    app: &tauri::AppHandle,
    order_id: &str,
    quantity: i64,
    order_type: &str,
) -> Result<()> {
    let session = ensure_authenticated_session(app)?;
    let client = shared_wfm_client()?;
    if !matches!(order_type, "sell" | "buy") {
        return Err(anyhow!("Unsupported order type."));
    }
    if quantity <= 0 {
        return Err(anyhow!("Quantity to close must be greater than zero."));
    }

    let result = execute_wfm_request_with_priority(
        send_wfm_request(
            &client,
            Method::POST,
            format!("{WFM_API_BASE_URL_V2}/order/{order_id}/close"),
            Some(&session.token),
        )
        .json(&json!({ "quantity": quantity })),
        &format!("close {order_type} order"),
        RequestPriority::Instant,
    );
    note_own_orders_write();
    if let Err(ref error) = result {
        if should_attempt_trade_session_reauth(error) {
            clear_session_cache();
            let _ = clear_session(app);
        }
    }
    result?;

    // #14 A sell closing IS the outcome we predicted — grade the stored prediction now.
    if order_type == "sell" {
        if let Ok(conn) = open_trades_cache_database(app) {
            resolve_health_prediction(&conn, &session.account.name, order_id);
            // Phase 2: score what Smart Manage actually earned (or cost) on this sale.
            resolve_smart_manage_outcome(&conn, &session.account.name, order_id, quantity);
        }
    }
    Ok(())
}

fn delete_order_inner(
    app: &tauri::AppHandle,
    order_id: &str,
    order_type: &str,
    seller_mode: &str,
) -> Result<TradeOverview> {
    delete_order_write(app, order_id, order_type)?;
    build_trade_overview_inner(app, seller_mode)
}

/// The user-facing delete: answers from the cached order list instead of re-fetching it.
fn delete_order_fast(
    app: &tauri::AppHandle,
    order_id: &str,
    order_type: &str,
    seller_mode: &str,
) -> Result<TradeOverview> {
    delete_order_write(app, order_id, order_type)?;
    overview_after_write(app, seller_mode, |orders| without_order(orders, order_id))
}

fn delete_order_write(app: &tauri::AppHandle, order_id: &str, order_type: &str) -> Result<()> {
    let session = ensure_authenticated_session(app)?;
    let client = shared_wfm_client()?;
    if !matches!(order_type, "sell" | "buy") {
        return Err(anyhow!("Unsupported order type."));
    }

    let result = execute_wfm_request_with_priority(
        send_wfm_request(
            &client,
            Method::DELETE,
            format!("{WFM_API_BASE_URL_V2}/order/{order_id}"),
            Some(&session.token),
        ),
        &format!("delete {order_type} order"),
        RequestPriority::Instant,
    );
    note_own_orders_write();
    if let Err(ref error) = result {
        if should_attempt_trade_session_reauth(error) {
            clear_session_cache();
            let _ = clear_session(app);
        }
    }
    result?;
    Ok(())
}

#[tauri::command]
pub async fn get_wfm_trade_session_state(
    app: tauri::AppHandle,
) -> Result<TradeSessionState, String> {
    tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || try_restore_trade_session_state(&app)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn sign_in_wfm_trade_account(
    app: tauri::AppHandle,
    input: TradeSignInInput,
) -> Result<TradeSessionState, String> {
    let should_persist_credentials = input.stay_logged_in;
    let credentials = StoredTradeCredentials {
        warstonks_version: None,
        email: input.email.trim().to_string(),
        password: input.password.trim().to_string(),
        saved_at: format_timestamp(now_utc()).map_err(|error| error.to_string())?,
    };
    let session = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        let input = input.clone();
        move || {
            let session = sign_in_inner(&app, &input)?;
            // Populate the in-memory cache FIRST so the session is usable this run even if
            // the keychain write fails (e.g. Windows Credential Manager rejecting a blob).
            set_session_in_cache(&session);
            // Keychain persistence is best-effort — a write failure must never abort a
            // successful sign-in. Persistence then falls back to credential re-auth.
            if let Err(error) = save_session(&app, &session) {
                log_feature_error_best_effort(
                    &app,
                    "trades-session",
                    "save-session-keychain",
                    "Signed in, but couldn't persist the session token to the OS keychain (it still works this run).",
                    &error,
                );
            }
            Ok::<StoredTradeSession, anyhow::Error>(session)
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error: anyhow::Error| {
        // The UI shows a plain-language message, so the raw response (status + body, never the
        // password) is kept here for diagnosis instead of on screen.
        log_feature_error_best_effort(
            &app,
            "trades-session",
            "manual-signin-failed",
            "Manual sign-in to Warframe.Market failed.",
            &error,
        );
        friendly_sign_in_error(&error)
    })?;

    // A successful manual sign-in is the escape hatch: re-enable automatic sign-in and clear
    // any rate-limit cooldown so the app resumes normal session keeping.
    reset_auto_signin_state(&app);
    clear_signin_cooldown(&app);
    log_feature_event_best_effort(
        &app,
        "trades-session",
        "manual-signin",
        "Manual sign-in succeeded; automatic sign-in re-enabled and cooldown cleared.",
    );

    // Make sure the persistent websocket is running and signal that a session is now
    // available so it (re)connects and authenticates. The server-confirmed presence then
    // arrives via the manager's PRESENCE_CHANGED_EVENT — no transient status socket.
    start_ws_manager(app.clone());
    send_ws_command(WsCommand::SignedIn);

    if should_persist_credentials {
        let app_for_creds = app.clone();
        let credentials_to_save = credentials.clone();
        let creds_result = tauri::async_runtime::spawn_blocking(move || {
            save_trade_credentials(&app_for_creds, &credentials_to_save)
        })
        .await;
        if let Ok(Err(error)) = creds_result {
            // Best-effort: don't fail sign-in if credential persistence fails, but log it
            // since it means auto re-auth across restarts won't work.
            log_feature_error_best_effort(
                &app,
                "trades-session",
                "save-credentials-keychain",
                "Signed in, but couldn't persist credentials to the OS keychain — auto sign-in across restarts may not work.",
                &anyhow!("{error}"),
            );
        }
    }

    Ok(TradeSessionState {
        connected: true,
        account: Some(session.account),
    })
}

#[tauri::command]
pub async fn sign_out_wfm_trade_account(app: tauri::AppHandle) -> Result<(), String> {
    // Stop maintaining presence and clear the cached session synchronously so the keeper
    // releases its held connection promptly (the user goes offline on sign-out).
    set_desired_presence(None);
    save_persisted_desired_presence(&app, None);
    clear_session_cache();
    // Tell the persistent websocket to drop presence/auth promptly.
    send_ws_command(WsCommand::SignedOut);
    tauri::async_runtime::spawn_blocking(move || {
        clear_session_cache();
        clear_session(&app)?;
        clear_trade_credentials(&app)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn try_auto_sign_in_wfm_trade_account(
    app: tauri::AppHandle,
) -> Result<TradeSessionState, String> {
    tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || {
            cleanup_legacy_trade_files(&app);
            try_restore_trade_session_state(&app)
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn set_wfm_trade_status(
    app: tauri::AppHandle,
    status: String,
) -> Result<TradeSessionState, String> {
    let desired = normalize_status_set_request(&status).map_err(|error| error.to_string())?;

    let mut session = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || ensure_authenticated_session(&app)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error: anyhow::Error| error.to_string())?;

    // Record the desired presence (persisted, restored across restarts) and signal the
    // persistent websocket to apply it on the live connection — no transient socket.
    apply_desired_presence(&app, Some(desired));
    send_ws_command(WsCommand::SetStatus);

    // Optimistically reflect the requested status; the server-confirmed value arrives
    // shortly via the PRESENCE_CHANGED_EVENT the manager emits on `event/status/set`.
    session.account.status = desired.to_string();
    tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        let session = session.clone();
        move || {
            set_session_in_cache(&session);
            save_session(&app, &session)
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error: anyhow::Error| error.to_string())?;

    Ok(TradeSessionState {
        connected: true,
        account: Some(session.account),
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchlistTargetInput {
    pub watchlist_id: String,
    pub slug: String,
    pub target_price: f64,
    #[serde(default)]
    pub rank: Option<i64>,
}

/// Syncs the frontend watchlist to the backend so the realtime newOrders feed can match
/// against it. Resolves each slug to its Warframe.Market item id (the key carried on order
/// events), replaces the tracked set, and signals the websocket to (un)subscribe as needed.
#[tauri::command]
pub async fn set_watchlist_targets(
    app: tauri::AppHandle,
    targets: Vec<WatchlistTargetInput>,
    seller_mode: String,
) -> Result<(), String> {
    let resolved = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || -> Result<std::collections::HashMap<String, WatchlistTarget>> {
            let connection = item_catalog_v2::open_catalog_v2_readonly(&app)?;
            let mut map = std::collections::HashMap::new();
            for target in targets {
                // Resolve slug -> WFM item id; skip items the catalog doesn't know.
                let wfm_id: Option<String> = connection
                    .query_row(
                        "SELECT item_key FROM items WHERE slug = ?1 LIMIT 1",
                        params![target.slug],
                        |row| row.get(0),
                    )
                    .optional()
                    .context("failed to resolve watchlist slug")?;
                if let Some(wfm_id) = wfm_id {
                    map.insert(
                        wfm_id,
                        WatchlistTarget {
                            watchlist_id: target.watchlist_id,
                            slug: target.slug,
                            target_price: target.target_price,
                            rank: target.rank,
                        },
                    );
                }
            }
            Ok(map)
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error: anyhow::Error| error.to_string())?;

    // Watchlist items are "used" too — record their firehose flow for richer market context.
    let watchlist_item_ids: Vec<String> = resolved.keys().cloned().collect();
    crate::order_flow::set_used_items("watchlist", &watchlist_item_ids);

    if let Ok(mut guard) = watchlist_targets().lock() {
        *guard = resolved;
    }
    if let Ok(mut guard) = watchlist_seller_mode().lock() {
        *guard = seller_mode;
    }

    // Make sure the websocket is running, then have it (un)subscribe to match the new set.
    start_ws_manager(app.clone());
    send_ws_command(WsCommand::RefreshSubscription);
    Ok(())
}

#[tauri::command]
pub async fn get_wfm_trade_overview(
    app: tauri::AppHandle,
    seller_mode: String,
) -> Result<TradeOverview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        build_trade_overview_inner(&app, seller_mode.trim())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_cached_wfm_profile_trade_log(
    app: tauri::AppHandle,
    username: String,
) -> Result<PortfolioTradeLogState, String> {
    tauri::async_runtime::spawn_blocking(move || {
        load_cached_trade_log_state_for_app(&app, username.trim())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// User-triggered WFM backfill. Deliberately has no polling counterpart — see §7.1.
#[tauri::command]
pub async fn import_wfm_trade_log(
    app: tauri::AppHandle,
    username: String,
    mark_open_kept: bool,
) -> Result<DetectedTradeOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || {
        import_wfm_trade_log_inner(&app, username.trim(), mark_open_kept)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_portfolio_pnl_summary(
    app: tauri::AppHandle,
    username: String,
    period: String,
) -> Result<PortfolioPnlSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        build_portfolio_pnl_summary_inner(&app, username.trim(), period.trim())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Values the owned Set Completion inventory. Separate from the P&L summary because the
/// per-part valuation is slower — the UI loads it independently so the rest of the page
/// isn't blocked.
#[tauri::command]
pub async fn get_portfolio_inventory_value(
    app: tauri::AppHandle,
) -> Result<crate::market_observatory::SetCompletionInventoryValue, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::market_observatory::compute_set_completion_inventory_value(&app)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// The signed-in user's currently-held positions (open + kept buys) with cost basis and current
/// estimated value. Cache/DB-only (no WFM calls); empty when not signed in. Used by the
/// opportunities engine's sell-inventory detector.
pub(crate) fn load_portfolio_holdings(
    app: &tauri::AppHandle,
) -> Result<Vec<PortfolioInventoryRow>> {
    let Some(session) = get_session_from_cache() else {
        return Ok(Vec::new());
    };
    let summary = build_portfolio_pnl_summary_inner(app, &session.account.name, "all")?;
    Ok(summary.inventory_rows)
}

/// Per-owned-item recommended exit prices (cache-only) for the Inventory panel.
#[tauri::command]
pub async fn get_set_completion_owned_item_prices(
    app: tauri::AppHandle,
) -> Result<Vec<crate::market_observatory::SetCompletionOwnedItemValue>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::market_observatory::compute_set_completion_owned_item_prices(&app)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn set_wfm_trade_log_keep_item(
    app: tauri::AppHandle,
    username: String,
    order_id: String,
    keep_item: bool,
) -> Result<PortfolioTradeLogState, String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_trade_log_keep_item_inner(&app, username.trim(), order_id.trim(), keep_item)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn update_trade_group_allocations(
    app: tauri::AppHandle,
    username: String,
    group_id: String,
    allocations: Vec<TradeGroupAllocationInput>,
) -> Result<PortfolioTradeLogState, String> {
    tauri::async_runtime::spawn_blocking(move || {
        update_trade_group_allocations_inner(&app, username.trim(), group_id.trim(), &allocations)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn ensure_trade_set_map(
    app: tauri::AppHandle,
    api_version: Option<String>,
) -> Result<TradeSetMapSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        build_trade_set_map_inner(&app, api_version.as_deref())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Subtypes for an item (catalog order, index 0 = WFM default), so the listing modal can offer
/// a variant picker for subtyped items (Atragraph mods, relics, fish…). Empty = no subtypes.
#[tauri::command]
pub async fn get_wfm_item_subtypes(
    app: tauri::AppHandle,
    wfm_id: String,
) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let catalog = item_catalog_v2::open_catalog_v2_readonly(&app)?;
        catalog_item_subtypes(&catalog, &wfm_id)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn create_wfm_sell_order(
    app: tauri::AppHandle,
    input: TradeCreateListingInput,
    seller_mode: String,
    fast: Option<bool>,
) -> Result<TradeOverview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if fast.unwrap_or(false) {
            create_order_fast(&app, &input, "sell", seller_mode.trim())
        } else {
            create_order_inner(&app, &input, "sell", seller_mode.trim())
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| friendly_order_error(&error))
}

#[tauri::command]
pub async fn create_wfm_buy_order(
    app: tauri::AppHandle,
    input: TradeCreateListingInput,
    seller_mode: String,
    fast: Option<bool>,
) -> Result<TradeOverview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if fast.unwrap_or(false) {
            create_order_fast(&app, &input, "buy", seller_mode.trim())
        } else {
            create_order_inner(&app, &input, "buy", seller_mode.trim())
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| friendly_order_error(&error))
}

#[tauri::command]
pub async fn set_wfm_orders_visibility(
    app: tauri::AppHandle,
    visible: bool,
    order_type: Option<String>,
    seller_mode: String,
    fast: Option<bool>,
) -> Result<TradeOverview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if fast.unwrap_or(false) {
            set_orders_group_visibility_fast(&app, visible, order_type.as_deref(), seller_mode.trim())
        } else {
            set_orders_group_visibility_inner(&app, visible, order_type.as_deref(), seller_mode.trim())
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| friendly_order_error(&error))
}

#[tauri::command]
pub async fn update_wfm_sell_order(
    app: tauri::AppHandle,
    input: TradeUpdateListingInput,
    seller_mode: String,
    fast: Option<bool>,
) -> Result<TradeOverview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let overview = if fast.unwrap_or(false) {
            update_order_fast(&app, &input, "sell", seller_mode.trim())?
        } else {
            update_order_inner(&app, &input, "sell", seller_mode.trim(), RequestPriority::Instant)?
        };
        // Manual edit = you took the wheel: disable auto-manage for this listing until you
        // explicitly resume it. (Auto-apply uses `update_order_inner` directly, not this command,
        // so it never trips this.)
        if let (Some(wfm_id), Ok(session), Ok(conn)) = (
            input.wfm_id.as_deref(),
            ensure_authenticated_session(&app),
            open_trades_cache_database(&app),
        ) {
            let variant = crate::recommended_prices::variant_key_for_rank(input.rank);
            let _ = set_smart_manage_state(&conn, &session.account.name, wfm_id, &variant, Some(false));
        }
        Ok(overview)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| friendly_order_error(&error))
}

#[tauri::command]
pub async fn update_wfm_buy_order(
    app: tauri::AppHandle,
    input: TradeUpdateListingInput,
    seller_mode: String,
    fast: Option<bool>,
) -> Result<TradeOverview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if fast.unwrap_or(false) {
            update_order_fast(&app, &input, "buy", seller_mode.trim())
        } else {
            update_order_inner(&app, &input, "buy", seller_mode.trim(), RequestPriority::Instant)
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| friendly_order_error(&error))
}

#[tauri::command]
pub async fn close_wfm_sell_order(
    app: tauri::AppHandle,
    order_id: String,
    quantity: i64,
    seller_mode: String,
    fast: Option<bool>,
) -> Result<TradeOverview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if fast.unwrap_or(false) {
            close_order_fast(&app, order_id.trim(), quantity, "sell", seller_mode.trim())
        } else {
            close_order_inner(&app, order_id.trim(), quantity, "sell", seller_mode.trim())
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| friendly_order_error(&error))
}

#[tauri::command]
pub async fn close_wfm_buy_order(
    app: tauri::AppHandle,
    order_id: String,
    quantity: i64,
    seller_mode: String,
    fast: Option<bool>,
) -> Result<TradeOverview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if fast.unwrap_or(false) {
            close_order_fast(&app, order_id.trim(), quantity, "buy", seller_mode.trim())
        } else {
            close_order_inner(&app, order_id.trim(), quantity, "buy", seller_mode.trim())
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| friendly_order_error(&error))
}

#[tauri::command]
pub async fn delete_wfm_sell_order(
    app: tauri::AppHandle,
    order_id: String,
    seller_mode: String,
    fast: Option<bool>,
) -> Result<TradeOverview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if fast.unwrap_or(false) {
            delete_order_fast(&app, order_id.trim(), "sell", seller_mode.trim())
        } else {
            delete_order_inner(&app, order_id.trim(), "sell", seller_mode.trim())
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| friendly_order_error(&error))
}

#[tauri::command]
pub async fn delete_wfm_buy_order(
    app: tauri::AppHandle,
    order_id: String,
    seller_mode: String,
    fast: Option<bool>,
) -> Result<TradeOverview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if fast.unwrap_or(false) {
            delete_order_fast(&app, order_id.trim(), "buy", seller_mode.trim())
        } else {
            delete_order_inner(&app, order_id.trim(), "buy", seller_mode.trim())
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| friendly_order_error(&error))
}

#[cfg(test)]
mod presence_liveness_tests {
    use super::{
        jittered_backoff, LivenessAction, PresenceLiveness, ReconnectReason,
        PRESENCE_MAX_PENDING_PINGS,
    };
    use std::time::{Duration, Instant, SystemTime};

    /// Both clocks advanced by the same amount — normal running, no sleep.
    fn advance(start: (Instant, SystemTime), secs: u64) -> (Instant, SystemTime) {
        (
            start.0 + Duration::from_secs(secs),
            start.1 + Duration::from_secs(secs),
        )
    }

    fn fresh() -> (PresenceLiveness, Instant, SystemTime) {
        let now = Instant::now();
        let wall = SystemTime::now();
        (PresenceLiveness::new(now, wall), now, wall)
    }

    #[test]
    fn stays_idle_while_traffic_flows() {
        let (mut live, now, wall) = fresh();
        live.on_authenticated(now);
        let (t, w) = advance((now, wall), 5);
        live.on_inbound(t, w);
        assert_eq!(live.tick(t, w), LivenessAction::Idle);
    }

    #[test]
    fn pings_after_idle_window_then_spaces_probes() {
        let (mut live, now, wall) = fresh();
        let (t, w) = advance((now, wall), 15);
        assert_eq!(live.tick(t, w), LivenessAction::Ping);
        live.on_ping_sent(t);
        // Immediately after sending, we must not ping again on the very next tick.
        let (t2, w2) = advance((now, wall), 16);
        assert_eq!(live.tick(t2, w2), LivenessAction::Idle);
    }

    #[test]
    fn unanswered_pings_force_reconnect() {
        let (mut live, now, wall) = fresh();
        for step in 1..=PRESENCE_MAX_PENDING_PINGS {
            let at = advance((now, wall), 15 * step as u64);
            assert_eq!(live.tick(at.0, at.1), LivenessAction::Ping);
            live.on_ping_sent(at.0);
        }
        let after = advance((now, wall), 15 * (PRESENCE_MAX_PENDING_PINGS as u64 + 1));
        assert_eq!(
            live.tick(after.0, after.1),
            LivenessAction::ForceReconnect(ReconnectReason::PingsUnanswered)
        );
    }

    #[test]
    fn a_pong_clears_pending_pings() {
        let (mut live, now, wall) = fresh();
        let (t, w) = advance((now, wall), 15);
        live.on_ping_sent(t);
        // Any inbound frame counts as proof of life, pongs included.
        live.on_inbound(t, w);
        assert_eq!(live.pending_pings, 0);
        assert_eq!(live.tick(t, w), LivenessAction::Idle);
    }

    #[test]
    fn total_silence_forces_reconnect() {
        let (mut live, now, wall) = fresh();
        live.on_authenticated(now);
        // Suppress the ping path so only the silence ceiling can fire.
        live.on_ping_sent(now);
        let (t, w) = advance((now, wall), 61);
        assert_eq!(
            live.tick(t, w),
            LivenessAction::ForceReconnect(ReconnectReason::Silent)
        );
    }

    #[test]
    fn unacknowledged_auth_times_out() {
        let (mut live, now, wall) = fresh();
        live.on_auth_sent(now);
        let (t, w) = advance((now, wall), 11);
        assert_eq!(
            live.tick(t, w),
            LivenessAction::ForceReconnect(ReconnectReason::AuthTimeout)
        );
    }

    #[test]
    fn acknowledged_auth_does_not_time_out() {
        let (mut live, now, wall) = fresh();
        live.on_auth_sent(now);
        live.on_authenticated(now);
        live.on_inbound(now, wall);
        let (t, w) = advance((now, wall), 11);
        assert_eq!(live.tick(t, w), LivenessAction::Idle);
    }

    #[test]
    fn wall_clock_jump_is_treated_as_sleep() {
        let (mut live, now, wall) = fresh();
        live.on_authenticated(now);
        // Monotonic barely moved but wall-clock jumped 10 minutes: the host suspended.
        let t = now + Duration::from_secs(2);
        let w = wall + Duration::from_secs(600);
        assert_eq!(
            live.tick(t, w),
            LivenessAction::ForceReconnect(ReconnectReason::SleepResume)
        );
    }

    #[test]
    fn backwards_clock_step_is_not_sleep() {
        let (mut live, now, wall) = fresh();
        live.on_authenticated(now);
        // An NTP correction moving the clock back must not be mistaken for a resume.
        let t = now + Duration::from_secs(2);
        let w = wall - Duration::from_secs(300);
        assert!(!live.slept(t, w));
    }

    #[test]
    fn presence_is_reasserted_on_the_heartbeat_interval() {
        let (mut live, now, wall) = fresh();
        live.on_authenticated(now);
        let (t, w) = advance((now, wall), 10);
        live.on_inbound(t, w);
        assert_eq!(live.tick(t, w), LivenessAction::Idle);

        let (t2, w2) = advance((now, wall), 241);
        live.on_inbound(t2, w2);
        assert_eq!(live.tick(t2, w2), LivenessAction::ReassertStatus);
    }

    #[test]
    fn unauthenticated_connections_never_reassert_status() {
        let (mut live, now, wall) = fresh();
        let (t, w) = advance((now, wall), 300);
        live.on_inbound(t, w);
        assert_eq!(live.tick(t, w), LivenessAction::Idle);
    }

    #[test]
    fn jitter_stays_within_twenty_percent() {
        let base = Duration::from_secs(10);
        for _ in 0..50 {
            let value = jittered_backoff(base);
            assert!(value >= Duration::from_secs(8), "{value:?} below range");
            assert!(value <= Duration::from_secs(12), "{value:?} above range");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        append_unique_trade_entries, build_cost_basis_confidence, entries_representing_batch,
        group_entries_by_trade,
        build_portfolio_entry_from_stored_record, build_trade_allocation_mode,
        build_trade_log_entries_from_statistics, build_trade_notification_fingerprint,
        build_trade_owned_sync_key, collapse_grouped_trade_sets, compute_cost_basis_coverage,
        compute_current_value_coverage, decide_trade_health, estimate_sell_hours,
        derive_trade_ledger_with_components, derive_trade_log_entries_with_components,
        DerivedTradeLedger,
        initialize_trades_cache_schema, insert_smart_manage_log, parse_timestamp,
        smart_change_rate_state, smart_failure_streak,
        load_stored_trade_log_records_inner, load_trade_log_last_updated_at,
        normalize_avatar_url, normalize_status_set_request,
        parse_status_from_payload, prune_stale_trade_log_overrides_inner, resolve_per_trade,
        replace_trade_log_rows_inner, save_trade_log_rows_inner,
        should_attempt_trade_session_reauth,
        is_listing_underpriced, underpriced_trigger_ratio, UNDERPRICED_TRIGGER_BASE_RATIO,
        PortfolioTradeLogEntry, StoredTradeLogRecord, TradeSetComponentRecord,
        TradeSetRootRecord,
        WfmProfileClosedOrder, WfmProfileClosedOrderItem, WfmProfileClosedOrderItemName,
        WfmProfileStatisticsPayload, watchlist_bought_items, WatchlistBoughtItem,
    };
    use crate::market_observatory::CachedTradeHealthContext;
    use crate::settings::DiscordTradeNotificationItem;
    use anyhow::anyhow;
    use rusqlite::params;
    use rusqlite::Connection;
    use serde_json::json;
    use time::format_description::well_known::Rfc3339;
    use time::OffsetDateTime;

    #[test]
    fn reverification_uses_the_same_underpriced_rule_as_the_radar() {
        // A 100p item fires at ~<=85p, so a reprice from 60p to 70p is still a deal…
        assert!(is_listing_underpriced(60.0, 100.0));
        assert!(is_listing_underpriced(70.0, 100.0));
        // …but a reprice up to the recommended price is not.
        assert!(!is_listing_underpriced(95.0, 100.0));
        assert!(!is_listing_underpriced(100.0, 100.0));

        // Typo-price floor still applies on re-verification.
        assert!(!is_listing_underpriced(1.0, 100.0));

        // Nonsense inputs are never "a deal".
        assert!(!is_listing_underpriced(10.0, 0.0));
        assert!(!is_listing_underpriced(10.0, -5.0));
        assert!(!is_listing_underpriced(f64::NAN, 100.0));
        assert!(!is_listing_underpriced(10.0, f64::NAN));
    }

    #[test]
    fn underpriced_trigger_scales_discount_with_price() {
        // The trigger price (rec * ratio) should match the price-weighted curve: cheap items need
        // a deep discount, expensive items fire on a shallow one.
        let trigger_price = |rec: f64| rec * underpriced_trigger_ratio(rec);

        // Cheap items: only a steep discount qualifies.
        assert!(trigger_price(5.0) < 2.5, "5p should fire only near 1-2p");
        assert!(trigger_price(10.0) < 7.0, "10p should fire only near 5-6p");

        // A 20p item listed at 15p must qualify (user's explicit floor).
        assert!(15.0 < trigger_price(20.0), "20p item at 15p should trigger");
        // A 50p item listed at 40p must qualify.
        assert!(40.0 < trigger_price(50.0), "50p item at 40p should trigger");

        // The required discount eases as price rises (ratio is monotonic increasing).
        assert!(underpriced_trigger_ratio(10.0) < underpriced_trigger_ratio(50.0));
        // Even very expensive items keep a floor discount (never fire just below rec).
        assert!(underpriced_trigger_ratio(1000.0) <= UNDERPRICED_TRIGGER_BASE_RATIO);

        // Non-positive / non-finite recommended prices never trigger.
        assert_eq!(underpriced_trigger_ratio(0.0), 0.0);
        assert_eq!(underpriced_trigger_ratio(-5.0), 0.0);
        assert_eq!(underpriced_trigger_ratio(f64::NAN), 0.0);
    }

    #[test]
    fn normalizes_relative_avatar_path_to_static_assets_host() {
        let normalized = normalize_avatar_url(Some(
            "user/avatar/663d477c0f86de000ab5026a.png?abc123".to_string(),
        ));

        assert_eq!(
            normalized.as_deref(),
            Some(
                "https://warframe.market/static/assets/user/avatar/663d477c0f86de000ab5026a.png?abc123"
            )
        );
    }

    #[test]
    fn parses_presence_status_from_websocket_payload() {
        assert_eq!(
            parse_status_from_payload(&json!({ "status": "in_game" })).as_deref(),
            Some("ingame")
        );
        assert_eq!(
            parse_status_from_payload(&json!({ "status": "online" })).as_deref(),
            Some("online")
        );
        assert_eq!(
            parse_status_from_payload(&json!({ "status": "invisible" })).as_deref(),
            Some("offline")
        );
    }

    #[test]
    fn normalizes_presence_write_request_values() {
        assert_eq!(normalize_status_set_request("ingame").ok(), Some("ingame"));
        assert_eq!(normalize_status_set_request("in_game").ok(), Some("ingame"));
        assert_eq!(normalize_status_set_request("online").ok(), Some("online"));
        assert_eq!(
            normalize_status_set_request("invisible").ok(),
            Some("invisible")
        );
    }

    #[test]
    fn normalizes_and_sorts_trade_log_entries() {
        let entries = build_trade_log_entries_from_statistics(WfmProfileStatisticsPayload {
            closed_orders: vec![
                WfmProfileClosedOrder {
                    id: "ignore".to_string(),
                    item: WfmProfileClosedOrderItem {
                        url_name: "ignored_item".to_string(),
                        thumb: None,
                        icon: None,
                        en: WfmProfileClosedOrderItemName {
                            item_name: "Ignored Item".to_string(),
                        },
                    },
                    updated_at: "2026-03-10T10:00:00.000+00:00".to_string(),
                    quantity: 1,
                    closed_date: "2026-03-10T10:00:00.000+00:00".to_string(),
                    order_type: "other".to_string(),
                    platinum: 5,
                    mod_rank: None,
                },
                WfmProfileClosedOrder {
                    id: "buy-1".to_string(),
                    item: WfmProfileClosedOrderItem {
                        url_name: "test_item".to_string(),
                        thumb: Some("items/images/en/thumbs/test.png".to_string()),
                        icon: None,
                        en: WfmProfileClosedOrderItemName {
                            item_name: "Test Item".to_string(),
                        },
                    },
                    updated_at: "2026-03-10T10:00:00.000+00:00".to_string(),
                    quantity: 1,
                    closed_date: "2026-03-10T10:00:00.000+00:00".to_string(),
                    order_type: "buy".to_string(),
                    platinum: 15,
                    mod_rank: Some(2),
                },
                WfmProfileClosedOrder {
                    id: "sell-1".to_string(),
                    item: WfmProfileClosedOrderItem {
                        url_name: "test_item".to_string(),
                        thumb: None,
                        icon: Some("items/images/en/test.png".to_string()),
                        en: WfmProfileClosedOrderItemName {
                            item_name: "Test Item".to_string(),
                        },
                    },
                    updated_at: "2026-03-09T10:00:00.000+00:00".to_string(),
                    quantity: 2,
                    closed_date: "2026-03-09T10:00:00.000+00:00".to_string(),
                    order_type: "sell".to_string(),
                    platinum: 25,
                    mod_rank: None,
                },
            ],
        });

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "buy-1");
        assert_eq!(entries[0].order_type, "buy");
        assert_eq!(entries[0].rank, Some(2));
        assert_eq!(entries[1].id, "sell-1");
        assert_eq!(
            entries[1].image_path.as_deref(),
            Some("items/images/en/test.png")
        );
    }


    #[test]
    fn resolve_per_trade_omits_field_for_non_bulk_items() {
        // Non-bulk items must never send perTrade (WFM forbids it), even if a value sneaks in.
        assert_eq!(resolve_per_trade(false, None, 10).unwrap(), None);
        assert_eq!(resolve_per_trade(false, Some(3), 9).unwrap(), None);
    }

    #[test]
    fn resolve_per_trade_defaults_bulk_items_to_one() {
        // Bulk items with no explicit batch size default to 1, which always divides quantity.
        assert_eq!(resolve_per_trade(true, None, 7).unwrap(), Some(1));
    }

    #[test]
    fn resolve_per_trade_accepts_valid_divisor_in_range() {
        assert_eq!(resolve_per_trade(true, Some(3), 12).unwrap(), Some(3));
        assert_eq!(resolve_per_trade(true, Some(6), 6).unwrap(), Some(6));
    }

    #[test]
    fn resolve_per_trade_rejects_out_of_range_or_non_divisor() {
        assert!(resolve_per_trade(true, Some(0), 10).is_err());
        assert!(resolve_per_trade(true, Some(7), 14).is_err());
        assert!(resolve_per_trade(true, Some(3), 10).is_err());
    }

    #[test]
    fn adding_quantity_keeps_the_listing_and_refuses_a_stale_count() {
        let listing = super::TradeSellOrder {
            order_id: "o1".into(),
            order_type: "sell".into(),
            wfm_id: "w1".into(),
            item_id: None,
            name: "Saryn Prime Set".into(),
            slug: "saryn_prime_set".into(),
            image_path: None,
            rank: None,
            max_rank: None,
            subtype: None,
            quantity: 1,
            per_trade: 1,
            bulk_tradable: false,
            your_price: 120,
            market_low: None,
            price_gap: None,
            visible: false,
            updated_at: String::new(),
            created_at: None,
            health_score: None,
            health_note: None,
            health: None,
        };

        let input = super::quantity_increase_input(&listing, 2, 1, false).expect("input");
        assert_eq!((input.quantity, input.price), (3, 120));
        // A hidden listing stays hidden unless the new listing was meant to be seen.
        assert!(!input.visible);
        assert!(super::quantity_increase_input(&listing, 1, 1, true).expect("input").visible);
        assert_eq!(input.per_trade, None);

        // The screen said 2, the market says 1: one of them has sold.
        let stale = super::quantity_increase_input(&listing, 1, 2, false).unwrap_err();
        assert!(super::friendly_order_error(&stale).starts_with("Warframe.Market "));
        assert!(super::quantity_increase_input(&listing, 0, 1, false).is_err());
    }

    fn own_order(id: &str, kind: &str, quantity: i64) -> super::WfmOwnOrder {
        super::WfmOwnOrder {
            id: id.to_string(),
            order_type: kind.to_string(),
            platinum: 10,
            quantity,
            rank: None,
            subtype: None,
            visible: Some(true),
            per_trade: None,
            item_id: format!("item-{id}"),
            updated_at: "2026-09-19T10:00:00Z".to_string(),
            created_at: Some("2026-09-19T09:00:00Z".to_string()),
        }
    }

    fn ids(orders: &[super::WfmOwnOrder]) -> Vec<&str> {
        orders.iter().map(|order| order.id.as_str()).collect()
    }

    fn create_input(visible: bool, rank: Option<i64>) -> super::TradeCreateListingInput {
        super::TradeCreateListingInput {
            wfm_id: "item-new".to_string(),
            price: 25,
            quantity: 1,
            rank,
            visible,
            per_trade: None,
            subtype: None,
        }
    }

    #[test]
    fn a_created_order_is_appended_and_a_terse_response_keeps_what_was_sent() {
        let orders = vec![own_order("a", "sell", 1)];
        let mut created = own_order("new", "sell", 1);
        // A response that leaves the optional fields out must not hide the order or drop its rank.
        created.visible = None;
        created.rank = None;
        created.created_at = None;

        let next = super::with_created_order(&orders, created, &create_input(true, Some(5)));

        assert_eq!(ids(&next), vec!["a", "new"]);
        let added = &next[1];
        assert_eq!(added.visible, Some(true));
        assert_eq!(added.rank, Some(5));
        assert_eq!(added.created_at.as_deref(), Some("2026-09-19T10:00:00Z"));
    }

    #[test]
    fn a_created_order_already_in_the_cache_is_replaced_not_duplicated() {
        let orders = vec![own_order("a", "sell", 1)];
        let next = super::with_created_order(&orders, own_order("a", "sell", 4), &create_input(true, None));
        assert_eq!(ids(&next), vec!["a"]);
        assert_eq!(next[0].quantity, 4);
    }

    #[test]
    fn an_updated_order_replaces_in_place_and_keeps_fields_the_response_omits() {
        let mut existing = own_order("a", "sell", 2);
        existing.rank = Some(3);
        existing.per_trade = Some(2);
        let orders = vec![own_order("b", "buy", 1), existing];

        let mut updated = own_order("a", "sell", 2);
        updated.platinum = 99;
        updated.visible = None;
        updated.rank = None;
        updated.per_trade = None;

        let next = super::with_updated_order(&orders, updated).expect("order is cached");
        assert_eq!(ids(&next), vec!["b", "a"]);
        assert_eq!(next[1].platinum, 99);
        assert_eq!(next[1].visible, Some(true));
        assert_eq!(next[1].rank, Some(3));
        assert_eq!(next[1].per_trade, Some(2));
    }

    #[test]
    fn a_write_to_an_order_the_cache_never_saw_declines_so_the_caller_refetches() {
        let orders = vec![own_order("a", "sell", 1)];
        assert!(super::with_updated_order(&orders, own_order("zzz", "sell", 1)).is_none());
        assert!(super::with_closed_quantity(&orders, "zzz", 1).is_none());
        assert!(super::without_order(&orders, "zzz").is_none());
    }

    #[test]
    fn closing_part_of_an_order_leaves_the_remainder_and_closing_all_of_it_removes_it() {
        let orders = vec![own_order("a", "sell", 5), own_order("b", "sell", 1)];

        let partial = super::with_closed_quantity(&orders, "a", 2).unwrap();
        assert_eq!(ids(&partial), vec!["a", "b"]);
        assert_eq!(partial[0].quantity, 3);

        let full = super::with_closed_quantity(&orders, "a", 5).unwrap();
        assert_eq!(ids(&full), vec!["b"]);

        // More than what remains closes what remains, per the API.
        let over = super::with_closed_quantity(&orders, "a", 50).unwrap();
        assert_eq!(ids(&over), vec!["b"]);
    }

    #[test]
    fn deleting_an_order_removes_only_that_order() {
        let orders = vec![own_order("a", "sell", 1), own_order("b", "buy", 1)];
        assert_eq!(ids(&super::without_order(&orders, "a").unwrap()), vec!["b"]);
    }

    #[test]
    fn group_visibility_touches_only_the_requested_side() {
        let orders = vec![own_order("a", "sell", 1), own_order("b", "buy", 1)];

        let sells_hidden = super::with_group_visibility(&orders, false, Some("sell"));
        assert_eq!(sells_hidden[0].visible, Some(false));
        assert_eq!(sells_hidden[1].visible, Some(true));

        let all_hidden = super::with_group_visibility(&orders, false, None);
        assert!(all_hidden.iter().all(|order| order.visible == Some(false)));
    }

    #[test]
    fn the_order_response_envelope_parses_and_garbage_is_not_an_order() {
        let ok = super::WfmHttpResponse {
            status: 200,
            body: br#"{"apiVersion":"0.1","data":{"id":"x","type":"sell","platinum":12,"quantity":2,"itemId":"i","updatedAt":"2026-09-19T10:00:00Z"},"error":null}"#.to_vec(),
            retry_after: None,
            headers: Default::default(),
        };
        let parsed = super::parse_order_response(&ok).expect("parses");
        assert_eq!((parsed.id.as_str(), parsed.platinum, parsed.quantity), ("x", 12, 2));

        let garbage = super::WfmHttpResponse {
            status: 200,
            body: br#"{"data":{"id":"x"}}"#.to_vec(),
            retry_after: None,
            headers: Default::default(),
        };
        assert!(super::parse_order_response(&garbage).is_none());
    }

    #[test]
    fn patching_the_cache_is_per_account_and_a_write_is_visible_to_the_next_patch() {
        super::store_own_orders("alice", &[own_order("a", "sell", 3)]);

        // Another account never sees alice's list.
        assert!(super::patch_own_orders("bob", |orders| Some(orders.to_vec())).is_none());

        // The stored result is the base of the next patch, so two writes compose.
        super::patch_own_orders("alice", |orders| super::with_closed_quantity(orders, "a", 1)).unwrap();
        let after = super::patch_own_orders("alice", |orders| super::with_closed_quantity(orders, "a", 1)).unwrap();
        assert_eq!(after[0].quantity, 1);

        // A declined patch leaves the cache alone.
        assert!(super::patch_own_orders("alice", |_| None).is_none());
        let unchanged = super::patch_own_orders("alice", |orders| Some(orders.to_vec())).unwrap();
        assert_eq!(unchanged[0].quantity, 1);

        super::clear_own_orders_cache();
        assert!(super::patch_own_orders("alice", |orders| Some(orders.to_vec())).is_none());
    }

    #[test]
    fn extract_wfm_status_code_reads_the_status() {
        assert_eq!(
            super::extract_wfm_status_code("create sell order failed with status 400: {\"x\":1}"),
            Some(400)
        );
        assert_eq!(
            super::extract_wfm_status_code("load own orders failed with status 503"),
            Some(503)
        );
        assert_eq!(super::extract_wfm_status_code("error sending request"), None);
    }

    #[test]
    fn friendly_order_error_hides_raw_wfm_status_bodies() {
        let raw = anyhow!("create sell order failed with status 400: {{\"error\":{{\"perTrade\":\"required\"}}}}");
        let friendly = super::friendly_order_error(&raw);
        assert!(!friendly.contains("status 400"));
        assert!(!friendly.contains("perTrade"));
        assert!(friendly.to_lowercase().contains("rejected"));

        // 401 maps to a session-expiry message that keeps the phrase the UI matches on.
        let unauthorized = anyhow!("create sell order failed with status 401");
        assert!(super::friendly_order_error(&unauthorized)
            .to_lowercase()
            .contains("session expired"));

        // Our own validation messages (no HTTP status) pass through unchanged.
        let validation = anyhow!("Per-trade quantity must be between 1 and 6 for bulk-tradable items.");
        assert_eq!(
            super::friendly_order_error(&validation),
            "Per-trade quantity must be between 1 and 6 for bulk-tradable items."
        );
    }

    #[test]
    fn lenient_i64_rejects_non_finite_and_out_of_range() {
        #[derive(serde::Deserialize)]
        struct Probe {
            #[serde(deserialize_with = "super::deserialize_lenient_i64")]
            value: i64,
        }
        assert_eq!(
            serde_json::from_str::<Probe>("{\"value\": 30.0}").unwrap().value,
            30
        );
        // A huge float (valid JSON) would saturate to garbage under `as i64`; reject instead.
        assert!(serde_json::from_str::<Probe>("{\"value\": 1e30}").is_err());
    }

    #[test]
    fn a_hold_is_not_counted_as_a_change() {
        // A "Hold" makes no real change to the listing, so it must never consume the per-day change
        // budget, reset the min-interval clock, or count toward the failure streak. Only genuine
        // applied price changes (applied = 1) should.
        let connection = Connection::open_in_memory().expect("in-memory trades cache");
        initialize_trades_cache_schema(&connection).expect("schema");
        let (user, wfm, variant) = ("me", "wfm-1", "base");

        // Log several holds (logged at the current price, applied = false) …
        for _ in 0..5 {
            insert_smart_manage_log(
                &connection, user, "order-1", wfm, variant, "mirage_prime_set", "Mirage Prime Set",
                60, 60, "hold", "below_threshold", false, false,
            );
        }
        // … plus one hold logged as insufficient-data, also at the current price.
        insert_smart_manage_log(
            &connection, user, "order-1", wfm, variant, "mirage_prime_set", "Mirage Prime Set",
            60, 60, "insufficient_data", "no_zone", false, false,
        );

        // No applied change yet → zero counted changes and no last-change timestamp.
        let (count, last) = smart_change_rate_state(&connection, user, wfm, variant);
        assert_eq!(count, 0, "holds must not count toward the per-day change budget");
        assert!(last.is_none(), "holds must not set the last-change timestamp / min-interval clock");
        // Holds are not failed applies, so the circuit breaker must stay at zero.
        assert_eq!(smart_failure_streak(&connection, user, wfm, variant), 0);

        // A genuine applied change is the only thing that counts.
        insert_smart_manage_log(
            &connection, user, "order-1", wfm, variant, "mirage_prime_set", "Mirage Prime Set",
            60, 57, "trim", "trim_to_compete", true, false,
        );
        let (count, last) = smart_change_rate_state(&connection, user, wfm, variant);
        assert_eq!(count, 1, "only the real applied change counts");
        assert!(last.is_some());
    }

    /// A manual split must survive the next detected trade.
    ///
    /// `apply_detected_trade_entries` re-saves **every** row on each sync, and the rows it
    /// re-saves are rebuilt from entries that carry no allocation mode. A plain
    /// `SET allocation_mode = excluded.allocation_mode` would therefore silently reset the
    /// user's pricing the next time they traded anything — so the conflict clause coalesces,
    /// and this pins that.
    #[test]
    fn a_manual_allocation_survives_a_later_resync() {
        let mut connection = Connection::open_in_memory().expect("in-memory trades cache");
        initialize_trades_cache_schema(&connection).expect("schema");

        let mut entry = log_entry("ee-k-buy-0", "Bronco Prime Barrel", "eelog", "2026-03-09T10:00:00.000+00:00");
        entry.group_id = Some("ee-k".to_string());
        entry.group_total_platinum = Some(10);
        entry.group_item_count = Some(2);
        entry.allocation_total_platinum = Some(5);
        entry.group_sort_order = Some(0);

        save_trade_log_rows_inner(&mut connection, "tenno", &[entry.clone()]).expect("first save");

        // The user prices the group by hand.
        connection
            .execute(
                "UPDATE portfolio_trade_log_cache
                    SET allocation_mode = 'manual', allocation_total_platinum = 8, platinum = 8
                  WHERE username = 'tenno' AND order_id = 'ee-k-buy-0'",
                [],
            )
            .expect("manual allocation");

        let priced = load_stored_trade_log_records_inner(&connection, "tenno").expect("read back");
        assert_eq!(build_trade_allocation_mode(&priced[0]), Some("manual".to_string()));

        // A later sync re-saves the same rows, rebuilt from records that carry the stored mode.
        let round_tripped: Vec<_> =
            priced.iter().map(build_portfolio_entry_from_stored_record).collect();
        save_trade_log_rows_inner(&mut connection, "tenno", &round_tripped).expect("resync");

        let after = load_stored_trade_log_records_inner(&connection, "tenno").expect("read again");
        assert_eq!(
            build_trade_allocation_mode(&after[0]),
            Some("manual".to_string()),
            "the manual split must not be reset by a resync",
        );
        assert_eq!(after[0].allocation_total_platinum, Some(8));
    }

    #[test]
    fn persists_trade_log_cache_state() {
        let mut connection = Connection::open_in_memory().expect("in-memory trades cache");
        initialize_trades_cache_schema(&connection).expect("schema");

        let entries = vec![
            PortfolioTradeLogEntry {
                id: "sell-1".to_string(),
                item_name: "Test Item".to_string(),
                slug: "test_item".to_string(),
                image_path: Some("items/images/en/test.png".to_string()),
                order_type: "sell".to_string(),
                source: "wfm".to_string(),
                platinum: 25,
                quantity: 2,
                rank: None,
                closed_at: "2026-03-09T10:00:00.000+00:00".to_string(),
                updated_at: "2026-03-09T10:00:00.000+00:00".to_string(),
                profit: None,
                margin: None,
                status: None,
                keep_item: false,
                group_id: None,
                group_label: None,
                group_total_platinum: None,
                group_item_count: None,
                allocation_total_platinum: None,
                group_sort_order: None,
                allocation_mode: None,
                cost_basis_confidence: None,
                cost_basis_label: None,
                matched_cost: None,
                matched_quantity: None,
                matched_buy_count: 0,
                matched_buy_rows: Vec::new(),
                set_component_rows: Vec::new(),
                profit_formula: None,
                duplicate_risk: false,
            },
            PortfolioTradeLogEntry {
                id: "buy-1".to_string(),
                item_name: "Test Item".to_string(),
                slug: "test_item".to_string(),
                image_path: Some("items/images/en/test.png".to_string()),
                order_type: "buy".to_string(),
                source: "wfm".to_string(),
                platinum: 15,
                quantity: 1,
                rank: Some(2),
                closed_at: "2026-03-10T10:00:00.000+00:00".to_string(),
                updated_at: "2026-03-10T10:00:00.000+00:00".to_string(),
                profit: None,
                margin: None,
                status: None,
                keep_item: false,
                group_id: None,
                group_label: None,
                group_total_platinum: None,
                group_item_count: None,
                allocation_total_platinum: None,
                group_sort_order: None,
                allocation_mode: None,
                cost_basis_confidence: None,
                cost_basis_label: None,
                matched_cost: None,
                matched_quantity: None,
                matched_buy_count: 0,
                matched_buy_rows: Vec::new(),
                set_component_rows: Vec::new(),
                profit_formula: None,
                duplicate_risk: false,
            },
        ];

        let saved_updated_at = save_trade_log_rows_inner(&mut connection, "qtpyth", &entries)
            .expect("save cached trade log");
        let loaded_records = load_stored_trade_log_records_inner(&connection, "qtpyth")
            .expect("load cached trade log");
        let loaded_updated_at =
            load_trade_log_last_updated_at(&connection, "qtpyth").expect("load cached metadata");

        assert_eq!(loaded_records.len(), 2);
        assert_eq!(loaded_records[0].id, "sell-1");
        assert_eq!(loaded_records[1].id, "buy-1");
        assert_eq!(loaded_updated_at, Some(saved_updated_at));
    }

    #[test]
    fn marks_component_buys_as_sold_as_set_when_set_sells_later() {
        let records = vec![
            StoredTradeLogRecord {
                id: "buy-chassis".to_string(),
                item_name: "Wisp Prime Chassis".to_string(),
                slug: "wisp_prime_chassis".to_string(),
                image_path: None,
                order_type: "buy".to_string(),
                source: "wfm".to_string(),
                platinum: 20,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T08:00:00.000+00:00".to_string(),
                updated_at: "2026-03-10T08:00:00.000+00:00".to_string(),
                keep_item: false,
                group_id: None,
                group_label: None,
                group_total_platinum: None,
                group_item_count: None,
                allocation_total_platinum: None,
                group_sort_order: None,
                allocation_mode: None,
            },
            StoredTradeLogRecord {
                id: "buy-neuro".to_string(),
                item_name: "Wisp Prime Neuroptics".to_string(),
                slug: "wisp_prime_neuroptics".to_string(),
                image_path: None,
                order_type: "buy".to_string(),
                source: "wfm".to_string(),
                platinum: 18,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T08:05:00.000+00:00".to_string(),
                updated_at: "2026-03-10T08:05:00.000+00:00".to_string(),
                keep_item: false,
                group_id: None,
                group_label: None,
                group_total_platinum: None,
                group_item_count: None,
                allocation_total_platinum: None,
                group_sort_order: None,
                allocation_mode: None,
            },
            StoredTradeLogRecord {
                id: "buy-systems".to_string(),
                item_name: "Wisp Prime Systems".to_string(),
                slug: "wisp_prime_systems".to_string(),
                image_path: None,
                order_type: "buy".to_string(),
                source: "wfm".to_string(),
                platinum: 22,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T08:10:00.000+00:00".to_string(),
                updated_at: "2026-03-10T08:10:00.000+00:00".to_string(),
                keep_item: false,
                group_id: None,
                group_label: None,
                group_total_platinum: None,
                group_item_count: None,
                allocation_total_platinum: None,
                group_sort_order: None,
                allocation_mode: None,
            },
            StoredTradeLogRecord {
                id: "sell-set".to_string(),
                item_name: "Wisp Prime Set".to_string(),
                slug: "wisp_prime_set".to_string(),
                image_path: None,
                order_type: "sell".to_string(),
                source: "wfm".to_string(),
                platinum: 95,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T09:00:00.000+00:00".to_string(),
                updated_at: "2026-03-10T09:00:00.000+00:00".to_string(),
                keep_item: false,
                group_id: None,
                group_label: None,
                group_total_platinum: None,
                group_item_count: None,
                allocation_total_platinum: None,
                group_sort_order: None,
                allocation_mode: None,
            },
        ];

        let derived = derive_trade_log_entries_with_components(&records, |slug| {
            if slug == "wisp_prime_set" {
                vec![
                    TradeSetComponentRecord {
                        component_slug: "wisp_prime_chassis".to_string(),
                        quantity_in_set: 1,
                        fetched_at: "2026-03-10T07:00:00.000+00:00".to_string(),
                    },
                    TradeSetComponentRecord {
                        component_slug: "wisp_prime_neuroptics".to_string(),
                        quantity_in_set: 1,
                        fetched_at: "2026-03-10T07:00:00.000+00:00".to_string(),
                    },
                    TradeSetComponentRecord {
                        component_slug: "wisp_prime_systems".to_string(),
                        quantity_in_set: 1,
                        fetched_at: "2026-03-10T07:00:00.000+00:00".to_string(),
                    },
                ]
            } else {
                Vec::new()
            }
        });

        let sell_entry = derived
            .iter()
            .find(|entry| entry.id == "sell-set")
            .expect("sell entry");
        assert_eq!(sell_entry.profit, Some(35));
        assert!((sell_entry.margin.unwrap_or_default() - 36.8421052631579).abs() < 1e-9);

        for buy_id in ["buy-chassis", "buy-neuro", "buy-systems"] {
            let buy_entry = derived
                .iter()
                .find(|entry| entry.id == buy_id)
                .expect("buy entry");
            assert_eq!(buy_entry.status.as_deref(), Some("Sold As Set"));
        }
    }

    #[test]
    fn collapses_grouped_component_rows_into_exact_set_row() {
        let records = vec![
            StoredTradeLogRecord {
                id: "child-1".to_string(),
                item_name: "Wisp Prime Chassis Blueprint".to_string(),
                slug: "wisp_prime_chassis_blueprint".to_string(),
                image_path: None,
                order_type: "sell".to_string(),
                source: "alecaframe".to_string(),
                platinum: 23,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T09:00:00.000+00:00".to_string(),
                updated_at: "2026-03-10T09:00:00.000+00:00".to_string(),
                keep_item: false,
                group_id: Some("group-1".to_string()),
                group_label: Some("Multiple Item Trade".to_string()),
                group_total_platinum: Some(68),
                group_item_count: Some(4),
                allocation_total_platinum: Some(23),
                group_sort_order: Some(0),
                allocation_mode: None,
            },
            StoredTradeLogRecord {
                id: "child-2".to_string(),
                item_name: "Wisp Prime Neuroptics Blueprint".to_string(),
                slug: "wisp_prime_neuroptics_blueprint".to_string(),
                image_path: None,
                order_type: "sell".to_string(),
                source: "alecaframe".to_string(),
                platinum: 15,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T09:00:00.000+00:00".to_string(),
                updated_at: "2026-03-10T09:00:00.000+00:00".to_string(),
                keep_item: false,
                group_id: Some("group-1".to_string()),
                group_label: Some("Multiple Item Trade".to_string()),
                group_total_platinum: Some(68),
                group_item_count: Some(4),
                allocation_total_platinum: Some(15),
                group_sort_order: Some(1),
                allocation_mode: None,
            },
            StoredTradeLogRecord {
                id: "child-3".to_string(),
                item_name: "Wisp Prime Systems Blueprint".to_string(),
                slug: "wisp_prime_systems_blueprint".to_string(),
                image_path: None,
                order_type: "sell".to_string(),
                source: "alecaframe".to_string(),
                platinum: 15,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T09:00:00.000+00:00".to_string(),
                updated_at: "2026-03-10T09:00:00.000+00:00".to_string(),
                keep_item: false,
                group_id: Some("group-1".to_string()),
                group_label: Some("Multiple Item Trade".to_string()),
                group_total_platinum: Some(68),
                group_item_count: Some(4),
                allocation_total_platinum: Some(15),
                group_sort_order: Some(2),
                allocation_mode: None,
            },
            StoredTradeLogRecord {
                id: "child-4".to_string(),
                item_name: "Wisp Prime Blueprint".to_string(),
                slug: "wisp_prime_blueprint".to_string(),
                image_path: None,
                order_type: "sell".to_string(),
                source: "alecaframe".to_string(),
                platinum: 15,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T09:00:00.000+00:00".to_string(),
                updated_at: "2026-03-10T09:00:00.000+00:00".to_string(),
                keep_item: true,
                group_id: Some("group-1".to_string()),
                group_label: Some("Multiple Item Trade".to_string()),
                group_total_platinum: Some(68),
                group_item_count: Some(4),
                allocation_total_platinum: Some(15),
                group_sort_order: Some(3),
                allocation_mode: None,
            },
        ];

        let (collapsed, changed) = collapse_grouped_trade_sets(
            &records,
            &[(
                TradeSetRootRecord {
                    slug: "wisp_prime_set".to_string(),
                    name: "Wisp Prime Set".to_string(),
                    image_path: None,
                },
                vec![
                    TradeSetComponentRecord {
                        component_slug: "wisp_prime_blueprint".to_string(),
                        quantity_in_set: 1,
                        fetched_at: "2026-03-10T07:00:00.000+00:00".to_string(),
                    },
                    TradeSetComponentRecord {
                        component_slug: "wisp_prime_chassis_blueprint".to_string(),
                        quantity_in_set: 1,
                        fetched_at: "2026-03-10T07:00:00.000+00:00".to_string(),
                    },
                    TradeSetComponentRecord {
                        component_slug: "wisp_prime_neuroptics_blueprint".to_string(),
                        quantity_in_set: 1,
                        fetched_at: "2026-03-10T07:00:00.000+00:00".to_string(),
                    },
                    TradeSetComponentRecord {
                        component_slug: "wisp_prime_systems_blueprint".to_string(),
                        quantity_in_set: 1,
                        fetched_at: "2026-03-10T07:00:00.000+00:00".to_string(),
                    },
                ],
            )],
            &no_listings,
        );

        assert!(changed);
        assert_eq!(collapsed.len(), 1);
        assert_eq!(collapsed[0].slug, "wisp_prime_set");
        assert_eq!(collapsed[0].item_name, "Wisp Prime Set");
        assert_eq!(collapsed[0].quantity, 1);
        assert_eq!(collapsed[0].allocation_total_platinum, Some(68));
        assert!(collapsed[0].group_id.is_none());
        assert!(collapsed[0].keep_item);
    }

    // Shared fixtures for the cross-source dedup tests below.
    /// No listings at all — the split then falls back to dividing what was paid.
    fn no_listings(_slug: &str, _rank: Option<i64>) -> Option<i64> {
        None
    }

    fn duo_set_definition() -> Vec<(TradeSetRootRecord, Vec<TradeSetComponentRecord>)> {
        vec![(
            TradeSetRootRecord {
                slug: "bronco_prime_set".to_string(),
                name: "Bronco Prime Set".to_string(),
                image_path: None,
            },
            vec![
                TradeSetComponentRecord {
                    component_slug: "bronco_prime_barrel".to_string(),
                    quantity_in_set: 1,
                    fetched_at: "2026-03-10T07:00:00.000+00:00".to_string(),
                },
                TradeSetComponentRecord {
                    component_slug: "bronco_prime_blueprint".to_string(),
                    quantity_in_set: 1,
                    fetched_at: "2026-03-10T07:00:00.000+00:00".to_string(),
                },
            ],
        )]
    }

    fn stored_record(
        id: &str,
        slug: &str,
        source: &str,
        group_id: Option<&str>,
        closed_at: &str,
    ) -> StoredTradeLogRecord {
        StoredTradeLogRecord {
            id: id.to_string(),
            item_name: slug.to_string(),
            slug: slug.to_string(),
            image_path: None,
            order_type: "sell".to_string(),
            source: source.to_string(),
            platinum: 4,
            quantity: 1,
            rank: None,
            closed_at: closed_at.to_string(),
            updated_at: closed_at.to_string(),
            keep_item: false,
            group_id: group_id.map(|value| value.to_string()),
            group_label: group_id.map(|_| "Multiple Item Trade".to_string()),
            group_total_platinum: group_id.map(|_| 7),
            group_item_count: group_id.map(|_| 2),
            allocation_total_platinum: Some(4),
            group_sort_order: group_id.map(|_| 0),
            allocation_mode: None,
        }
    }

    /// The scenario this exists for: a set the user has listed at 60p, traded alongside two
    /// unrelated items for 70p total. An even split would price the set at ~23p and hand the
    /// two extras ~23p each — all three wrong. The listing is a stated price, so it is used.
    #[test]
    fn a_listed_set_takes_its_listed_price_and_the_extras_share_the_rest() {
        let mut barrel = stored_record("r1", "bronco_prime_barrel", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let mut blueprint = stored_record("r2", "bronco_prime_blueprint", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let mut extra_a = stored_record("r3", "forma", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let mut extra_b = stored_record("r4", "orokin_cell", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        for record in [&mut barrel, &mut blueprint, &mut extra_a, &mut extra_b] {
            record.group_total_platinum = Some(70);
            record.group_item_count = Some(4);
        }

        let listed = |slug: &str, _rank: Option<i64>| {
            (slug == "bronco_prime_set").then_some(60)
        };
        let records = vec![barrel, blueprint, extra_a, extra_b];
        let (collapsed, _) = collapse_grouped_trade_sets(&records, &duo_set_definition(), &listed);

        let set_row = collapsed.iter().find(|r| r.slug == "bronco_prime_set").expect("set row");
        let a = collapsed.iter().find(|r| r.slug == "forma").expect("forma row");
        let b = collapsed.iter().find(|r| r.slug == "orokin_cell").expect("orokin cell row");

        assert_eq!(set_row.allocation_total_platinum, Some(60), "the set is worth what it was listed at");
        assert_eq!(a.allocation_total_platinum, Some(5), "the remaining 10p splits between the two extras");
        assert_eq!(b.allocation_total_platinum, Some(5));
        // Still reconciles exactly, or the allocation editor refuses the group.
        assert_eq!(
            set_row.allocation_total_platinum.unwrap()
                + a.allocation_total_platinum.unwrap()
                + b.allocation_total_platinum.unwrap(),
            70,
        );
    }

    /// A leftover the user has listed is priced from that listing too, not just the set.
    #[test]
    fn a_listed_leftover_item_uses_its_own_listing_price() {
        let mut barrel = stored_record("r1", "bronco_prime_barrel", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let mut blueprint = stored_record("r2", "bronco_prime_blueprint", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let mut extra = stored_record("r3", "forma", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        for record in [&mut barrel, &mut blueprint, &mut extra] {
            record.group_total_platinum = Some(70);
            record.group_item_count = Some(3);
        }

        let listed = |slug: &str, _rank: Option<i64>| match slug {
            "forma" => Some(25),
            _ => None,
        };
        let records = vec![barrel, blueprint, extra];
        let (collapsed, _) = collapse_grouped_trade_sets(&records, &duo_set_definition(), &listed);

        let set_row = collapsed.iter().find(|r| r.slug == "bronco_prime_set").expect("set row");
        let extra_row = collapsed.iter().find(|r| r.slug == "forma").expect("forma row");

        assert_eq!(extra_row.allocation_total_platinum, Some(25));
        assert_eq!(set_row.allocation_total_platinum, Some(45), "the set takes what is left");
    }

    /// If the listed prices come to more than was actually paid, they do not describe this
    /// trade. Using them anyway would hand the unlisted rows a negative value.
    #[test]
    fn listings_that_exceed_what_was_paid_are_ignored() {
        let mut barrel = stored_record("r1", "bronco_prime_barrel", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let mut blueprint = stored_record("r2", "bronco_prime_blueprint", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let mut extra = stored_record("r3", "forma", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        for record in [&mut barrel, &mut blueprint, &mut extra] {
            record.group_total_platinum = Some(20);
            record.group_item_count = Some(3);
            record.allocation_total_platinum = Some(7);
        }

        // Listed at 60 but the whole trade was 20 — a heavy discount, not a 60p set.
        let listed = |slug: &str, _rank: Option<i64>| (slug == "bronco_prime_set").then_some(60);
        let records = vec![barrel, blueprint, extra];
        let (collapsed, _) = collapse_grouped_trade_sets(&records, &duo_set_definition(), &listed);

        let set_row = collapsed.iter().find(|r| r.slug == "bronco_prime_set").expect("set row");
        let extra_row = collapsed.iter().find(|r| r.slug == "forma").expect("forma row");

        assert!(set_row.allocation_total_platinum.unwrap() >= 0);
        assert_eq!(
            set_row.allocation_total_platinum.unwrap() + extra_row.allocation_total_platinum.unwrap(),
            20,
            "the fallback still reconciles to what was paid",
        );
    }

    /// The universal form of the Parallax bug: a set whose components the catalog could not
    /// resolve never collapses, so its parts reach the notifier separately — and each fired its
    /// own notification. Grouping by trade makes "one trade, one notification" hold whether or
    /// not the collapse found anything.
    #[test]
    fn rows_of_one_trade_are_notified_once_even_when_the_set_never_collapsed() {
        let a = build_portfolio_entry_from_stored_record(&stored_record(
            "r1", "parallax_barrel", "eelog", Some("g1"), "2026-03-10T09:00:00Z",
        ));
        let b = build_portfolio_entry_from_stored_record(&stored_record(
            "r2", "parallax_blueprint", "eelog", Some("g1"), "2026-03-10T09:00:00Z",
        ));
        let unrelated = build_portfolio_entry_from_stored_record(&stored_record(
            "r3", "forma", "eelog", None, "2026-03-10T09:05:00Z",
        ));

        let groups = group_entries_by_trade(&[a, b, unrelated]);

        assert_eq!(groups.len(), 2, "two trades, not three rows");
        assert_eq!(groups[0].len(), 2, "the grouped parts stay together");
        assert_eq!(groups[1].len(), 1, "an ungrouped row is its own trade");
    }

    /// The Parallax report: one sale of a set produced four notifications — one per part — and
    /// then a fifth for the set, while the listing for the *set* went untouched because
    /// settlement was looking for a listing under each part's slug.
    ///
    /// Reconciliation collapses the parts into one row; everything downstream has to work from
    /// that row, because that row is the trade.
    #[test]
    fn a_collapsed_set_is_represented_by_its_set_row_not_its_parts() {
        let barrel = stored_record("r1", "bronco_prime_barrel", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let blueprint = stored_record("r2", "bronco_prime_blueprint", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let new_entries: Vec<PortfolioTradeLogEntry> = [&barrel, &blueprint]
            .iter()
            .map(|record| build_portfolio_entry_from_stored_record(record))
            .collect();

        // What the log holds after collapsing: the set, and none of its parts.
        let set_row = build_portfolio_entry_from_stored_record(&stored_record(
            "af-set-g1",
            "bronco_prime_set",
            "eelog",
            None,
            "2026-03-10T09:00:00Z",
        ));

        let represented = entries_representing_batch(&[set_row], &new_entries);

        assert_eq!(represented.len(), 1, "one trade, one row — not one per part");
        assert_eq!(represented[0].slug, "bronco_prime_set");
    }

    /// A set traded alongside extras: the set row plus the extras, and still no loose parts.
    #[test]
    fn a_batch_keeps_rows_that_were_never_collapsed() {
        let barrel = stored_record("r1", "bronco_prime_barrel", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let extra = stored_record("r3", "forma", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let new_entries: Vec<PortfolioTradeLogEntry> = [&barrel, &extra]
            .iter()
            .map(|record| build_portfolio_entry_from_stored_record(record))
            .collect();

        let reconciled = vec![
            build_portfolio_entry_from_stored_record(&stored_record(
                "af-set-g1", "bronco_prime_set", "eelog", None, "2026-03-10T09:00:00Z",
            )),
            build_portfolio_entry_from_stored_record(&extra),
        ];

        let represented = entries_representing_batch(&reconciled, &new_entries);
        let slugs: Vec<&str> = represented.iter().map(|e| e.slug.as_str()).collect();

        assert_eq!(slugs, vec!["bronco_prime_set", "forma"]);
    }

    /// Nothing collapsed — an ordinary single-item trade must pass straight through rather than
    /// being filtered away to nothing.
    #[test]
    fn an_uncollapsed_batch_passes_through_unchanged() {
        let row = stored_record("r1", "wisp_prime_chassis", "eelog", None, "2026-03-10T09:00:00Z");
        let new_entries = vec![build_portfolio_entry_from_stored_record(&row)];

        let represented = entries_representing_batch(&new_entries, &new_entries);

        assert_eq!(represented.len(), 1);
        assert_eq!(represented[0].slug, "wisp_prime_chassis");
    }

    /// A set traded *together with* other items. The exact matcher required the group to be
    /// precisely one set, so this recorded three loose parts and no set at all — losing the
    /// "sold as set" status and its cost basis.
    #[test]
    fn a_set_traded_alongside_extras_is_still_detected() {
        let mut barrel = stored_record("r1", "bronco_prime_barrel", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let mut blueprint = stored_record("r2", "bronco_prime_blueprint", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let mut extra = stored_record("r3", "forma", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        // 70p for the trade: the set's two parts plus one unrelated item.
        for record in [&mut barrel, &mut blueprint, &mut extra] {
            record.group_total_platinum = Some(70);
            record.group_item_count = Some(3);
            record.allocation_total_platinum = Some(30);
            record.platinum = 30;
        }
        extra.allocation_total_platinum = Some(10);
        extra.platinum = 10;

        let records = vec![barrel, blueprint, extra];
        let (collapsed, changed) = collapse_grouped_trade_sets(&records, &duo_set_definition(), &no_listings);

        assert!(changed);
        let set_row = collapsed
            .iter()
            .find(|record| record.slug == "bronco_prime_set")
            .expect("the set inside the group must be detected");
        let leftover = collapsed
            .iter()
            .find(|record| record.slug == "forma")
            .expect("the unrelated item must survive as its own row");

        assert_eq!(set_row.quantity, 1);
        assert_eq!(leftover.quantity, 1);
        // The parts must still add back up to what was actually paid.
        assert_eq!(
            set_row.allocation_total_platinum.unwrap_or_default()
                + leftover.allocation_total_platinum.unwrap_or_default(),
            70,
        );
        assert_eq!(leftover.allocation_total_platinum, Some(10), "the extra keeps its own share");
        assert_eq!(set_row.allocation_total_platinum, Some(60), "the set takes the rest");
    }

    /// Only whole sets collapse. Two of three parts is not a set, and pretending otherwise
    /// would invent a sale that never happened.
    #[test]
    fn an_incomplete_set_is_left_as_loose_parts() {
        let barrel = stored_record("r1", "bronco_prime_barrel", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let unrelated = stored_record("r2", "forma", "eelog", Some("g1"), "2026-03-10T09:00:00Z");

        let records = vec![barrel, unrelated];
        let (collapsed, _) = collapse_grouped_trade_sets(&records, &duo_set_definition(), &no_listings);

        assert!(
            !collapsed.iter().any(|record| record.slug == "bronco_prime_set"),
            "a missing component means there is no set",
        );
        assert_eq!(collapsed.len(), 2);
    }

    /// Two full sets' worth of parts in one trade collapse to a quantity of two, not one.
    #[test]
    fn multiple_whole_sets_in_one_group_collapse_together() {
        let mut barrel = stored_record("r1", "bronco_prime_barrel", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        let mut blueprint = stored_record("r2", "bronco_prime_blueprint", "eelog", Some("g1"), "2026-03-10T09:00:00Z");
        barrel.quantity = 2;
        blueprint.quantity = 2;
        barrel.group_total_platinum = Some(120);
        blueprint.group_total_platinum = Some(120);

        let records = vec![barrel, blueprint];
        let (collapsed, _) = collapse_grouped_trade_sets(&records, &duo_set_definition(), &no_listings);

        let set_row = collapsed
            .iter()
            .find(|record| record.slug == "bronco_prime_set")
            .expect("a set row");
        assert_eq!(set_row.quantity, 2);
        assert_eq!(set_row.allocation_total_platinum, Some(120));
    }

    #[test]
    fn an_already_persisted_collapsed_set_is_not_collapsed_a_second_time() {
        // The real double-display: a group was collapsed and its `af-set-{group_id}` row
        // persisted, but the component rows it was built from stay in the cache. On the next
        // load both are present, and collapsing again produced a SECOND set row alongside the
        // stored one — the user saw the set twice (or, while the components were unresolvable,
        // the raw "Multiple Item Trade" beside the set).
        let mut persisted_set = stored_record(
            "af-set-g1",
            "bronco_prime_set",
            "alecaframe",
            None,
            "2026-03-10T09:05:00.000+00:00",
        );
        persisted_set.item_name = "Bronco Prime Set".to_string();
        let records = vec![
            persisted_set,
            stored_record("af-1", "bronco_prime_barrel", "alecaframe", Some("g1"), "2026-03-10T09:05:00.000+00:00"),
            stored_record("af-2", "bronco_prime_blueprint", "alecaframe", Some("g1"), "2026-03-10T09:05:00.000+00:00"),
        ];

        let (collapsed, _changed) = collapse_grouped_trade_sets(&records, &duo_set_definition(), &no_listings);
        assert_eq!(
            collapsed.iter().filter(|r| r.slug == "bronco_prime_set").count(),
            1,
            "the persisted collapsed row must not be duplicated by re-collapsing its group"
        );
        assert!(collapsed.iter().any(|r| r.id == "af-set-g1"));
        // The raw component rows must not leak through either.
        assert!(!collapsed.iter().any(|r| r.group_id.is_some()));
    }

    #[test]
    fn cross_source_set_sale_is_deduped_across_a_minutes_gap() {
        // WFM logged the set sale at 09:00; AlecaFrame reports the same in-game trade as two loose
        // components at 09:05 — five minutes later. The collapsed set must be recognised as the
        // same sale and dropped, which the old 60s window failed to do.
        let records = vec![
            stored_record("wfm-set", "bronco_prime_set", "wfm", None, "2026-03-10T09:00:00.000+00:00"),
            stored_record("af-1", "bronco_prime_barrel", "alecaframe", Some("g1"), "2026-03-10T09:05:00.000+00:00"),
            stored_record("af-2", "bronco_prime_blueprint", "alecaframe", Some("g1"), "2026-03-10T09:05:00.000+00:00"),
        ];
        let (collapsed, changed) = collapse_grouped_trade_sets(&records, &duo_set_definition(), &no_listings);
        assert!(changed);
        // Only the pre-existing WFM set row survives — the AlecaFrame collapse is deduped away.
        let set_rows = collapsed.iter().filter(|r| r.slug == "bronco_prime_set").count();
        assert_eq!(set_rows, 1, "expected exactly one set row after cross-source dedup");
        assert!(collapsed.iter().any(|r| r.id == "wfm-set"));
    }

    /// One logged set sale stands for one collapsed group, not two: two set sales minutes apart
    /// that only AlecaFrame saw in full must not both vanish into WFM's one record.
    #[test]
    fn one_logged_set_sale_absorbs_one_collapsed_group_only() {
        let records = vec![
            stored_record("wfm-set", "bronco_prime_set", "wfm", None, "2026-03-10T09:01:00.000+00:00"),
            stored_record("af-1", "bronco_prime_barrel", "alecaframe", Some("g1"), "2026-03-10T09:00:00.000+00:00"),
            stored_record("af-2", "bronco_prime_blueprint", "alecaframe", Some("g1"), "2026-03-10T09:00:00.000+00:00"),
            stored_record("af-3", "bronco_prime_barrel", "alecaframe", Some("g2"), "2026-03-10T09:03:00.000+00:00"),
            stored_record("af-4", "bronco_prime_blueprint", "alecaframe", Some("g2"), "2026-03-10T09:03:00.000+00:00"),
        ];
        let (collapsed, _) = collapse_grouped_trade_sets(&records, &duo_set_definition(), &no_listings);
        let set_rows: Vec<_> = collapsed.iter().filter(|r| r.slug == "bronco_prime_set").map(|r| r.id.as_str()).collect();
        assert_eq!(set_rows.len(), 2, "two sales, two set rows: {set_rows:?}");
        assert!(set_rows.contains(&"wfm-set"));
    }

    /// Warframe.Market keeps one record for an order closed bit by bit. Real case, 2026-12-11: a
    /// purchase at 19:02 was added to the 12:45 order, so two AlecaFrame trades competed for the
    /// one record at 19:03 and the second showed up twice.
    #[test]
    fn an_order_closed_bit_by_bit_stands_for_each_of_its_trades() {
        let mut merged = stored_record("wfm-merged", "bronco_prime_set", "wfm", None, "2026-12-11T12:45:52+00:00");
        merged.quantity = 3;
        merged.updated_at = "2026-12-11T19:02:04+00:00".to_string();
        let parts = |group: &str, at: &str| {
            vec![
                stored_record(&format!("{group}-a"), "bronco_prime_barrel", "alecaframe", Some(group), at),
                stored_record(&format!("{group}-b"), "bronco_prime_blueprint", "alecaframe", Some(group), at),
            ]
        };
        let mut records = vec![
            merged.clone(),
            stored_record("wfm-last", "bronco_prime_set", "wfm", None, "2026-12-11T19:03:23+00:00"),
        ];
        records.extend(parts("g1", "2026-12-11T19:01:50Z"));
        records.extend(parts("g2", "2026-12-11T19:03:04Z"));
        let (collapsed, _) = collapse_grouped_trade_sets(&records, &duo_set_definition(), &no_listings);
        assert_eq!(collapsed.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["wfm-merged", "wfm-last"]);

        // It stands for three trades at most: a fourth is a trade of its own.
        let mut records = vec![merged.clone()];
        for (index, at) in ["12:45:40", "15:00:00", "19:01:50", "19:02:30"].iter().enumerate() {
            records.extend(parts(&format!("g{index}"), &format!("2026-12-11T{at}Z")));
        }
        let (collapsed, _) = collapse_grouped_trade_sets(&records, &duo_set_definition(), &no_listings);
        assert_eq!(collapsed.len(), 2);

        // Single items follow the same rule on the way in.
        let order = build_portfolio_entry_from_stored_record(&merged);
        let mut trades: Vec<_> = ["12:45:40", "15:00:00", "19:01:50", "19:02:30"]
            .iter()
            .enumerate()
            .map(|(index, at)| {
                let mut entry = log_entry(&format!("ee-{index}"), "bronco_prime_set", "eelog", &format!("2026-12-11T{at}Z"));
                entry.order_type = order.order_type.clone();
                entry
            })
            .collect();
        assert_eq!(append_unique_trade_entries(&[order.clone()], &trades).len(), 2);
        trades.truncate(3);
        assert_eq!(append_unique_trade_entries(&[order], &trades).len(), 1);
    }

    /// Items traded along with a set are not part of it: they stay when the set turns out to be
    /// logged already, and they stay on every later pass over the log.
    #[test]
    fn items_traded_along_with_a_set_are_never_lost() {
        let group = vec![
            stored_record("af-1", "bronco_prime_barrel", "alecaframe", Some("g1"), "2026-03-10T09:01:00Z"),
            stored_record("af-2", "bronco_prime_blueprint", "alecaframe", Some("g1"), "2026-03-10T09:01:00Z"),
            stored_record("af-3", "forma", "alecaframe", Some("g1"), "2026-03-10T09:01:00Z"),
        ];
        let ids = |records: &[StoredTradeLogRecord]| records.iter().map(|r| r.id.clone()).collect::<Vec<_>>();

        let mut logged = vec![stored_record("wfm-set", "bronco_prime_set", "wfm", None, "2026-03-10T09:00:00Z")];
        logged.extend(group.clone());
        let (first, _) = collapse_grouped_trade_sets(&logged, &duo_set_definition(), &no_listings);
        assert_eq!(ids(&first), ["wfm-set", "af-3"]);

        let (first, _) = collapse_grouped_trade_sets(&group, &duo_set_definition(), &no_listings);
        let (second, changed) = collapse_grouped_trade_sets(&first, &duo_set_definition(), &no_listings);
        assert_eq!(ids(&first), ["af-3", "af-set-g1"]);
        assert_eq!(ids(&second), ids(&first));
        assert!(!changed, "a settled log is not rewritten on every read");
    }

    /// AlecaFrame lists two copies at different ranks as two entries; the game log has one row.
    #[test]
    fn one_trade_split_into_different_rows_is_one_trade() {
        let mut game = log_entry("ee-1", "arcane_bellicose", "eelog", "2026-12-19T10:00:00Z");
        game.quantity = 5;
        let split = |id: &str, quantity: i64| {
            let mut entry = log_entry(id, "arcane_bellicose", "alecaframe", "2026-12-19T10:00:04Z");
            entry.group_id = Some("g1".to_string());
            entry.quantity = quantity;
            entry
        };
        assert_eq!(append_unique_trade_entries(&[game.clone()], &[split("a", 1), split("b", 4)]).len(), 1);
        assert_eq!(append_unique_trade_entries(&[game], &[split("a", 1), split("b", 1)]).len(), 3);
    }

    /// Rows logged before the app could read a name repair themselves, each with its own answer.
    #[test]
    fn unresolved_rows_are_repaired_one_by_one() {
        let connection = Connection::open_in_memory().unwrap();
        crate::item_catalog_v2::write_test_catalog(
            &connection,
            &[
                ("sensate_shot", "Sensate Shot", "/Lotus/Upgrades/Mods/Sets/SensateShotMod"),
                ("kullervo_prime_neuroptics_blueprint", "Kullervo Prime Neuroptics Blueprint", "/Lotus/Types/Recipes/WarframeRecipes/KullervoPrimeHelmetBlueprint"),
            ],
        );
        let unresolved = |id: &str, name: &str| {
            let mut record = stored_record(id, "", "eelog", None, "2026-12-18T21:30:43Z");
            record.item_name = name.to_string();
            record
        };
        let repaired = super::reresolve_records(
            vec![
                unresolved("1", "Sensate Shot (UNCOMMON RANK 0)"),
                unresolved("2", "KullervoPrimeHelmetComponent"),
                unresolved("3", "Hexa-toxitin"),
            ],
            &connection,
        );
        let seen: Vec<_> = repaired.iter().map(|r| (r.item_name.as_str(), r.slug.as_str(), r.rank)).collect();
        assert_eq!(seen, [
            ("Sensate Shot", "sensate_shot", Some(0)),
            ("Kullervo Prime Neuroptics Blueprint", "kullervo_prime_neuroptics_blueprint", None),
            ("Hexa-toxitin", "", None),
        ]);
    }

    /// A group the set collapse folded away as another source's sale is reported as already
    /// logged, not as added.
    #[test]
    fn a_group_collapsed_away_does_not_count_as_added() {
        let mut part = log_entry("af-1", "bronco_prime_barrel", "alecaframe", "2026-03-10T09:00:00.000+00:00");
        part.group_id = Some("g1".to_string());
        let single = log_entry("af-9", "trumna_prime_receiver", "alecaframe", "2026-03-10T10:00:00.000+00:00");
        let mut collapsed = log_entry("af-set-g2", "bronco_prime_set", "alecaframe", "2026-03-10T11:00:00.000+00:00");
        collapsed.group_id = None;
        let mut other_part = part.clone();
        other_part.id = "af-5".to_string();
        other_part.group_id = Some("g2".to_string());

        // g1 vanished (deduped as WFM's set sale); af-9 kept; g2 survives as its set row.
        let reconciled = vec![single.clone(), collapsed];
        assert_eq!(super::count_surviving_trades(&reconciled, &[part, single, other_part]), 2);
    }

    fn log_entry(id: &str, name: &str, source: &str, closed_at: &str) -> PortfolioTradeLogEntry {
        PortfolioTradeLogEntry {
            id: id.to_string(),
            item_name: name.to_string(),
            slug: name.to_string(),
            image_path: None,
            order_type: "buy".to_string(),
            source: source.to_string(),
            platinum: 7,
            quantity: 1,
            rank: None,
            closed_at: closed_at.to_string(),
            updated_at: closed_at.to_string(),
            profit: None,
            margin: None,
            status: None,
            keep_item: false,
            group_id: None,
            group_label: None,
            group_total_platinum: None,
            group_item_count: None,
            allocation_total_platinum: None,
            group_sort_order: None,
            allocation_mode: None,
            cost_basis_confidence: None,
            cost_basis_label: None,
            matched_cost: None,
            matched_quantity: None,
            matched_buy_count: 0,
            matched_buy_rows: Vec::new(),
            set_component_rows: Vec::new(),
            profit_formula: None,
            duplicate_risk: false,
        }
    }

    const IMPORTER: &str = "tester";

    /// A trade log holding `existing`, then `imported` saved and collapsed on top, as
    /// `apply_detected_trade_entries` leaves it before it marks anything.
    fn log_after_import(
        existing: &[PortfolioTradeLogEntry],
        imported: &[PortfolioTradeLogEntry],
    ) -> Connection {
        let mut connection = Connection::open_in_memory().expect("in-memory trades cache");
        initialize_trades_cache_schema(&connection).expect("schema");
        let combined = [existing, imported].concat();
        save_trade_log_rows_inner(&mut connection, IMPORTER, &combined).expect("save");
        let records = load_stored_trade_log_records_inner(&connection, IMPORTER).expect("load");
        let (collapsed, _) =
            collapse_grouped_trade_sets(&records, &duo_set_definition(), &no_listings);
        let rows: Vec<_> = collapsed.iter().map(build_portfolio_entry_from_stored_record).collect();
        replace_trade_log_rows_inner(&mut connection, IMPORTER, &rows).expect("replace");
        connection
    }

    fn duo_components(set_slug: &str) -> Vec<TradeSetComponentRecord> {
        duo_set_definition()
            .into_iter()
            .find(|(root, _)| root.slug == set_slug)
            .map(|(_, components)| components)
            .unwrap_or_default()
    }

    /// Every row's status and matched cost, by id.
    fn ledger(connection: &Connection) -> std::collections::BTreeMap<String, (Option<String>, Option<i64>)> {
        let records = load_stored_trade_log_records_inner(connection, IMPORTER).expect("load");
        derive_trade_log_entries_with_components(&records, duo_components)
            .into_iter()
            .map(|entry| (entry.id, (entry.status, entry.matched_cost)))
            .collect()
    }

    fn trade(id: &str, slug: &str, order_type: &str, quantity: i64, hour: u8) -> PortfolioTradeLogEntry {
        let mut entry = log_entry(id, slug, "alecaframe", &format!("2026-03-10T{hour:02}:00:00.000+00:00"));
        entry.order_type = order_type.to_string();
        entry.quantity = quantity;
        entry
    }

    #[test]
    fn an_import_keeps_only_the_purchases_it_added_that_are_still_open() {
        let existing = vec![
            trade("old-open", "forma", "buy", 1, 1),
            trade("old-sale", "flipped_mod", "sell", 1, 20),
        ];
        let imported = vec![
            trade("open", "kept_mod", "buy", 2, 2),
            // Sold by a sale that was already in the log.
            trade("flipped", "flipped_mod", "buy", 1, 3),
            trade("partial", "stack_arcane", "buy", 6, 4),
            trade("stack-sale", "stack_arcane", "sell", 2, 5),
            // Bought apart, sold together.
            trade("barrel", "bronco_prime_barrel", "buy", 1, 6),
            trade("blueprint", "bronco_prime_blueprint", "buy", 1, 7),
            trade("set-sale", "bronco_prime_set", "sell", 1, 8),
            // A third barrel the set sale did not need.
            trade("spare-barrel", "bronco_prime_barrel", "buy", 1, 9),
            trade("unmatched-sale", "other_mod", "sell", 1, 10),
        ];
        let mut connection = log_after_import(&existing, &imported);
        let before = ledger(&connection);
        let status = |id: &str| before[id].0.clone().unwrap_or_default();
        // What an import with the option off leaves behind.
        assert_eq!(status("open"), "Open");
        assert_eq!(status("spare-barrel"), "Open");
        assert_eq!(status("flipped"), "Flip");
        assert_eq!(status("partial"), "Partial");
        assert_eq!(status("barrel"), "Sold As Set");
        assert_eq!(status("blueprint"), "Sold As Set");

        let marked =
            super::mark_open_purchases_kept(&mut connection, IMPORTER, &imported, duo_components)
                .expect("mark");

        assert_eq!(marked, 2);
        let after = ledger(&connection);
        for (id, row) in &before {
            if ["open", "spare-barrel"].contains(&id.as_str()) {
                assert_eq!(after[id].0.as_deref(), Some("Kept"), "{id}");
            } else {
                // Includes every sale's matched cost: no match moved to another row.
                assert_eq!(&after[id], row, "{id}");
            }
        }
        assert_eq!(after["old-open"].0.as_deref(), Some("Open"));
    }

    #[test]
    fn a_bought_set_is_kept_as_its_collapsed_row() {
        let part = |id: &str, slug: &str, group: &str, hour: u8| {
            let mut entry = trade(id, slug, "buy", 1, hour);
            entry.group_id = Some(group.to_string());
            entry.group_total_platinum = Some(14);
            entry.group_item_count = Some(2);
            entry.allocation_total_platinum = Some(7);
            entry
        };
        // g1 was sold on as a set, g2 was not.
        let imported = vec![
            part("a1", "bronco_prime_barrel", "g1", 1),
            part("a2", "bronco_prime_blueprint", "g1", 1),
            part("b1", "bronco_prime_barrel", "g2", 3),
            part("b2", "bronco_prime_blueprint", "g2", 3),
            trade("set-sale", "bronco_prime_set", "sell", 1, 2),
        ];
        let mut connection = log_after_import(&[], &imported);

        let marked =
            super::mark_open_purchases_kept(&mut connection, IMPORTER, &imported, duo_components)
                .expect("mark");

        assert_eq!(marked, 1);
        let after = ledger(&connection);
        assert_eq!(after.len(), 3, "both groups are single set rows");
        assert_eq!(after["af-set-g1"].0.as_deref(), Some("Flip"));
        assert_eq!(after["af-set-g2"].0.as_deref(), Some("Kept"));
    }

    #[test]
    fn an_imported_trade_that_did_not_reach_the_log_is_not_kept() {
        let existing = vec![trade("logged", "kept_mod", "buy", 1, 1)];
        let mut connection = log_after_import(&existing, &[]);
        let dropped = vec![trade("dropped", "kept_mod", "buy", 1, 1)];

        let marked =
            super::mark_open_purchases_kept(&mut connection, IMPORTER, &dropped, duo_components)
                .expect("mark");

        assert_eq!(marked, 0);
        assert_eq!(ledger(&connection)["logged"].0.as_deref(), Some("Open"));
    }

    #[test]
    fn the_watchlist_hears_of_purchases_made_this_session_only() {
        let session = parse_timestamp("2026-12-12T10:00:00.000+00:00").unwrap();
        let mut bought = log_entry("b-1", "wisp_prime_systems", "alecaframe", "2026-12-12T10:05:00.000+00:00");
        bought.quantity = 2;
        bought.rank = Some(0);
        let mut sale = log_entry("s-1", "wisp_prime_chassis", "alecaframe", "2026-12-12T10:06:00.000+00:00");
        sale.order_type = "sell".to_string();
        let before = log_entry("b-0", "wisp_prime_neuroptics", "alecaframe", "2026-12-12T09:59:00.000+00:00");
        let mut unnamed = log_entry("b-2", "", "alecaframe", "2026-12-12T10:07:00.000+00:00");
        unnamed.slug = "  ".to_string();
        let entries = vec![bought, sale, before, unnamed];

        assert_eq!(
            watchlist_bought_items(&entries, Some(&session)),
            vec![WatchlistBoughtItem {
                slug: "wisp_prime_systems".to_string(),
                rank: Some(0),
                quantity: 2,
                unit_price: 7,
            }]
        );
        // An import has no session start: its rows are history the watchlist already lived through.
        assert!(watchlist_bought_items(&entries, None).is_empty());
    }

    /// One physical trade seen by both sources usually arrives in a SINGLE sync, so the two
    /// records are compared against a log that contains neither of them yet. Dedupe therefore has
    /// to consider entries accepted earlier in the same batch, not just already-stored rows —
    /// without that, every cross-source pair produced two log rows.
    #[test]
    fn a_batch_containing_both_sources_of_one_trade_is_deduped() {
        let incoming = vec![
            log_entry("af-1", "Larkspur Prime Barrel", "alecaframe", "2026-07-29T10:49:40.000+00:00"),
            log_entry("wfm-1", "Larkspur Prime Barrel", "wfm", "2026-07-29T10:50:02.000+00:00"),
        ];

        let combined = append_unique_trade_entries(&[], &incoming);

        assert_eq!(
            combined.len(),
            1,
            "one physical trade must yield one row, got {:?}",
            combined.iter().map(|e| &e.id).collect::<Vec<_>>()
        );
        assert_eq!(combined[0].id, "af-1", "the first record seen should win");
    }

    #[test]
    fn a_batch_still_keeps_genuinely_different_trades() {
        // Guard against over-merging: different items, and the same item far enough apart to be a
        // real repeat purchase, must both survive.
        let incoming = vec![
            log_entry("a", "Trumna Prime Receiver", "alecaframe", "2026-07-29T11:56:35.000+00:00"),
            log_entry("b", "Sybaris Prime Barrel", "wfm", "2026-07-29T11:57:05.000+00:00"),
            log_entry("c", "Trumna Prime Receiver", "alecaframe", "2026-07-29T13:30:00.000+00:00"),
        ];

        let combined = append_unique_trade_entries(&[], &incoming);
        assert_eq!(combined.len(), 3, "distinct trades must not be merged");
    }

    #[test]
    fn cross_source_window_is_wide_and_same_source_never_fuzzy_matches() {
        let existing = vec![log_entry("af", "bronco_prime_barrel", "alecaframe", "2026-03-10T09:00:00.000+00:00")];

        // A WFM record of the same sale five minutes later is the same trade...
        let wfm = log_entry("wfm", "bronco_prime_barrel", "wfm", "2026-03-10T09:05:00.000+00:00");
        assert_eq!(append_unique_trade_entries(&existing, &[wfm]).len(), 1);
        // ...but a second AlecaFrame sale, even seconds later, is a genuine repeat.
        let again = log_entry("af-2", "bronco_prime_barrel", "alecaframe", "2026-03-10T09:00:20.000+00:00");
        assert_eq!(append_unique_trade_entries(&existing, &[again]).len(), 2);
        // Past the window, another source's record is another trade.
        let late = log_entry("wfm-late", "bronco_prime_barrel", "wfm", "2026-03-10T09:05:01.000+00:00");
        assert_eq!(append_unique_trade_entries(&existing, &[late]).len(), 2);
    }

    /// EE.log is the only live source, so two EE.log rows must never fuzzy-match: the row id
    /// (which carries the trade key) is the idempotency guard. Left broader, a player who
    /// traded the same item twice inside a minute lost the second trade.
    #[test]
    fn two_ee_log_rows_never_fuzzy_match_each_other() {
        let eelog = crate::ee_log_shadow::TRADE_SOURCE_EELOG;
        let existing = vec![log_entry("ee-a-sell-0", "bronco_prime_barrel", eelog, "2026-03-10T09:00:00.000+00:00")];
        // Same item, same quantity, seconds apart — the exact shape that used to be swallowed.
        let second = log_entry("ee-b-sell-0", "bronco_prime_barrel", eelog, "2026-03-10T09:00:20.000+00:00");
        assert_eq!(append_unique_trade_entries(&existing, &[second]).len(), 2);
        // A WFM row for the same sale still dedupes across sources.
        let wfm = log_entry("wfm", "bronco_prime_barrel", "wfm", "2026-03-10T09:00:20.000+00:00");
        assert_eq!(append_unique_trade_entries(&existing, &[wfm]).len(), 1);
    }

    /// The regression: a detected group carries an exact `allocation_total_platinum` so its
    /// parts reconcile under rounding, and that alone used to be read as "the user priced
    /// this" — which switched off the "needs pricing" prompt for every EE.log group and
    /// labelled an automatic split as manual in the log.
    #[test]
    fn a_detected_group_with_an_exact_share_is_still_an_automatic_split() {
        let record = stored_record(
            "ee-k-sell-0",
            "bronco_prime_barrel",
            crate::ee_log_shadow::TRADE_SOURCE_EELOG,
            Some("ee-k"),
            "2026-03-10T09:00:00.000+00:00",
        );
        assert!(
            record.allocation_total_platinum.is_some(),
            "precondition: the converter stamps an exact share",
        );
        assert_eq!(build_trade_allocation_mode(&record), Some("auto".to_string()));
    }

    #[test]
    fn a_row_the_user_priced_reads_as_manual() {
        let mut record = stored_record(
            "ee-k-sell-0",
            "bronco_prime_barrel",
            crate::ee_log_shadow::TRADE_SOURCE_EELOG,
            Some("ee-k"),
            "2026-03-10T09:00:00.000+00:00",
        );
        record.allocation_mode = Some("manual".to_string());
        assert_eq!(build_trade_allocation_mode(&record), Some("manual".to_string()));
    }

    /// A row outside a group has no split to describe, manual or otherwise.
    #[test]
    fn an_ungrouped_row_has_no_allocation_mode() {
        let record = stored_record(
            "ee-k-sell-0",
            "bronco_prime_barrel",
            crate::ee_log_shadow::TRADE_SOURCE_EELOG,
            None,
            "2026-03-10T09:00:00.000+00:00",
        );
        assert_eq!(build_trade_allocation_mode(&record), None);
    }

    /// An unrecognised stored value is an automatic split, not a manual one — the failure
    /// direction that shows the prompt rather than hiding it.
    #[test]
    fn an_unknown_stored_allocation_mode_falls_back_to_auto() {
        let mut record = stored_record(
            "ee-k-sell-0",
            "bronco_prime_barrel",
            crate::ee_log_shadow::TRADE_SOURCE_EELOG,
            Some("ee-k"),
            "2026-03-10T09:00:00.000+00:00",
        );
        record.allocation_mode = Some("something-else".to_string());
        assert_eq!(build_trade_allocation_mode(&record), Some("auto".to_string()));
    }

    #[test]
    fn two_same_source_set_sales_are_not_merged() {
        // A prior AlecaFrame set sale and a new AlecaFrame set sale of the same set are two real
        // trades — the same-source guard must keep both rather than deduping one away.
        let records = vec![
            stored_record("af-old-set", "bronco_prime_set", "alecaframe", None, "2026-03-10T09:00:00.000+00:00"),
            stored_record("af-1", "bronco_prime_barrel", "alecaframe", Some("g1"), "2026-03-10T09:03:00.000+00:00"),
            stored_record("af-2", "bronco_prime_blueprint", "alecaframe", Some("g1"), "2026-03-10T09:03:00.000+00:00"),
        ];
        let (collapsed, _changed) = collapse_grouped_trade_sets(&records, &duo_set_definition(), &no_listings);
        let set_rows = collapsed.iter().filter(|r| r.slug == "bronco_prime_set").count();
        assert_eq!(set_rows, 2, "same-source set sales must not be merged");
    }

    fn rank_lot(
        id: &str,
        order_type: &str,
        quantity: i64,
        platinum: i64,
        rank: Option<i64>,
        closed_at: &str,
        source: &str,
    ) -> StoredTradeLogRecord {
        StoredTradeLogRecord {
            id: id.to_string(),
            item_name: "Arcane Energize".to_string(),
            slug: "arcane_energize".to_string(),
            image_path: None,
            order_type: order_type.to_string(),
            source: source.to_string(),
            platinum,
            quantity,
            rank,
            closed_at: closed_at.to_string(),
            updated_at: closed_at.to_string(),
            keep_item: false,
            group_id: None,
            group_label: None,
            group_total_platinum: None,
            group_item_count: None,
            allocation_total_platinum: None,
            group_sort_order: None,
            allocation_mode: None,
        }
    }

    fn buy_status_for(records: &[StoredTradeLogRecord], buy_id: &str) -> Option<String> {
        derive_trade_ledger_with_components(records, |_| Vec::new())
            .entries
            .iter()
            .find(|entry| entry.id == buy_id && entry.order_type == "buy")
            .and_then(|entry| entry.status.clone())
    }

    #[test]
    fn an_unranked_buy_matches_a_rank_zero_sell_across_trade_sources() {
        // WFM omits `rank` for non-rankable items while AlecaFrame sends 0 for the same item.
        // Treating those as different variants left every cross-source flip permanently open.
        let wfm_buy_af_sell = vec![
            rank_lot("b", "buy", 1, 100, None, "2026-03-10T08:00:00.000+00:00", "wfm"),
            rank_lot("s", "sell", 1, 130, Some(0), "2026-03-10T09:00:00.000+00:00", "alecaframe"),
        ];
        assert_eq!(buy_status_for(&wfm_buy_af_sell, "b").as_deref(), Some("Flip"));

        let af_buy_wfm_sell = vec![
            rank_lot("b", "buy", 1, 100, Some(0), "2026-03-10T08:00:00.000+00:00", "alecaframe"),
            rank_lot("s", "sell", 1, 130, None, "2026-03-10T09:00:00.000+00:00", "wfm"),
        ];
        assert_eq!(buy_status_for(&af_buy_wfm_sell, "b").as_deref(), Some("Flip"));
    }

    #[test]
    fn a_ranked_up_arcane_still_closes_the_lot_it_was_bought_as() {
        // Bought unranked, levelled to 5, sold. Exact-rank matching alone would never close it.
        let records = vec![
            rank_lot("b", "buy", 1, 100, Some(0), "2026-03-10T08:00:00.000+00:00", "wfm"),
            rank_lot("s", "sell", 1, 400, Some(5), "2026-03-10T09:00:00.000+00:00", "wfm"),
        ];
        assert_eq!(buy_status_for(&records, "b").as_deref(), Some("Flip"));

        let ledger = derive_trade_ledger_with_components(&records, |_| Vec::new());
        let sell = ledger.entries.iter().find(|entry| entry.id == "s").unwrap();
        // Cost basis stays what was actually paid, so the levelling gain lands in profit.
        assert_eq!(sell.matched_cost, Some(100));
        assert_eq!(sell.profit, Some(300));
    }

    #[test]
    fn an_exact_rank_lot_is_consumed_before_falling_back_to_another_rank() {
        // Both lots can cover the rank-5 sale; the matching variant must win regardless of the
        // FIFO ordering that would otherwise take the older rank-0 lot first.
        let records = vec![
            rank_lot("b-rank0", "buy", 1, 40, Some(0), "2026-03-10T08:00:00.000+00:00", "wfm"),
            rank_lot("b-rank5", "buy", 1, 300, Some(5), "2026-03-10T08:30:00.000+00:00", "wfm"),
            rank_lot("s", "sell", 1, 400, Some(5), "2026-03-10T09:00:00.000+00:00", "wfm"),
        ];
        assert_eq!(buy_status_for(&records, "b-rank5").as_deref(), Some("Flip"));
        assert_eq!(buy_status_for(&records, "b-rank0").as_deref(), Some("Open"));

        let ledger = derive_trade_ledger_with_components(&records, |_| Vec::new());
        let sell = ledger.entries.iter().find(|entry| entry.id == "s").unwrap();
        assert_eq!(sell.matched_cost, Some(300), "must use the rank-5 cost basis");
    }

    #[test]
    fn the_cross_rank_fallback_only_covers_what_exact_rank_lots_could_not() {
        // One rank-5 lot and one rank-0 lot against a x2 rank-5 sale: the exact lot is consumed
        // first, and the fallback covers only the single remaining unit.
        let records = vec![
            rank_lot("b-rank0", "buy", 1, 40, Some(0), "2026-03-10T08:00:00.000+00:00", "wfm"),
            rank_lot("b-rank5", "buy", 1, 300, Some(5), "2026-03-10T08:30:00.000+00:00", "wfm"),
            rank_lot("s", "sell", 2, 800, Some(5), "2026-03-10T09:00:00.000+00:00", "wfm"),
        ];
        assert_eq!(buy_status_for(&records, "b-rank5").as_deref(), Some("Flip"));
        assert_eq!(buy_status_for(&records, "b-rank0").as_deref(), Some("Flip"));

        let ledger = derive_trade_ledger_with_components(&records, |_| Vec::new());
        let sell = ledger.entries.iter().find(|entry| entry.id == "s").unwrap();
        assert_eq!(sell.matched_quantity, Some(2));
        assert_eq!(sell.matched_cost, Some(340));
    }

    fn buy_entry_for<'a>(
        ledger: &'a DerivedTradeLedger,
        buy_id: &str,
    ) -> &'a PortfolioTradeLogEntry {
        ledger
            .entries
            .iter()
            .find(|entry| entry.id == buy_id && entry.order_type == "buy")
            .expect("buy row missing from ledger")
    }

    #[test]
    fn a_partly_sold_stack_reads_partial_rather_than_open() {
        // Six arcanes bought in one trade, three sold. Before this the row was identical to one
        // where nothing had sold, so a half-flipped stack looked untouched.
        let mut records = vec![rank_lot(
            "buy",
            "buy",
            6,
            100,
            Some(0),
            "2026-03-10T08:00:00.000+00:00",
            "wfm",
        )];
        for index in 0..3 {
            records.push(rank_lot(
                &format!("sell{index}"),
                "sell",
                1,
                130,
                Some(0),
                &format!("2026-03-10T09:0{index}:00.000+00:00"),
                "wfm",
            ));
        }

        let ledger = derive_trade_ledger_with_components(&records, |_| Vec::new());
        let buy = buy_entry_for(&ledger, "buy");
        assert_eq!(buy.status.as_deref(), Some("Partial"));
        // Drives the "3/6" readout beside the badge.
        assert_eq!(buy.matched_quantity, Some(3));
    }

    #[test]
    fn selling_the_whole_stack_one_at_a_time_still_closes_it() {
        let mut records = vec![rank_lot(
            "buy",
            "buy",
            6,
            100,
            Some(0),
            "2026-03-10T08:00:00.000+00:00",
            "wfm",
        )];
        for index in 0..6 {
            records.push(rank_lot(
                &format!("sell{index}"),
                "sell",
                1,
                130,
                Some(0),
                &format!("2026-03-10T09:0{index}:00.000+00:00"),
                "wfm",
            ));
        }

        let ledger = derive_trade_ledger_with_components(&records, |_| Vec::new());
        let buy = buy_entry_for(&ledger, "buy");
        assert_eq!(buy.status.as_deref(), Some("Flip"));
        assert_eq!(buy.matched_quantity, Some(6));
    }

    #[test]
    fn an_untouched_stack_stays_open_with_nothing_sold() {
        let records = vec![rank_lot(
            "buy",
            "buy",
            6,
            100,
            Some(0),
            "2026-03-10T08:00:00.000+00:00",
            "wfm",
        )];

        let ledger = derive_trade_ledger_with_components(&records, |_| Vec::new());
        let buy = buy_entry_for(&ledger, "buy");
        assert_eq!(buy.status.as_deref(), Some("Open"));
        assert_eq!(buy.matched_quantity, Some(0));
    }

    #[test]
    fn a_single_quantity_buy_never_reports_partial() {
        // Guards the overwhelmingly common case: quantity 1 can only ever be Open or Flip.
        let unsold = vec![rank_lot("buy", "buy", 1, 100, Some(0), "2026-03-10T08:00:00.000+00:00", "wfm")];
        let ledger = derive_trade_ledger_with_components(&unsold, |_| Vec::new());
        assert_eq!(buy_entry_for(&ledger, "buy").status.as_deref(), Some("Open"));

        let sold = vec![
            rank_lot("buy", "buy", 1, 100, Some(0), "2026-03-10T08:00:00.000+00:00", "wfm"),
            rank_lot("sell", "sell", 1, 130, Some(0), "2026-03-10T09:00:00.000+00:00", "wfm"),
        ];
        let ledger = derive_trade_ledger_with_components(&sold, |_| Vec::new());
        assert_eq!(buy_entry_for(&ledger, "buy").status.as_deref(), Some("Flip"));
    }

    #[test]
    fn computes_margin_for_partial_sold_as_set_cost_basis() {
        let records = vec![
            StoredTradeLogRecord {
                id: "buy-chassis".to_string(),
                item_name: "Wisp Prime Chassis".to_string(),
                slug: "wisp_prime_chassis".to_string(),
                image_path: None,
                order_type: "buy".to_string(),
                source: "wfm".to_string(),
                platinum: 25,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T08:00:00.000+00:00".to_string(),
                updated_at: "2026-03-10T08:00:00.000+00:00".to_string(),
                keep_item: false,
                group_id: None,
                group_label: None,
                group_total_platinum: None,
                group_item_count: None,
                allocation_total_platinum: None,
                group_sort_order: None,
                allocation_mode: None,
            },
            StoredTradeLogRecord {
                id: "sell-set".to_string(),
                item_name: "Wisp Prime Set".to_string(),
                slug: "wisp_prime_set".to_string(),
                image_path: None,
                order_type: "sell".to_string(),
                source: "wfm".to_string(),
                platinum: 100,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T09:00:00.000+00:00".to_string(),
                updated_at: "2026-03-10T09:00:00.000+00:00".to_string(),
                keep_item: false,
                group_id: None,
                group_label: None,
                group_total_platinum: None,
                group_item_count: None,
                allocation_total_platinum: None,
                group_sort_order: None,
                allocation_mode: None,
            },
        ];

        let derived = derive_trade_log_entries_with_components(&records, |slug| {
            if slug == "wisp_prime_set" {
                vec![
                    TradeSetComponentRecord {
                        component_slug: "wisp_prime_chassis".to_string(),
                        quantity_in_set: 1,
                        fetched_at: "2026-03-10T07:00:00.000+00:00".to_string(),
                    },
                    TradeSetComponentRecord {
                        component_slug: "wisp_prime_systems".to_string(),
                        quantity_in_set: 1,
                        fetched_at: "2026-03-10T07:00:00.000+00:00".to_string(),
                    },
                ]
            } else {
                Vec::new()
            }
        });

        let sell_entry = derived
            .iter()
            .find(|entry| entry.id == "sell-set")
            .expect("sell entry");
        assert_eq!(sell_entry.profit, Some(75));
        assert_eq!(sell_entry.margin, Some(75.0));

        let buy_entry = derived
            .iter()
            .find(|entry| entry.id == "buy-chassis")
            .expect("buy entry");
        assert_eq!(buy_entry.status.as_deref(), Some("Sold As Set"));
    }

    #[test]
    fn computes_portfolio_coverage_with_partial_credit() {
        let cost_basis_coverage = compute_cost_basis_coverage(100, 40, 20);
        let current_value_coverage = compute_current_value_coverage(80, 20);

        assert!((cost_basis_coverage - 50.0).abs() < f64::EPSILON);
        assert!((current_value_coverage - 25.0).abs() < f64::EPSILON);
        assert_eq!(compute_cost_basis_coverage(0, 0, 0), 100.0);
        assert_eq!(compute_current_value_coverage(0, 0), 100.0);
    }

    #[test]
    fn classifies_sell_cost_basis_confidence_correctly() {
        assert_eq!(
            build_cost_basis_confidence("sell", 1, 0, 0),
            (Some("none".to_string()), Some("No Cost Basis".to_string()))
        );
        assert_eq!(
            build_cost_basis_confidence("sell", 2, 1, 25),
            (
                Some("partial".to_string()),
                Some("Partial Cost Basis".to_string())
            )
        );
        assert_eq!(
            build_cost_basis_confidence("sell", 2, 2, 50),
            (
                Some("full".to_string()),
                Some("Full Cost Basis".to_string())
            )
        );
        assert_eq!(build_cost_basis_confidence("buy", 1, 1, 10), (None, None));
    }

    #[test]
    fn trade_notification_fingerprint_is_source_agnostic() {
        let fingerprint = build_trade_notification_fingerprint(
            "sell",
            68,
            "2026-03-10T09:00:45Z",
            &[DiscordTradeNotificationItem {
                item_name: "Wisp Prime Set".to_string(),
                quantity: 1,
                rank: None,
                image_path: None,
            }],
        );
        let same_trade_fingerprint = build_trade_notification_fingerprint(
            "sell",
            68,
            "2026-03-10T09:00:10Z",
            &[DiscordTradeNotificationItem {
                item_name: "wisp prime set".to_string(),
                quantity: 1,
                rank: None,
                image_path: None,
            }],
        );

        assert_eq!(fingerprint, same_trade_fingerprint);
    }

    #[test]
    fn owned_component_sync_key_is_source_agnostic() {
        let base_record = StoredTradeLogRecord {
            id: "wfm-trade-1".to_string(),
            item_name: "Wisp Prime Set".to_string(),
            slug: "wisp_prime_set".to_string(),
            image_path: None,
            order_type: "sell".to_string(),
            source: "wfm".to_string(),
            platinum: 68,
            quantity: 1,
            rank: None,
            closed_at: "2026-03-10T09:00:10Z".to_string(),
            updated_at: "2026-03-10T09:00:10Z".to_string(),
            keep_item: false,
            group_id: None,
            group_label: None,
            group_total_platinum: None,
            group_item_count: None,
            allocation_total_platinum: None,
            group_sort_order: None,
            allocation_mode: None,
        };

        let mut other_record = base_record.clone();
        other_record.id = "af-trade-1".to_string();
        other_record.source = "alecaframe".to_string();
        other_record.closed_at = "2026-03-10T09:00:40Z".to_string();
        other_record.updated_at = "2026-03-10T09:00:40Z".to_string();

        let left = build_trade_owned_sync_key(&base_record);
        let right = build_trade_owned_sync_key(&other_record);

        assert_eq!(left, right);
    }

    #[test]
    fn force_resync_retains_keep_overrides() {
        let mut connection = Connection::open_in_memory().expect("in-memory trades cache");
        initialize_trades_cache_schema(&connection).expect("schema");

        let username = "qtpyth";
        let initial_entries = vec![PortfolioTradeLogEntry {
            id: "trade-1".to_string(),
            item_name: "Wisp Prime Chassis Blueprint".to_string(),
            slug: "wisp_prime_chassis_blueprint".to_string(),
            image_path: None,
            order_type: "buy".to_string(),
            source: "wfm".to_string(),
            platinum: 20,
            quantity: 1,
            rank: None,
            closed_at: "2026-03-10T09:00:00Z".to_string(),
            updated_at: "2026-03-10T09:00:00Z".to_string(),
            profit: None,
            margin: None,
            status: None,
            keep_item: false,
            group_id: None,
            group_label: None,
            group_total_platinum: None,
            group_item_count: None,
            allocation_total_platinum: None,
            group_sort_order: None,
            allocation_mode: None,
            cost_basis_confidence: None,
            cost_basis_label: None,
            matched_cost: None,
            matched_quantity: None,
            matched_buy_count: 0,
            matched_buy_rows: Vec::new(),
            set_component_rows: Vec::new(),
            profit_formula: None,
            duplicate_risk: false,
        }];

        save_trade_log_rows_inner(&mut connection, username, &initial_entries)
            .expect("save initial trade log");
        connection
            .execute(
                "
                INSERT INTO portfolio_trade_log_overrides (username, order_id, keep_item)
                VALUES (?1, ?2, ?3)
                ",
                params![username, "trade-1", 1],
            )
            .expect("seed keep override");
        connection
            .execute(
                "
                INSERT INTO portfolio_trade_log_overrides (username, order_id, keep_item)
                VALUES (?1, ?2, ?3)
                ",
                params![username, "trade-2", 1],
            )
            .expect("seed stale override");

        let refreshed_entries = vec![
            PortfolioTradeLogEntry {
                id: "trade-1".to_string(),
                item_name: "Wisp Prime Chassis Blueprint".to_string(),
                slug: "wisp_prime_chassis_blueprint".to_string(),
                image_path: None,
                order_type: "buy".to_string(),
                source: "wfm".to_string(),
                platinum: 20,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T09:00:00Z".to_string(),
                updated_at: "2026-03-10T09:00:00Z".to_string(),
                profit: None,
                margin: None,
                status: None,
                keep_item: false,
                group_id: None,
                group_label: None,
                group_total_platinum: None,
                group_item_count: None,
                allocation_total_platinum: None,
                group_sort_order: None,
                allocation_mode: None,
                cost_basis_confidence: None,
                cost_basis_label: None,
                matched_cost: None,
                matched_quantity: None,
                matched_buy_count: 0,
                matched_buy_rows: Vec::new(),
                set_component_rows: Vec::new(),
                profit_formula: None,
                duplicate_risk: false,
            },
            PortfolioTradeLogEntry {
                id: "trade-3".to_string(),
                item_name: "Wisp Prime Neuroptics Blueprint".to_string(),
                slug: "wisp_prime_neuroptics_blueprint".to_string(),
                image_path: None,
                order_type: "buy".to_string(),
                source: "wfm".to_string(),
                platinum: 25,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T10:00:00Z".to_string(),
                updated_at: "2026-03-10T10:00:00Z".to_string(),
                profit: None,
                margin: None,
                status: None,
                keep_item: false,
                group_id: None,
                group_label: None,
                group_total_platinum: None,
                group_item_count: None,
                allocation_total_platinum: None,
                group_sort_order: None,
                allocation_mode: None,
                cost_basis_confidence: None,
                cost_basis_label: None,
                matched_cost: None,
                matched_quantity: None,
                matched_buy_count: 0,
                matched_buy_rows: Vec::new(),
                set_component_rows: Vec::new(),
                profit_formula: None,
                duplicate_risk: false,
            },
        ];

        replace_trade_log_rows_inner(&mut connection, username, &refreshed_entries)
            .expect("replace trade log rows");
        // The real force-resync path runs reconcile after replace, which prunes overrides
        // for orders no longer in the cache. `replace_trade_log_rows_inner` intentionally
        // defers that pruning (so collapsed Set-entry overrides aren't dropped), so mirror
        // the reconcile step here.
        prune_stale_trade_log_overrides_inner(&connection, username)
            .expect("prune stale overrides");

        let records = load_stored_trade_log_records_inner(&connection, username)
            .expect("load refreshed trade log");
        let trade_1 = records
            .iter()
            .find(|record| record.id == "trade-1")
            .expect("trade-1");
        assert!(trade_1.keep_item);
        assert!(records.iter().any(|record| record.id == "trade-3"));

        let override_count: i64 = connection
            .query_row(
                "
                SELECT COUNT(*)
                FROM portfolio_trade_log_overrides
                WHERE username = ?1 AND order_id = ?2
                ",
                params![username, "trade-2"],
                |row| row.get(0),
            )
            .expect("override lookup");
        assert_eq!(override_count, 0);
    }

    #[test]
    fn append_unique_trade_entries_skips_duplicates() {
        let existing = vec![PortfolioTradeLogEntry {
            id: "trade-1".to_string(),
            item_name: "Wisp Prime Set".to_string(),
            slug: "wisp_prime_set".to_string(),
            image_path: None,
            order_type: "sell".to_string(),
            source: "wfm".to_string(),
            platinum: 68,
            quantity: 1,
            rank: None,
            closed_at: "2026-03-10T09:00:20Z".to_string(),
            updated_at: "2026-03-10T09:00:20Z".to_string(),
            profit: None,
            margin: None,
            status: None,
            keep_item: false,
            group_id: None,
            group_label: None,
            group_total_platinum: None,
            group_item_count: None,
            allocation_total_platinum: None,
            group_sort_order: None,
            allocation_mode: None,
            cost_basis_confidence: None,
            cost_basis_label: None,
            matched_cost: None,
            matched_quantity: None,
            matched_buy_count: 0,
            matched_buy_rows: Vec::new(),
            set_component_rows: Vec::new(),
            profit_formula: None,
            duplicate_risk: false,
        }];

        let incoming = vec![
            PortfolioTradeLogEntry {
                id: "trade-2".to_string(),
                item_name: "Wisp Prime Set".to_string(),
                slug: "wisp_prime_set".to_string(),
                image_path: None,
                order_type: "sell".to_string(),
                source: "alecaframe".to_string(),
                platinum: 68,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T09:00:45Z".to_string(),
                updated_at: "2026-03-10T09:00:45Z".to_string(),
                profit: None,
                margin: None,
                status: None,
                keep_item: false,
                group_id: None,
                group_label: None,
                group_total_platinum: None,
                group_item_count: None,
                allocation_total_platinum: None,
                group_sort_order: None,
                allocation_mode: None,
                cost_basis_confidence: None,
                cost_basis_label: None,
                matched_cost: None,
                matched_quantity: None,
                matched_buy_count: 0,
                matched_buy_rows: Vec::new(),
                set_component_rows: Vec::new(),
                profit_formula: None,
                duplicate_risk: false,
            },
            PortfolioTradeLogEntry {
                id: "trade-3".to_string(),
                item_name: "Wisp Prime Chassis Blueprint".to_string(),
                slug: "wisp_prime_chassis_blueprint".to_string(),
                image_path: None,
                order_type: "sell".to_string(),
                source: "alecaframe".to_string(),
                platinum: 34,
                quantity: 1,
                rank: None,
                closed_at: "2026-03-10T09:02:00Z".to_string(),
                updated_at: "2026-03-10T09:02:00Z".to_string(),
                profit: None,
                margin: None,
                status: None,
                keep_item: false,
                group_id: None,
                group_label: None,
                group_total_platinum: None,
                group_item_count: None,
                allocation_total_platinum: None,
                group_sort_order: None,
                allocation_mode: None,
                cost_basis_confidence: None,
                cost_basis_label: None,
                matched_cost: None,
                matched_quantity: None,
                matched_buy_count: 0,
                matched_buy_rows: Vec::new(),
                set_component_rows: Vec::new(),
                profit_formula: None,
                duplicate_risk: false,
            },
        ];

        let combined = append_unique_trade_entries(&existing, &incoming);
        assert_eq!(combined.len(), 2);
        assert!(combined.iter().any(|entry| entry.id == "trade-1"));
        assert!(combined.iter().any(|entry| entry.id == "trade-3"));
    }

    #[test]
    fn importing_a_wfm_row_matching_a_local_trade_is_dropped() {
        let existing = vec![StoredTradeLogRecord {
            id: "af-trade-1".to_string(),
            item_name: "Wisp Prime Chassis Blueprint".to_string(),
            slug: "wisp_prime_chassis_blueprint".to_string(),
            image_path: None,
            order_type: "sell".to_string(),
            source: "alecaframe".to_string(),
            platinum: 34,
            quantity: 1,
            rank: None,
            closed_at: "2026-03-10T09:00:00Z".to_string(),
            updated_at: "2026-03-10T09:00:00Z".to_string(),
            keep_item: false,
            group_id: None,
            group_label: None,
            group_total_platinum: None,
            group_item_count: None,
            allocation_total_platinum: None,
            group_sort_order: None,
            allocation_mode: None,
        }];

        let fetched_entries = vec![PortfolioTradeLogEntry {
            id: "wfm-trade-1".to_string(),
            item_name: "Wisp Prime Chassis Blueprint".to_string(),
            slug: "wisp_prime_chassis_blueprint".to_string(),
            image_path: None,
            order_type: "sell".to_string(),
            source: "wfm".to_string(),
            platinum: 34,
            quantity: 1,
            rank: None,
            closed_at: "2026-03-10T09:00:30Z".to_string(),
            updated_at: "2026-03-10T09:00:30Z".to_string(),
            profit: None,
            margin: None,
            status: None,
            keep_item: false,
            group_id: None,
            group_label: None,
            group_total_platinum: None,
            group_item_count: None,
            allocation_total_platinum: None,
            group_sort_order: None,
            allocation_mode: None,
            cost_basis_confidence: None,
            cost_basis_label: None,
            matched_cost: None,
            matched_quantity: None,
            matched_buy_count: 0,
            matched_buy_rows: Vec::new(),
            set_component_rows: Vec::new(),
            profit_formula: None,
            duplicate_risk: false,
        }];

        let existing_entries = existing
            .iter()
            .map(build_portfolio_entry_from_stored_record)
            .collect::<Vec<_>>();
        let combined = append_unique_trade_entries(&existing_entries, &fetched_entries);

        // The WFM import describes the same physical sale the local source already recorded,
        // so nothing is added — the locally detected row wins because it is already stored.
        assert_eq!(combined.len(), 1);
        assert_eq!(combined[0].id, "af-trade-1");
    }

    /// Plan §7.1 rule 4: cross-source de-dup must not swallow genuine repeat sales. Two WFM
    /// trades of the same item minutes apart are two real trades and must both survive, or a
    /// manual import silently loses the user's money.
    #[test]
    fn importing_repeat_same_source_trades_keeps_both() {
        let wfm_row = |id: &str, closed_at: &str| StoredTradeLogRecord {
            id: id.to_string(),
            item_name: "Wisp Prime Chassis Blueprint".to_string(),
            slug: "wisp_prime_chassis_blueprint".to_string(),
            image_path: None,
            order_type: "sell".to_string(),
            source: "wfm".to_string(),
            platinum: 34,
            quantity: 1,
            rank: None,
            closed_at: closed_at.to_string(),
            updated_at: closed_at.to_string(),
            keep_item: false,
            group_id: None,
            group_label: None,
            group_total_platinum: None,
            group_item_count: None,
            allocation_total_platinum: None,
            group_sort_order: None,
            allocation_mode: None,
        };

        // Four minutes apart: outside the 60s same-source window, inside the 5min cross-source
        // one — so this only survives because both rows carry the same source.
        let first = build_portfolio_entry_from_stored_record(&wfm_row("wfm-1", "2026-03-10T09:00:00Z"));
        let second = build_portfolio_entry_from_stored_record(&wfm_row("wfm-2", "2026-03-10T09:04:00Z"));

        let combined = append_unique_trade_entries(&[first], &[second]);

        assert_eq!(combined.len(), 2);
        assert_eq!(combined[1].id, "wfm-2");
    }

    #[test]
    fn decide_trade_health_prefers_hold_when_listing_is_already_at_market() {
        let context = CachedTradeHealthContext {
            trend_direction: "Flat".to_string(),
            trend_summary: "Recent tracked floors are broadly stable.".to_string(),
            liquidity_score: Some(68.0),
            liquidity_label: "Tradable".to_string(),
            pressure_label: "Balanced".to_string(),
            exit_zone_low: Some(118.0),
            exit_zone_high: Some(140.0),
            daily_volume: Some(6.0),
            current_hour_volume_factor: None,
            undercut_velocity: None,
            confidence_level: "high".to_string(),
            confidence_label: "High confidence".to_string(),
            is_degraded: false,
        };

        let decision =
            decide_trade_health(120, Some(120), &[120, 120], 0, 0, 0, Some(&context), None, None, 2, 1);
        assert_eq!(decision.action_label, "Hold");
        assert_eq!(decision.outlook_label, "Sells reliably here");
        assert!(decision.score >= 70);
    }

    fn zone_context(zone_low: f64, zone_high: f64) -> CachedTradeHealthContext {
        CachedTradeHealthContext {
            trend_direction: "Flat".to_string(),
            trend_summary: "Stable.".to_string(),
            liquidity_score: Some(65.0),
            liquidity_label: "Tradable".to_string(),
            pressure_label: "Balanced".to_string(),
            exit_zone_low: Some(zone_low),
            exit_zone_high: Some(zone_high),
            daily_volume: Some(6.0),
            current_hour_volume_factor: None,
            undercut_velocity: None,
            confidence_level: "high".to_string(),
            confidence_label: "High confidence".to_string(),
            is_degraded: false,
        }
    }

    #[test]
    fn decide_trade_health_holds_through_a_lone_undercut() {
        // The user's case: ten listings at 60, us at 60, one troll drops to 57. Fair zone 55-65.
        // Health must HOLD (the undercut reverts), not tell us to chase it to 57.
        let context = zone_context(55.0, 65.0);
        let book = [57, 60, 60, 60, 60, 60, 60, 60, 60, 60];
        let decision =
            decide_trade_health(60, Some(57), &book, 1, 1, 0, Some(&context), None, None, 4, 1);
        assert_eq!(decision.action_label, "Hold");
        assert_eq!(decision.action_tone, "green");
        assert!(decision.recommended_price.is_none(), "must not recommend chasing the undercut");
    }

    #[test]
    fn decide_trade_health_reprices_on_a_real_downward_move() {
        // Three sellers genuinely at 55 and the fair zone has dropped to 50-56, but we're stuck at
        // 60. This is a real move — reprice to the actual market (55), not a hold.
        let context = zone_context(50.0, 56.0);
        let book = [55, 55, 55, 60];
        let decision =
            decide_trade_health(60, Some(55), &book, 3, 3, 0, Some(&context), None, None, 4, 1);
        assert_eq!(decision.action_label, "Reprice to market");
        assert_eq!(decision.recommended_price, Some(55));
    }

    #[test]
    fn decide_trade_health_trims_toward_the_cluster_not_the_troll() {
        // We're clearly above the real market (cluster 60) at 64, with one troll at 57. The trim
        // target must be the cluster (60), never the troll's 57.
        let context = zone_context(58.0, 66.0);
        let book = [57, 60, 60, 60, 60];
        let decision =
            decide_trade_health(64, Some(57), &book, 1, 1, 0, Some(&context), None, None, 4, 1);
        assert_eq!(decision.action_label, "Trim to compete");
        assert_eq!(decision.recommended_price, Some(60));
    }

    #[test]
    fn decide_trade_health_waits_when_live_floor_is_below_exit_zone() {
        let context = CachedTradeHealthContext {
            trend_direction: "Falling".to_string(),
            trend_summary: "Recent tracked floors are still slipping.".to_string(),
            liquidity_score: Some(60.0),
            liquidity_label: "Tradable".to_string(),
            pressure_label: "Exit Pressure".to_string(),
            exit_zone_low: Some(90.0),
            exit_zone_high: Some(110.0),
            daily_volume: Some(4.0),
            current_hour_volume_factor: None,
            undercut_velocity: None,
            confidence_level: "medium".to_string(),
            confidence_label: "Medium confidence".to_string(),
            is_degraded: false,
        };

        let decision = decide_trade_health(
            88, Some(82), &[82, 84, 86, 87], 3, 5, 1, Some(&context), None, None, 1, 1,
        );
        assert_eq!(decision.action_label, "Wait for normalization");
        assert_eq!(decision.action_tone, "amber");
    }

    #[test]
    fn decide_trade_health_holds_above_cost_instead_of_selling_at_a_loss() {
        let context = CachedTradeHealthContext {
            trend_direction: "Flat".to_string(),
            trend_summary: "Recent tracked floors are broadly stable.".to_string(),
            liquidity_score: Some(60.0),
            liquidity_label: "Tradable".to_string(),
            pressure_label: "Balanced".to_string(),
            exit_zone_low: None,
            exit_zone_high: None,
            daily_volume: Some(5.0),
            current_hour_volume_factor: None,
            undercut_velocity: None,
            confidence_level: "medium".to_string(),
            confidence_label: "Medium confidence".to_string(),
            is_degraded: false,
        };
        // Deep in the queue (would normally say "Reprice to market"), but market low (40) is
        // below our 50p cost basis and the market isn't falling → hold above cost.
        let decision = decide_trade_health(
            60, Some(40), &[40, 42, 44, 46, 48, 50, 52], 7, 12, 0, Some(&context), Some(50), None, 2, 1,
        );
        assert_eq!(decision.action_label, "Hold above cost");
        assert!(!decision.would_realize_loss);
    }

    #[test]
    fn decide_trade_health_still_reprices_at_a_loss_when_market_is_falling() {
        let context = CachedTradeHealthContext {
            trend_direction: "Falling".to_string(),
            trend_summary: "Recent tracked floors are still slipping.".to_string(),
            liquidity_score: Some(60.0),
            liquidity_label: "Tradable".to_string(),
            pressure_label: "Exit Pressure".to_string(),
            exit_zone_low: None,
            exit_zone_high: None,
            daily_volume: Some(5.0),
            current_hour_volume_factor: None,
            undercut_velocity: None,
            confidence_level: "medium".to_string(),
            confidence_label: "Medium confidence".to_string(),
            is_degraded: false,
        };
        let decision = decide_trade_health(
            60, Some(40), &[40, 42, 44, 46, 48, 50, 52], 7, 12, 0, Some(&context), Some(50), None, 2, 1,
        );
        assert_eq!(decision.action_label, "Reprice to market");
        assert!(decision.would_realize_loss);
    }

    #[test]
    fn decide_trade_health_flags_a_price_war_and_waits_it_out() {
        let context = CachedTradeHealthContext {
            trend_direction: "Flat".to_string(),
            trend_summary: "Stable.".to_string(),
            liquidity_score: Some(60.0),
            liquidity_label: "Tradable".to_string(),
            pressure_label: "Balanced".to_string(),
            exit_zone_low: None,
            exit_zone_high: None,
            daily_volume: Some(5.0),
            current_hour_volume_factor: None,
            undercut_velocity: Some(0.9), // fast race to the bottom
            confidence_level: "medium".to_string(),
            confidence_label: "Medium confidence".to_string(),
            is_degraded: false,
        };
        let decision = decide_trade_health(
            80, Some(70), &[70, 72, 74, 76], 4, 6, 0, Some(&context), None, None, 0, 1,
        );
        assert!(decision.is_price_war);
        assert_eq!(decision.action_label, "Wait out price war");
    }

    #[test]
    fn decide_trade_health_penalizes_zero_buy_demand() {
        let context = CachedTradeHealthContext {
            trend_direction: "Flat".to_string(),
            trend_summary: "Stable.".to_string(),
            liquidity_score: Some(60.0),
            liquidity_label: "Tradable".to_string(),
            pressure_label: "Balanced".to_string(),
            exit_zone_low: None,
            exit_zone_high: None,
            daily_volume: Some(5.0),
            current_hour_volume_factor: None,
            undercut_velocity: None,
            confidence_level: "medium".to_string(),
            confidence_label: "Medium confidence".to_string(),
            is_degraded: false,
        };
        let with_demand =
            decide_trade_health(60, Some(60), &[60, 60], 0, 0, 0, Some(&context), None, None, 10, 1);
        let no_demand =
            decide_trade_health(60, Some(60), &[60, 60], 0, 0, 0, Some(&context), None, None, 0, 1);
        assert!(with_demand.score > no_demand.score);
    }

    #[test]
    fn estimate_sell_hours_scales_with_queue_and_velocity() {
        // 5 units ahead + your own = 6 units, at 12/day → ~12 hours.
        let hours = estimate_sell_hours(5, Some(12.0)).unwrap();
        assert!((hours - 12.0).abs() < 0.5, "got {hours}");
        // No velocity data → no estimate rather than a nonsense huge number.
        assert!(estimate_sell_hours(5, None).is_none());
        assert!(estimate_sell_hours(5, Some(0.0)).is_none());
    }

    #[test]
    fn trade_session_reauth_detection_matches_expiry_signals() {
        assert!(should_attempt_trade_session_reauth(&anyhow!("request failed with status 401")));
        assert!(should_attempt_trade_session_reauth(&anyhow!("session expired")));
        assert!(!should_attempt_trade_session_reauth(&anyhow!(
            "failed to reach warframe market"
        )));
    }
}
