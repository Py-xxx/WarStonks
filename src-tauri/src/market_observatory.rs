use anyhow::{anyhow, Context, Result};
use reqwest::blocking::Client;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};
use time::format_description::well_known::Rfc3339;
use time::{Duration as TimeDuration, OffsetDateTime};

use crate::error_log::{log_feature_error_best_effort, log_feature_event_best_effort};
use crate::item_catalog_v2;
use crate::wfm_scheduler::{execute_coalesced_wfm_request, RequestPriority, WfmHttpResponse};

const MARKET_OBSERVATORY_DATABASE_FILE: &str = "market_observatory.sqlite";
const WFM_API_BASE_URL_V1: &str = "https://api.warframe.market/v1";
const WFM_API_BASE_URL_V2: &str = "https://api.warframe.market/v2";
const WFM_LANGUAGE_HEADER: &str = "en";
const WFM_PLATFORM_HEADER: &str = "pc";
const WFM_CROSSPLAY_HEADER: &str = "true";
// Descriptive, identifying User-Agent required by Warframe.Market's API rules (name/version/
// website, never browser-disguised). Format: `ProjectName/version (+url)`.
const WFM_USER_AGENT: &str =
    concat!("WarStonks/", env!("CARGO_PKG_VERSION"), " (+https://pyth.co.za)");
const TRACKING_SNAPSHOT_INTERVAL_MINUTES: i64 = 4;
/// Snapshots are kept at full rate this long, then thinned (`thin_old_snapshots`), never deleted.
const SNAPSHOT_RETENTION_DAYS: i64 = 30;
const SNAPSHOT_THIN_DAILY_AFTER_DAYS: i64 = 180;
const SET_COMPOSITION_CACHE_RETENTION_DAYS: i64 = 30;
const SCANNER_STATS_FRESHNESS_HOURS: i64 = 12;

/// How recently WFM statistics must have been fetched for an interactive market build to reuse
/// them instead of fetching again.
///
/// The live path used to call `fetch_and_cache_statistics` **unconditionally** — one rate-limited
/// Instant request on every build, including every flip of the Charts tab's range or bucket, and
/// every time you returned to an item you had just looked at. The scanner path had checked
/// freshness for years (`SCANNER_STATS_FRESHNESS_HOURS`); the interactive path never did.
///
/// Five minutes is deliberately far tighter than the scanner's twelve hours: this is the number a
/// trader sees. It is still safe because these are **closed-trade aggregates bucketed by hour** —
/// WFM cannot produce a new value inside the window. The live *snapshot and orders* call, which
/// is what actually carries current prices, stays unconditional.
///
/// The Refresh button bypasses this entirely; see the `force` flag.
const MARKET_STATS_FRESHNESS_MINUTES: i64 = 5;
const SCANNER_WFM_STATS_TIMEOUT_SECONDS: u64 = 5;
const SCANNER_ITEM_MAX_ATTEMPTS: usize = 3;
const SCANNER_ITEM_TOTAL_DEADLINE_SECONDS: u64 = 25;
// Number of items to prefetch statistics for ahead of the current scan position.
// Keeps up to SCANNER_PREFETCH_LOOKAHEAD + 1 concurrent HTTP slots occupied at once,
// fully saturating the 3-req/s rate window instead of leaving it half-idle.
// Maximum number of items processed concurrently by the scanner.  Each active
// item holds one Low-priority WFM scheduler ticket, so this bounds how many
// scanner threads are waiting on the rate-limited queue at any time.
const SCANNER_WINDOW_SIZE: usize = 3;
const WFM_DEFAULT_REQUEST_TIMEOUT_SECONDS: u64 = 20;
const ARBITRAGE_SCANNER_STALE_MINUTES: i64 = 2;
const ARBITRAGE_SCANNER_HEARTBEAT_SECONDS: u64 = 3;
// Bump whenever the entry/exit zone or pricing math changes so cached analytics
// recompute instead of serving values from the old formula. v6: recency/volume-weighted
// zone anchors + regime guard. v9: `warmup_points` for Market › Charts' indicators.
// v10 (3.1.1): chart series read `stats_history` (hourly beyond 48 h); zones unchanged.
const ANALYTICS_CACHE_VERSION: i64 = 10;
/// Version of the rules in `build_action_card`, stored on every `recommendation_outcomes` row so
/// the track record only grades suggestions the current rules made. 1 = zone, book and confidence
/// only. 2 = plus the risk, edge and liquidity vetoes (layout pass 2026-12, which folded the
/// frontend's trade posture into this one verdict).
const ACTION_RULE_VERSION: i64 = 2;
/// Liquidity below this caps the verdict at Wait; below `ACTION_FULL_LIQUIDITY`, at Hold. The
/// thresholds the retired frontend posture used for "Selective" and "Buy bias".
const ACTION_MIN_LIQUIDITY: f64 = 42.0;
const ACTION_FULL_LIQUIDITY: f64 = 60.0;

const VETO_RATIONALE_RISK: &str = "Manipulation risk is high, so the floor may not hold.";
const VETO_RATIONALE_NO_EDGE: &str = "No edge: the exit zone is not above the cheapest listing.";
const VETO_RATIONALE_THIN: &str = "Too little trading to sell reliably.";
const ARBITRAGE_SCANNER_KEY: &str = "arbitrage";
const ARBITRAGE_SCANNER_PROGRESS_EVENT: &str = "arbitrage-scanner-progress";
const RELIC_REFINEMENT_INTACT: &str = "intact";
const RELIC_REFINEMENT_EXCEPTIONAL: &str = "exceptional";
const RELIC_REFINEMENT_FLAWLESS: &str = "flawless";
const RELIC_REFINEMENT_RADIANT: &str = "radiant";
/// Maximum per-order quantity used for weight in the sell ladder percentile calculation.
/// Orders above this size (typically bot walls) get capped so one large listing
/// cannot dominate the weighted exit price.
const SELL_ORDER_WALL_QTY_CAP: i64 = 50;

fn build_support_error_message(summary: &str) -> String {
    format!("{summary} If it keeps happening, report it in Discord.")
}

fn log_market_error_and_build_message(
    app: &tauri::AppHandle,
    feature: &str,
    stage: &str,
    detail: &str,
    summary: &str,
    error: &anyhow::Error,
) -> String {
    log_feature_error_best_effort(app, feature, stage, detail, error);
    build_support_error_message(summary)
}

fn log_scanner_error_and_build_message(
    app: &tauri::AppHandle,
    stage: &str,
    detail: &str,
    summary: &str,
    error: &anyhow::Error,
) -> String {
    log_market_error_and_build_message(app, "scanner", stage, detail, summary, error)
}

fn scoped_wfm_coalesce_key(prefix: &str, priority: RequestPriority, slug: &str) -> String {
    let priority_scope = match priority {
        RequestPriority::Instant => "instant",
        RequestPriority::High => "high",
        RequestPriority::Medium => "medium",
        RequestPriority::Low => "low",
    };
    format!("{prefix}:{priority_scope}:{slug}")
}

fn scoped_wfm_orders_coalesce_key(
    priority: RequestPriority,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
) -> String {
    format!(
        "{}:{}:{}",
        scoped_wfm_coalesce_key("orders", priority, slug),
        variant_key,
        seller_mode
    )
}

#[derive(Debug, Clone)]
struct RelicCatalogEntry {
    item_key: String,
    slug: String,
    name: String,
    image_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MarketTrackingSource {
    Search,
    Watchlist,
    Analytics,
    TradeHealth,
}

impl MarketTrackingSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Watchlist => "watchlist",
            Self::Analytics => "analytics",
            Self::TradeHealth => "trade-health",
        }
    }

    fn from_str(value: &str) -> Option<Self> {
        match value {
            "search" => Some(Self::Search),
            "watchlist" => Some(Self::Watchlist),
            "analytics" => Some(Self::Analytics),
            "trade-health" => Some(Self::TradeHealth),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AnalyticsDomainKey {
    FortyEightHours,
    SevenDays,
    ThirtyDays,
    NinetyDays,
}

impl AnalyticsDomainKey {
    fn as_str(self) -> &'static str {
        match self {
            Self::FortyEightHours => "48h",
            Self::SevenDays => "7d",
            Self::ThirtyDays => "30d",
            Self::NinetyDays => "90d",
        }
    }

    fn lookback(self) -> TimeDuration {
        match self {
            Self::FortyEightHours => TimeDuration::hours(48),
            Self::SevenDays => TimeDuration::days(7),
            Self::ThirtyDays => TimeDuration::days(30),
            Self::NinetyDays => TimeDuration::days(90),
        }
    }
}

impl TryFrom<&str> for AnalyticsDomainKey {
    type Error = anyhow::Error;

    fn try_from(value: &str) -> Result<Self> {
        match value {
            "48h" | "1d" => Ok(Self::FortyEightHours),
            "7d" => Ok(Self::SevenDays),
            "30d" => Ok(Self::ThirtyDays),
            "90d" => Ok(Self::NinetyDays),
            _ => Err(anyhow!("unsupported analytics domain: {value}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AnalyticsBucketSizeKey {
    OneHour,
    ThreeHours,
    SixHours,
    TwelveHours,
    EighteenHours,
    TwentyFourHours,
    SevenDays,
    FourteenDays,
}

impl AnalyticsBucketSizeKey {
    fn as_str(self) -> &'static str {
        match self {
            Self::OneHour => "1h",
            Self::ThreeHours => "3h",
            Self::SixHours => "6h",
            Self::TwelveHours => "12h",
            Self::EighteenHours => "18h",
            Self::TwentyFourHours => "24h",
            Self::SevenDays => "7d",
            Self::FourteenDays => "14d",
        }
    }

    fn duration(self) -> TimeDuration {
        match self {
            Self::OneHour => TimeDuration::hours(1),
            Self::ThreeHours => TimeDuration::hours(3),
            Self::SixHours => TimeDuration::hours(6),
            Self::TwelveHours => TimeDuration::hours(12),
            Self::EighteenHours => TimeDuration::hours(18),
            Self::TwentyFourHours => TimeDuration::hours(24),
            Self::SevenDays => TimeDuration::days(7),
            Self::FourteenDays => TimeDuration::days(14),
        }
    }
}

impl TryFrom<&str> for AnalyticsBucketSizeKey {
    type Error = anyhow::Error;

    fn try_from(value: &str) -> Result<Self> {
        match value {
            "1h" => Ok(Self::OneHour),
            "3h" => Ok(Self::ThreeHours),
            "6h" => Ok(Self::SixHours),
            "12h" => Ok(Self::TwelveHours),
            "18h" => Ok(Self::EighteenHours),
            "24h" => Ok(Self::TwentyFourHours),
            "7d" => Ok(Self::SevenDays),
            "14d" => Ok(Self::FourteenDays),
            _ => Err(anyhow!("unsupported analytics bucket size: {value}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketVariant {
    pub key: String,
    pub label: String,
    pub rank: Option<i64>,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketDepthLevel {
    pub side: String,
    pub price: f64,
    pub quantity: i64,
    pub order_count: i64,
    pub band_kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketSnapshot {
    pub captured_at: String,
    pub lowest_sell: Option<f64>,
    pub median_sell: Option<f64>,
    pub highest_buy: Option<f64>,
    pub spread: Option<f64>,
    pub spread_pct: Option<f64>,
    pub sell_order_count: i64,
    pub sell_quantity: i64,
    pub buy_order_count: i64,
    pub buy_quantity: i64,
    pub near_floor_seller_count: i64,
    pub near_floor_quantity: i64,
    pub unique_sell_users: i64,
    pub unique_buy_users: i64,
    pub pressure_ratio: Option<f64>,
    pub entry_depth: f64,
    pub exit_depth: f64,
    pub depth_levels: Vec<MarketDepthLevel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsChartPoint {
    pub bucket_at: String,
    pub open_price: Option<f64>,
    pub closed_price: Option<f64>,
    pub low_price: Option<f64>,
    pub high_price: Option<f64>,
    pub lowest_sell: Option<f64>,
    pub median_sell: Option<f64>,
    pub moving_avg: Option<f64>,
    pub weighted_avg: Option<f64>,
    pub average_price: Option<f64>,
    pub highest_buy: Option<f64>,
    pub fair_value_low: Option<f64>,
    pub fair_value_high: Option<f64>,
    pub entry_zone: Option<f64>,
    pub exit_zone: Option<f64>,
    pub volume: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketConfidenceSummary {
    pub level: String,
    pub label: String,
    pub reasons: Vec<String>,
    pub is_degraded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryExitZoneOverview {
    pub current_lowest_price: Option<f64>,
    pub current_median_lowest_price: Option<f64>,
    pub fair_value_low: Option<f64>,
    pub fair_value_high: Option<f64>,
    pub entry_zone_low: Option<f64>,
    pub entry_zone_high: Option<f64>,
    pub exit_zone_low: Option<f64>,
    pub exit_zone_high: Option<f64>,
    pub zone_quality: String,
    pub entry_rationale: String,
    pub exit_rationale: String,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderbookPressureSummary {
    pub cheapest_sell: Option<f64>,
    pub highest_buy: Option<f64>,
    pub spread: Option<f64>,
    pub spread_pct: Option<f64>,
    pub entry_depth: f64,
    pub exit_depth: f64,
    pub pressure_ratio: Option<f64>,
    pub pressure_label: String,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrendMetricSet {
    pub slope_1h: Option<f64>,
    pub slope_3h: Option<f64>,
    pub slope_6h: Option<f64>,
    pub cross_signal: String,
    pub reversal: String,
    pub confidence: f64,
    pub confirming_signals: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrendQualityBreakdown {
    pub selected_tab: String,
    pub tabs: HashMap<String, TrendMetricSet>,
    pub stability: f64,
    pub volatility: f64,
    pub noise: f64,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsActionCard {
    pub suggested_action: String,
    pub tone: String,
    pub zone_quality: String,
    pub zone_adjusted_edge: Option<f64>,
    pub spread: Option<f64>,
    pub spread_pct: Option<f64>,
    pub pressure_label: String,
    pub aligned_signals: Vec<String>,
    pub rationale: String,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemAnalyticsResponse {
    pub item_key: String,
    pub slug: String,
    pub variant_key: String,
    pub variant_label: String,
    pub chart_domain_key: String,
    pub chart_bucket_size_key: String,
    pub computed_at: String,
    pub source_snapshot_at: Option<String>,
    pub source_stats_fetched_at: Option<String>,
    pub current_snapshot: Option<MarketSnapshot>,
    pub chart_points: Vec<AnalyticsChartPoint>,
    /// Up to `INDICATOR_WARMUP_BUCKETS` buckets just before the range, from the statistics already
    /// loaded for it, so Market › Charts can start a 20-bucket indicator at the range's left edge.
    /// Empty for 48h and 90d (their statistics hold nothing older). `default`: analytics cached
    /// before this field existed still parse.
    #[serde(default)]
    pub warmup_points: Vec<AnalyticsChartPoint>,
    pub entry_exit_zone_overview: EntryExitZoneOverview,
    pub orderbook_pressure: OrderbookPressureSummary,
    pub trend_quality_breakdown: TrendQualityBreakdown,
    pub action_card: AnalyticsActionCard,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedTradeHealthContext {
    pub trend_direction: String,
    pub trend_summary: String,
    pub liquidity_score: Option<f64>,
    pub liquidity_label: String,
    pub pressure_label: String,
    pub exit_zone_low: Option<f64>,
    /// Top of the fair-value exit zone — the ceiling Smart Manage prices toward.
    pub exit_zone_high: Option<f64>,
    /// Recent units sold per day, derived from tracked trade-volume history. Drives the
    /// estimated time-to-sell shown on listing health. None when there isn't enough volume
    /// history to be meaningful.
    pub daily_volume: Option<f64>,
    /// Multiplier for the current hour's activity vs the item's own average (1.0 = typical,
    /// >1 busier than usual right now, <1 quieter). Scales the "now" sell-time estimate.
    pub current_hour_volume_factor: Option<f64>,
    /// How fast the floor is being undercut right now (undercut steps per hour). High = a race
    /// to the bottom / price war.
    pub undercut_velocity: Option<f64>,
    /// Graded confidence in this context, 0=low … derived from source freshness + sample depth.
    pub confidence_level: String,
    pub confidence_label: String,
    pub is_degraded: bool,
}

/// Current-hour activity multiplier from the time-of-day grid: the current 2-hour block's
/// normalized volume divided by the mean normalized volume across populated blocks. Clamped so
/// a single sparse bucket can't wildly distort the sell-time estimate.
fn current_hour_volume_factor(summary: &TimeOfDayLiquiditySummary) -> Option<f64> {
    let now = now_utc();
    let weekday = now.weekday().number_days_from_monday() as i64;
    let hour = now.hour() as i64;
    let bucket_index = hour / 2;
    let populated: Vec<f64> = summary
        .buckets
        .iter()
        .filter(|bucket| bucket.sample_count > 0)
        .map(|bucket| bucket.normalized_volume)
        .collect();
    if populated.len() < 3 {
        return None;
    }
    let mean = populated.iter().sum::<f64>() / populated.len() as f64;
    if mean <= 0.0 {
        return None;
    }
    let current = summary
        .buckets
        .iter()
        .find(|bucket| bucket.weekday == weekday && bucket.bucket_index == bucket_index)
        .filter(|bucket| bucket.sample_count > 0)
        .map(|bucket| bucket.normalized_volume)?;
    Some((current / mean).clamp(0.35, 3.0))
}

/// Estimate recent units-sold-per-day from analytics chart points, bucket-size-agnostic:
/// total tracked volume over the covered span, divided by the number of days it spans. Uses
/// the most recent ~14 days of points so a long-dead history doesn't drag the rate down.
fn estimate_daily_volume(chart_points: &[AnalyticsChartPoint]) -> Option<f64> {
    let cutoff = now_utc() - TimeDuration::days(14);
    let recent: Vec<&AnalyticsChartPoint> = chart_points
        .iter()
        .filter(|point| parse_timestamp(&point.bucket_at).is_some_and(|ts| ts >= cutoff))
        .collect();
    if recent.len() < 2 {
        return None;
    }
    let total_volume: f64 = recent.iter().map(|point| point.volume).sum();
    if total_volume <= 0.0 {
        return None;
    }
    let first = parse_timestamp(&recent.first()?.bucket_at)?;
    let last = parse_timestamp(&recent.last()?.bucket_at)?;
    let span_days = ((last - first).whole_minutes().abs() as f64 / (60.0 * 24.0)).max(0.5);
    Some(total_volume / span_days)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisHeadline {
    /// Closed trades in the latest 48-hour statistics window. None when there is none, or when it
    /// is more than a day old (`SOLD_48H_MAX_AGE_HOURS`).
    pub sold_48h: Option<f64>,
    /// The highest buy order in the current snapshot.
    pub top_bid: Option<f64>,
    pub entry_price: Option<f64>,
    pub exit_price: Option<f64>,
    pub exit_percentile_label: String,
    pub net_margin: Option<f64>,
    pub liquidity_score: Option<f64>,
    pub liquidity_label: String,
    pub confidence_summary: MarketConfidenceSummary,
}

/// Where today's price sits in the last 30 days (Overview redesign 2026-12: the "Last 30 days"
/// bar under Price 24h). Built from the stored statistics, one price per day, so the 48 hourly
/// rows of the latest window weigh as one day each rather than 48 days. No requests.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceRange30d {
    /// Lowest and highest daily median in the window.
    pub low: Option<f64>,
    pub high: Option<f64>,
    /// The median of the daily medians.
    pub median: Option<f64>,
    /// Share of those days (0–100) priced above the cheapest listing now; a tie counts half.
    /// None without a current price or with too few days to say anything.
    pub cheaper_than_pct: Option<f64>,
    /// Days with a price in the window.
    pub days: usize,
}

/// How long the item has traded. A new item opens high and falls for weeks (300p on day one,
/// 50p by week three), so its trend, zones and margins describe a launch, not a market.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketAge {
    /// The earliest day with trades in the stored 90-day statistics.
    pub first_trade_at: Option<String>,
    /// Days since the catalog's release date or, without one, since the first trade seen.
    pub age_days: Option<i64>,
    /// Younger than `NEW_ITEM_MAX_AGE_DAYS`.
    pub is_new: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlipAnalysisSummary {
    pub entry_price: Option<f64>,
    pub exit_price: Option<f64>,
    pub gross_margin: Option<f64>,
    pub net_margin: Option<f64>,
    pub efficiency_score: Option<f64>,
    pub efficiency_label: String,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiquidityDetailSummary {
    pub demand_ratio: Option<f64>,
    pub state: String,
    pub sellers_within_two_pt: i64,
    pub undercut_velocity: Option<f64>,
    pub quantity_weighted_demand: Option<f64>,
    pub liquidity_score: Option<f64>,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrendSummary {
    pub direction: String,
    pub confidence: Option<f64>,
    pub summary: String,
    pub slope_1h: Option<f64>,
    pub slope_3h: Option<f64>,
    pub slope_6h: Option<f64>,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManipulationSignalState {
    pub key: String,
    pub label: String,
    pub active: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManipulationRiskSummary {
    pub risk_level: String,
    pub active_signals: usize,
    pub efficiency_penalty_pct: i64,
    pub signals: Vec<ManipulationSignalState>,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeOfDayLiquidityBucket {
    /// Day of week, 0 = Monday … 6 = Sunday.
    pub weekday: i64,
    /// Two-hour block index, 0 = 00:00–02:00 … 11 = 22:00–00:00.
    pub bucket_index: i64,
    /// Start hour of the 2-hour block (0, 2, 4 … 22).
    pub hour: i64,
    pub label: String,
    pub avg_visible_quantity: f64,
    pub avg_sell_orders: f64,
    pub avg_spread_pct: Option<f64>,
    pub avg_liquidity_score: f64,
    pub avg_hourly_volume: f64,
    pub sample_count: usize,
    pub normalized_liquidity: f64,
    pub normalized_volume: f64,
    pub heat_score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeOfDayLiquiditySummary {
    pub current_hour_label: String,
    pub strongest_window_label: Option<String>,
    pub weakest_window_label: Option<String>,
    /// Current day of week, 0 = Monday … 6 = Sunday.
    pub today_weekday: i64,
    /// The best 2-hour windows for today's weekday (highest heat first).
    pub today_best_labels: Vec<String>,
    pub buckets: Vec<TimeOfDayLiquidityBucket>,
    /// The same evidence per UTC hour of the week (7 × 24, Monday 00:00 first), unscored. The
    /// grid on screen is drawn from these in the user's local time; `buckets` stays in UTC for
    /// the Rust consumers (`current_hour_volume_factor`).
    pub hour_of_week: Vec<HourOfWeekCell>,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HourOfWeekCell {
    /// 0 = Monday … 6 = Sunday, UTC.
    pub weekday: i64,
    /// 0–23, UTC.
    pub hour: i64,
    /// Mean liquidity score over the order book snapshots taken in this hour.
    pub avg_liquidity_score: f64,
    pub liquidity_samples: usize,
    /// Mean closed trades per hour over the kept hourly history for this hour.
    pub avg_hourly_volume: f64,
    pub volume_samples: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemDetailSummary {
    pub item_key: String,
    pub name: String,
    pub slug: String,
    pub image_path: Option<String>,
    pub wiki_link: Option<String>,
    pub description: Option<String>,
    pub item_family: Option<String>,
    pub category: Option<String>,
    pub item_type: Option<String>,
    pub rarity: Option<String>,
    pub compat_name: Option<String>,
    pub product_category: Option<String>,
    pub polarity: Option<String>,
    pub stance_polarity: Option<String>,
    pub mod_set: Option<String>,
    pub mastery_req: Option<i64>,
    pub max_rank: Option<i64>,
    pub base_drain: Option<i64>,
    pub fusion_limit: Option<i64>,
    pub ducats: Option<i64>,
    pub market_cost: Option<i64>,
    pub build_price: Option<i64>,
    pub build_quantity: Option<i64>,
    pub build_time: Option<i64>,
    pub skip_build_time_price: Option<i64>,
    pub item_count: Option<i64>,
    pub tradable: Option<bool>,
    pub prime: Option<bool>,
    pub vaulted: Option<bool>,
    pub relic_tier: Option<String>,
    pub relic_code: Option<String>,
    pub critical_chance: Option<f64>,
    pub critical_multiplier: Option<f64>,
    pub status_chance: Option<f64>,
    pub fire_rate: Option<f64>,
    pub reload_time: Option<f64>,
    pub magazine_size: Option<i64>,
    pub multishot: Option<i64>,
    pub total_damage: Option<f64>,
    pub disposition: Option<i64>,
    pub range: Option<f64>,
    pub follow_through: Option<f64>,
    pub blocking_angle: Option<i64>,
    pub combo_duration: Option<f64>,
    pub heavy_attack_damage: Option<i64>,
    pub slam_attack: Option<i64>,
    pub heavy_slam_attack: Option<i64>,
    pub wind_up: Option<f64>,
    pub health: Option<i64>,
    pub shield: Option<i64>,
    pub armor: Option<i64>,
    pub sprint_speed: Option<f64>,
    pub power: Option<i64>,
    pub stamina: Option<i64>,
    pub noise: Option<String>,
    pub trigger: Option<String>,
    pub release_date: Option<String>,
    pub estimated_vault_date: Option<String>,
    pub vault_date: Option<String>,
    pub tags: Vec<String>,
    pub polarities: Vec<String>,
    pub parent_names: Vec<String>,
    pub ability_names: Vec<String>,
    pub attack_names: Vec<String>,
    pub rank_scale_label: Option<String>,
    pub stat_highlights: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetComponentAnalysisEntry {
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub quantity_in_set: i64,
    pub current_lowest_price: Option<f64>,
    pub recommended_entry_price: Option<f64>,
    pub variant_key: String,
    pub variant_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DropSourceEntry {
    pub location: String,
    pub chance: Option<f64>,
    pub rarity: Option<String>,
    pub source_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemSupplyContext {
    pub mode: String,
    pub components: Vec<SetComponentAnalysisEntry>,
    pub drop_sources: Vec<DropSourceEntry>,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemAnalysisResponse {
    pub item_key: String,
    pub slug: String,
    pub variant_key: String,
    pub variant_label: String,
    pub computed_at: String,
    pub source_snapshot_at: Option<String>,
    pub source_stats_fetched_at: Option<String>,
    pub headline: AnalysisHeadline,
    pub flip_analysis: FlipAnalysisSummary,
    pub liquidity_detail: LiquidityDetailSummary,
    pub trend: TrendSummary,
    pub manipulation_risk: ManipulationRiskSummary,
    pub time_of_day_liquidity: TimeOfDayLiquiditySummary,
    pub item_details: ItemDetailSummary,
    pub supply_context: ItemSupplyContext,
    /// The one verdict (layout pass 2026-12): the action card the analytics build already made,
    /// returned so Overview can show it without a second build.
    pub action_card: AnalyticsActionCard,
    /// Where the cheapest listing sits in the last 30 days of daily prices.
    pub price_range_30d: PriceRange30d,
    /// How long the item has traded; `is_new` warns that the numbers describe a launch.
    pub market_age: MarketAge,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArbitrageScannerComponentEntry {
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub quantity_in_set: i64,
    pub recommended_entry_low: Option<f64>,
    pub recommended_entry_high: Option<f64>,
    pub recommended_entry_price: Option<f64>,
    pub current_stats_price: Option<f64>,
    pub entry_at_or_below_price: bool,
    pub liquidity_score: f64,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArbitrageScannerSetEntry {
    pub set_item_key: String,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub component_count: usize,
    pub basket_entry_cost: Option<f64>,
    pub set_exit_low: Option<f64>,
    pub set_exit_high: Option<f64>,
    pub recommended_set_exit_price: Option<f64>,
    /// The set's median sale over the last 7 days, and how many sold in them (`sale_price`).
    #[serde(default)]
    pub median_sale_price: Option<f64>,
    #[serde(default)]
    pub sold_week: Option<i64>,
    /// How recent the sales behind these prices are. Newer than the scan when stored sales are.
    #[serde(default)]
    pub priced_at: Option<String>,
    pub gross_margin: Option<f64>,
    pub roi_pct: Option<f64>,
    pub liquidity_score: f64,
    pub arbitrage_score: f64,
    pub sale_state: String,
    pub confidence_summary: MarketConfidenceSummary,
    pub note: String,
    pub components: Vec<ArbitrageScannerComponentEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RelicRefinementChanceProfile {
    pub intact: Option<f64>,
    pub exceptional: Option<f64>,
    pub flawless: Option<f64>,
    pub radiant: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelicRoiDropEntry {
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub rarity: Option<String>,
    pub chance_profile: RelicRefinementChanceProfile,
    pub recommended_exit_low: Option<f64>,
    pub recommended_exit_high: Option<f64>,
    pub recommended_exit_price: Option<f64>,
    pub current_stats_price: Option<f64>,
    pub liquidity_score: f64,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelicRoiRefinementSummary {
    pub refinement_key: String,
    pub refinement_label: String,
    pub run_value: Option<f64>,
    pub liquidity_score: f64,
    pub relic_roi_score: f64,
    pub confidence_summary: MarketConfidenceSummary,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelicRoiEntry {
    pub relic_item_id: String,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub is_unvaulted: bool,
    pub drop_count: usize,
    pub confidence_summary: MarketConfidenceSummary,
    pub note: String,
    pub refinements: Vec<RelicRoiRefinementSummary>,
    pub drops: Vec<RelicRoiDropEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRelicRefinementCounts {
    pub intact: u32,
    pub exceptional: u32,
    pub flawless: u32,
    pub radiant: u32,
    pub total: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRelicDropEntry {
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub rarity: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRelicEntry {
    pub relic_item_id: Option<String>,
    pub slug: Option<String>,
    pub name: String,
    pub tier: String,
    pub code: String,
    pub image_path: Option<String>,
    pub counts: OwnedRelicRefinementCounts,
    pub drops: Vec<OwnedRelicDropEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRelicInventoryCache {
    pub entries: Vec<OwnedRelicEntry>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArbitrageScannerResponse {
    pub computed_at: String,
    pub scan_started_at: String,
    pub scan_finished_at: String,
    pub scanned_set_count: usize,
    pub scanned_component_count: usize,
    pub opportunity_count: usize,
    pub refreshed_set_count: usize,
    pub refreshed_statistics_count: usize,
    pub skipped_entry_count: usize,
    #[serde(default)]
    pub skipped_entries: Vec<ScannerSkippedEntry>,
    #[serde(default)]
    pub skipped_summary_text: Option<String>,
    #[serde(default)]
    pub scanned_relic_count: usize,
    #[serde(default)]
    pub relic_opportunity_count: usize,
    pub results: Vec<ArbitrageScannerSetEntry>,
    #[serde(default)]
    pub relic_roi_results: Vec<RelicRoiEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArbitrageScannerProgress {
    pub scanner_key: String,
    pub status: String,
    pub progress_value: f64,
    pub stage_label: String,
    pub status_text: String,
    pub updated_at: String,
    pub started_at: Option<String>,
    pub last_completed_at: Option<String>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub current_set_name: Option<String>,
    #[serde(default)]
    pub current_component_name: Option<String>,
    #[serde(default)]
    pub completed_set_count: usize,
    #[serde(default)]
    pub total_set_count: usize,
    #[serde(default)]
    pub completed_component_count: usize,
    #[serde(default)]
    pub total_component_count: usize,
    #[serde(default)]
    pub skipped_entry_count: usize,
    #[serde(default)]
    pub retrying_item_name: Option<String>,
    #[serde(default)]
    pub retry_attempt: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArbitrageScannerState {
    pub latest_scan: Option<ArbitrageScannerResponse>,
    pub progress: ArbitrageScannerProgress,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCompletionOwnedItem {
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub quantity: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCompletionScreenshotImportRow {
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub quantity: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct OwnedSetComponentDelta {
    pub sync_key: String,
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub quantity_delta: i64,
}

#[derive(Debug, Clone, Default)]
struct ScannerRuntimeProgress {
    current_set_name: Option<String>,
    current_component_name: Option<String>,
    completed_set_count: usize,
    total_set_count: usize,
    completed_component_count: usize,
    total_component_count: usize,
    skipped_entry_count: usize,
    retrying_item_name: Option<String>,
    retry_attempt: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannerSkippedEntry {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy)]
enum ScannerWorkKind {
    Set,
    Component,
}

#[derive(Debug, Clone)]
struct ScannerWorkUnit {
    item_key: Option<String>,
    slug: String,
    display_name: String,
    stage_label: &'static str,
    current_set_name: Option<String>,
    current_component_name: Option<String>,
    completion_text: String,
    kind: ScannerWorkKind,
    attempt: usize,
}

/// Result sent back to the main scan loop when a sliding-window worker thread finishes.
struct ScannerItemResult {
    work_unit: ScannerWorkUnit,
    /// `None` = success; `Some(msg)` = error message.
    error: Option<String>,
    /// Number of cold-cache WFM fetches performed by this worker.
    refreshed_delta: usize,
}

struct ArbitrageScannerRunOutcome {
    response: ArbitrageScannerResponse,
    was_stopped: bool,
    skipped_entry_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WfmDetailedOrder {
    pub order_id: String,
    pub order_type: String,
    pub platinum: f64,
    pub quantity: i64,
    pub per_trade: i64,
    pub rank: Option<i64>,
    pub username: String,
    pub user_slug: Option<String>,
    pub status: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WfmItemOrdersResponse {
    pub api_version: Option<String>,
    pub slug: String,
    pub variant_key: String,
    pub sell_orders: Vec<WfmDetailedOrder>,
    pub buy_orders: Vec<WfmDetailedOrder>,
    pub snapshot: MarketSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackingRefreshSummary {
    pub refreshed_items: usize,
    pub due_items: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WfmOrdersApiResponse {
    api_version: Option<String>,
    data: Vec<WfmOrderRecord>,
}

#[derive(Debug, Clone)]
struct SetRootCatalogRecord {
    item_key: String,
    slug: String,
    name: String,
    image_path: Option<String>,
}

#[derive(Debug, Clone)]
struct CachedSetComponentRecord {
    set_item_key: String,
    set_slug: String,
    set_name: String,
    set_image_path: Option<String>,
    component_item_key: Option<String>,
    component_slug: String,
    component_name: String,
    component_image_path: Option<String>,
    quantity_in_set: i64,
    sort_order: i64,
    fetched_at: String,
}

#[derive(Debug, Clone)]
struct RelicRootCatalogRecord {
    item_key: String,
    slug: String,
    name: String,
    image_path: Option<String>,
    vaulted: bool,
}

#[derive(Debug, Clone)]
struct ScannerPriceModel {
    entry_low: Option<f64>,
    entry_high: Option<f64>,
    recommended_entry_price: Option<f64>,
    exit_low: Option<f64>,
    exit_high: Option<f64>,
    recommended_exit_price: Option<f64>,
    current_stats_price: Option<f64>,
    liquidity_score: f64,
    sale_state: String,
    confidence_summary: MarketConfidenceSummary,
}

/// Statistics rows parsed from a WFM HTTP response, ready to be persisted by
/// the background writer thread.  Carrying rows as a value here means the
/// HTTP fetch thread can hand off the write work and continue immediately
/// without waiting for any disk I/O.
struct WriteTask {
    item_key: String,
    slug: String,
    variant_key: String,
    fetched_at: String,
    rows_by_domain: HashMap<String, Vec<InternalStatsRow>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WfmOrderRecord {
    id: String,
    #[serde(rename = "type")]
    order_type: String,
    platinum: f64,
    #[serde(default)]
    quantity: Option<i64>,
    #[serde(default)]
    per_trade: Option<i64>,
    #[serde(default)]
    rank: Option<i64>,
    #[serde(default)]
    visible: Option<bool>,
    #[serde(default)]
    updated_at: Option<String>,
    user: WfmOrderUser,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WfmOrderUser {
    #[serde(default)]
    ingame_name: Option<String>,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WfmStatisticsApiResponse {
    payload: WfmStatisticsPayload,
}

#[derive(Debug, Deserialize)]
struct WfmStatisticsPayload {
    #[serde(default)]
    statistics_closed: HashMap<String, Vec<WfmStatisticsRowApi>>,
    #[serde(default)]
    statistics_live: HashMap<String, Vec<WfmStatisticsRowApi>>,
}

#[derive(Debug, Clone, Deserialize)]
struct WfmStatisticsRowApi {
    datetime: String,
    #[serde(default)]
    volume: Option<f64>,
    #[serde(default)]
    min_price: Option<f64>,
    #[serde(default)]
    max_price: Option<f64>,
    #[serde(default)]
    open_price: Option<f64>,
    #[serde(default)]
    closed_price: Option<f64>,
    #[serde(default)]
    avg_price: Option<f64>,
    #[serde(default)]
    wa_price: Option<f64>,
    #[serde(default)]
    median: Option<f64>,
    #[serde(default)]
    moving_avg: Option<f64>,
    #[serde(default)]
    donch_top: Option<f64>,
    #[serde(default)]
    donch_bot: Option<f64>,
    #[serde(default)]
    order_type: Option<String>,
    #[serde(default)]
    mod_rank: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WfstatRelicRewardApi {
    #[serde(default)]
    chance: Option<f64>,
    #[serde(default)]
    rarity: Option<String>,
    #[serde(default)]
    item: Option<WfstatRelicRewardItemApi>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WfstatRelicRewardItemApi {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    warframe_market: Option<WfstatRelicRewardMarketApi>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WfstatRelicRewardMarketApi {
    #[serde(default)]
    url_name: Option<String>,
}

/// One statistics bucket, as the analysis reads it. Shared with `stats_history`, which stores
/// the same shape for good.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InternalStatsRow {
    pub(crate) bucket_at: OffsetDateTime,
    pub(crate) source_kind: String,
    pub(crate) volume: f64,
    pub(crate) min_price: Option<f64>,
    pub(crate) max_price: Option<f64>,
    pub(crate) open_price: Option<f64>,
    pub(crate) closed_price: Option<f64>,
    pub(crate) avg_price: Option<f64>,
    pub(crate) wa_price: Option<f64>,
    pub(crate) median: Option<f64>,
    pub(crate) moving_avg: Option<f64>,
    pub(crate) donch_top: Option<f64>,
    pub(crate) donch_bot: Option<f64>,
}

#[derive(Debug)]
struct TrackingTarget {
    item_key: String,
    slug: String,
    variant_key: String,
    seller_mode: String,
}

fn now_utc() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

fn format_timestamp(value: OffsetDateTime) -> Result<String> {
    value
        .format(&Rfc3339)
        .context("failed to format RFC3339 timestamp")
}

fn parse_timestamp(value: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(value, &Rfc3339).ok()
}

fn resolve_market_observatory_db_path(app: &tauri::AppHandle) -> Result<PathBuf> {
    let app_data_dir = app
        .path()
        .app_data_dir()
        .context("failed to resolve the app data directory")?;
    Ok(app_data_dir.join(MARKET_OBSERVATORY_DATABASE_FILE))
}

pub(crate) fn open_market_observatory_database(app: &tauri::AppHandle) -> Result<Connection> {
    let db_path = resolve_market_observatory_db_path(app)?;
    if let Some(parent_dir) = db_path.parent() {
        std::fs::create_dir_all(parent_dir).context("failed to create app data directory")?;
    }

    let mut connection =
        Connection::open(db_path).context("failed to open market observatory db")?;
    connection
        .busy_timeout(Duration::from_secs(30))
        .context("failed to configure market observatory busy timeout")?;
    run_item_key_migration_if_needed(app, &mut connection)?;
    initialize_market_observatory_schema(&connection)?;
    Ok(connection)
}

/// Runs the one-time `item_id` -> `item_key` migration (see `market_observatory_migration.rs`)
/// if, and only if, this database is still on the old schema. Called on every
/// `open_market_observatory_database`, which is why the check has to be cheap and the migration
/// itself idempotent — this is not a special startup-only path.
///
/// The v2-catalog-readiness guard matters more than it looks: `open_market_observatory_database`
/// gets called from background loops (`lib.rs`'s `setup()` starts some immediately) that can run
/// before the boot sequence's catalog v2 build finishes. If migration ran with an empty (not-yet
/// -built) v2 catalog, every preserved row would resolve to a null `item_key` — and because the
/// schema itself is what `needs_migration` checks, THAT would look like "already migrated" and
/// never get a second chance to resolve correctly. Deferring to a later call, once the v2
/// catalog genuinely exists, is what avoids permanently orphaning the watchlist and owned parts.
fn run_item_key_migration_if_needed(
    app: &tauri::AppHandle,
    connection: &mut Connection,
) -> Result<()> {
    if !crate::market_observatory_migration::needs_migration(connection)
        .context("failed to check whether market observatory needs the item_key migration")?
    {
        return Ok(());
    }
    let catalog_v2_path = crate::item_catalog_v2::catalog_v2_database_path(app)?;
    if !catalog_v2_path.exists() {
        // Not an error — just not our turn yet. The next call (there will be one; this function
        // runs on every database open) tries again.
        return Ok(());
    }

    let slug_to_item_key = crate::item_catalog_v2::load_slug_to_item_key_map(app)
        .context("failed to load the item catalog v2 slug map for migration")?;
    let summary = crate::market_observatory_migration::migrate(connection, &slug_to_item_key)
        .context("failed to migrate market observatory to item_key")?;
    log_feature_event_best_effort(
        app,
        "market-observatory",
        "item-key-migration",
        &format!(
            "Migrated market observatory to item_key: {} cache tables rebuilt empty, {} rows \
             preserved ({} with an item that no longer resolves in the current catalog — kept, \
             not dropped).",
            summary.tables_rebuilt_empty,
            summary.rows_preserved,
            summary.rows_with_unresolved_item_key
        ),
    );
    Ok(())
}

pub(crate) fn initialize_market_observatory_schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA foreign_keys = ON;
        ",
    )?;

    // The 16 item-keyed tables live in one place now (shared with the migration, which recreates
    // these same tables after dropping the old ones) — a fresh install and a just-migrated
    // install end up with byte-for-byte the same schema, which is the whole point of having only
    // one definition instead of this function slowly drifting from the migration's over time.
    crate::market_observatory_migration::create_new_schema(connection)?;

    // The 2 tables with no item identity column at all — untouched by the migration, defined
    // only here.
    connection.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS owned_relic_inventory_cache (
          relic_tier TEXT NOT NULL,
          relic_code TEXT NOT NULL,
          intact_count INTEGER NOT NULL DEFAULT 0,
          exceptional_count INTEGER NOT NULL DEFAULT 0,
          flawless_count INTEGER NOT NULL DEFAULT 0,
          radiant_count INTEGER NOT NULL DEFAULT 0,
          total_count INTEGER NOT NULL DEFAULT 0,
          updated_at TEXT NOT NULL,
          PRIMARY KEY (relic_tier, relic_code)
        );

        CREATE TABLE IF NOT EXISTS owned_relic_inventory_meta (
          cache_key TEXT PRIMARY KEY,
          updated_at TEXT NOT NULL
        );
        ",
    )?;

    // Derived from `statistics_cache` and rebuildable from it, so it owns its own schema rather
    // than joining the migration's item-keyed table lists — see `price_book.rs`.
    crate::price_book::ensure_price_book_schema(connection)?;
    // The price book now reads bulk daily history alongside live statistics, so its table has to
    // exist before any rebuild runs — including on a fresh install that has never ingested.
    crate::price_history::ensure_schema(connection)?;
    ensure_outcome_rule_version_column(connection)?;
    crate::hourly_trade_history::ensure_schema(connection)?;
    crate::stats_history::ensure_schema(connection)?;
    crate::hourly_history::ensure_schema(connection)?;
    crate::event_history::ensure_schema(connection)?;

    Ok(())
}

/// `rule_version` on `recommendation_outcomes` (see `ACTION_RULE_VERSION`). Added by ALTER so an
/// existing database upgrades in place; every row already in it was made by version 1.
fn ensure_outcome_rule_version_column(connection: &Connection) -> Result<()> {
    let has_column: i64 = connection.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('recommendation_outcomes') WHERE name = 'rule_version'",
        [],
        |row| row.get(0),
    )?;
    if has_column == 0 {
        connection.execute(
            "ALTER TABLE recommendation_outcomes ADD COLUMN rule_version INTEGER NOT NULL DEFAULT 1",
            [],
        )?;
    }
    Ok(())
}

fn shared_wfm_client() -> Result<Client> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    match CLIENT.get_or_init(|| {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("language", reqwest::header::HeaderValue::from_static("en"));
        headers.insert("platform", reqwest::header::HeaderValue::from_static("pc"));
        Client::builder()
            .timeout(Duration::from_secs(30))
            .default_headers(headers)
            .build()
            .map_err(|error| format!("failed to build WFM client: {error}"))
    }) {
        Ok(client) => Ok(client.clone()),
        Err(error) => Err(anyhow!(error.clone())),
    }
}

fn parse_retry_after_seconds(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

fn execute_wfm_bytes_request<C>(
    builder: reqwest::blocking::RequestBuilder,
    priority: RequestPriority,
    action_label: &str,
    coalesce_key: Option<String>,
    request_timeout: Option<Duration>,
    mut is_cancelled: C,
) -> Result<WfmHttpResponse>
where
    C: FnMut() -> bool,
{
    let action_label_owned = action_label.to_string();
    execute_coalesced_wfm_request(
        priority,
        action_label,
        coalesce_key,
        request_timeout,
        || is_cancelled(),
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

fn extract_wfm_error_body(action_label: &str, response: &WfmHttpResponse) -> anyhow::Error {
    let body = String::from_utf8_lossy(&response.body);
    let trimmed = body.trim();
    anyhow!(if trimmed.is_empty() {
        format!("{action_label} failed with status {}", response.status)
    } else {
        format!(
            "{action_label} failed with status {}: {}",
            response.status, trimmed
        )
    })
}

fn normalize_variant_key(value: Option<&str>) -> String {
    let trimmed = value.unwrap_or("base").trim();
    if trimmed.is_empty() {
        "base".to_string()
    } else {
        trimmed.to_string()
    }
}

fn normalize_seller_mode(value: Option<&str>) -> String {
    match value.unwrap_or("ingame").trim() {
        "ingame-online" => "ingame-online".to_string(),
        _ => "ingame".to_string(),
    }
}

fn seller_mode_allows_status(status: Option<&str>, seller_mode: &str) -> bool {
    match seller_mode {
        "ingame-online" => matches!(status, Some("ingame" | "online")),
        _ => matches!(status, Some("ingame")),
    }
}

fn derive_variant_rank(variant_key: &str) -> Option<i64> {
    variant_key
        .strip_prefix("rank:")
        .and_then(|value| value.parse::<i64>().ok())
}

fn derive_variant_label(variant_key: &str) -> String {
    if let Some(rank) = derive_variant_rank(variant_key) {
        format!("Rank {rank}")
    } else {
        "Base Market".to_string()
    }
}

fn read_tracking_sources(raw_json: &str) -> BTreeSet<MarketTrackingSource> {
    serde_json::from_str::<Vec<String>>(raw_json)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|value| MarketTrackingSource::from_str(&value))
        .collect()
}

fn write_tracking_sources(sources: &BTreeSet<MarketTrackingSource>) -> Result<String> {
    let values = sources
        .iter()
        .map(|source| source.as_str().to_string())
        .collect::<Vec<_>>();
    serde_json::to_string(&values).context("failed to serialize tracking sources")
}

fn filter_variant_statistics_rows(
    rows: Vec<WfmStatisticsRowApi>,
    variant_key: &str,
) -> Vec<WfmStatisticsRowApi> {
    match derive_variant_rank(variant_key) {
        Some(rank) => rows
            .into_iter()
            .filter(|row| row.mod_rank.unwrap_or(0) == rank)
            .collect(),
        None => rows
            .into_iter()
            .filter(|row| row.mod_rank.unwrap_or(0) == 0)
            .collect(),
    }
}

fn normalize_statistics_rows(
    rows: Vec<WfmStatisticsRowApi>,
    source_kind: &str,
) -> Vec<InternalStatsRow> {
    rows.into_iter()
        .filter_map(|row| {
            let bucket_at = parse_timestamp(&row.datetime)?;
            Some(InternalStatsRow {
                bucket_at,
                source_kind: source_kind.to_string(),
                volume: row.volume.unwrap_or(0.0),
                min_price: row.min_price,
                max_price: row.max_price,
                open_price: row.open_price,
                closed_price: row.closed_price,
                avg_price: row.avg_price,
                wa_price: row.wa_price,
                median: row.median,
                moving_avg: row.moving_avg,
                donch_top: row.donch_top,
                donch_bot: row.donch_bot,
            })
        })
        .collect()
}

fn insert_statistics_rows_for_domain(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    domain_key: &str,
    rows: &[InternalStatsRow],
    fetched_at: &str,
) -> Result<()> {
    connection.execute(
        "DELETE FROM statistics_cache
         WHERE item_key = ?1
           AND variant_key = ?2
           AND domain_key = ?3",
        params![item_key, variant_key, domain_key],
    )?;

    let mut deduped_rows = BTreeMap::<(String, String), InternalStatsRow>::new();
    for row in rows {
        let bucket_at = format_timestamp(row.bucket_at)?;
        deduped_rows.insert((bucket_at, row.source_kind.clone()), row.clone());
    }

    let mut statement = connection.prepare(
        "INSERT INTO statistics_cache (
           item_key,
           slug,
           variant_key,
           domain_key,
           bucket_origin,
           bucket_at,
           source_kind,
           volume,
           min_price,
           max_price,
           open_price,
           closed_price,
           avg_price,
           wa_price,
           median,
           moving_avg,
           donch_top,
           donch_bot,
           fetched_at
         ) VALUES (?1, ?2, ?3, ?4, 'native', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT(item_key, variant_key, domain_key, bucket_origin, bucket_at, source_kind)
         DO UPDATE SET
           slug = excluded.slug,
           volume = excluded.volume,
           min_price = excluded.min_price,
           max_price = excluded.max_price,
           open_price = excluded.open_price,
           closed_price = excluded.closed_price,
           avg_price = excluded.avg_price,
           wa_price = excluded.wa_price,
           median = excluded.median,
           moving_avg = excluded.moving_avg,
           donch_top = excluded.donch_top,
           donch_bot = excluded.donch_bot,
           fetched_at = excluded.fetched_at",
    )?;

    for ((bucket_at, _), row) in deduped_rows {
        statement.execute(params![
            item_key,
            slug,
            variant_key,
            domain_key,
            bucket_at,
            row.source_kind,
            row.volume,
            row.min_price,
            row.max_price,
            row.open_price,
            row.closed_price,
            row.avg_price,
            row.wa_price,
            row.median,
            row.moving_avg,
            row.donch_top,
            row.donch_bot,
            fetched_at
        ])?;
    }

    // `statistics_cache` keeps only the latest fetch; `stats_history` keeps every bucket for good
    // (hourly from `48hours`, daily from `90days`) and compacts it as it ages. Best-effort for the
    // same reason as the price book below: the cache write is this function's actual job.
    let bucket_hours = match domain_key {
        "48hours" => Some(1),
        "90days" => Some(24),
        _ => None,
    };
    if let Some(bucket_hours) = bucket_hours {
        let fetched_ts = parse_timestamp(fetched_at)
            .map(|moment| moment.unix_timestamp())
            .unwrap_or_else(|| now_utc().unix_timestamp());
        let _ = crate::stats_history::record(
            connection,
            item_key,
            variant_key,
            bucket_hours,
            rows,
            crate::stats_history::ORIGIN_WFM,
            fetched_ts,
        );
    }

    // Keep the durable price book in step with the statistics it derives from, so an item the
    // user just looked at is valued from what we just learned rather than from the last full
    // rebuild. Deliberately best-effort: the statistics write is the caller's actual job, and a
    // price-book hiccup must not fail it — the next rebuild picks the item up regardless.
    let _ = crate::price_book::refresh_price_book_entry(connection, item_key, variant_key);

    Ok(())
}

fn fetch_and_cache_statistics_impl<C>(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    priority: RequestPriority,
    request_timeout: Option<Duration>,
    mut is_cancelled: C,
) -> Result<()>
where
    C: FnMut() -> bool,
{
    let client = shared_wfm_client()?;
    let mut builder = client
        .get(format!("{WFM_API_BASE_URL_V1}/items/{slug}/statistics"))
        .header("User-Agent", WFM_USER_AGENT)
        .header("Language", WFM_LANGUAGE_HEADER)
        .header("Platform", WFM_PLATFORM_HEADER)
        .header("Crossplay", WFM_CROSSPLAY_HEADER);
    if let Some(timeout) = request_timeout {
        builder = builder.timeout(timeout);
    }
    let response = execute_wfm_bytes_request(
        builder,
        priority,
        "request WFM statistics",
        Some(scoped_wfm_coalesce_key("statistics", priority, slug)),
        request_timeout,
        || is_cancelled(),
    )?;
    if response.status < 200 || response.status >= 300 {
        return Err(extract_wfm_error_body("WFM statistics request", &response));
    }
    let payload = serde_json::from_slice::<WfmStatisticsApiResponse>(&response.body)
        .context("failed to parse WFM statistics response")?;

    let fetched_at = format_timestamp(now_utc())?;

    let mut rows_by_domain = HashMap::<String, Vec<InternalStatsRow>>::new();

    for (domain_key, rows) in payload.payload.statistics_closed {
        let filtered_rows = filter_variant_statistics_rows(rows, variant_key);
        let normalized_rows = normalize_statistics_rows(filtered_rows, "closed");
        rows_by_domain
            .entry(domain_key)
            .or_default()
            .extend(normalized_rows);
    }

    for (domain_key, rows) in payload.payload.statistics_live {
        let filtered_rows = filter_variant_statistics_rows(rows, variant_key);
        let grouped_rows = filtered_rows.into_iter().fold(
            HashMap::<String, Vec<WfmStatisticsRowApi>>::new(),
            |mut acc, row| {
                let source_kind = match row.order_type.as_deref() {
                    Some("buy") => "live_buy",
                    _ => "live_sell",
                };
                acc.entry(source_kind.to_string()).or_default().push(row);
                acc
            },
        );

        for (source_kind, source_rows) in grouped_rows {
            let normalized_rows = normalize_statistics_rows(source_rows, &source_kind);
            rows_by_domain
                .entry(domain_key.clone())
                .or_default()
                .extend(normalized_rows);
        }
    }

    // Wrap all domain-key writes in a single transaction so the entire cache
    // population for one item costs one WAL fsync instead of one per row.
    // Without this, 200+ autocommit INSERTs per fetch (three concurrent
    // threads × multiple domain keys) serialise on the WAL write lock and
    // each pay a full fsync, producing 1–3 s freezes where the scheduler
    // queue goes idle even though scanner work is available.
    connection.execute_batch("BEGIN")?;
    let write_result = (|| -> Result<()> {
        for (domain_key, rows) in rows_by_domain {
            insert_statistics_rows_for_domain(
                connection,
                item_key,
                slug,
                variant_key,
                &domain_key,
                &rows,
                &fetched_at,
            )?;
        }
        Ok(())
    })();
    if write_result.is_err() {
        let _ = connection.execute_batch("ROLLBACK");
        return write_result;
    }
    connection.execute_batch("COMMIT")?;
    Ok(())
}

fn fetch_and_cache_statistics(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    priority: RequestPriority,
) -> Result<()> {
    fetch_and_cache_statistics_impl(
        connection,
        item_key,
        slug,
        variant_key,
        priority,
        Some(Duration::from_secs(WFM_DEFAULT_REQUEST_TIMEOUT_SECONDS)),
        || false,
    )
}

fn statistics_cache_is_usable(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    domain_key: AnalyticsDomainKey,
) -> Result<bool> {
    let required_domains = match domain_key {
        AnalyticsDomainKey::FortyEightHours => vec![("48hours", 12_i64)],
        AnalyticsDomainKey::SevenDays => vec![("48hours", 12_i64), ("90days", 5_i64)],
        AnalyticsDomainKey::ThirtyDays | AnalyticsDomainKey::NinetyDays => {
            vec![("48hours", 12_i64), ("90days", 10_i64)]
        }
    };

    for (source_domain, expected_min_rows) in required_domains {
        let (closed_row_count, rich_anchor_count): (i64, i64) = connection.query_row(
            "SELECT
               COUNT(*),
               SUM(
                 CASE
                   WHEN min_price IS NOT NULL
                     OR max_price IS NOT NULL
                     OR open_price IS NOT NULL
                     OR closed_price IS NOT NULL
                     OR avg_price IS NOT NULL
                     OR wa_price IS NOT NULL
                     OR moving_avg IS NOT NULL
                     OR donch_top IS NOT NULL
                     OR donch_bot IS NOT NULL
                   THEN 1
                   ELSE 0
                 END
               )
             FROM statistics_cache
             WHERE item_key = ?1
               AND variant_key = ?2
               AND domain_key = ?3
               AND source_kind = 'closed'",
            params![item_key, variant_key, source_domain],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                ))
            },
        )?;

        if closed_row_count < expected_min_rows {
            return Ok(false);
        }

        if !(rich_anchor_count > 0 && rich_anchor_count * 2 >= closed_row_count) {
            return Ok(false);
        }
    }

    Ok(true)
}

fn load_statistics_rows_for_domain(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    source_domain: &str,
) -> Result<(Vec<InternalStatsRow>, Vec<InternalStatsRow>, Option<String>)> {
    let mut statement = connection.prepare(
        "SELECT
           bucket_at,
           source_kind,
           volume,
           min_price,
           max_price,
           open_price,
           closed_price,
           avg_price,
           wa_price,
           median,
           moving_avg,
           donch_top,
           donch_bot,
           fetched_at
         FROM statistics_cache
         WHERE item_key = ?1
           AND variant_key = ?2
           AND domain_key = ?3
         ORDER BY bucket_at ASC",
    )?;
    let rows = statement.query_map(params![item_key, variant_key, source_domain], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, f64>(2)?,
            row.get::<_, Option<f64>>(3)?,
            row.get::<_, Option<f64>>(4)?,
            row.get::<_, Option<f64>>(5)?,
            row.get::<_, Option<f64>>(6)?,
            row.get::<_, Option<f64>>(7)?,
            row.get::<_, Option<f64>>(8)?,
            row.get::<_, Option<f64>>(9)?,
            row.get::<_, Option<f64>>(10)?,
            row.get::<_, Option<f64>>(11)?,
            row.get::<_, Option<f64>>(12)?,
            row.get::<_, String>(13)?,
        ))
    })?;

    let mut closed_rows = Vec::new();
    let mut live_buy_rows = Vec::new();
    let mut latest_fetched_at: Option<String> = None;

    for row in rows {
        let (
            bucket_at_raw,
            source_kind,
            volume,
            min_price,
            max_price,
            open_price,
            closed_price,
            avg_price,
            wa_price,
            median,
            moving_avg,
            donch_top,
            donch_bot,
            fetched_at,
        ) = row?;
        latest_fetched_at = Some(fetched_at);
        let Some(bucket_at) = parse_timestamp(&bucket_at_raw) else {
            continue;
        };

        let normalized = InternalStatsRow {
            bucket_at,
            source_kind: source_kind.clone(),
            volume,
            min_price,
            max_price,
            open_price,
            closed_price,
            avg_price,
            wa_price,
            median,
            moving_avg,
            donch_top,
            donch_bot,
        };

        match source_kind.as_str() {
            "closed" => closed_rows.push(normalized),
            "live_buy" => live_buy_rows.push(normalized),
            _ => {}
        }
    }

    Ok((closed_rows, live_buy_rows, latest_fetched_at))
}

fn merge_latest_fetched_at(current: Option<String>, candidate: Option<String>) -> Option<String> {
    match (current, candidate) {
        (None, value) => value,
        (value, None) => value,
        (Some(current), Some(candidate)) => {
            if candidate > current {
                Some(candidate)
            } else {
                Some(current)
            }
        }
    }
}

/// The raw statistics rows behind a chart, loaded at most once per item+variant per request.
///
/// **Every domain from 7d up reads the same two source domains** (`90days` + `48hours`) and
/// differs only in the cutoff it filters them by. One analysis request asked for the 30-day rows
/// three separate times — the analytics builder loads its chart domain and then the 30-day
/// support rows, and the analysis builder loaded them a third time for its price model — so the
/// same SQLite read and row-parse ran three times over an identical result.
///
/// Scoped to a single request. It is deliberately not a longer-lived cache: these rows are
/// rewritten by every statistics fetch, and a stale one would be far worse than a slow one.
#[derive(Default)]
struct StatisticsRowCache {
    domains: HashMap<&'static str, (Vec<InternalStatsRow>, Vec<InternalStatsRow>, Option<String>)>,
}

impl StatisticsRowCache {
    fn source_domain(
        &mut self,
        connection: &Connection,
        item_key: &str,
        variant_key: &str,
        source_domain: &'static str,
    ) -> Result<&(Vec<InternalStatsRow>, Vec<InternalStatsRow>, Option<String>)> {
        if !self.domains.contains_key(source_domain) {
            let loaded =
                load_statistics_rows_for_domain(connection, item_key, variant_key, source_domain)?;
            self.domains.insert(source_domain, loaded);
        }
        Ok(self
            .domains
            .get(source_domain)
            .expect("source domain was just inserted"))
    }
}

fn load_chart_statistics_rows(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    domain_key: AnalyticsDomainKey,
) -> Result<(Vec<InternalStatsRow>, Vec<InternalStatsRow>, Option<String>)> {
    let mut cache = StatisticsRowCache::default();
    load_chart_statistics_rows_cached(&mut cache, connection, item_key, variant_key, domain_key)
}

/// `load_chart_statistics_rows` with the per-request row cache made explicit, for callers that
/// ask for more than one domain.
fn load_chart_statistics_rows_cached(
    cache: &mut StatisticsRowCache,
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    domain_key: AnalyticsDomainKey,
) -> Result<(Vec<InternalStatsRow>, Vec<InternalStatsRow>, Option<String>)> {
    let domain_cutoff = now_utc() - domain_key.lookback();
    let recent_cutoff = now_utc() - TimeDuration::hours(48);
    let source_domains = match domain_key {
        AnalyticsDomainKey::FortyEightHours => vec!["48hours"],
        AnalyticsDomainKey::SevenDays
        | AnalyticsDomainKey::ThirtyDays
        | AnalyticsDomainKey::NinetyDays => {
            vec!["90days", "48hours"]
        }
    };

    let mut closed_rows = Vec::new();
    let mut live_buy_rows = Vec::new();
    let mut latest_fetched_at = None;

    for source_domain in source_domains {
        let (domain_closed_rows, domain_live_buy_rows, fetched_at) =
            cache.source_domain(connection, item_key, variant_key, source_domain)?;
        latest_fetched_at = merge_latest_fetched_at(latest_fetched_at, fetched_at.clone());

        let include_row = |row: &&InternalStatsRow| -> bool {
            if row.bucket_at < domain_cutoff {
                return false;
            }

            if source_domain == "90days" {
                return row.bucket_at < recent_cutoff;
            }

            true
        };

        closed_rows.extend(domain_closed_rows.iter().filter(include_row).cloned());
        live_buy_rows.extend(domain_live_buy_rows.iter().filter(include_row).cloned());
    }

    closed_rows.sort_by_key(|row| row.bucket_at);
    live_buy_rows.sort_by_key(|row| row.bucket_at);

    Ok((closed_rows, live_buy_rows, latest_fetched_at))
}

/// `load_chart_statistics_rows_cached` with `stats_history` merged in, for the **chart series
/// only**: hourly detail beyond 48 hours where the history holds it (WSHistory backfills every
/// item's last month), Warframe.Market's daily rows where it does not.
///
/// Per source and UTC day, the history's rows replace the cache's when the history has any for
/// that day, so no day is counted at two resolutions. The price zones deliberately keep reading
/// `load_chart_statistics_rows_cached`: switching them changes verdicts (`ACTION_RULE_VERSION`,
/// the track record), which waits for a measured comparison (handoff, known gaps).
fn load_chart_statistics_rows_with_history(
    cache: &mut StatisticsRowCache,
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    domain_key: AnalyticsDomainKey,
) -> Result<(Vec<InternalStatsRow>, Vec<InternalStatsRow>, Option<String>)> {
    let (closed_rows, live_buy_rows, latest_fetched_at) =
        load_chart_statistics_rows_cached(cache, connection, item_key, variant_key, domain_key)?;
    if matches!(domain_key, AnalyticsDomainKey::FortyEightHours) {
        return Ok((closed_rows, live_buy_rows, latest_fetched_at));
    }
    let now = now_utc();
    let history = crate::stats_history::load_best(
        connection,
        item_key,
        variant_key,
        now - domain_key.lookback(),
        now + TimeDuration::hours(1),
    )
    .unwrap_or_default();
    if history.is_empty() {
        return Ok((closed_rows, live_buy_rows, latest_fetched_at));
    }
    let history_fetched_at = crate::stats_history::latest_fetched_at(connection, item_key, variant_key)
        .ok()
        .flatten()
        .and_then(|ts| OffsetDateTime::from_unix_timestamp(ts).ok())
        .and_then(|moment| format_timestamp(moment).ok());
    let latest_fetched_at = merge_latest_fetched_at(latest_fetched_at, history_fetched_at);

    let pick = |source: &str, legacy: Vec<InternalStatsRow>| -> Vec<InternalStatsRow> {
        let from_history: Vec<InternalStatsRow> =
            history.iter().filter(|row| row.source_kind == source).cloned().collect();
        let history_days: HashSet<i64> = from_history
            .iter()
            .map(|row| row.bucket_at.unix_timestamp().div_euclid(crate::stats_history::DAY))
            .collect();
        let mut merged: Vec<InternalStatsRow> = legacy
            .into_iter()
            .filter(|row| {
                !history_days.contains(&row.bucket_at.unix_timestamp().div_euclid(crate::stats_history::DAY))
            })
            .chain(from_history)
            .collect();
        merged.sort_by_key(|row| row.bucket_at);
        merged
    };
    Ok((pick("closed", closed_rows), pick("live_buy", live_buy_rows), latest_fetched_at))
}

fn latest_statistics_fetch_timestamp(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
) -> Result<Option<OffsetDateTime>> {
    let fetched_at = connection
        .query_row(
            "SELECT MAX(fetched_at)
             FROM statistics_cache
             WHERE item_key = ?1
               AND variant_key = ?2",
            params![item_key, variant_key],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();

    Ok(fetched_at.and_then(|value| parse_timestamp(&value)))
}

#[allow(dead_code)]
fn ensure_statistics_cached_for_scan<C>(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    mut is_cancelled: C,
) -> Result<bool>
where
    C: FnMut() -> bool,
{
    let needs_refresh = !statistics_cache_is_usable(
        connection,
        item_key,
        variant_key,
        AnalyticsDomainKey::ThirtyDays,
    )? || latest_statistics_fetch_timestamp(connection, item_key, variant_key)?
        .map(|value| (now_utc() - value) >= TimeDuration::hours(SCANNER_STATS_FRESHNESS_HOURS))
        .unwrap_or(true);

    if !needs_refresh {
        return Ok(false);
    }

    if let Err(error) = fetch_and_cache_statistics_impl(
        connection,
        item_key,
        slug,
        variant_key,
        RequestPriority::Low,
        Some(Duration::from_secs(SCANNER_WFM_STATS_TIMEOUT_SECONDS)),
        || is_cancelled(),
    ) {
        if statistics_cache_is_usable(
            connection,
            item_key,
            variant_key,
            AnalyticsDomainKey::ThirtyDays,
        )? {
            return Ok(false);
        }

        return Err(error);
    }
    Ok(true)
}

// ---------------------------------------------------------------------------
// Scanner HTTP–SQLite pipeline helpers
// ---------------------------------------------------------------------------

/// Fetches WFM statistics for one item over the scheduler and returns the
/// parsed rows as a [`WriteTask`], without touching SQLite at all.
/// The caller is responsible for persisting the rows (via the writer thread).
fn fetch_statistics_for_pipeline<C>(
    item_key: &str,
    slug: &str,
    variant_key: &str,
    mut is_cancelled: C,
) -> Result<WriteTask>
where
    C: FnMut() -> bool,
{
    let client = shared_wfm_client()?;
    let builder = client
        .get(format!("{WFM_API_BASE_URL_V1}/items/{slug}/statistics"))
        .header("User-Agent", WFM_USER_AGENT)
        .header("Language", WFM_LANGUAGE_HEADER)
        .header("Platform", WFM_PLATFORM_HEADER)
        .header("Crossplay", WFM_CROSSPLAY_HEADER)
        .timeout(Duration::from_secs(SCANNER_WFM_STATS_TIMEOUT_SECONDS));

    let response = execute_wfm_bytes_request(
        builder,
        RequestPriority::Low,
        "request WFM statistics",
        Some(scoped_wfm_coalesce_key(
            "statistics",
            RequestPriority::Low,
            slug,
        )),
        Some(Duration::from_secs(SCANNER_WFM_STATS_TIMEOUT_SECONDS)),
        || is_cancelled(),
    )?;

    if response.status < 200 || response.status >= 300 {
        return Err(extract_wfm_error_body("WFM statistics request", &response));
    }

    let payload = serde_json::from_slice::<WfmStatisticsApiResponse>(&response.body)
        .context("failed to parse WFM statistics response")?;

    let fetched_at = format_timestamp(now_utc())?;
    let mut rows_by_domain = HashMap::<String, Vec<InternalStatsRow>>::new();

    for (domain_key, rows) in payload.payload.statistics_closed {
        let filtered = filter_variant_statistics_rows(rows, variant_key);
        rows_by_domain
            .entry(domain_key)
            .or_default()
            .extend(normalize_statistics_rows(filtered, "closed"));
    }

    for (domain_key, rows) in payload.payload.statistics_live {
        let filtered = filter_variant_statistics_rows(rows, variant_key);
        let grouped = filtered.into_iter().fold(
            HashMap::<String, Vec<WfmStatisticsRowApi>>::new(),
            |mut acc, row| {
                let kind = match row.order_type.as_deref() {
                    Some("buy") => "live_buy",
                    _ => "live_sell",
                };
                acc.entry(kind.to_string()).or_default().push(row);
                acc
            },
        );
        for (source_kind, source_rows) in grouped {
            rows_by_domain
                .entry(domain_key.clone())
                .or_default()
                .extend(normalize_statistics_rows(source_rows, &source_kind));
        }
    }

    Ok(WriteTask {
        item_key: item_key.to_string(),
        slug: slug.to_string(),
        variant_key: variant_key.to_string(),
        fetched_at,
        rows_by_domain,
    })
}

/// Derives the live-sell reference price directly from in-memory parsed rows,
/// mirroring the SQLite query in `latest_live_sell_reference_price`.
fn live_sell_price_from_rows(
    rows_by_domain: &HashMap<String, Vec<InternalStatsRow>>,
) -> Option<f64> {
    rows_by_domain
        .get("48hours")?
        .iter()
        .filter(|r| r.source_kind == "live_sell")
        .max_by_key(|r| r.bucket_at)
        .and_then(|r| {
            r.min_price
                .or(r.median)
                .or(r.avg_price)
                .or(r.wa_price)
                .or(r.closed_price)
                .or(r.open_price)
        })
}

/// Computes a [`ScannerPriceModel`] entirely from in-memory parsed rows,
/// replicating the logic of `build_statistics_price_model` without any SQLite
/// reads.  Used by the pipeline path so that the main scan loop never has to
/// wait for a SQLite read-back after an HTTP fetch.
fn build_price_model_from_rows(
    rows_by_domain: &HashMap<String, Vec<InternalStatsRow>>,
) -> Option<ScannerPriceModel> {
    // Mirror the time-range filtering that `load_chart_statistics_rows` applies
    // for ThirtyDays: include rows from both source domains within the last
    // 30 days, but exclude the most recent 48 h from the 90-day domain to
    // avoid double-counting with the 48-hour domain.
    let domain_cutoff = now_utc() - AnalyticsDomainKey::ThirtyDays.lookback();
    let recent_cutoff = now_utc() - TimeDuration::hours(48);

    let mut closed_rows: Vec<InternalStatsRow> = Vec::new();
    for source_domain in ["90days", "48hours"] {
        if let Some(rows) = rows_by_domain.get(source_domain) {
            for row in rows {
                if row.bucket_at < domain_cutoff {
                    continue;
                }
                if source_domain == "90days" && row.bucket_at >= recent_cutoff {
                    continue;
                }
                if row.source_kind == "closed" {
                    closed_rows.push(row.clone());
                }
            }
        }
    }
    closed_rows.sort_by_key(|r| r.bucket_at);

    if closed_rows.is_empty() {
        return None;
    }

    let anchors = build_historical_zone_anchors(&closed_rows);
    let zone_bands = anchors.as_ref().and_then(|a| {
        compute_zone_bands(
            a.support_floor.or(a.fair_low),
            a.fair_high,
            a.support_recurrence,
            a.fair_center,
        )
    });
    let chart_points = resample_rows(
        &closed_rows,
        &[],
        AnalyticsDomainKey::ThirtyDays,
        AnalyticsBucketSizeKey::TwentyFourHours,
    );
    let confidence_summary = if let Some(a) = anchors.as_ref() {
        build_zone_confidence(&chart_points, a.fair_low, a.fair_high)
    } else {
        build_confidence_summary("low", vec!["Thin history".to_string()])
    };
    let current_stats_price = live_sell_price_from_rows(rows_by_domain).map(round_platinum);
    let (liquidity_score, sale_state) = score_stats_liquidity(&closed_rows);
    let recommended_entry_price = recommended_entry_price_from_zone(zone_bands.as_ref());
    let shared_exit_pricing = build_shared_exit_pricing(
        recommended_entry_price,
        &closed_rows,
        zone_bands.as_ref(),
        None,
        None,
        &[],
    );

    Some(ScannerPriceModel {
        entry_low: shared_exit_pricing
            .zone_bands
            .as_ref()
            .map(|e| round_platinum(e.entry_low)),
        entry_high: shared_exit_pricing
            .zone_bands
            .as_ref()
            .map(|e| round_platinum(e.entry_high)),
        recommended_entry_price,
        exit_low: shared_exit_pricing
            .zone_bands
            .as_ref()
            .map(|e| round_platinum(e.exit_low)),
        exit_high: shared_exit_pricing
            .zone_bands
            .as_ref()
            .map(|e| round_platinum(e.exit_high)),
        recommended_exit_price: shared_exit_pricing.recommended_exit_price,
        current_stats_price,
        liquidity_score,
        sale_state,
        confidence_summary,
    })
}

/// Parses a `price_history_daily` day string (`"YYYY-MM-DD"`) into midnight UTC, so a bulk
/// history row can stand in for a live statistics row's `bucket_at`.
fn parse_history_day(day: &str) -> Result<OffsetDateTime> {
    let format = time::format_description::parse("[year]-[month]-[day]")
        .context("failed to build the history-day format")?;
    let date = time::Date::parse(day, &format)
        .with_context(|| format!("failed to parse history day '{day}'"))?;
    Ok(date.midnight().assume_utc())
}

/// Reads one item's `closed` (actually-traded) rows out of `price_history_daily` — the
/// WSHistory/relics.run bulk backfill, see `price_history.rs` — shaped as [`InternalStatsRow`]s
/// so they can feed [`build_price_model_from_rows`] exactly like a live scan's rows would.
/// `variant_key` is `"base"` for every set and set component; nothing in a set has a rank,
/// subtype or star count.
fn load_closed_history_rows(connection: &Connection, item_key: &str) -> Result<Vec<InternalStatsRow>> {
    let mut statement = connection.prepare(
        "SELECT day, volume, min_price, max_price, open_price, closed_price, avg_price,
                wa_price, median, moving_avg, donch_top, donch_bot
         FROM price_history_daily
         WHERE item_key = ?1 AND variant_key = 'base' AND order_type = 'closed'
         ORDER BY day",
    )?;
    let rows = statement
        .query_map(params![item_key], |row| {
            let day: String = row.get(0)?;
            Ok((
                day,
                row.get::<_, f64>(1)?,
                row.get::<_, Option<f64>>(2)?,
                row.get::<_, Option<f64>>(3)?,
                row.get::<_, Option<f64>>(4)?,
                row.get::<_, Option<f64>>(5)?,
                row.get::<_, Option<f64>>(6)?,
                row.get::<_, Option<f64>>(7)?,
                row.get::<_, Option<f64>>(8)?,
                row.get::<_, Option<f64>>(9)?,
                row.get::<_, Option<f64>>(10)?,
                row.get::<_, Option<f64>>(11)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut internal_rows = Vec::with_capacity(rows.len());
    for (
        day,
        volume,
        min_price,
        max_price,
        open_price,
        closed_price,
        avg_price,
        wa_price,
        median,
        moving_avg,
        donch_top,
        donch_bot,
    ) in rows
    {
        internal_rows.push(InternalStatsRow {
            bucket_at: parse_history_day(&day)?,
            source_kind: "closed".to_string(),
            volume,
            min_price,
            max_price,
            open_price,
            closed_price,
            avg_price,
            wa_price,
            median,
            moving_avg,
            donch_top,
            donch_bot,
        });
    }
    Ok(internal_rows)
}

/// Builds a [`ScannerPriceModel`] for one item from the durable 30-day history backfill alone —
/// no live WFM fetch, no dependency on a completed arbitrage scan. Bucketed into the same
/// `"48hours"` / `"90days"` domains `build_price_model_from_rows` expects, so a fresh day's row
/// is not dropped by its double-counting guard against a `"48hours"` domain that, here, was
/// never actually fetched.
fn history_only_price_model(connection: &Connection, item_key: &str) -> Result<Option<ScannerPriceModel>> {
    let rows = load_closed_history_rows(connection, item_key)?;
    if rows.is_empty() {
        return Ok(None);
    }
    let recent_cutoff = now_utc() - TimeDuration::hours(48);
    let mut rows_by_domain: HashMap<String, Vec<InternalStatsRow>> = HashMap::new();
    for row in rows {
        let domain = if row.bucket_at >= recent_cutoff { "48hours" } else { "90days" };
        rows_by_domain.entry(domain.to_string()).or_default().push(row);
    }
    Ok(build_price_model_from_rows(&rows_by_domain))
}

/// Buy and sell prices for one item, from data already on disk — never a network call.
pub(crate) struct CachedItemPrices {
    /// What buying one costs: the median sale (`sale_price`).
    pub buy: Option<f64>,
    /// What selling one brings.
    pub sell: Option<f64>,
    /// True when Warframe.Market's statistics were fetched within the scanner's freshness window,
    /// false when the price rests on the daily files.
    pub live: bool,
}

/// Prices one item for the Ducats board, which has to price every prime part at once and so
/// cannot afford a WFM call each.
pub(crate) fn cached_item_prices(
    connection: &Connection,
    prices: &mut crate::sale_price::SalePrices<'_>,
    item_key: &str,
) -> Result<Option<CachedItemPrices>> {
    let Some(sale) = prices.get(item_key, "base") else {
        return Ok(None);
    };
    let live = latest_statistics_fetch_timestamp(connection, item_key, "base")?
        .map(|ts| (now_utc() - ts) < TimeDuration::hours(SCANNER_STATS_FRESHNESS_HOURS))
        .unwrap_or(false);
    Ok(Some(CachedItemPrices { buy: Some(sale.median), sell: Some(sale.sell), live }))
}

/// Populates the Set Completion Planner from the durable 30-day price-history backfill
/// (WSHistory/relics.run) rather than requiring a completed arbitrage scan first. The scan
/// exists to hunt for live opportunities and needs fresh orderbook data for that; the planner
/// only needs to know roughly what a set and its parts are worth, which the daily backfill
/// already answers from first launch — see `catalog_build_derivation` and `price_book.rs` for
/// the same "derive from what we already have" pattern applied to the catalog and inventory
/// valuation respectively.
pub(crate) fn build_set_completion_from_history(
    app: &tauri::AppHandle,
) -> Result<Vec<ArbitrageScannerSetEntry>> {
    let catalog_connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let observatory_connection = open_market_observatory_database(app)?;
    let scanned_sets = load_scanner_sets_from_map(app, &catalog_connection)?;

    let mut prices = crate::sale_price::SalePrices::new(&observatory_connection);
    let mut results = Vec::with_capacity(scanned_sets.len());
    for (set_root, components) in &scanned_sets {
        let set_model = history_only_price_model(&observatory_connection, &set_root.item_key)?;
        let mut component_models = Vec::with_capacity(components.len());
        for component in components {
            let model = match &component.component_item_key {
                Some(item_key) => history_only_price_model(&observatory_connection, item_key)?,
                None => None,
            };
            component_models.push(model);
        }
        let mut entry = build_arbitrage_set_entry(
            set_root,
            set_model.as_ref(),
            components,
            &component_models,
        );
        reprice_set_entry(&mut entry, &mut prices);
        results.push(entry);
    }
    Ok(results)
}

#[tauri::command]
pub async fn get_set_completion_catalog(
    app: tauri::AppHandle,
) -> Result<Vec<ArbitrageScannerSetEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || build_set_completion_from_history(&app))
        .await
        .map_err(|error| format!("failed to join set-completion history worker: {error}"))?
        .map_err(|error| error.to_string())
}

/// Persists one [`WriteTask`] to SQLite inside a single transaction.
/// Called exclusively from the background writer thread.
fn write_statistics_task(connection: &Connection, task: &WriteTask) -> Result<()> {
    connection.execute_batch("BEGIN")?;
    let result = (|| -> Result<()> {
        for (domain_key, rows) in &task.rows_by_domain {
            insert_statistics_rows_for_domain(
                connection,
                &task.item_key,
                &task.slug,
                &task.variant_key,
                domain_key,
                rows,
                &task.fetched_at,
            )?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = connection.execute_batch("ROLLBACK");
        return result;
    }
    connection.execute_batch("COMMIT")?;
    Ok(())
}

/// Entry point for the background statistics writer thread.
/// Receives [`WriteTask`] items from the scan pipeline via `rx`, writing each
/// to SQLite in a single transaction.  Exits when the channel closes (all
/// senders have been dropped).
fn run_statistics_writer(db_path: PathBuf, rx: mpsc::Receiver<WriteTask>) {
    let connection = match Connection::open(&db_path) {
        Ok(conn) => conn,
        Err(error) => {
            eprintln!("[scanner-writer] failed to open observatory db: {error}");
            return;
        }
    };
    let _ = connection.busy_timeout(Duration::from_secs(30));
    for task in rx {
        if let Err(error) = write_statistics_task(&connection, &task) {
            eprintln!(
                "[scanner-writer] failed to write statistics for '{}': {error}",
                task.slug
            );
        }
    }
}

fn latest_live_sell_reference_price(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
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
               AND domain_key = '48hours'
               AND source_kind = 'live_sell'
             ORDER BY bucket_at DESC
             LIMIT 1",
            params![item_key, variant_key],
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

fn score_stats_liquidity(rows: &[InternalStatsRow]) -> (f64, String) {
    if rows.is_empty() {
        return (20.0, "Thin".to_string());
    }

    let cutoff_48h = now_utc() - TimeDuration::hours(48);
    let cutoff_30d = now_utc() - TimeDuration::days(30);
    let recent_48h_volume = rows
        .iter()
        .filter(|row| row.bucket_at >= cutoff_48h)
        .map(|row| row.volume)
        .sum::<f64>();
    let active_rows_30d = rows
        .iter()
        .filter(|row| row.bucket_at >= cutoff_30d && row.volume > 0.0)
        .count();
    let point_rows = resample_rows(
        rows,
        &[],
        AnalyticsDomainKey::ThirtyDays,
        AnalyticsBucketSizeKey::TwentyFourHours,
    );
    let (stability_score, _, _) = compute_stability(&point_rows);

    let activity_score = if recent_48h_volume >= 120.0 {
        100.0
    } else if recent_48h_volume >= 60.0 {
        80.0
    } else if recent_48h_volume >= 24.0 {
        60.0
    } else if recent_48h_volume >= 10.0 {
        40.0
    } else {
        20.0
    };

    let cadence_score = if active_rows_30d >= 20 {
        100.0
    } else if active_rows_30d >= 12 {
        80.0
    } else if active_rows_30d >= 6 {
        60.0
    } else if active_rows_30d >= 3 {
        40.0
    } else {
        20.0
    };

    let liquidity_score =
        ((activity_score * 0.5) + (cadence_score * 0.3) + (stability_score * 0.2))
            .clamp(20.0, 100.0);
    let sale_state = if liquidity_score >= 80.0 {
        "Fast mover"
    } else if liquidity_score >= 60.0 {
        "Healthy"
    } else if liquidity_score >= 40.0 {
        "Moderate"
    } else {
        "Thin"
    }
    .to_string();

    (liquidity_score, sale_state)
}

fn build_statistics_price_model(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
) -> Result<Option<ScannerPriceModel>> {
    let (closed_rows, _, _) = load_chart_statistics_rows(
        connection,
        item_key,
        variant_key,
        AnalyticsDomainKey::ThirtyDays,
    )?;
    if closed_rows.is_empty() {
        return Ok(None);
    }

    let anchors = build_historical_zone_anchors(&closed_rows);
    let zone_bands = anchors.as_ref().and_then(|entry| {
        compute_zone_bands(
            entry.support_floor.or(entry.fair_low),
            entry.fair_high,
            entry.support_recurrence,
            entry.fair_center,
        )
    });
    let chart_points = resample_rows(
        &closed_rows,
        &[],
        AnalyticsDomainKey::ThirtyDays,
        AnalyticsBucketSizeKey::TwentyFourHours,
    );
    let confidence_summary = if let Some(anchor_values) = anchors.as_ref() {
        build_zone_confidence(
            &chart_points,
            anchor_values.fair_low,
            anchor_values.fair_high,
        )
    } else {
        build_confidence_summary("low", vec!["Thin history".to_string()])
    };
    let current_stats_price =
        latest_live_sell_reference_price(connection, item_key, variant_key)?.map(round_platinum);
    let (liquidity_score, sale_state) = score_stats_liquidity(&closed_rows);
    let recommended_entry_price = recommended_entry_price_from_zone(zone_bands.as_ref());
    let shared_exit_pricing = build_shared_exit_pricing(
        recommended_entry_price,
        &closed_rows,
        zone_bands.as_ref(),
        None,
        None,
        &[],
    );

    Ok(Some(ScannerPriceModel {
        entry_low: shared_exit_pricing
            .zone_bands
            .as_ref()
            .map(|entry| round_platinum(entry.entry_low)),
        entry_high: shared_exit_pricing
            .zone_bands
            .as_ref()
            .map(|entry| round_platinum(entry.entry_high)),
        recommended_entry_price,
        exit_low: shared_exit_pricing
            .zone_bands
            .as_ref()
            .map(|entry| round_platinum(entry.exit_low)),
        exit_high: shared_exit_pricing
            .zone_bands
            .as_ref()
            .map(|entry| round_platinum(entry.exit_high)),
        recommended_exit_price: shared_exit_pricing.recommended_exit_price,
        current_stats_price,
        liquidity_score,
        sale_state,
        confidence_summary,
    }))
}

fn load_snapshot_chart_points(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
    domain_key: AnalyticsDomainKey,
    bucket_size_key: AnalyticsBucketSizeKey,
) -> Result<Vec<AnalyticsChartPoint>> {
    let cutoff = format_timestamp(now_utc() - domain_key.lookback())?;
    let mut statement = connection.prepare(
        "SELECT captured_at, lowest_sell, median_sell, highest_buy
         FROM orderbook_snapshots
         WHERE item_key = ?1
           AND variant_key = ?2
           AND seller_mode = ?3
           AND captured_at >= ?4
         ORDER BY captured_at ASC",
    )?;

    let rows = statement.query_map(params![item_key, variant_key, seller_mode, cutoff], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<f64>>(1)?,
            row.get::<_, Option<f64>>(2)?,
            row.get::<_, Option<f64>>(3)?,
        ))
    })?;

    let mut buckets = BTreeMap::<i64, Vec<(Option<f64>, Option<f64>, Option<f64>)>>::new();

    for row in rows {
        let (captured_at_raw, lowest_sell, median_sell, highest_buy) = row?;
        let Some(captured_at) = parse_timestamp(&captured_at_raw) else {
            continue;
        };
        let bucket_start = floor_timestamp(captured_at, bucket_size_key).unix_timestamp();
        buckets
            .entry(bucket_start)
            .or_default()
            .push((lowest_sell, median_sell, highest_buy));
    }

    Ok(buckets
        .into_iter()
        .map(|(bucket_start, bucket_rows)| {
            let lowest_values = bucket_rows
                .iter()
                .filter_map(|(lowest_sell, _, _)| *lowest_sell)
                .collect::<Vec<_>>();
            let highest_buy = bucket_rows
                .iter()
                .filter_map(|(_, _, highest_buy)| *highest_buy)
                .reduce(f64::max);
            let low_price = lowest_values.iter().copied().reduce(f64::min);

            // Snapshots are LIVE open listings, not confirmed closed trades. Only the
            // live floor (lowest_sell) and the live highest buy are genuine live signals
            // we want to surface. The closed-trade fields (median/average/OHLC candle)
            // must come exclusively from `statistics_cache` (closed sales) — emitting an
            // open-order median here is what spiked the latest bucket, since unsold
            // overpriced asks dominate the open book. Leave those None so the closed
            // chart line never absorbs open-order prices.
            AnalyticsChartPoint {
                bucket_at: format_timestamp(
                    OffsetDateTime::from_unix_timestamp(bucket_start).unwrap_or_else(|_| now_utc()),
                )
                .unwrap_or_default(),
                open_price: None,
                closed_price: None,
                low_price: None,
                high_price: None,
                lowest_sell: low_price,
                median_sell: None,
                moving_avg: None,
                weighted_avg: None,
                average_price: None,
                highest_buy,
                fair_value_low: None,
                fair_value_high: None,
                entry_zone: None,
                exit_zone: None,
                volume: 0.0,
            }
        })
        .collect())
}

fn merge_snapshot_chart_points(
    mut chart_points: Vec<AnalyticsChartPoint>,
    snapshot_points: Vec<AnalyticsChartPoint>,
) -> Vec<AnalyticsChartPoint> {
    let latest_snapshot_point = snapshot_points.last().cloned();
    let mut point_by_bucket = chart_points
        .drain(..)
        .map(|point| (point.bucket_at.clone(), point))
        .collect::<BTreeMap<_, _>>();

    for snapshot_point in snapshot_points {
        let entry = point_by_bucket
            .entry(snapshot_point.bucket_at.clone())
            .or_insert_with(|| snapshot_point.clone());

        if entry.open_price.is_none() {
            entry.open_price = snapshot_point.open_price;
        }
        if entry.closed_price.is_none() {
            entry.closed_price = snapshot_point.closed_price;
        }
        if entry.low_price.is_none() {
            entry.low_price = snapshot_point.low_price;
        }
        if entry.high_price.is_none() {
            entry.high_price = snapshot_point.high_price;
        }
        if entry.lowest_sell.is_none() {
            entry.lowest_sell = snapshot_point.lowest_sell;
        }
        if entry.median_sell.is_none() {
            entry.median_sell = snapshot_point.median_sell;
        }
        if entry.average_price.is_none() {
            entry.average_price = snapshot_point.average_price;
        }
        if entry.highest_buy.is_none() {
            entry.highest_buy = snapshot_point.highest_buy;
        }
        if entry.entry_zone.is_none() {
            entry.entry_zone = snapshot_point.entry_zone;
        }
        if entry.exit_zone.is_none() {
            entry.exit_zone = snapshot_point.exit_zone;
        }
    }

    if let Some(latest_snapshot_point) = latest_snapshot_point {
        if let Some(entry) = point_by_bucket.get_mut(&latest_snapshot_point.bucket_at) {
            // Only refresh the genuinely-live fields from the most recent snapshot.
            // The closed-trade fields (median/average/OHLC) are owned by the closed
            // statistics line and must not be overwritten with open-order values.
            entry.lowest_sell = latest_snapshot_point.lowest_sell.or(entry.lowest_sell);
            entry.highest_buy = latest_snapshot_point.highest_buy.or(entry.highest_buy);
        }
    }

    point_by_bucket.into_values().collect()
}

fn filter_supported_order(order: &WfmOrderRecord, variant_key: &str, seller_mode: &str) -> bool {
    if order.visible != Some(true) {
        return false;
    }

    if !seller_mode_allows_status(order.user.status.as_deref(), seller_mode) {
        return false;
    }

    match derive_variant_rank(variant_key) {
        Some(rank) => order.rank == Some(rank),
        None => order.rank.is_none(),
    }
}

fn normalize_order(order: WfmOrderRecord) -> Option<WfmDetailedOrder> {
    let username = order.user.ingame_name?;
    Some(WfmDetailedOrder {
        order_id: order.id,
        order_type: order.order_type,
        platinum: order.platinum,
        quantity: order.quantity.unwrap_or(1),
        per_trade: order.per_trade.unwrap_or(1),
        rank: order.rank,
        username,
        user_slug: order.user.slug,
        status: order.user.status,
        updated_at: order.updated_at,
    })
}

fn median_price(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }

    let middle = values.len() / 2;
    if values.len() % 2 == 0 {
        Some((values[middle - 1] + values[middle]) / 2.0)
    } else {
        Some(values[middle])
    }
}

fn build_depth_levels(orders: &[WfmDetailedOrder], side: &str) -> Vec<MarketDepthLevel> {
    let mut aggregated: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
    for order in orders {
        let price_key = order.platinum.round() as i64;
        let entry = aggregated.entry(price_key).or_insert((0, 0));
        entry.0 += order.quantity;
        entry.1 += 1;
    }

    let mut levels = aggregated
        .into_iter()
        .map(|(price_key, (quantity, order_count))| MarketDepthLevel {
            side: side.to_string(),
            price: price_key as f64,
            quantity,
            order_count,
            band_kind: "top".to_string(),
        })
        .collect::<Vec<_>>();

    if side == "sell" {
        levels.sort_by(|left, right| left.price.total_cmp(&right.price));
    } else {
        levels.sort_by(|left, right| right.price.total_cmp(&left.price));
    }
    levels.truncate(6);
    levels
}

fn compute_pressure_ratio(
    buy_quantity: i64,
    sell_quantity: i64,
    buy_count: i64,
    sell_count: i64,
) -> Option<f64> {
    if sell_quantity <= 0 || sell_count <= 0 {
        return None;
    }

    let quantity_ratio = buy_quantity as f64 / sell_quantity as f64;
    let count_ratio = if sell_count <= 0 {
        0.0
    } else {
        buy_count as f64 / sell_count as f64
    };

    Some((quantity_ratio * 0.65) + (count_ratio * 0.35))
}

/// Minimum number of live buy (WTB) orders before the pressure ratio is trusted
/// to read anything other than "Balanced". On Warframe.Market most trading happens
/// by buyers browsing WTS listings rather than posting WTB, so buy-side books are
/// frequently 0–2 orders deep. A pressure ratio built on that little data is noise,
/// not signal, and would otherwise swing the action card to Entry/Exit Pressure on a
/// single stale WTB listing.
const MIN_BUY_ORDERS_FOR_PRESSURE: i64 = 5;

fn pressure_label(pressure_ratio: Option<f64>, buy_order_count: i64) -> String {
    // Gate the directional reading behind a minimum buy-order count. Below it, the
    // book is too thin on the demand side to infer pressure, so report Balanced.
    if buy_order_count < MIN_BUY_ORDERS_FOR_PRESSURE {
        return "Balanced".to_string();
    }
    match pressure_ratio {
        Some(value) if value >= 1.1 => "Entry Pressure".to_string(),
        Some(value) if value <= 0.9 => "Exit Pressure".to_string(),
        Some(_) => "Balanced".to_string(),
        None => "Balanced".to_string(),
    }
}

fn build_market_snapshot(
    captured_at: &str,
    sell_orders: &[WfmDetailedOrder],
    buy_orders: &[WfmDetailedOrder],
) -> MarketSnapshot {
    let mut sorted_sell_prices = sell_orders
        .iter()
        .map(|entry| entry.platinum)
        .collect::<Vec<_>>();
    sorted_sell_prices.sort_by(|left, right| left.total_cmp(right));
    let mut sorted_buy_prices = buy_orders
        .iter()
        .map(|entry| entry.platinum)
        .collect::<Vec<_>>();
    sorted_buy_prices.sort_by(|left, right| right.total_cmp(left));

    let lowest_sell = sorted_sell_prices.first().copied();
    let median_sell = median_price(&sorted_sell_prices);
    let highest_buy = sorted_buy_prices.first().copied();
    let spread = match (lowest_sell, highest_buy) {
        (Some(sell), Some(buy)) => Some(sell - buy),
        _ => None,
    };
    let spread_pct = match (spread, lowest_sell) {
        (Some(value), Some(lowest)) if lowest > 0.0 => Some((value / lowest) * 100.0),
        _ => None,
    };

    let near_floor_seller_count = lowest_sell
        .map(|floor| {
            sell_orders
                .iter()
                .filter(|order| order.platinum <= floor + 2.0)
                .count() as i64
        })
        .unwrap_or(0);
    let near_floor_quantity = lowest_sell
        .map(|floor| {
            sell_orders
                .iter()
                .filter(|order| order.platinum <= floor + 2.0)
                .map(|order| order.quantity)
                .sum()
        })
        .unwrap_or(0);
    let sell_quantity = sell_orders.iter().map(|order| order.quantity).sum();
    let buy_quantity = buy_orders.iter().map(|order| order.quantity).sum();
    let sell_order_count = sell_orders.len() as i64;
    let buy_order_count = buy_orders.len() as i64;

    let unique_sell_users = sell_orders
        .iter()
        .map(|order| {
            order
                .user_slug
                .clone()
                .unwrap_or_else(|| order.username.to_lowercase())
        })
        .collect::<HashSet<_>>()
        .len() as i64;
    let unique_buy_users = buy_orders
        .iter()
        .map(|order| {
            order
                .user_slug
                .clone()
                .unwrap_or_else(|| order.username.to_lowercase())
        })
        .collect::<HashSet<_>>()
        .len() as i64;
    let pressure_ratio = compute_pressure_ratio(
        buy_quantity,
        sell_quantity,
        buy_order_count,
        sell_order_count,
    );

    let sell_levels = build_depth_levels(sell_orders, "sell");
    let buy_levels = build_depth_levels(buy_orders, "buy");
    let depth_levels = sell_levels
        .iter()
        .cloned()
        .chain(buy_levels.iter().cloned())
        .collect::<Vec<_>>();
    let entry_depth = buy_levels
        .iter()
        .take(3)
        .map(|level| level.quantity as f64)
        .sum::<f64>();
    let exit_depth = sell_levels
        .iter()
        .take(3)
        .map(|level| level.quantity as f64)
        .sum::<f64>();

    MarketSnapshot {
        captured_at: captured_at.to_string(),
        lowest_sell,
        median_sell,
        highest_buy,
        spread,
        spread_pct,
        sell_order_count,
        sell_quantity,
        buy_order_count,
        buy_quantity,
        near_floor_seller_count,
        near_floor_quantity,
        unique_sell_users,
        unique_buy_users,
        pressure_ratio,
        entry_depth,
        exit_depth,
        depth_levels,
    }
}

fn fetch_filtered_orders_with_cancel<C>(
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    priority: RequestPriority,
    request_label: &str,
    mut is_cancelled: C,
) -> Result<(
    Option<String>,
    Vec<WfmDetailedOrder>,
    Vec<WfmDetailedOrder>,
    MarketSnapshot,
)>
where
    C: FnMut() -> bool,
{
    let client = shared_wfm_client()?;
    let request_timeout = Some(Duration::from_secs(WFM_DEFAULT_REQUEST_TIMEOUT_SECONDS));
    let response = execute_wfm_bytes_request(
        client
            .get(format!("{WFM_API_BASE_URL_V2}/orders/item/{slug}"))
            .header("User-Agent", WFM_USER_AGENT)
            .header("Language", WFM_LANGUAGE_HEADER)
            .header("Platform", WFM_PLATFORM_HEADER)
            .header("Crossplay", WFM_CROSSPLAY_HEADER),
        priority,
        request_label,
        Some(scoped_wfm_orders_coalesce_key(
            priority,
            slug,
            variant_key,
            seller_mode,
        )),
        request_timeout,
        || is_cancelled(),
    )?;
    if response.status < 200 || response.status >= 300 {
        return Err(extract_wfm_error_body("WFM orders request", &response));
    }
    let payload = serde_json::from_slice::<WfmOrdersApiResponse>(&response.body)
        .context("failed to parse WFM orders response")?;

    let mut sell_orders = Vec::new();
    let mut buy_orders = Vec::new();

    for order in payload.data {
        if !filter_supported_order(&order, variant_key, seller_mode) {
            continue;
        }
        let Some(normalized) = normalize_order(order) else {
            continue;
        };

        if normalized.order_type == "sell" {
            sell_orders.push(normalized);
        } else if normalized.order_type == "buy" {
            buy_orders.push(normalized);
        }
    }

    sell_orders.sort_by(|left, right| {
        left.platinum.total_cmp(&right.platinum).then_with(|| {
            left.username
                .to_lowercase()
                .cmp(&right.username.to_lowercase())
        })
    });
    buy_orders.sort_by(|left, right| {
        right.platinum.total_cmp(&left.platinum).then_with(|| {
            left.username
                .to_lowercase()
                .cmp(&right.username.to_lowercase())
        })
    });

    let captured_at = format_timestamp(now_utc())?;
    let snapshot = build_market_snapshot(&captured_at, &sell_orders, &buy_orders);
    Ok((payload.api_version, sell_orders, buy_orders, snapshot))
}

fn fetch_filtered_orders(
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    priority: RequestPriority,
) -> Result<(
    Option<String>,
    Vec<WfmDetailedOrder>,
    Vec<WfmDetailedOrder>,
    MarketSnapshot,
)> {
    fetch_filtered_orders_with_cancel(
        slug,
        variant_key,
        seller_mode,
        priority,
        "request WFM orders",
        || false,
    )
}

fn fetch_filtered_orders_labeled(
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    priority: RequestPriority,
    request_label: &str,
) -> Result<(
    Option<String>,
    Vec<WfmDetailedOrder>,
    Vec<WfmDetailedOrder>,
    MarketSnapshot,
)> {
    fetch_filtered_orders_with_cancel(
        slug,
        variant_key,
        seller_mode,
        priority,
        request_label,
        || false,
    )
}

fn persist_snapshot(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    snapshot: &MarketSnapshot,
) -> Result<()> {
    connection.execute(
        "INSERT INTO orderbook_snapshots (
           item_key,
           slug,
           variant_key,
           seller_mode,
           captured_at,
           lowest_sell,
           median_sell,
           highest_buy,
           spread,
           spread_pct,
           sell_order_count,
           sell_quantity,
           buy_order_count,
           buy_quantity,
           near_floor_seller_count,
           near_floor_quantity,
           unique_sell_users,
           unique_buy_users,
           pressure_ratio,
           entry_depth,
           exit_depth
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
        params![
            item_key,
            slug,
            variant_key,
            seller_mode,
            snapshot.captured_at,
            snapshot.lowest_sell,
            snapshot.median_sell,
            snapshot.highest_buy,
            snapshot.spread,
            snapshot.spread_pct,
            snapshot.sell_order_count,
            snapshot.sell_quantity,
            snapshot.buy_order_count,
            snapshot.buy_quantity,
            snapshot.near_floor_seller_count,
            snapshot.near_floor_quantity,
            snapshot.unique_sell_users,
            snapshot.unique_buy_users,
            snapshot.pressure_ratio,
            snapshot.entry_depth,
            snapshot.exit_depth,
        ],
    )?;

    let snapshot_id = connection.last_insert_rowid();
    connection.execute(
        "DELETE FROM orderbook_snapshot_levels WHERE snapshot_id = ?1",
        params![snapshot_id],
    )?;

    let mut level_statement = connection.prepare(
        "INSERT INTO orderbook_snapshot_levels (
           snapshot_id,
           side,
           price,
           quantity,
           order_count,
           band_kind
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for level in &snapshot.depth_levels {
        level_statement.execute(params![
            snapshot_id,
            level.side,
            level.price,
            level.quantity,
            level.order_count,
            level.band_kind
        ])?;
    }

    Ok(())
}

/// Order-book snapshots are never deleted, only thinned as they age (user decision 2026-12-16):
///
/// | Age | Kept |
/// |---|---|
/// | up to 30 days | every snapshot (one per tracked item every few minutes) |
/// | 30 to 180 days | the first snapshot of each hour, per item, variant and seller mode |
/// | beyond 180 days | the first snapshot of each day, forever |
///
/// Nothing reads snapshots older than 30 days today (the recent-pattern signals take the last
/// 12, the time-of-day grid 30 days), so thinning changes no figure. A thinned snapshot keeps its
/// price levels. Runs from the daily history pass, not on every snapshot write.
pub(crate) fn thin_old_snapshots(connection: &mut Connection, now: OffsetDateTime) -> Result<usize> {
    let hourly_cutoff = format_timestamp(now - TimeDuration::days(SNAPSHOT_RETENTION_DAYS))?;
    let daily_cutoff = format_timestamp(now - TimeDuration::days(SNAPSHOT_THIN_DAILY_AFTER_DAYS))?;
    let transaction = connection.transaction()?;
    transaction.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS snapshot_thin_victims (snapshot_id INTEGER PRIMARY KEY);
         DELETE FROM snapshot_thin_victims;",
    )?;
    // `substr(captured_at, 1, N)` groups RFC 3339 stamps by hour (13) or day (10).
    for (newer_than, older_than, prefix) in [
        (Some(daily_cutoff.as_str()), hourly_cutoff.as_str(), 13),
        (None, daily_cutoff.as_str(), 10),
    ] {
        transaction.execute(
            &format!(
                "INSERT OR IGNORE INTO snapshot_thin_victims (snapshot_id)
                 SELECT snapshot_id FROM orderbook_snapshots
                 WHERE captured_at < ?1 AND (?2 IS NULL OR captured_at >= ?2)
                   AND snapshot_id NOT IN (
                     SELECT MIN(snapshot_id) FROM orderbook_snapshots
                     WHERE captured_at < ?1 AND (?2 IS NULL OR captured_at >= ?2)
                     GROUP BY item_key, variant_key, seller_mode, substr(captured_at, 1, {prefix}))"
            ),
            params![older_than, newer_than],
        )?;
    }
    transaction.execute(
        "DELETE FROM orderbook_snapshot_levels
         WHERE snapshot_id IN (SELECT snapshot_id FROM snapshot_thin_victims)",
        [],
    )?;
    let thinned = transaction.execute(
        "DELETE FROM orderbook_snapshots
         WHERE snapshot_id IN (SELECT snapshot_id FROM snapshot_thin_victims)",
        [],
    )?;
    transaction.execute("DELETE FROM snapshot_thin_victims", [])?;
    transaction.commit()?;
    Ok(thinned)
}

fn update_tracking_row(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    variant_label: &str,
    sources: &BTreeSet<MarketTrackingSource>,
    force_due_now: bool,
    last_snapshot_at: Option<&str>,
) -> Result<()> {
    let now = format_timestamp(now_utc())?;
    let next_snapshot_at = if sources.is_empty() {
        None
    } else if force_due_now {
        Some(now.clone())
    } else {
        Some(format_timestamp(
            now_utc() + TimeDuration::minutes(TRACKING_SNAPSHOT_INTERVAL_MINUTES),
        )?)
    };

    connection.execute(
        "INSERT INTO tracked_items (
           item_key,
           slug,
           variant_key,
           seller_mode,
           variant_label,
           tracking_sources,
           first_tracked_at,
           last_tracked_at,
           last_snapshot_at,
           next_snapshot_at,
           is_active
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9, ?10)
         ON CONFLICT(item_key, slug, variant_key) DO UPDATE SET
           seller_mode = excluded.seller_mode,
           variant_label = excluded.variant_label,
           tracking_sources = excluded.tracking_sources,
           last_tracked_at = excluded.last_tracked_at,
           last_snapshot_at = COALESCE(excluded.last_snapshot_at, tracked_items.last_snapshot_at),
           next_snapshot_at = excluded.next_snapshot_at,
           is_active = excluded.is_active",
        params![
            item_key,
            slug,
            variant_key,
            seller_mode,
            variant_label,
            write_tracking_sources(sources)?,
            now,
            last_snapshot_at,
            next_snapshot_at,
            if sources.is_empty() { 0 } else { 1 }
        ],
    )?;

    Ok(())
}

fn get_existing_sources(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
) -> Result<BTreeSet<MarketTrackingSource>> {
    let raw_sources = connection
        .query_row(
            "SELECT tracking_sources
             FROM tracked_items
             WHERE item_key = ?1
               AND slug = ?2
               AND variant_key = ?3",
            params![item_key, slug, variant_key],
            |row| row.get::<_, String>(0),
        )
        .optional()?;

    Ok(raw_sources
        .as_deref()
        .map(read_tracking_sources)
        .unwrap_or_default())
}

fn get_tracking_seller_mode(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
) -> Result<String> {
    Ok(connection
        .query_row(
            "SELECT seller_mode
             FROM tracked_items
             WHERE item_key = ?1
               AND slug = ?2
               AND variant_key = ?3",
            params![item_key, slug, variant_key],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .unwrap_or_else(|| "ingame".to_string()))
}

fn capture_tracking_snapshot_with_priority(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    priority: RequestPriority,
) -> Result<MarketSnapshot> {
    let (_, _, snapshot) = capture_tracking_snapshot_with_orders_priority(
        connection,
        item_key,
        slug,
        variant_key,
        seller_mode,
        priority,
    )?;
    Ok(snapshot)
}

fn capture_tracking_snapshot_with_orders_priority(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    priority: RequestPriority,
) -> Result<(Vec<WfmDetailedOrder>, Vec<WfmDetailedOrder>, MarketSnapshot)> {
    let (_, sell_orders, buy_orders, snapshot) =
        fetch_filtered_orders(slug, variant_key, seller_mode, priority)?;
    persist_tracking_snapshot(connection, item_key, slug, variant_key, seller_mode, &snapshot)?;
    Ok((sell_orders, buy_orders, snapshot))
}

/// Persists a snapshot, prunes old rows, and bumps the tracking row as a single transaction.
/// The network fetch stays outside it (don't hold a write lock across I/O); the DB writes are
/// grouped so a failure between them can't leave a snapshot without its depth levels, or a
/// tracking row whose next_snapshot_at disagrees with what was actually saved.
///
/// Split out of the capture so a caller that already holds the fetched orders — the live
/// analytics build starts that request early, to overlap the statistics request — can persist
/// without fetching again.
fn persist_tracking_snapshot(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    snapshot: &MarketSnapshot,
) -> Result<()> {
    let tx = connection.unchecked_transaction()?;
    persist_snapshot(&tx, item_key, slug, variant_key, seller_mode, snapshot)?;
    update_tracking_row(
        &tx,
        item_key,
        slug,
        variant_key,
        seller_mode,
        &derive_variant_label(variant_key),
        &get_existing_sources(&tx, item_key, slug, variant_key)?,
        false,
        Some(snapshot.captured_at.as_str()),
    )?;
    tx.commit()?;
    Ok(())
}

fn capture_tracking_snapshot(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
) -> Result<MarketSnapshot> {
    capture_tracking_snapshot_with_priority(
        connection,
        item_key,
        slug,
        variant_key,
        seller_mode,
        RequestPriority::Medium,
    )
}

fn resolve_variants_from_catalog(
    app: &tauri::AppHandle,
    _item_key: &str,
    slug: &str,
) -> Result<Vec<MarketVariant>> {
    let connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let max_rank = connection
        .query_row(
            "SELECT max_rank
             FROM items
             WHERE slug = ?1
             LIMIT 1",
            params![slug],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten();

    if let Some(max_rank) = max_rank.filter(|value| *value > 0) {
        let mut variants = Vec::new();
        for rank in 0..=max_rank {
            variants.push(MarketVariant {
                key: format!("rank:{rank}"),
                label: format!("Rank {rank}"),
                rank: Some(rank),
                is_default: rank == 0,
            });
        }
        return Ok(variants);
    }

    Ok(vec![MarketVariant {
        key: "base".to_string(),
        label: "Base Market".to_string(),
        rank: None,
        is_default: true,
    }])
}

fn latest_snapshot_for_item(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
) -> Result<Option<MarketSnapshot>> {
    let snapshot_row = connection
        .query_row(
            "SELECT
               snapshot_id,
               captured_at,
               lowest_sell,
               median_sell,
               highest_buy,
               spread,
               spread_pct,
               sell_order_count,
               sell_quantity,
               buy_order_count,
               buy_quantity,
               near_floor_seller_count,
               near_floor_quantity,
               unique_sell_users,
               unique_buy_users,
               pressure_ratio,
               entry_depth,
               exit_depth
             FROM orderbook_snapshots
             WHERE item_key = ?1
               AND variant_key = ?2
               AND seller_mode = ?3
             ORDER BY captured_at DESC
             LIMIT 1",
            params![item_key, variant_key, seller_mode],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    MarketSnapshot {
                        captured_at: row.get(1)?,
                        lowest_sell: row.get(2)?,
                        median_sell: row.get(3)?,
                        highest_buy: row.get(4)?,
                        spread: row.get(5)?,
                        spread_pct: row.get(6)?,
                        sell_order_count: row.get(7)?,
                        sell_quantity: row.get(8)?,
                        buy_order_count: row.get(9)?,
                        buy_quantity: row.get(10)?,
                        near_floor_seller_count: row.get(11)?,
                        near_floor_quantity: row.get(12)?,
                        unique_sell_users: row.get(13)?,
                        unique_buy_users: row.get(14)?,
                        pressure_ratio: row.get(15)?,
                        entry_depth: row.get(16)?,
                        exit_depth: row.get(17)?,
                        depth_levels: Vec::new(),
                    },
                ))
            },
        )
        .optional()?;

    let Some((snapshot_id, mut snapshot)) = snapshot_row else {
        return Ok(None);
    };

    let mut statement = connection.prepare(
        "SELECT side, price, quantity, order_count, band_kind
         FROM orderbook_snapshot_levels
         WHERE snapshot_id = ?1
         ORDER BY
           CASE side WHEN 'sell' THEN 0 ELSE 1 END,
           CASE side WHEN 'sell' THEN price END ASC,
           CASE side WHEN 'buy' THEN price END DESC",
    )?;
    let rows = statement.query_map(params![snapshot_id], |row| {
        Ok(MarketDepthLevel {
            side: row.get(0)?,
            price: row.get(1)?,
            quantity: row.get(2)?,
            order_count: row.get(3)?,
            band_kind: row.get(4)?,
        })
    })?;
    snapshot.depth_levels = rows.collect::<std::result::Result<Vec<_>, _>>()?;

    Ok(Some(snapshot))
}

fn aggregate_weighted(values: impl Iterator<Item = (Option<f64>, f64)>) -> Option<f64> {
    let mut total_weight = 0.0;
    let mut total_value = 0.0;

    for (value, weight) in values {
        if let Some(value) = value {
            total_value += value * weight.max(1.0);
            total_weight += weight.max(1.0);
        }
    }

    if total_weight > 0.0 {
        Some(total_value / total_weight)
    } else {
        None
    }
}

fn row_low_anchor(row: &InternalStatsRow) -> Option<f64> {
    [
        row.min_price,
        row.open_price,
        row.closed_price,
        row.avg_price,
        row.wa_price,
        row.median,
        row.moving_avg,
    ]
    .into_iter()
    .flatten()
    .reduce(f64::min)
}

fn row_high_anchor(row: &InternalStatsRow) -> Option<f64> {
    [
        row.max_price,
        row.open_price,
        row.closed_price,
        row.avg_price,
        row.wa_price,
        row.median,
        row.moving_avg,
        row.donch_top,
    ]
    .into_iter()
    .flatten()
    .reduce(f64::max)
}

fn row_median_anchor(row: &InternalStatsRow) -> Option<f64> {
    row.median
        .or(row.wa_price)
        .or(row.avg_price)
        .or(row.closed_price)
        .or(row.open_price)
        .or(row.moving_avg)
        .or(row.min_price)
        .or(row.max_price)
}

fn row_open_anchor(row: &InternalStatsRow) -> Option<f64> {
    row.open_price
        .or(row.closed_price)
        .or(row.min_price)
        .or(row.max_price)
        .or(row.avg_price)
        .or(row.wa_price)
        .or(row.median)
        .or(row.moving_avg)
}

fn row_close_anchor(row: &InternalStatsRow) -> Option<f64> {
    row.closed_price
        .or(row.open_price)
        .or(row.max_price)
        .or(row.min_price)
        .or(row.avg_price)
        .or(row.wa_price)
        .or(row.median)
        .or(row.moving_avg)
}

fn fair_center_anchor(row: &InternalStatsRow) -> Option<f64> {
    let mut weighted_sum = 0.0;
    let mut total_weight = 0.0;

    for (value, weight) in [
        (row.median, 0.45),
        (row.wa_price, 0.3),
        (row.moving_avg, 0.15),
        (row.avg_price, 0.1),
    ] {
        if let Some(value) = value {
            weighted_sum += value * weight;
            total_weight += weight;
        }
    }

    if total_weight > 0.0 {
        Some(weighted_sum / total_weight)
    } else {
        row_median_anchor(row)
    }
}

#[derive(Debug, Clone)]
struct ZoneBands {
    entry_low: f64,
    entry_high: f64,
    exit_low: f64,
    exit_high: f64,
    entry_target: f64,
    exit_target: f64,
}

struct HistoricalZoneAnchors {
    support_floor: Option<f64>,
    support_recurrence: Option<f64>,
    fair_low: Option<f64>,
    fair_high: Option<f64>,
    fair_center: Option<f64>,
}

struct HistoricalExitProfile {
    fair_high_anchor: Option<f64>,
    recent_fair_anchor: Option<f64>,
    recent_mid_anchor: Option<f64>,
    drift_pct: Option<f64>,
    relative_volume: Option<f64>,
}

#[derive(Debug, Clone)]
struct SharedExitPricing {
    zone_bands: Option<ZoneBands>,
    recommended_exit_price: Option<f64>,
}

fn round_platinum(value: f64) -> f64 {
    value.round()
}

fn percentile_price(sorted_values: &[f64], percentile: f64) -> Option<f64> {
    if sorted_values.is_empty() {
        return None;
    }

    let clamped = percentile.clamp(0.0, 1.0);
    let max_index = sorted_values.len().saturating_sub(1) as f64;
    let index = max_index * clamped;
    let lower_index = index.floor() as usize;
    let upper_index = index.ceil() as usize;
    if lower_index == upper_index {
        return sorted_values.get(lower_index).copied();
    }

    let lower_value = *sorted_values.get(lower_index)?;
    let upper_value = *sorted_values.get(upper_index)?;
    let weight = index - lower_index as f64;
    Some(lower_value + ((upper_value - lower_value) * weight))
}

// ── Recency- and volume-weighted zone anchors ─────────────────────────────────
// These anchors are the single source of truth for "good" entry/exit zones across the
// whole app (Analytics, Analysis, Quick View, arbitrage scanner, set planner). Prices
// drift over time — a vaulting, prime access, or riven dispo change can move a market in
// days — so each historical bucket is weighted by:
//   • exponential recency decay (7-day half-life), so month-old prices barely count, and
//   • trade volume (capped), so a level is only "proven" if real trades happened there.
// A regime guard additionally discards pre-shift history outright when the recent price
// level has diverged sharply from the wider window.
const ZONE_HISTORY_WINDOW_DAYS: i64 = 30;
const ZONE_RECENT_WINDOW_DAYS: i64 = 7;
const ZONE_RECENCY_HALF_LIFE_DAYS: f64 = 7.0;
const ZONE_VOLUME_WEIGHT_CAP: f64 = 50.0;
// A regime shift discards the whole 30-day window and trusts only the last
// `ZONE_RECENT_WINDOW_DAYS` — so it needs real, sustained evidence, not a single spiky bucket.
// Requiring 5+ recent daily buckets (most of the 7-day recent window) means one outlier day can no
// longer dominate the coarse median; the threshold is raised to 35% so ordinary week-to-week noise
// doesn't trip it either.
const ZONE_REGIME_SHIFT_THRESHOLD: f64 = 0.35;
const ZONE_REGIME_MIN_RECENT_ROWS: usize = 5;

fn zone_row_weight(row: &InternalStatsRow, now: OffsetDateTime) -> f64 {
    let age_days = (now - row.bucket_at).whole_seconds().max(0) as f64 / 86_400.0;
    let recency = 0.5_f64.powf(age_days / ZONE_RECENCY_HALF_LIFE_DAYS);
    // Floor at 1 so a zero-volume bucket still contributes a small amount, cap so one
    // huge-volume day can't dominate the distribution.
    let volume_weight = row.volume.clamp(0.0, ZONE_VOLUME_WEIGHT_CAP).max(1.0);
    recency * volume_weight
}

/// Weighted percentile over (value, weight) pairs. Sorts in place; returns `None` only
/// when there are no values.
fn weighted_percentile(pairs: &mut [(f64, f64)], percentile: f64) -> Option<f64> {
    if pairs.is_empty() {
        return None;
    }
    pairs.sort_by(|left, right| left.0.total_cmp(&right.0));
    let clamped = percentile.clamp(0.0, 1.0);
    let total_weight: f64 = pairs.iter().map(|(_, weight)| weight).sum();
    if total_weight <= 0.0 {
        let index = ((pairs.len() - 1) as f64 * clamped).round() as usize;
        return pairs.get(index).map(|(value, _)| *value);
    }
    let target = total_weight * clamped;
    let mut cumulative = 0.0;
    for (value, weight) in pairs.iter() {
        cumulative += weight;
        if cumulative >= target {
            return Some(*value);
        }
    }
    pairs.last().map(|(value, _)| *value)
}

fn zone_fair_value(row: &InternalStatsRow) -> Option<f64> {
    row.median
        .or(row.wa_price)
        .or(row.avg_price)
        .or(row.moving_avg)
}

/// Coarse unweighted median of the fair value across rows — used only for the
/// regime-shift comparison.
fn rows_fair_median(rows: &[&InternalStatsRow]) -> Option<f64> {
    let mut values: Vec<f64> = rows.iter().filter_map(|row| zone_fair_value(row)).collect();
    if values.is_empty() {
        return None;
    }
    values.sort_by(|left, right| left.total_cmp(right));
    Some(values[values.len() / 2])
}

fn build_historical_zone_anchors(rows: &[InternalStatsRow]) -> Option<HistoricalZoneAnchors> {
    if rows.is_empty() {
        return None;
    }

    let now = now_utc();
    let window_cutoff = now - TimeDuration::days(ZONE_HISTORY_WINDOW_DAYS);
    let mut windowed: Vec<&InternalStatsRow> = rows
        .iter()
        .filter(|row| row.bucket_at >= window_cutoff)
        .collect();
    if windowed.is_empty() {
        windowed = rows.iter().collect();
    }

    // Regime guard: when the recent price level has diverged sharply from the wider
    // window (an event moved the market), trust recent data only.
    let recent_cutoff = now - TimeDuration::days(ZONE_RECENT_WINDOW_DAYS);
    let recent: Vec<&InternalStatsRow> = windowed
        .iter()
        .filter(|row| row.bucket_at >= recent_cutoff)
        .copied()
        .collect();
    let source_rows: Vec<&InternalStatsRow> = if recent.len() >= ZONE_REGIME_MIN_RECENT_ROWS {
        match (rows_fair_median(&recent), rows_fair_median(&windowed)) {
            (Some(recent_median), Some(full_median))
                if full_median > 0.0
                    && (recent_median - full_median).abs() / full_median
                        > ZONE_REGIME_SHIFT_THRESHOLD =>
            {
                recent
            }
            _ => windowed,
        }
    } else {
        windowed
    };

    let mut dip_pairs = Vec::new();
    let mut fair_pairs = Vec::new();
    let mut ceiling_pairs = Vec::new();
    for &row in &source_rows {
        let weight = zone_row_weight(row, now);
        if weight <= 0.0 {
            continue;
        }
        if let Some(value) = row.min_price.or(row.donch_bot) {
            dip_pairs.push((value, weight));
        }
        if let Some(value) = zone_fair_value(row) {
            fair_pairs.push((value, weight));
        }
        if let Some(value) = row
            .max_price
            .or(row.donch_top)
            .or(row.median)
            .or(row.wa_price)
        {
            ceiling_pairs.push((value, weight));
        }
    }

    Some(HistoricalZoneAnchors {
        support_floor: weighted_percentile(&mut dip_pairs, 0.18),
        support_recurrence: weighted_percentile(&mut dip_pairs, 0.38),
        fair_low: weighted_percentile(&mut fair_pairs, 0.35),
        fair_high: weighted_percentile(&mut ceiling_pairs, 0.82),
        fair_center: weighted_percentile(&mut fair_pairs, 0.55),
    })
}

fn compute_zone_bands(
    lower_anchor: Option<f64>,
    upper_anchor: Option<f64>,
    support_recurrence: Option<f64>,
    fair_center: Option<f64>,
) -> Option<ZoneBands> {
    let fair_center = fair_center.or_else(|| match (lower_anchor, upper_anchor) {
        (Some(lower), Some(upper)) => Some((lower + upper) * 0.5),
        (Some(value), None) | (None, Some(value)) => Some(value),
        _ => None,
    })?;

    let mut lower_bound = lower_anchor.unwrap_or(fair_center).min(fair_center).floor();
    let mut upper_bound = upper_anchor.unwrap_or(fair_center).max(fair_center).ceil();
    if upper_bound <= lower_bound {
        upper_bound = lower_bound + 4.0;
    }

    let range = (upper_bound - lower_bound).max(4.0);
    let zone_width = (range * 0.2).round().clamp(3.0, 6.0);
    let max_entry_high = (upper_bound - 3.0).max(lower_bound + 2.0);
    let support_high = support_recurrence
        .map(round_platinum)
        .unwrap_or_else(|| round_platinum(lower_bound + zone_width));
    let mut entry_high = support_high.clamp(lower_bound + 2.0, max_entry_high);
    let mut entry_low = (entry_high - zone_width).max(lower_bound);
    if entry_high <= entry_low {
        entry_high = entry_low + 1.0;
    }

    let mut exit_high = upper_bound;
    let mut exit_low = (upper_bound - zone_width).max(entry_high + 2.0);
    if exit_low >= exit_high {
        exit_low = (exit_high - 1.0).max(entry_high + 1.0);
    }
    if exit_low >= exit_high {
        exit_high = exit_low + 1.0;
    }

    lower_bound = round_platinum(lower_bound);
    upper_bound = round_platinum(upper_bound);
    entry_low = round_platinum(entry_low.clamp(lower_bound, upper_bound));
    entry_high = round_platinum(entry_high.clamp(entry_low + 1.0, upper_bound));
    exit_low = round_platinum(
        exit_low
            .max(entry_high + 1.0)
            .clamp(lower_bound, upper_bound),
    );
    exit_high = round_platinum(exit_high.max(exit_low + 1.0).max(upper_bound));

    Some(ZoneBands {
        entry_low,
        entry_high,
        exit_low,
        exit_high,
        entry_target: round_platinum((entry_low + entry_high) * 0.5),
        exit_target: round_platinum((exit_low + exit_high) * 0.5),
    })
}

fn recommended_entry_price_from_zone(zone_bands: Option<&ZoneBands>) -> Option<f64> {
    zone_bands.map(|entry| round_platinum(entry.entry_target))
}

fn resolved_recommended_entry_price(
    recommended_entry_price: Option<f64>,
    current_floor_price: Option<f64>,
) -> Option<f64> {
    match (recommended_entry_price, current_floor_price) {
        (Some(recommended), Some(current)) if current <= recommended => Some(current),
        (Some(recommended), _) => Some(recommended),
        (None, current) => current,
    }
}

fn average_recent_prices(values: &[f64], take: usize) -> Option<f64> {
    if values.is_empty() {
        return None;
    }

    let slice_len = values.len().min(take);
    let slice = &values[values.len() - slice_len..];
    Some(slice.iter().sum::<f64>() / slice.len() as f64)
}

/// Median of the most recent `take` values, taken in chronological order.
///
/// The median — not the mean — because these windows are tiny (3 and 7 buckets). One spiked
/// bucket moves a 3-sample mean by a third of the spike; it can't move the median at all
/// unless the majority of the window agrees with it. That's exactly the property we want:
/// responsive to a real move, immune to a single loud print.
fn median_recent_prices(values: &[f64], take: usize) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let slice_len = values.len().min(take);
    let mut slice = values[values.len() - slice_len..].to_vec();
    slice.sort_by(|left, right| left.total_cmp(right));
    percentile_price(&slice, 0.5)
}

/// Volume-weighted percentile over `(price, volume)` buckets, taken in chronological order in
/// and sorted by price internally.
///
/// Unweighted stats treat a bucket holding one trade exactly like a bucket holding forty, so a
/// single thin print sets the price for the whole window. Weighting by traded volume makes a
/// price count for as much as it was actually traded at — which is the difference between
/// "somebody once asked 300p" and "the market pays 300p".
///
/// Buckets with no recorded volume fall back to equal weights, so a series missing volume data
/// degrades to a plain percentile rather than to nothing.
fn volume_weighted_percentile(points: &[(f64, f64)], percentile: f64) -> Option<f64> {
    if points.is_empty() {
        return None;
    }
    let mut sorted = points.to_vec();
    sorted.sort_by(|left, right| left.0.total_cmp(&right.0));

    let total_weight: f64 = sorted.iter().map(|(_, weight)| weight.max(0.0)).sum();
    if !(total_weight > 0.0) {
        let prices = sorted.iter().map(|(price, _)| *price).collect::<Vec<_>>();
        return percentile_price(&prices, percentile);
    }

    let target = total_weight * percentile.clamp(0.0, 1.0);
    let mut cumulative = 0.0;
    for (price, weight) in &sorted {
        cumulative += weight.max(0.0);
        if cumulative >= target {
            return Some(*price);
        }
    }
    sorted.last().map(|(price, _)| *price)
}

/// Volume-weighted median of the most recent `take` buckets.
fn volume_weighted_recent_median(points: &[(f64, f64)], take: usize) -> Option<f64> {
    if points.is_empty() {
        return None;
    }
    let start = points.len().saturating_sub(take);
    volume_weighted_percentile(&points[start..], 0.5)
}

/// Median absolute deviation. Unlike standard deviation (and, on small samples, the IQR), a
/// single extreme value cannot inflate it — so it stays a usable yardstick for "how far from
/// normal is this price?" precisely when there IS an outlier to judge.
fn median_absolute_deviation(values: &[f64]) -> Option<f64> {
    if values.len() < 4 {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.total_cmp(right));
    let median = percentile_price(&sorted, 0.5)?;
    let mut deviations = values
        .iter()
        .map(|value| (value - median).abs())
        .collect::<Vec<_>>();
    deviations.sort_by(|left, right| left.total_cmp(right));
    percentile_price(&deviations, 0.5)
}

/// Plausibility band for a price series: `median ± 3·MAD`, falling back to the IQR fence when
/// MAD collapses to zero (a flat series with one spike in it).
fn robust_price_bounds(values: &[f64]) -> Option<(f64, f64)> {
    if values.len() < 4 {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.total_cmp(right));
    let median = percentile_price(&sorted, 0.5)?;
    match median_absolute_deviation(values) {
        Some(mad) if mad > 0.0 => Some((median - (mad * 3.0), median + (mad * 3.0))),
        // MAD of zero means the series is essentially constant apart from the outliers
        // themselves; the IQR fence still separates them.
        _ => interquartile_bounds(&sorted),
    }
}

/// Clamps each value into the plausibility band, preserving chronological order.
///
/// Winsorizing rather than discarding is deliberate: dropping a bucket would silently shorten
/// the recency window and let older prices masquerade as current, while clamping keeps every
/// bucket in its real time slot and only limits how far one of them can pull the result. A
/// genuine sustained rise still moves the anchors, because every bucket rises together and
/// the band rises with them.
fn winsorized_series(values: &[f64]) -> Vec<f64> {
    let Some((lower, upper)) = robust_price_bounds(values) else {
        return values.to_vec();
    };
    values
        .iter()
        .map(|value| value.clamp(lower, upper))
        .collect()
}

fn interquartile_bounds(sorted_values: &[f64]) -> Option<(f64, f64)> {
    if sorted_values.len() < 4 {
        return None;
    }

    let q1 = percentile_price(sorted_values, 0.25)?;
    let q3 = percentile_price(sorted_values, 0.75)?;
    let iqr = q3 - q1;
    Some((q1 - (iqr * 1.5), q3 + (iqr * 1.5)))
}

fn weighted_average_pairs(pairs: &[(Option<f64>, f64)]) -> Option<f64> {
    let mut weighted_sum = 0.0;
    let mut total_weight = 0.0;
    for (value, weight) in pairs {
        if let Some(price) = value {
            weighted_sum += price * *weight;
            total_weight += *weight;
        }
    }

    if total_weight > 0.0 {
        Some(weighted_sum / total_weight)
    } else {
        None
    }
}

fn build_historical_exit_profile(rows: &[InternalStatsRow]) -> HistoricalExitProfile {
    let cutoff = now_utc() - TimeDuration::days(14);
    let recent_rows = rows
        .iter()
        .filter(|row| row.bucket_at >= cutoff)
        .collect::<Vec<_>>();
    let source_rows = if recent_rows.is_empty() {
        rows.iter().collect::<Vec<_>>()
    } else {
        recent_rows
    };

    // One chronological fair-price series. This used to be built twice — identically — and only
    // one copy was outlier-treated; the untreated copy fed the two highest-weighted anchors,
    // which is how a single spiked bucket became the recommended exit price.
    // Price paired with its own bucket's volume, kept together from the start — deriving the
    // volumes separately would misalign the moment a row carries no usable price.
    let fair_points = source_rows
        .iter()
        .filter_map(|row| {
            row.median
                .or(row.wa_price)
                .or(row.avg_price)
                .or(row.moving_avg)
                .map(|price| (price, row.volume.max(0.0)))
        })
        .collect::<Vec<_>>();
    let fair_series = fair_points
        .iter()
        .map(|(price, _)| *price)
        .collect::<Vec<_>>();

    // Every anchor now reads from the winsorized series, so no single bucket can pull any of
    // them past what the surrounding history supports. Order is preserved, so "recent" still
    // means recent.
    let clamped_series = winsorized_series(&fair_series);
    let mut sorted_clamped = clamped_series.clone();
    sorted_clamped.sort_by(|left, right| left.total_cmp(right));

    let clamped_points = clamped_series
        .iter()
        .zip(fair_points.iter())
        .map(|(price, (_, volume))| (*price, *volume))
        .collect::<Vec<_>>();

    let fair_high_anchor = percentile_price(&sorted_clamped, 0.68)
        .or_else(|| percentile_price(&sorted_clamped, 0.62))
        .or_else(|| sorted_clamped.last().copied());
    let recent_fair_anchor = volume_weighted_recent_median(&clamped_points, 3)
        .or_else(|| median_recent_prices(&clamped_series, 3));
    let recent_mid_anchor = volume_weighted_recent_median(&clamped_points, 7)
        .or_else(|| median_recent_prices(&clamped_series, 7));

    let drift_pct = if clamped_series.len() >= 6 {
        let midpoint = clamped_series.len() / 2;
        let previous_avg = clamped_series[..midpoint].iter().sum::<f64>() / midpoint as f64;
        let recent_avg = clamped_series[midpoint..].iter().sum::<f64>()
            / (clamped_series.len() - midpoint) as f64;
        if previous_avg > 0.0 {
            Some(((recent_avg - previous_avg) / previous_avg) * 100.0)
        } else {
            None
        }
    } else {
        let previous_avg =
            average_recent_prices(&clamped_series[..clamped_series.len().saturating_sub(3)], 3);
        let recent_avg = average_recent_prices(&clamped_series, 3);
        match (previous_avg, recent_avg) {
            (Some(previous), Some(recent)) if previous > 0.0 => {
                Some(((recent - previous) / previous) * 100.0)
            }
            _ => None,
        }
    };

    let recent_volume_cutoff = now_utc() - TimeDuration::days(7);
    let recent_rows = rows
        .iter()
        .filter(|row| row.bucket_at >= recent_volume_cutoff)
        .collect::<Vec<_>>();
    // Both sides are average-volume-per-bucket so the ratio is unit-consistent
    // regardless of the bucket granularity (hourly vs daily) feeding this path.
    let recent_volume_avg = if recent_rows.is_empty() {
        0.0
    } else {
        recent_rows.iter().map(|row| row.volume).sum::<f64>() / recent_rows.len() as f64
    };
    let baseline_volume = rows.iter().map(|row| row.volume).sum::<f64>() / rows.len().max(1) as f64;
    let relative_volume = if baseline_volume > 0.0 {
        Some(recent_volume_avg / baseline_volume)
    } else {
        None
    };

    HistoricalExitProfile {
        fair_high_anchor,
        recent_fair_anchor,
        recent_mid_anchor,
        drift_pct,
        relative_volume,
    }
}

fn historical_recommended_exit_price(
    entry_price: Option<f64>,
    rows: &[InternalStatsRow],
    zone_bands: Option<&ZoneBands>,
    zone_overview: Option<&EntryExitZoneOverview>,
) -> Option<f64> {
    if rows.is_empty() {
        return zone_bands
            .map(|entry| round_platinum(entry.exit_target))
            .or_else(|| zone_overview.and_then(|entry| entry.exit_zone_low));
    }

    let profile = build_historical_exit_profile(rows);
    let zone_low = zone_bands
        .map(|entry| entry.exit_low)
        .or_else(|| zone_overview.and_then(|entry| entry.exit_zone_low));
    let zone_high = zone_bands
        .map(|entry| entry.exit_high)
        .or_else(|| zone_overview.and_then(|entry| entry.exit_zone_high));
    let zone_target = zone_bands.map(|entry| entry.exit_target).or_else(|| {
        zone_overview.and_then(|entry| {
            entry
                .exit_zone_low
                .zip(entry.exit_zone_high)
                .map(|(low, high)| (low + high) * 0.5)
        })
    });

    let mut target = weighted_average_pairs(&[
        (profile.recent_fair_anchor, 0.38),
        (profile.recent_mid_anchor, 0.27),
        (profile.fair_high_anchor, 0.20),
        (zone_target, 0.15),
    ])
    .or(profile.recent_fair_anchor)
    .or(profile.recent_mid_anchor)
    .or(profile.fair_high_anchor)
    .or(zone_target)
    .or(entry_price)?;

    if let Some(relative_volume) = profile.relative_volume {
        if relative_volume < 0.65 {
            target -= 3.0;
        } else if relative_volume < 0.9 {
            target -= 1.5;
        }
    }

    if let Some(drift_pct) = profile.drift_pct {
        if drift_pct <= -8.0 {
            target -= 3.0;
        } else if drift_pct <= -4.0 {
            target -= 1.5;
        }
    }

    if let Some(fair_high_anchor) = profile.fair_high_anchor {
        target = target.min(fair_high_anchor + 2.0);
    }

    if let Some(zone_high) = zone_high {
        target = target.min(zone_high);
    }
    if let Some(zone_low) = zone_low {
        target = target.max(zone_low);
    }

    let target = round_platinum(target);
    match entry_price {
        Some(entry) => Some(target.max(round_platinum(entry + 1.0))),
        None => Some(target),
    }
}

fn choose_live_exit_percentile(snapshot: &MarketSnapshot, liquidity_score: f64) -> f64 {
    let mut percentile: f64 = if snapshot.sell_order_count < 12 {
        38.0
    } else if snapshot.sell_order_count < 25 {
        44.0
    } else {
        49.0
    };

    match pressure_label(snapshot.pressure_ratio, snapshot.buy_order_count) {
        label if label == "Exit Pressure" => percentile -= 11.0,
        label if label == "Balanced" => percentile -= 6.0,
        _ => {}
    }

    if liquidity_score >= 78.0
        && snapshot.near_floor_seller_count <= 3
        && snapshot.sell_order_count >= 18
    {
        percentile += 4.0;
    } else if liquidity_score < 45.0 {
        percentile -= 3.0;
    }

    if snapshot.buy_quantity >= snapshot.sell_quantity
        && snapshot.buy_order_count >= snapshot.sell_order_count
    {
        percentile += 3.0;
    } else if snapshot.buy_quantity * 2 < snapshot.sell_quantity {
        percentile -= 4.0;
    }

    percentile.clamp(25.0, 58.0)
}

fn live_exit_cap_price(
    snapshot: Option<&MarketSnapshot>,
    sell_orders: &[WfmDetailedOrder],
) -> Option<f64> {
    let snapshot = snapshot?;
    let liquidity_score = liquidity_score_percent(snapshot);
    let live_percentile = choose_live_exit_percentile(snapshot, liquidity_score);
    let live_target = weighted_sell_percentile_price(sell_orders, live_percentile)?;
    let execution_cushion = if snapshot.sell_order_count < 10 {
        1.0
    } else if snapshot.sell_order_count < 24 {
        2.0
    } else {
        3.0
    };

    Some(round_platinum(live_target + execution_cushion))
}

fn align_exit_zone_bands_to_target(
    zone_bands: &ZoneBands,
    exit_target: f64,
    live_cap: Option<f64>,
) -> ZoneBands {
    let half_width = ((zone_bands.exit_high - zone_bands.exit_low) / 2.0)
        .ceil()
        .max(1.0);
    let min_exit_low = round_platinum(zone_bands.entry_high + 1.0);
    let min_exit_high = round_platinum(zone_bands.entry_high + 2.0);

    let mut exit_high = round_platinum((exit_target + half_width).min(zone_bands.exit_high));
    if let Some(cap) = live_cap {
        exit_high = exit_high.min(round_platinum(cap + 1.0));
    }
    exit_high = exit_high.max(min_exit_high);

    let mut exit_low = round_platinum((exit_target - half_width).min(zone_bands.exit_low));
    exit_low = exit_low.max(min_exit_low);

    if exit_low >= exit_high {
        exit_low = round_platinum((exit_high - 1.0).max(min_exit_low));
    }
    if exit_low >= exit_high {
        exit_high = round_platinum(exit_low + 1.0);
    }

    ZoneBands {
        entry_low: zone_bands.entry_low,
        entry_high: zone_bands.entry_high,
        entry_target: zone_bands.entry_target,
        exit_low,
        exit_high,
        exit_target: round_platinum(exit_target.clamp(exit_low, exit_high)),
    }
}

fn build_shared_exit_pricing(
    entry_price: Option<f64>,
    rows: &[InternalStatsRow],
    zone_bands: Option<&ZoneBands>,
    zone_overview: Option<&EntryExitZoneOverview>,
    snapshot: Option<&MarketSnapshot>,
    sell_orders: &[WfmDetailedOrder],
) -> SharedExitPricing {
    let historical_target =
        historical_recommended_exit_price(entry_price, rows, zone_bands, zone_overview);
    let live_cap = live_exit_cap_price(snapshot, sell_orders);
    let mut recommended_exit_price = match (historical_target, live_cap) {
        (Some(history), Some(cap)) => Some(history.min(cap)),
        (Some(history), None) => Some(history),
        (None, Some(cap)) => Some(cap),
        (None, None) => entry_price,
    };

    if let Some(entry) = entry_price {
        recommended_exit_price = recommended_exit_price
            .map(|price| round_platinum(price.max(round_platinum(entry + 1.0))));
    } else {
        recommended_exit_price = recommended_exit_price.map(round_platinum);
    }

    let resolved_zone_bands = match (zone_bands, recommended_exit_price) {
        (Some(zone_bands), Some(exit_target)) => Some(align_exit_zone_bands_to_target(
            zone_bands,
            exit_target,
            live_cap,
        )),
        (Some(zone_bands), None) => Some(zone_bands.clone()),
        (None, _) => None,
    };

    SharedExitPricing {
        zone_bands: resolved_zone_bands,
        recommended_exit_price,
    }
}

fn last_defined_value(
    rows: &[InternalStatsRow],
    selector: impl Fn(&InternalStatsRow) -> Option<f64>,
) -> Option<f64> {
    rows.iter().rev().find_map(selector)
}

fn floor_timestamp(
    timestamp: OffsetDateTime,
    bucket_size_key: AnalyticsBucketSizeKey,
) -> OffsetDateTime {
    let unix = timestamp.unix_timestamp();
    let bucket_seconds = bucket_size_key.duration().whole_seconds();
    let floored = unix - (unix.rem_euclid(bucket_seconds));
    OffsetDateTime::from_unix_timestamp(floored).unwrap_or(timestamp)
}

fn resample_rows(
    rows: &[InternalStatsRow],
    live_buy_rows: &[InternalStatsRow],
    domain_key: AnalyticsDomainKey,
    bucket_size_key: AnalyticsBucketSizeKey,
) -> Vec<AnalyticsChartPoint> {
    let cutoff = now_utc() - domain_key.lookback();
    resample_rows_between(rows, live_buy_rows, cutoff, None, bucket_size_key)
}

/// Buckets of indicator warm-up Market › Charts asks for: MACD's 26 + 9 − 1, the longest.
const INDICATOR_WARMUP_BUCKETS: i32 = 34;

/// The buckets just before the range, for indicator warm-up (see `warmup_points`). Only whole
/// buckets that end before the range's first bucket starts, so none of them is drawn twice.
fn resample_warmup_rows(
    rows: &[InternalStatsRow],
    live_buy_rows: &[InternalStatsRow],
    domain_key: AnalyticsDomainKey,
    bucket_size_key: AnalyticsBucketSizeKey,
) -> Vec<AnalyticsChartPoint> {
    let range_start = now_utc() - domain_key.lookback();
    let first_visible_bucket = floor_timestamp(range_start, bucket_size_key);
    let from = first_visible_bucket - bucket_size_key.duration() * INDICATOR_WARMUP_BUCKETS;
    resample_rows_between(rows, live_buy_rows, from, Some(first_visible_bucket), bucket_size_key)
}

fn resample_rows_between(
    rows: &[InternalStatsRow],
    live_buy_rows: &[InternalStatsRow],
    cutoff: OffsetDateTime,
    until: Option<OffsetDateTime>,
    bucket_size_key: AnalyticsBucketSizeKey,
) -> Vec<AnalyticsChartPoint> {
    let in_window = |row: &&InternalStatsRow| row.bucket_at >= cutoff && until.map_or(true, |end| row.bucket_at < end);
    let filtered_rows = rows
        .iter()
        .filter(in_window)
        .cloned()
        .collect::<Vec<_>>();
    let filtered_live_buy = live_buy_rows
        .iter()
        .filter(in_window)
        .cloned()
        .collect::<Vec<_>>();

    let mut bucket_map: BTreeMap<i64, Vec<InternalStatsRow>> = BTreeMap::new();
    for row in filtered_rows {
        let bucket_start = floor_timestamp(row.bucket_at, bucket_size_key).unix_timestamp();
        bucket_map.entry(bucket_start).or_default().push(row);
    }

    let mut live_buy_map: BTreeMap<i64, Vec<InternalStatsRow>> = BTreeMap::new();
    for row in filtered_live_buy {
        let bucket_start = floor_timestamp(row.bucket_at, bucket_size_key).unix_timestamp();
        live_buy_map.entry(bucket_start).or_default().push(row);
    }

    bucket_map
        .into_iter()
        .map(|(bucket_start, bucket_rows)| {
            let live_bucket_rows = live_buy_map.get(&bucket_start).cloned().unwrap_or_default();
            let bucket_at =
                OffsetDateTime::from_unix_timestamp(bucket_start).unwrap_or_else(|_| now_utc());
            let volume = bucket_rows.iter().map(|row| row.volume).sum::<f64>();

            let fair_inputs = bucket_rows.last().cloned();
            let fair_low = fair_inputs.as_ref().and_then(|row| {
                let mut values = vec![];
                if let Some(value) = row_median_anchor(row) {
                    values.push(value);
                }
                if let Some(value) = row.wa_price {
                    values.push(value);
                }
                if let Some(value) = row.moving_avg {
                    values.push(value);
                }
                if let Some(value) = row.donch_bot {
                    values.push(value);
                }
                values.into_iter().reduce(f64::min)
            });
            let fair_high = fair_inputs.as_ref().and_then(|row| {
                let mut values = vec![];
                if let Some(value) = row_median_anchor(row) {
                    values.push(value);
                }
                if let Some(value) = row.wa_price {
                    values.push(value);
                }
                if let Some(value) = row.moving_avg {
                    values.push(value);
                }
                if let Some(value) = row.donch_top {
                    values.push(value);
                }
                values.into_iter().reduce(f64::max)
            });
            let fair_center = fair_inputs.as_ref().and_then(fair_center_anchor);
            let historical_anchors = build_historical_zone_anchors(&bucket_rows);
            let zone_bands = historical_anchors
                .as_ref()
                .and_then(|anchors| {
                    compute_zone_bands(
                        anchors.support_floor.or(fair_low),
                        anchors.fair_high.or(fair_high),
                        anchors.support_recurrence,
                        anchors.fair_center.or(fair_center),
                    )
                })
                .or_else(|| compute_zone_bands(fair_low, fair_high, fair_low, fair_center));

            AnalyticsChartPoint {
                bucket_at: format_timestamp(bucket_at).unwrap_or_default(),
                open_price: bucket_rows.first().and_then(row_open_anchor),
                closed_price: bucket_rows.last().and_then(row_close_anchor),
                low_price: bucket_rows
                    .iter()
                    .filter_map(row_low_anchor)
                    .reduce(f64::min),
                high_price: bucket_rows
                    .iter()
                    .filter_map(row_high_anchor)
                    .reduce(f64::max),
                lowest_sell: bucket_rows
                    .iter()
                    .filter_map(row_low_anchor)
                    .reduce(f64::min),
                median_sell: aggregate_weighted(
                    bucket_rows
                        .iter()
                        .map(|row| (row_median_anchor(row), row.volume)),
                ),
                moving_avg: last_defined_value(&bucket_rows, |row| {
                    row.moving_avg
                        .or(row.wa_price)
                        .or(row.avg_price)
                        .or(row.median)
                        .or(row.closed_price)
                }),
                weighted_avg: aggregate_weighted(
                    bucket_rows
                        .iter()
                        .map(|row| (row.wa_price.or(row.avg_price).or(row.median), row.volume)),
                ),
                average_price: aggregate_weighted(
                    bucket_rows
                        .iter()
                        .map(|row| (row.avg_price.or(row.wa_price).or(row.median), row.volume)),
                ),
                highest_buy: live_bucket_rows
                    .iter()
                    .filter_map(|row| {
                        row.max_price
                            .or(row.median)
                            .or(row.avg_price)
                            .or(row.wa_price)
                            .or(row.closed_price)
                            .or(row.open_price)
                    })
                    .reduce(f64::max),
                fair_value_low: fair_low,
                fair_value_high: fair_high.or_else(|| {
                    bucket_rows
                        .iter()
                        .filter_map(row_high_anchor)
                        .reduce(f64::max)
                }),
                entry_zone: zone_bands.as_ref().map(|zone| zone.entry_target),
                exit_zone: zone_bands.as_ref().map(|zone| zone.exit_target),
                volume,
            }
        })
        .collect()
}

fn slope_over_hours(points: &[AnalyticsChartPoint], series_key: &str, hours: i64) -> Option<f64> {
    let latest = points.last()?;
    let latest_time = parse_timestamp(&latest.bucket_at)?;
    let cutoff = latest_time - TimeDuration::hours(hours);
    let start = points
        .iter()
        .rev()
        .find(|point| {
            parse_timestamp(&point.bucket_at)
                .map(|value| value <= cutoff)
                .unwrap_or(false)
        })
        .or_else(|| points.first())?;

    let end_value = value_from_series(latest, series_key)?;
    let start_value = value_from_series(start, series_key)?;
    if start_value <= 0.0 {
        return None;
    }

    Some(((end_value - start_value) / start_value) * 100.0)
}

fn value_from_series(point: &AnalyticsChartPoint, series_key: &str) -> Option<f64> {
    match series_key {
        "lowestSell" => point.lowest_sell,
        "medianSell" => point.median_sell,
        "weightedAvg" => point.weighted_avg,
        _ => None,
    }
}

fn build_trend_metric_set(points: &[AnalyticsChartPoint], series_key: &str) -> TrendMetricSet {
    let slope_1h = slope_over_hours(points, series_key, 1);
    let slope_3h = slope_over_hours(points, series_key, 3);
    let slope_6h = slope_over_hours(points, series_key, 6);
    let latest = points.last();
    let current_value = latest.and_then(|point| value_from_series(point, series_key));
    let fair_midpoint =
        latest.and_then(
            |point| match (point.fair_value_low, point.fair_value_high) {
                (Some(low), Some(high)) => Some((low + high) / 2.0),
                _ => None,
            },
        );

    let cross_signal = match (current_value, fair_midpoint) {
        (Some(current), Some(fair)) if current < fair => "Below fair value".to_string(),
        (Some(current), Some(fair)) if current > fair => "Above fair value".to_string(),
        _ => "Near fair value".to_string(),
    };

    let reversal = match (slope_1h, slope_3h) {
        (Some(short), Some(medium)) if short > 0.0 && medium < 0.0 => {
            "Bullish reversal".to_string()
        }
        (Some(short), Some(medium)) if short < 0.0 && medium > 0.0 => {
            "Bearish reversal".to_string()
        }
        _ => "No active reversal".to_string(),
    };

    let mut confirming_signals = Vec::new();
    if slope_1h.unwrap_or(0.0) > 0.0 {
        confirming_signals.push("1h slope positive".to_string());
    }
    if slope_3h.unwrap_or(0.0) > 0.0 {
        confirming_signals.push("3h slope positive".to_string());
    }
    if slope_6h.unwrap_or(0.0) > 0.0 {
        confirming_signals.push("6h slope positive".to_string());
    }
    if cross_signal == "Below fair value" {
        confirming_signals.push("Trading below fair midpoint".to_string());
    }

    let confidence = (confirming_signals.len() as f64 / 4.0).clamp(0.25, 1.0) * 100.0;

    TrendMetricSet {
        slope_1h,
        slope_3h,
        slope_6h,
        cross_signal,
        reversal,
        confidence,
        confirming_signals,
    }
}

fn compute_stability(points: &[AnalyticsChartPoint]) -> (f64, f64, f64) {
    // Prefer median_sell (live snapshot data), but fall back to closed statistics
    // price series so stability is meaningful even in the stats-only scanner path
    // where median_sell is never populated.
    let values = points
        .iter()
        .filter_map(|point| {
            point
                .median_sell
                .or(point.weighted_avg)
                .or(point.average_price)
                .or(point.closed_price)
        })
        .collect::<Vec<_>>();
    if values.len() < 2 {
        return (50.0, 0.0, 50.0);
    }

    let mut returns = Vec::new();
    for window in values.windows(2) {
        if let [previous, current] = window {
            if *previous > 0.0 {
                returns.push((current - previous) / previous);
            }
        }
    }

    if returns.is_empty() {
        return (50.0, 0.0, 50.0);
    }

    let mean = returns.iter().sum::<f64>() / returns.len() as f64;
    let variance = returns
        .iter()
        .map(|entry| (entry - mean).powi(2))
        .sum::<f64>()
        / returns.len() as f64;
    let volatility = variance.sqrt() * 100.0;
    let stability = (100.0 - (volatility * 8.0)).clamp(10.0, 100.0);
    let noise = (100.0 - (volatility * 10.0)).clamp(5.0, 100.0);
    (stability, volatility, noise)
}

fn build_entry_exit_zone_overview(
    snapshot: Option<&MarketSnapshot>,
    points: &[AnalyticsChartPoint],
    zone_bands: Option<&ZoneBands>,
) -> EntryExitZoneOverview {
    let latest_point = points.last();
    let fair_value_low = latest_point.and_then(|point| point.fair_value_low);
    let fair_value_high = latest_point.and_then(|point| point.fair_value_high);
    let fair_center = latest_point.and_then(|point| {
        point
            .weighted_avg
            .or(point.median_sell)
            .or(point.average_price)
            .or(match (point.fair_value_low, point.fair_value_high) {
                (Some(low), Some(high)) => Some((low + high) * 0.5),
                _ => None,
            })
    });
    let computed_zone_bands = zone_bands.cloned().or_else(|| {
        compute_zone_bands(fair_value_low, fair_value_high, fair_value_low, fair_center)
    });
    let entry_zone_low = computed_zone_bands.as_ref().map(|zone| zone.entry_low);
    let entry_zone_high = computed_zone_bands.as_ref().map(|zone| zone.entry_high);
    let exit_zone_low = computed_zone_bands.as_ref().map(|zone| zone.exit_low);
    let exit_zone_high = computed_zone_bands.as_ref().map(|zone| zone.exit_high);

    let current_lowest_price = snapshot.and_then(|entry| entry.lowest_sell);
    let current_median_lowest_price = latest_point
        .and_then(|point| point.median_sell)
        .or_else(|| snapshot.and_then(|entry| entry.median_sell));
    let base_zone_quality = match (
        current_lowest_price,
        entry_zone_low,
        entry_zone_high,
        exit_zone_low,
    ) {
        (Some(current), Some(low), Some(high), _) if current >= low && current <= high => {
            "Excellent".to_string()
        }
        (Some(current), Some(_low), Some(high), _) if current <= high + 2.0 => "Good".to_string(),
        (Some(current), _, _, Some(exit_low)) if current >= exit_low => "Extended".to_string(),
        (Some(_), Some(_), Some(_), _) => "Watch".to_string(),
        _ => "Thin data".to_string(),
    };
    let confidence_summary = build_zone_confidence(points, fair_value_low, fair_value_high);
    let zone_quality = clamp_zone_quality(&base_zone_quality, &confidence_summary);
    let mut entry_rationale = match (current_lowest_price, entry_zone_low, entry_zone_high) {
        (Some(current), Some(low), Some(high)) if current >= low && current <= high => {
            "Current floor is inside the calculated entry band, which supports buying into the market without chasing extremes.".to_string()
        }
        (Some(current), Some(_low), Some(high)) if current < high => {
            "Current floor is approaching the calculated entry band and is close to a favorable reversion level.".to_string()
        }
        _ => "Current floor is still above the calculated entry band, so patience is likely better than forcing an entry.".to_string(),
    };
    let mut exit_rationale = match (current_median_lowest_price, exit_zone_low, exit_zone_high) {
        (Some(current), Some(low), Some(high)) if current >= low && current <= high => {
            "Recent median market price is inside the calculated exit band, which supports taking profit into strength.".to_string()
        }
        (Some(current), Some(low), Some(_high)) if current >= low - 2.0 => {
            "Recent median market price is approaching the calculated exit band, which supports preparing exits rather than chasing more upside.".to_string()
        }
        _ => "Recent median market price is still below the calculated exit band, so there is more room before a preferred take-profit area.".to_string(),
    };
    if confidence_summary.level != "high" {
        entry_rationale.push_str(&confidence_suffix(&confidence_summary));
        exit_rationale.push_str(&confidence_suffix(&confidence_summary));
    }

    EntryExitZoneOverview {
        current_lowest_price,
        current_median_lowest_price,
        fair_value_low,
        fair_value_high,
        entry_zone_low,
        entry_zone_high,
        exit_zone_low,
        exit_zone_high,
        zone_quality,
        entry_rationale,
        exit_rationale,
        confidence_summary,
    }
}

fn build_orderbook_pressure(snapshot: Option<&MarketSnapshot>) -> OrderbookPressureSummary {
    let confidence_summary = build_pressure_confidence(snapshot);
    match snapshot {
        Some(snapshot) => OrderbookPressureSummary {
            cheapest_sell: snapshot.lowest_sell,
            highest_buy: snapshot.highest_buy,
            spread: snapshot.spread,
            spread_pct: snapshot.spread_pct,
            entry_depth: snapshot.entry_depth,
            exit_depth: snapshot.exit_depth,
            pressure_ratio: snapshot.pressure_ratio,
            pressure_label: pressure_label(snapshot.pressure_ratio, snapshot.buy_order_count),
            confidence_summary,
        },
        None => OrderbookPressureSummary {
            cheapest_sell: None,
            highest_buy: None,
            spread: None,
            spread_pct: None,
            entry_depth: 0.0,
            exit_depth: 0.0,
            pressure_ratio: None,
            pressure_label: "Balanced".to_string(),
            confidence_summary,
        },
    }
}

/// The checks that used to live only in the frontend's trade posture (`posture.ts`), applied after
/// the zone/book/confidence decision. Each one stops a trade that loses money even when the price
/// sits in a good entry zone: a floor that may be manipulated, no edge between the current floor
/// and the exit zone, or too little trading to get out. Returns the action and, when a veto
/// changed it, the rationale that says why.
fn apply_action_vetoes(
    action: &'static str,
    manipulation_risk_level: &str,
    zone_adjusted_edge: Option<f64>,
    liquidity_score: f64,
) -> (&'static str, Option<&'static str>) {
    if manipulation_risk_level == "High" {
        return ("Caution", Some(VETO_RATIONALE_RISK));
    }
    let entering = action == "Buy" || action == "Hold";
    if entering && zone_adjusted_edge.is_some_and(|edge| edge <= 0.0) {
        return ("Wait", Some(VETO_RATIONALE_NO_EDGE));
    }
    if entering && liquidity_score < ACTION_MIN_LIQUIDITY {
        return ("Wait", Some(VETO_RATIONALE_THIN));
    }
    if action == "Buy" && liquidity_score < ACTION_FULL_LIQUIDITY {
        return ("Hold", Some(VETO_RATIONALE_THIN));
    }
    (action, None)
}

fn build_action_card(
    zone_overview: &EntryExitZoneOverview,
    orderbook_pressure: &OrderbookPressureSummary,
    trend_breakdown: &TrendQualityBreakdown,
    liquidity_confidence: &MarketConfidenceSummary,
    manipulation_confidence: &MarketConfidenceSummary,
    snapshot: Option<&MarketSnapshot>,
    manipulation_risk_level: &str,
    liquidity_score: f64,
) -> AnalyticsActionCard {
    let mut aligned_signals = Vec::new();
    if zone_overview.zone_quality == "Excellent" || zone_overview.zone_quality == "Good" {
        aligned_signals.push("Entry zone is favorable".to_string());
    }
    if orderbook_pressure.pressure_label == "Entry Pressure" {
        aligned_signals.push("Buy-side depth is stronger than sell-side depth".to_string());
    }
    if trend_breakdown
        .tabs
        .get("lowestSell")
        .and_then(|entry| entry.slope_3h)
        .unwrap_or_default()
        > 0.0
    {
        aligned_signals.push("3h price slope is positive".to_string());
    }
    if snapshot.and_then(|entry| entry.spread_pct).unwrap_or(100.0) <= 12.0 {
        aligned_signals.push("Spread is still tradable".to_string());
    }

    let base_action = if zone_overview.zone_quality == "Excellent"
        && orderbook_pressure.pressure_label != "Exit Pressure"
    {
        "Buy"
    } else if zone_overview.zone_quality == "Good"
        && orderbook_pressure.spread_pct.unwrap_or(100.0) <= 15.0
    {
        "Hold"
    } else if orderbook_pressure.pressure_label == "Exit Pressure" {
        "Caution"
    } else {
        "Wait"
    };
    let confidence_summary = combined_confidence(
        &[
            &zone_overview.confidence_summary,
            &orderbook_pressure.confidence_summary,
            &trend_breakdown.confidence_summary,
            liquidity_confidence,
            manipulation_confidence,
        ],
        &[],
    );
    let confidence_action = match (base_action, confidence_summary.level.as_str()) {
        ("Buy", "low") => "Wait",
        ("Buy", "medium") => "Hold",
        ("Hold", "low") => "Wait",
        (value, _) => value,
    };
    let zone_adjusted_edge = match (
        zone_overview.exit_zone_low,
        snapshot.and_then(|entry| entry.lowest_sell),
    ) {
        (Some(exit), Some(entry)) => Some(exit - entry),
        _ => None,
    };
    let (action, veto_rationale) = apply_action_vetoes(
        confidence_action,
        manipulation_risk_level,
        zone_adjusted_edge,
        liquidity_score,
    );

    let tone = match action {
        "Buy" => "green",
        "Hold" => "blue",
        "Caution" => "red",
        _ => "amber",
    }
    .to_string();
    let mut rationale = match (veto_rationale, action) {
        (Some(veto), _) => veto.to_string(),
        (None, action) => match action {
        "Buy" => "Current floor is inside a favorable entry zone and the live book is not leaning against the trade.".to_string(),
        "Hold" => "History and live depth are broadly supportive, but the edge is narrower than a clean entry setup.".to_string(),
        "Caution" => "Live book pressure is leaning toward exits or the spread is too hostile for a clean entry.".to_string(),
        _ => "The item needs either a deeper discount, stronger buy support, or a cleaner spread before acting.".to_string(),
        },
    };
    if confidence_summary.level != "high" {
        rationale.push_str(&confidence_suffix(&confidence_summary));
    }

    AnalyticsActionCard {
        suggested_action: action.to_string(),
        tone,
        zone_quality: zone_overview.zone_quality.clone(),
        zone_adjusted_edge,
        spread: orderbook_pressure.spread,
        spread_pct: orderbook_pressure.spread_pct,
        pressure_label: orderbook_pressure.pressure_label.clone(),
        aligned_signals,
        rationale,
        confidence_summary,
    }
}

fn round_price_option(value: Option<f64>) -> Option<f64> {
    value.map(round_platinum)
}

fn build_confidence_summary(level: &str, mut reasons: Vec<String>) -> MarketConfidenceSummary {
    let normalized_level = match level {
        "high" | "medium" | "low" => level,
        _ => "medium",
    };
    reasons.retain(|reason| !reason.trim().is_empty());
    reasons.truncate(3);

    MarketConfidenceSummary {
        level: normalized_level.to_string(),
        label: match normalized_level {
            "high" => "High confidence".to_string(),
            "medium" => "Medium confidence".to_string(),
            _ => "Low confidence".to_string(),
        },
        is_degraded: normalized_level != "high" || !reasons.is_empty(),
        reasons,
    }
}

fn confidence_rank(confidence: &MarketConfidenceSummary) -> i32 {
    match confidence.level.as_str() {
        "high" => 2,
        "medium" => 1,
        _ => 0,
    }
}

fn combined_confidence(
    confidences: &[&MarketConfidenceSummary],
    extra_reasons: &[&str],
) -> MarketConfidenceSummary {
    let lowest_rank = confidences
        .iter()
        .map(|confidence| confidence_rank(confidence))
        .min()
        .unwrap_or(1);
    let level = match lowest_rank {
        2 => "high",
        1 => "medium",
        _ => "low",
    };

    let mut seen = HashSet::new();
    let mut reasons = Vec::new();
    for confidence in confidences {
        for reason in &confidence.reasons {
            if seen.insert(reason.clone()) {
                reasons.push(reason.clone());
            }
        }
    }
    for reason in extra_reasons {
        if seen.insert((*reason).to_string()) {
            reasons.push((*reason).to_string());
        }
    }

    build_confidence_summary(level, reasons)
}

fn confidence_suffix(confidence: &MarketConfidenceSummary) -> String {
    if confidence.reasons.is_empty() {
        String::new()
    } else {
        format!(
            " Confidence is reduced because {}.",
            confidence.reasons.join(", ").to_lowercase()
        )
    }
}

fn latest_point_age_hours(points: &[AnalyticsChartPoint]) -> Option<i64> {
    let latest_bucket = points.last()?;
    let timestamp = parse_timestamp(&latest_bucket.bucket_at)?;
    Some((now_utc() - timestamp).whole_hours())
}

fn build_zone_confidence(
    points: &[AnalyticsChartPoint],
    fair_value_low: Option<f64>,
    fair_value_high: Option<f64>,
) -> MarketConfidenceSummary {
    let usable_anchor_points = points
        .iter()
        .filter(|point| {
            point.lowest_sell.is_some()
                || point.median_sell.is_some()
                || point.weighted_avg.is_some()
                || (point.fair_value_low.is_some() && point.fair_value_high.is_some())
        })
        .count();
    let age_hours = latest_point_age_hours(points);
    let band_width = match (fair_value_low, fair_value_high) {
        (Some(low), Some(high)) => Some((high - low).abs()),
        _ => None,
    };

    let mut reasons = Vec::new();
    let mut level = "high";

    if usable_anchor_points < 6 {
        reasons.push("Thin history".to_string());
        level = "low";
    } else if usable_anchor_points < 12 {
        reasons.push("Sparse anchors".to_string());
        level = "medium";
    }

    if age_hours.unwrap_or(999) > 72 {
        reasons.push("Stale stats".to_string());
        level = "low";
    } else if age_hours.unwrap_or(999) > 24 && level == "high" {
        reasons.push("Aging stats".to_string());
        level = "medium";
    }

    if band_width.unwrap_or_default() < 4.0 && level == "high" {
        reasons.push("Compressed range".to_string());
        level = "medium";
    }

    build_confidence_summary(level, reasons)
}

fn clamp_zone_quality(base_quality: &str, confidence: &MarketConfidenceSummary) -> String {
    match (base_quality, confidence.level.as_str()) {
        ("Excellent", "high") => "Excellent".to_string(),
        ("Excellent", "medium") => "Good".to_string(),
        ("Excellent", _) => "Watch".to_string(),
        ("Good", "low") => "Watch".to_string(),
        (quality, _) => quality.to_string(),
    }
}

fn build_pressure_confidence(snapshot: Option<&MarketSnapshot>) -> MarketConfidenceSummary {
    match snapshot {
        Some(snapshot) => {
            let mut reasons = Vec::new();
            let mut level = "high";
            if snapshot.sell_order_count < 6 || snapshot.buy_order_count < 3 {
                reasons.push("Thin live book".to_string());
                level = "medium";
            }
            if snapshot.highest_buy.is_none() || snapshot.lowest_sell.is_none() {
                reasons.push("Missing side depth".to_string());
                level = "low";
            }
            build_confidence_summary(level, reasons)
        }
        None => build_confidence_summary("low", vec!["No live orderbook".to_string()]),
    }
}

fn build_liquidity_confidence(
    snapshot: &MarketSnapshot,
    recent_snapshots: &[MarketSnapshot],
) -> MarketConfidenceSummary {
    let mut reasons = Vec::new();
    let mut level = "high";

    if recent_snapshots.len() < 4 {
        reasons.push("Sparse tape".to_string());
        level = "low";
    } else if recent_snapshots.len() < 8 {
        reasons.push("Shallow tape".to_string());
        level = "medium";
    }

    let latest_snapshot_age = recent_snapshots
        .last()
        .and_then(|entry| parse_timestamp(&entry.captured_at))
        .map(|timestamp| (now_utc() - timestamp).whole_hours())
        .unwrap_or(999);
    if latest_snapshot_age > 24 {
        reasons.push("Stale tape".to_string());
        level = "low";
    } else if latest_snapshot_age > 6 && level == "high" {
        reasons.push("Aging tape".to_string());
        level = "medium";
    }

    if snapshot.sell_order_count < 6 || snapshot.buy_order_count < 3 {
        reasons.push("Thin live depth".to_string());
        if level == "high" {
            level = "medium";
        }
    }

    build_confidence_summary(level, reasons)
}

fn build_trend_confidence(
    points: &[AnalyticsChartPoint],
    selected_metric: Option<&TrendMetricSet>,
) -> MarketConfidenceSummary {
    let usable_points = points
        .iter()
        .filter(|point| {
            point.lowest_sell.is_some()
                || point.median_sell.is_some()
                || point.weighted_avg.is_some()
        })
        .count();
    let latest_age = latest_point_age_hours(points).unwrap_or(999);
    let confidence_pct = selected_metric.map(|entry| entry.confidence).unwrap_or(0.0);
    let flat_signal = selected_metric
        .map(|entry| {
            entry.slope_1h.unwrap_or_default().abs() < 0.05
                && entry.slope_3h.unwrap_or_default().abs() < 0.08
                && entry.slope_6h.unwrap_or_default().abs() < 0.10
        })
        .unwrap_or(true);

    let mut reasons = Vec::new();
    let mut level = "high";
    if usable_points < 8 {
        reasons.push("Thin history".to_string());
        level = "low";
    } else if usable_points < 16 {
        reasons.push("Sparse hourly points".to_string());
        level = "medium";
    }

    if latest_age > 12 {
        reasons.push("Stale hourly data".to_string());
        level = "low";
    }

    if flat_signal && confidence_pct < 60.0 && level == "high" {
        reasons.push("Flat tape".to_string());
        level = "medium";
    }

    build_confidence_summary(level, reasons)
}

fn build_manipulation_confidence(recent_snapshots: &[MarketSnapshot]) -> MarketConfidenceSummary {
    let mut reasons = Vec::new();
    let mut level = "high";

    if recent_snapshots.len() < 4 {
        reasons.push("Sparse tape".to_string());
        level = "low";
    } else if recent_snapshots.len() < 8 {
        reasons.push("Limited tape".to_string());
        level = "medium";
    }

    let latest_snapshot_age = recent_snapshots
        .last()
        .and_then(|entry| parse_timestamp(&entry.captured_at))
        .map(|timestamp| (now_utc() - timestamp).whole_hours())
        .unwrap_or(999);
    if latest_snapshot_age > 24 {
        reasons.push("Stale tape".to_string());
        level = "low";
    }

    build_confidence_summary(level, reasons)
}

fn thin_market_active(snapshot: &MarketSnapshot) -> bool {
    snapshot.sell_order_count < 6 || snapshot.unique_sell_users < 4 || snapshot.buy_order_count < 3
}

fn liquidity_withdrawal_active(snapshots: &[MarketSnapshot]) -> bool {
    if snapshots.len() < 6 {
        return false;
    }

    let split_index = snapshots.len() / 2;
    if split_index == 0 || split_index >= snapshots.len() {
        return false;
    }

    let previous_avg = snapshots[..split_index]
        .iter()
        .map(|entry| entry.buy_quantity as f64)
        .sum::<f64>()
        / split_index as f64;
    let recent_avg = snapshots[split_index..]
        .iter()
        .map(|entry| entry.buy_quantity as f64)
        .sum::<f64>()
        / (snapshots.len() - split_index) as f64;
    let floor_start = snapshots[split_index - 1].lowest_sell.unwrap_or(0.0);
    let floor_end = snapshots
        .last()
        .and_then(|entry| entry.lowest_sell)
        .unwrap_or(0.0);

    previous_avg > 0.0
        && recent_avg <= previous_avg * 0.65
        && (floor_end - floor_start).abs() <= 2.0
}

fn volatile_undercut_active(snapshots: &[MarketSnapshot]) -> bool {
    if snapshots.len() < 6 {
        return false;
    }

    let mut direction_changes = 0;
    let mut previous_direction = 0_i8;
    for window in snapshots.windows(2) {
        if let [previous, current] = window {
            if let (Some(previous_floor), Some(current_floor)) =
                (previous.lowest_sell, current.lowest_sell)
            {
                let direction = match current_floor.partial_cmp(&previous_floor) {
                    Some(Ordering::Less) => -1,
                    Some(Ordering::Greater) => 1,
                    _ => 0,
                };
                if direction != 0 && previous_direction != 0 && direction != previous_direction {
                    direction_changes += 1;
                }
                if direction != 0 {
                    previous_direction = direction;
                }
            }
        }
    }

    direction_changes >= 3 || undercut_velocity_per_hour(snapshots).unwrap_or(0.0) >= 0.45
}

fn unstable_buy_pressure_active(snapshots: &[MarketSnapshot]) -> bool {
    if snapshots.len() < 6 {
        return false;
    }
    // Don't fire on items with near-zero buy activity — a pressure_ratio that
    // bounces between 0.0 and 0.1 on a 1-buy-order market is noise, not instability.
    let avg_buy_orders = snapshots.iter().map(|s| s.buy_order_count as f64).sum::<f64>()
        / snapshots.len() as f64;
    if avg_buy_orders < 3.0 {
        return false;
    }

    snapshot_std_dev(
        &snapshots
            .iter()
            .filter_map(|entry| entry.pressure_ratio)
            .collect::<Vec<_>>(),
    )
    .unwrap_or(0.0)
        >= 0.35
}

fn append_persistence_detail(base: &str, streak: usize) -> String {
    if streak >= 6 {
        format!("{base} This has stayed active across the latest {streak} snapshots.")
    } else if streak >= 3 {
        format!("{base} This has persisted across the latest {streak} snapshots.")
    } else {
        base.to_string()
    }
}

fn latest_signal_streak<F>(
    snapshots: &[MarketSnapshot],
    minimum_window: usize,
    mut is_active: F,
) -> usize
where
    F: FnMut(&[MarketSnapshot]) -> bool,
{
    if snapshots.len() < minimum_window {
        return 0;
    }

    let mut streak = 0;
    for end in (minimum_window..=snapshots.len()).rev() {
        if is_active(&snapshots[..end]) {
            streak += 1;
        } else {
            break;
        }
    }

    streak
}

fn build_time_of_day_confidence(
    bucket_count: usize,
    sample_count: usize,
) -> MarketConfidenceSummary {
    let mut reasons = Vec::new();
    let mut level = "high";
    if sample_count < 8 || bucket_count < 4 {
        reasons.push("Sparse tape".to_string());
        level = "low";
    } else if sample_count < 16 || bucket_count < 8 {
        reasons.push("Partial tape".to_string());
        level = "medium";
    }

    build_confidence_summary(level, reasons)
}

fn build_supply_confidence(
    mode: &str,
    components: &[SetComponentAnalysisEntry],
    drop_sources: &[DropSourceEntry],
) -> MarketConfidenceSummary {
    match mode {
        "set-components" => {
            let mut reasons = Vec::new();
            let level = if components.len() >= 2 {
                "high"
            } else {
                reasons.push("Partial set data".to_string());
                "medium"
            };
            build_confidence_summary(level, reasons)
        }
        "drop-sources" => {
            if drop_sources.is_empty() {
                return build_confidence_summary("low", vec!["No drop data".to_string()]);
            }
            let has_exact_chance = drop_sources
                .iter()
                .any(|entry| entry.chance.unwrap_or(0.0) > 0.0);
            build_confidence_summary(
                if has_exact_chance { "high" } else { "medium" },
                if has_exact_chance {
                    Vec::new()
                } else {
                    vec!["Weak drop data".to_string()]
                },
            )
        }
        _ => build_confidence_summary("low", vec!["No source data".to_string()]),
    }
}

/// Linearly interpolates x against a sorted list of (input, output) anchor pairs.
/// Values outside the range are clamped to the first/last anchor.
fn piecewise_lerp(x: f64, anchors: &[(f64, f64)]) -> f64 {
    if anchors.is_empty() {
        return 0.0;
    }
    if x <= anchors[0].0 {
        return anchors[0].1;
    }
    if x >= anchors[anchors.len() - 1].0 {
        return anchors[anchors.len() - 1].1;
    }
    for window in anchors.windows(2) {
        let (x0, y0) = window[0];
        let (x1, y1) = window[1];
        if x <= x1 {
            return y0 + (y1 - y0) * (x - x0) / (x1 - x0);
        }
    }
    anchors[anchors.len() - 1].1
}

fn liquidity_score_percent(snapshot: &MarketSnapshot) -> f64 {
    let demand_ratio = compute_pressure_ratio(
        snapshot.buy_quantity,
        snapshot.sell_quantity,
        snapshot.buy_order_count,
        snapshot.sell_order_count,
    )
    .unwrap_or(0.0);
    // Smoothly interpolate between the same anchor points as before, removing
    // the cliff effects that caused 25-point jumps at arbitrary threshold values.
    let demand_balance = piecewise_lerp(
        demand_ratio,
        &[(0.60, 20.0), (0.85, 40.0), (1.10, 60.0), (1.35, 80.0), (1.60, 100.0)],
    );

    // Use near_floor_seller_count as the primary competition pressure signal,
    // blended with a quantity factor to preserve the multi-dimensional intent.
    let competition_index = snapshot.near_floor_seller_count as f64 * 0.65
        + (snapshot.near_floor_quantity as f64 / 4.0) * 0.35;
    let low_price_competition = piecewise_lerp(
        competition_index,
        &[(2.0, 100.0), (5.0, 80.0), (9.5, 60.0), (16.0, 40.0), (24.0, 20.0)],
    );

    // Cap raw sell/buy quantity at 10x their respective order counts before weighting.
    // Without this, a single wall listing (e.g. one order with 9000 units) inflates
    // the activity index to the maximum tier, falsely implying deep liquid market depth.
    let capped_sell_qty =
        (snapshot.sell_quantity as f64).min(snapshot.sell_order_count as f64 * 10.0);
    let capped_buy_qty = (snapshot.buy_quantity as f64).min(snapshot.buy_order_count as f64 * 10.0);
    let activity_index = (snapshot.sell_order_count + snapshot.buy_order_count) as f64 * 0.35
        + (capped_sell_qty + capped_buy_qty) * 0.45
        + (snapshot.unique_sell_users + snapshot.unique_buy_users) as f64 * 0.20;
    let market_depth = piecewise_lerp(
        activity_index,
        &[(20.0, 20.0), (45.0, 40.0), (80.0, 60.0), (120.0, 80.0), (160.0, 100.0)],
    );

    let spread_tightness = match snapshot.spread_pct {
        Some(value) => piecewise_lerp(
            value,
            &[(2.0, 100.0), (5.0, 80.0), (10.0, 60.0), (20.0, 40.0), (35.0, 20.0)],
        ),
        None => 20.0,
    };

    let score: f64 = demand_balance * 0.40
        + low_price_competition * 0.25
        + market_depth * 0.20
        + spread_tightness * 0.15;

    score.clamp(0.0, 100.0)
}

fn liquidity_label(score: f64) -> String {
    if score >= 75.0 {
        "Deep".to_string()
    } else if score >= 55.0 {
        "Tradable".to_string()
    } else if score >= 35.0 {
        "Thin".to_string()
    } else {
        "Fragile".to_string()
    }
}

fn weighted_sell_percentile_price(
    sell_orders: &[WfmDetailedOrder],
    percentile: f64,
) -> Option<f64> {
    if sell_orders.is_empty() {
        return None;
    }

    // Cap per-order quantity at SELL_ORDER_WALL_QTY_CAP before applying sqrt weight.
    // This prevents a single bot listing (e.g. 9000 units) from dominating
    // the weighted percentile and artificially lowering the computed exit price.
    let mut ladder = sell_orders
        .iter()
        .map(|order| {
            let capped_qty = order.quantity.max(1).min(SELL_ORDER_WALL_QTY_CAP);
            (order.platinum, (capped_qty as f64).sqrt())
        })
        .collect::<Vec<_>>();
    ladder.sort_by(|left, right| left.0.total_cmp(&right.0));

    let prices = ladder.iter().map(|entry| entry.0).collect::<Vec<_>>();
    let median = median_price(&prices)?;
    let max_allowed = median + median.max(10.0) * 0.35;
    ladder.retain(|entry| entry.0 <= max_allowed);
    if ladder.is_empty() {
        return Some(median);
    }

    let total_weight = ladder.iter().map(|entry| entry.1).sum::<f64>();
    let target_weight = total_weight * (percentile / 100.0);
    let mut running_weight = 0.0;
    for &(price, weight) in &ladder {
        running_weight += weight;
        if running_weight >= target_weight {
            return Some(price);
        }
    }

    // Fallback: use the highest price that survived the outlier filter, not the
    // pre-filter list which can contain wall prices the filter was meant to exclude.
    ladder.last().map(|&(price, _)| price)
}

fn recommended_exit_price(
    entry_price: Option<f64>,
    sell_orders: &[WfmDetailedOrder],
    snapshot: &MarketSnapshot,
    stats_rows: &[InternalStatsRow],
    zone_overview: &EntryExitZoneOverview,
) -> Option<f64> {
    build_shared_exit_pricing(
        entry_price,
        stats_rows,
        None,
        Some(zone_overview),
        Some(snapshot),
        sell_orders,
    )
    .recommended_exit_price
}

fn efficiency_score_percent(
    entry_price: Option<f64>,
    exit_price: Option<f64>,
    liquidity_score: f64,
    efficiency_penalty_pct: i64,
) -> Option<f64> {
    let entry = entry_price?;
    let exit = exit_price?;
    if entry <= 0.0 {
        return None;
    }

    let profit_percent = ((exit - entry) / entry).max(0.0);
    let profit_normalization = (profit_percent / 0.25).clamp(0.0, 1.0);
    let market_quality = (liquidity_score / 100.0).clamp(0.0, 1.0);
    // Profit is 65%, liquidity is 35% — one path each, no double-counting.
    // The previous formula had liquidity in both base_score and a multiplier,
    // making it the dominant factor regardless of the stated weights.
    let base_score = (0.65 * profit_normalization) + (0.35 * market_quality);
    let risk_penalty = (100 - efficiency_penalty_pct).max(0) as f64 / 100.0;

    Some((100.0 * base_score * risk_penalty).clamp(0.0, 100.0))
}

fn efficiency_label(score: Option<f64>) -> String {
    match score {
        Some(value) if value >= 75.0 => "Plat Machine".to_string(),
        Some(value) if value >= 50.0 => "Balanced".to_string(),
        Some(value) if value >= 25.0 => "Slow Burn".to_string(),
        Some(_) => "Capital Trap".to_string(),
        None => "Pending".to_string(),
    }
}

fn recent_snapshots(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
    limit: i64,
) -> Result<Vec<MarketSnapshot>> {
    let mut statement = connection.prepare(
        "SELECT
           captured_at,
           lowest_sell,
           median_sell,
           highest_buy,
           spread,
           spread_pct,
           sell_order_count,
           sell_quantity,
           buy_order_count,
           buy_quantity,
           near_floor_seller_count,
           near_floor_quantity,
           unique_sell_users,
           unique_buy_users,
           pressure_ratio,
           entry_depth,
           exit_depth
         FROM orderbook_snapshots
         WHERE item_key = ?1
           AND variant_key = ?2
           AND seller_mode = ?3
         ORDER BY captured_at DESC
         LIMIT ?4",
    )?;

    let rows = statement.query_map(params![item_key, variant_key, seller_mode, limit], |row| {
        Ok(MarketSnapshot {
            captured_at: row.get(0)?,
            lowest_sell: row.get(1)?,
            median_sell: row.get(2)?,
            highest_buy: row.get(3)?,
            spread: row.get(4)?,
            spread_pct: row.get(5)?,
            sell_order_count: row.get(6)?,
            sell_quantity: row.get(7)?,
            buy_order_count: row.get(8)?,
            buy_quantity: row.get(9)?,
            near_floor_seller_count: row.get(10)?,
            near_floor_quantity: row.get(11)?,
            unique_sell_users: row.get(12)?,
            unique_buy_users: row.get(13)?,
            pressure_ratio: row.get(14)?,
            entry_depth: row.get(15)?,
            exit_depth: row.get(16)?,
            depth_levels: Vec::new(),
        })
    })?;

    let mut snapshots = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    snapshots.reverse();
    Ok(snapshots)
}

fn undercut_velocity_per_hour(snapshots: &[MarketSnapshot]) -> Option<f64> {
    if snapshots.len() < 2 {
        return None;
    }

    let mut undercut_steps = 0.0;
    let first_time = parse_timestamp(&snapshots.first()?.captured_at)?;
    let last_time = parse_timestamp(&snapshots.last()?.captured_at)?;
    let hours = ((last_time - first_time).whole_minutes().max(1) as f64) / 60.0;

    for window in snapshots.windows(2) {
        if let [previous, current] = window {
            if let (Some(previous_floor), Some(current_floor)) =
                (previous.lowest_sell, current.lowest_sell)
            {
                if current_floor < previous_floor {
                    undercut_steps += 1.0;
                }
            }
        }
    }

    Some(undercut_steps / hours.max(1.0))
}

fn snapshot_std_dev(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let variance = values
        .iter()
        .map(|entry| (entry - mean).powi(2))
        .sum::<f64>()
        / values.len() as f64;
    Some(variance.sqrt())
}

fn build_manipulation_risk(
    snapshot: &MarketSnapshot,
    recent_snapshots: &[MarketSnapshot],
) -> ManipulationRiskSummary {
    let confidence_summary = build_manipulation_confidence(recent_snapshots);
    let mut snapshots = recent_snapshots.to_vec();
    match snapshots.last() {
        Some(last) if last.captured_at == snapshot.captured_at => {
            if let Some(last_mut) = snapshots.last_mut() {
                *last_mut = snapshot.clone();
            }
        }
        _ => snapshots.push(snapshot.clone()),
    }

    let allow_pattern_signals = confidence_summary.level != "low" && snapshots.len() >= 6;
    // Require at least 8 sell orders before firing the price-wall signal.
    // On thin books (3–4 sellers) a single concentrated listing is normal,
    // not a manipulation pattern, so gating avoids systematic false positives.
    let price_wall_active = snapshot.sell_order_count >= 8
        && snapshot
            .depth_levels
            .iter()
            .filter(|level| level.side == "sell")
            .map(|level| level.quantity as f64 / snapshot.sell_quantity.max(1) as f64)
            .reduce(f64::max)
            .unwrap_or(0.0)
            >= 0.40;
    let liquidity_withdrawal_signal =
        allow_pattern_signals && liquidity_withdrawal_active(&snapshots);
    let volatile_undercut_signal = allow_pattern_signals && volatile_undercut_active(&snapshots);
    let unstable_buy_pressure_signal =
        allow_pattern_signals && unstable_buy_pressure_active(&snapshots);
    let thin_market_signal = thin_market_active(snapshot);

    let price_wall_streak = if price_wall_active { 1 } else { 0 };
    let thin_market_streak = latest_signal_streak(&snapshots, 1, |window| {
        window.last().map(thin_market_active).unwrap_or(false)
    });
    let liquidity_withdrawal_streak =
        latest_signal_streak(&snapshots, 6, liquidity_withdrawal_active);
    let volatile_undercut_streak = latest_signal_streak(&snapshots, 6, volatile_undercut_active);
    let unstable_buy_pressure_streak =
        latest_signal_streak(&snapshots, 6, unstable_buy_pressure_active);

    let signals = vec![
        ManipulationSignalState {
            key: "price_wall".to_string(),
            label: "Price Wall".to_string(),
            active: price_wall_active,
            detail: if price_wall_active {
                append_persistence_detail(
                    "A single sell level is carrying an outsized share of visible supply.",
                    price_wall_streak,
                )
            } else {
                "Visible sell supply is not concentrated at one price wall.".to_string()
            },
        },
        ManipulationSignalState {
            key: "liquidity_withdrawal".to_string(),
            label: "Liquidity Withdrawal".to_string(),
            active: liquidity_withdrawal_signal,
            detail: if liquidity_withdrawal_signal {
                append_persistence_detail(
                    "Buy-side quantity has fallen materially without the floor repricing down.",
                    liquidity_withdrawal_streak,
                )
            } else {
                "Buy-side liquidity is not showing a sharp withdrawal pattern.".to_string()
            },
        },
        ManipulationSignalState {
            key: "volatile_undercut_cycling".to_string(),
            label: "Volatile Undercut Cycling".to_string(),
            active: volatile_undercut_signal,
            detail: if volatile_undercut_signal {
                append_persistence_detail(
                    "Recent floor changes are cycling fast enough to suggest unstable queue behavior.",
                    volatile_undercut_streak,
                )
            } else {
                "Recent floor changes are not cycling aggressively.".to_string()
            },
        },
        ManipulationSignalState {
            key: "unstable_buy_pressure".to_string(),
            label: "Unstable Buy Pressure".to_string(),
            active: unstable_buy_pressure_signal,
            detail: if unstable_buy_pressure_signal {
                append_persistence_detail(
                    "Pressure ratio is moving around too aggressively across recent snapshots.",
                    unstable_buy_pressure_streak,
                )
            } else {
                "Buy pressure has been comparatively stable across recent snapshots.".to_string()
            },
        },
        ManipulationSignalState {
            key: "thin_market".to_string(),
            label: "Thin Market".to_string(),
            active: thin_market_signal,
            detail: if thin_market_signal {
                append_persistence_detail(
                    "Visible supply and demand are both too light for stable execution.",
                    thin_market_streak,
                )
            } else {
                "The live book is deep enough to avoid the thinnest-market warning.".to_string()
            },
        },
    ];

    let active_signals = signals.iter().filter(|signal| signal.active).count();
    let max_signal_streak = [
        price_wall_streak,
        liquidity_withdrawal_streak,
        volatile_undercut_streak,
        unstable_buy_pressure_streak,
        thin_market_streak,
    ]
    .into_iter()
    .max()
    .unwrap_or(0);
    let risk_level = if active_signals >= 3 || max_signal_streak >= 6 {
        "High"
    } else if active_signals >= 2 || max_signal_streak >= 3 {
        "Moderate"
    } else {
        "Low"
    };
    let efficiency_penalty_pct = match risk_level {
        "High" => 45,
        "Moderate" => 20,
        _ => 0,
    };

    ManipulationRiskSummary {
        risk_level: risk_level.to_string(),
        active_signals,
        efficiency_penalty_pct,
        signals,
        confidence_summary,
    }
}

fn build_time_of_day_liquidity(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
) -> Result<TimeOfDayLiquiditySummary> {
    let cutoff = format_timestamp(now_utc() - TimeDuration::days(30))?;
    let mut statement = connection.prepare(
        "SELECT
           captured_at,
           lowest_sell,
           median_sell,
           highest_buy,
           spread,
           spread_pct,
           sell_order_count,
           sell_quantity,
           buy_order_count,
           buy_quantity,
           near_floor_seller_count,
           near_floor_quantity,
           unique_sell_users,
           unique_buy_users,
           pressure_ratio,
           entry_depth,
           exit_depth
         FROM orderbook_snapshots
         WHERE item_key = ?1
           AND variant_key = ?2
           AND seller_mode = ?3
         AND captured_at >= ?4
         ORDER BY captured_at ASC",
    )?;
    let rows = statement.query_map(params![item_key, variant_key, seller_mode, cutoff], |row| {
        Ok(MarketSnapshot {
            captured_at: row.get(0)?,
            lowest_sell: row.get(1)?,
            median_sell: row.get(2)?,
            highest_buy: row.get(3)?,
            spread: row.get(4)?,
            spread_pct: row.get(5)?,
            sell_order_count: row.get(6)?,
            sell_quantity: row.get(7)?,
            buy_order_count: row.get(8)?,
            buy_quantity: row.get(9)?,
            near_floor_seller_count: row.get(10)?,
            near_floor_quantity: row.get(11)?,
            unique_sell_users: row.get(12)?,
            unique_buy_users: row.get(13)?,
            pressure_ratio: row.get(14)?,
            entry_depth: row.get(15)?,
            exit_depth: row.get(16)?,
            depth_levels: Vec::new(),
        })
    })?;

    #[derive(Default)]
    struct TimeOfDayAccumulator {
        liquidity_sum: f64,
        visible_quantity_sum: f64,
        sell_order_sum: f64,
        spread_sum: f64,
        spread_count: usize,
        volume_sum: f64,
        volume_sample_count: usize,
        sample_count: usize,
    }

    // Key by (weekday, UTC hour) → 7×24, then fold pairs of hours into the 7×12 grid below.
    // weekday: 0 = Monday … 6 = Sunday.
    let mut per_hour = BTreeMap::<(i64, i64), TimeOfDayAccumulator>::new();
    for row in rows {
        let snapshot = row?;
        let Some(timestamp) = parse_timestamp(&snapshot.captured_at) else {
            continue;
        };
        let weekday = timestamp.weekday().number_days_from_monday() as i64;
        let entry = per_hour.entry((weekday, timestamp.hour() as i64)).or_default();
        entry.sample_count += 1;
        entry.liquidity_sum += liquidity_score_percent(&snapshot);
        entry.visible_quantity_sum += (snapshot.sell_quantity + snapshot.buy_quantity) as f64;
        entry.sell_order_sum += snapshot.sell_order_count as f64;
        if let Some(spread_pct) = snapshot.spread_pct {
            entry.spread_sum += spread_pct;
            entry.spread_count += 1;
        }
    }

    // Closed trades per hour, from the kept hourly history (four weeks), not just the latest
    // 48-hour statistics window.
    for row in crate::hourly_trade_history::load(connection, item_key, variant_key, now_utc())? {
        let weekday = row.bucket_at.weekday().number_days_from_monday() as i64;
        let entry = per_hour.entry((weekday, row.bucket_at.hour() as i64)).or_default();
        entry.volume_sum += row.volume.max(0.0);
        entry.volume_sample_count += 1;
    }

    let mut hour_of_week = Vec::with_capacity(168);
    let mut per_cell = BTreeMap::<(i64, i64), TimeOfDayAccumulator>::new();
    for weekday in 0_i64..7 {
        for hour in 0_i64..24 {
            let entry = per_hour.remove(&(weekday, hour)).unwrap_or_default();
            hour_of_week.push(HourOfWeekCell {
                weekday,
                hour,
                avg_liquidity_score: if entry.sample_count > 0 {
                    entry.liquidity_sum / entry.sample_count as f64
                } else {
                    0.0
                },
                liquidity_samples: entry.sample_count,
                avg_hourly_volume: if entry.volume_sample_count > 0 {
                    entry.volume_sum / entry.volume_sample_count as f64
                } else {
                    0.0
                },
                volume_samples: entry.volume_sample_count,
            });
            let block = per_cell.entry((weekday, hour / 2)).or_default();
            block.liquidity_sum += entry.liquidity_sum;
            block.visible_quantity_sum += entry.visible_quantity_sum;
            block.sell_order_sum += entry.sell_order_sum;
            block.spread_sum += entry.spread_sum;
            block.spread_count += entry.spread_count;
            block.volume_sum += entry.volume_sum;
            block.volume_sample_count += entry.volume_sample_count;
            block.sample_count += entry.sample_count;
        }
    }

    let total_sample_count = per_cell
        .values()
        .map(|entry| entry.sample_count)
        .sum::<usize>();
    let populated_bucket_count = per_cell
        .values()
        .filter(|entry| entry.sample_count > 0 || entry.volume_sample_count > 0)
        .count();

    let mut raw_buckets = Vec::with_capacity(84);
    for weekday in 0_i64..7 {
        for bucket_index in 0_i64..12 {
            let entry = per_cell.remove(&(weekday, bucket_index)).unwrap_or_default();
            let avg_liquidity_score = if entry.sample_count > 0 {
                entry.liquidity_sum / entry.sample_count as f64
            } else {
                0.0
            };
            let avg_visible_quantity = if entry.sample_count > 0 {
                entry.visible_quantity_sum / entry.sample_count as f64
            } else {
                0.0
            };
            let avg_sell_orders = if entry.sample_count > 0 {
                entry.sell_order_sum / entry.sample_count as f64
            } else {
                0.0
            };
            let avg_hourly_volume = if entry.volume_sample_count > 0 {
                entry.volume_sum / entry.volume_sample_count as f64
            } else {
                0.0
            };
            let start_hour = bucket_index * 2;
            let end_hour = (start_hour + 2) % 24;

            raw_buckets.push(TimeOfDayLiquidityBucket {
                weekday,
                bucket_index,
                hour: start_hour,
                label: format!("{start_hour:02}–{end_hour:02}"),
                avg_visible_quantity,
                avg_sell_orders,
                avg_spread_pct: if entry.spread_count > 0 {
                    Some(entry.spread_sum / entry.spread_count as f64)
                } else {
                    None
                },
                avg_liquidity_score,
                avg_hourly_volume,
                sample_count: entry.sample_count.max(entry.volume_sample_count),
                normalized_liquidity: 0.0,
                normalized_volume: 0.0,
                heat_score: 0.0,
            });
        }
    }

    let max_liquidity = raw_buckets
        .iter()
        .map(|bucket| bucket.avg_liquidity_score)
        .reduce(f64::max)
        .unwrap_or(0.0)
        .max(0.0);
    let max_volume = raw_buckets
        .iter()
        .map(|bucket| bucket.avg_hourly_volume)
        .reduce(f64::max)
        .unwrap_or(0.0)
        .max(0.0);

    let mut strongest_raw_score = 0.0_f64;
    for bucket in &mut raw_buckets {
        bucket.normalized_liquidity = if max_liquidity > 0.0 {
            (bucket.avg_liquidity_score / max_liquidity).clamp(0.0, 1.0)
        } else {
            0.0
        };
        bucket.normalized_volume = if max_volume > 0.0 {
            (bucket.avg_hourly_volume / max_volume).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let raw_score = (bucket.normalized_liquidity * 0.65) + (bucket.normalized_volume * 0.35);
        strongest_raw_score = strongest_raw_score.max(raw_score);
        bucket.heat_score = raw_score;
    }

    for bucket in &mut raw_buckets {
        bucket.heat_score = if strongest_raw_score > 0.0 {
            (bucket.heat_score / strongest_raw_score).clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    let strongest_window_label = raw_buckets
        .iter()
        .max_by(|left, right| left.heat_score.total_cmp(&right.heat_score))
        .map(|bucket| bucket.label.clone());
    let weakest_window_label = raw_buckets
        .iter()
        .min_by(|left, right| left.heat_score.total_cmp(&right.heat_score))
        .map(|bucket| bucket.label.clone());

    // Best 2-hour windows for today's weekday (highest heat first), used by the summary.
    let today_weekday = now_utc().weekday().number_days_from_monday() as i64;
    let mut today_cells = raw_buckets
        .iter()
        .filter(|bucket| bucket.weekday == today_weekday && bucket.heat_score > 0.0)
        .collect::<Vec<_>>();
    today_cells.sort_by(|left, right| right.heat_score.total_cmp(&left.heat_score));
    let today_best_labels = today_cells
        .iter()
        .take(3)
        .map(|bucket| bucket.label.clone())
        .collect::<Vec<_>>();

    let current_hour_label = format!("{:02}:00", now_utc().hour());
    let confidence_summary =
        build_time_of_day_confidence(populated_bucket_count, total_sample_count);

    Ok(TimeOfDayLiquiditySummary {
        current_hour_label,
        strongest_window_label,
        weakest_window_label,
        today_weekday,
        today_best_labels,
        buckets: raw_buckets,
        hour_of_week,
        confidence_summary,
    })
}

fn compress_rank_stat_line(start: &str, end: &str) -> String {
    let start_chars = start.chars().collect::<Vec<_>>();
    let end_chars = end.chars().collect::<Vec<_>>();

    let mut prefix_len = 0usize;
    while prefix_len < start_chars.len()
        && prefix_len < end_chars.len()
        && start_chars[prefix_len] == end_chars[prefix_len]
    {
        prefix_len += 1;
    }

    let mut suffix_len = 0usize;
    while suffix_len < start_chars.len().saturating_sub(prefix_len)
        && suffix_len < end_chars.len().saturating_sub(prefix_len)
        && start_chars[start_chars.len() - 1 - suffix_len]
            == end_chars[end_chars.len() - 1 - suffix_len]
    {
        suffix_len += 1;
    }

    while suffix_len > 0
        && (prefix_len + suffix_len >= start_chars.len()
            || prefix_len + suffix_len >= end_chars.len())
    {
        suffix_len -= 1;
    }

    let prefix = start_chars[..prefix_len].iter().collect::<String>();
    let suffix = if suffix_len == 0 {
        String::new()
    } else {
        start_chars[start_chars.len() - suffix_len..]
            .iter()
            .collect::<String>()
    };
    let start_middle = start_chars[prefix_len..start_chars.len() - suffix_len]
        .iter()
        .collect::<String>()
        .trim()
        .to_string();
    let end_middle = end_chars[prefix_len..end_chars.len() - suffix_len]
        .iter()
        .collect::<String>()
        .trim()
        .to_string();

    if prefix.trim().is_empty() && suffix.trim().is_empty() {
        return format!("{} -> {}", start.trim(), end.trim());
    }

    format!("{prefix}{start_middle} -> {end_middle}{suffix}")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(" %", "%")
}

fn extract_rank_stat_highlights(raw_json: &str) -> Result<(Option<String>, Vec<String>)> {
    let payload = serde_json::from_str::<serde_json::Value>(raw_json)
        .context("failed to parse wfstat raw json for item details")?;
    let Some(level_stats) = payload.get("levelStats").and_then(|value| value.as_array()) else {
        return Ok((None, Vec::new()));
    };
    if level_stats.is_empty() {
        return Ok((None, Vec::new()));
    }

    let extract_lines = |value: &serde_json::Value| {
        value
            .get("stats")
            .and_then(|stats| stats.as_array())
            .map(|stats| {
                stats
                    .iter()
                    .filter_map(|entry| entry.as_str())
                    .map(|entry| entry.trim().to_string())
                    .filter(|entry| !entry.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };

    let first_lines = extract_lines(&level_stats[0]);
    let last_lines = extract_lines(level_stats.last().unwrap_or(&level_stats[0]));
    let max_line_count = first_lines.len().max(last_lines.len());
    let mut highlights = Vec::new();

    for index in 0..max_line_count {
        match (first_lines.get(index), last_lines.get(index)) {
            (Some(first), Some(last)) if first == last => highlights.push(first.clone()),
            (Some(first), Some(last)) => highlights.push(compress_rank_stat_line(first, last)),
            (Some(first), None) => highlights.push(first.clone()),
            (None, Some(last)) => highlights.push(last.clone()),
            (None, None) => {}
        }
    }

    highlights.dedup();

    Ok((
        Some(format!(
            "Rank 0 -> Rank {}",
            level_stats.len().saturating_sub(1)
        )),
        highlights,
    ))
}

/// Reads a WFStat raw-JSON string field by its wire key (camelCase, as WFStat sends it on the
/// wire — these are the same field names warframestat.us's own `/items/` API documents).
fn wfstat_str(value: &serde_json::Value, key: &str) -> Option<String> {
    value.get(key).and_then(|v| v.as_str()).map(str::to_string)
}
fn wfstat_i64(value: &serde_json::Value, key: &str) -> Option<i64> {
    value.get(key).and_then(|v| v.as_i64())
}
fn wfstat_f64(value: &serde_json::Value, key: &str) -> Option<f64> {
    value.get(key).and_then(|v| v.as_f64())
}
fn wfstat_bool(value: &serde_json::Value, key: &str) -> Option<bool> {
    value.get(key).and_then(|v| v.as_bool())
}
fn wfstat_string_array(value: &serde_json::Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}
fn wfstat_named_array(value: &serde_json::Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| wfstat_str(entry, "name"))
                .collect()
        })
        .unwrap_or_default()
}

/// Item-detail enrichment, migrated onto the v2 catalog. `items`/`item_i18n` cover identity and
/// localization the same as everywhere else in v2; the wide WFStat stat block (fire rate,
/// polarities, abilities, level-scaling text, etc.) is read out of `wfstat_matches.raw_json` —
/// the verbatim WFStat item this catalog matched, kept precisely so this enrichment doesn't need
/// its own copy of WFStat's ~85-column schema (see `build_wfstat_raw_json_map`). An item with no
/// WFStat match simply has no enrichment fields — `Option`/`Vec::new()`, not a guess.
fn load_item_detail_summary(
    app: &tauri::AppHandle,
    item_key: &str,
    slug: &str,
) -> Result<ItemDetailSummary> {
    let connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let (resolved_key, name, resolved_slug, item_family, max_rank, ducats, relic_tier, image_path): (
        String,
        String,
        String,
        String,
        Option<i64>,
        Option<i64>,
        Option<String>,
        Option<String>,
    ) = connection.query_row(
        "SELECT item_key, name_en, slug, item_family, max_rank, ducats, relic_tier, preferred_image
         FROM items WHERE item_key = ?1 OR slug = ?2 LIMIT 1",
        params![item_key, slug],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        },
    )?;

    let raw_json: Option<String> = connection
        .query_row(
            "SELECT raw_json FROM wfstat_matches WHERE item_key = ?1",
            params![resolved_key],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let raw_value: Option<serde_json::Value> = raw_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .context("failed to parse wfstat raw json for item details")?;

    let (
        wiki_link,
        description,
        category,
        item_type,
        rarity,
        compat_name,
        product_category,
        polarity,
        stance_polarity,
        mod_set,
        mastery_req,
        base_drain,
        fusion_limit,
        market_cost,
        build_price,
        build_quantity,
        build_time,
        skip_build_time_price,
        item_count,
        tradable,
        prime,
        vaulted,
        critical_chance,
        critical_multiplier,
        status_chance,
        fire_rate,
        reload_time,
        magazine_size,
        multishot,
        total_damage,
        disposition,
        range,
        follow_through,
        blocking_angle,
        combo_duration,
        heavy_attack_damage,
        slam_attack,
        heavy_slam_attack,
        wind_up,
        health,
        shield,
        armor,
        sprint_speed,
        power,
        stamina,
        noise,
        trigger,
        release_date,
        estimated_vault_date,
        vault_date,
        polarities,
        parent_names,
        ability_names,
        attack_names,
    ) = (
        raw_value.as_ref().and_then(|v| wfstat_str(v, "wikiaUrl")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "description")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "category")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "type")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "rarity")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "compatName")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "productCategory")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "polarity")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "stancePolarity")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "modSet")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "masteryReq")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "baseDrain")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "fusionLimit")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "marketCost")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "buildPrice")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "buildQuantity")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "buildTime")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "skipBuildTimePrice")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "itemCount")),
        raw_value.as_ref().and_then(|v| wfstat_bool(v, "tradable")),
        raw_value.as_ref().and_then(|v| wfstat_bool(v, "isPrime")),
        raw_value.as_ref().and_then(|v| wfstat_bool(v, "vaulted")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "criticalChance")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "criticalMultiplier")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "procChance")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "fireRate")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "reloadTime")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "magazineSize")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "multishot")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "totalDamage")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "disposition")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "range")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "followThrough")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "blockingAngle")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "comboDuration")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "heavyAttackDamage")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "slamAttack")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "heavySlamAttack")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "windUp")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "health")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "shield")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "armor")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "sprintSpeed")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "power")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "stamina")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "noise")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "trigger")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "releaseDate")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "estimatedVaultDate")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "vaultDate")),
        raw_value
            .as_ref()
            .map(|v| wfstat_string_array(v, "polarities"))
            .unwrap_or_default(),
        raw_value
            .as_ref()
            .map(|v| wfstat_string_array(v, "parents"))
            .unwrap_or_default(),
        raw_value
            .as_ref()
            .map(|v| wfstat_named_array(v, "abilities"))
            .unwrap_or_default(),
        raw_value
            .as_ref()
            .map(|v| wfstat_named_array(v, "attacks"))
            .unwrap_or_default(),
    );
    let image_path = raw_value
        .as_ref()
        .and_then(|value| wfstat_str(value, "wikiaThumbnail"))
        .or(image_path);

    // WFM's own per-item `tags` array isn't persisted anywhere in the v2 catalog (only the
    // single derived `item_family` is) — this is a known, deliberate gap versus the old
    // catalog's `wfm_item_tags` table, left empty rather than guessed at.
    let tags: Vec<String> = Vec::new();

    let (rank_scale_label, stat_highlights) = raw_json
        .as_deref()
        .map(extract_rank_stat_highlights)
        .transpose()?
        .unwrap_or((None, Vec::new()));

    Ok(ItemDetailSummary {
        item_key: resolved_key,
        name,
        slug: resolved_slug,
        image_path,
        wiki_link,
        description,
        item_family: Some(item_family),
        category,
        item_type,
        rarity,
        compat_name,
        product_category,
        polarity,
        stance_polarity,
        mod_set,
        mastery_req,
        max_rank,
        base_drain,
        fusion_limit,
        ducats,
        market_cost,
        build_price,
        build_quantity,
        build_time,
        skip_build_time_price,
        item_count,
        tradable,
        prime,
        vaulted,
        relic_tier,
        relic_code: None,
        critical_chance,
        critical_multiplier,
        status_chance,
        fire_rate,
        reload_time,
        magazine_size,
        multishot,
        total_damage,
        disposition,
        range,
        follow_through,
        blocking_angle,
        combo_duration,
        heavy_attack_damage,
        slam_attack,
        heavy_slam_attack,
        wind_up,
        health,
        shield,
        armor,
        sprint_speed,
        power,
        stamina,
        noise,
        trigger,
        release_date,
        estimated_vault_date,
        vault_date,
        tags,
        polarities,
        parent_names,
        ability_names,
        attack_names,
        rank_scale_label,
        stat_highlights,
    })
}

/// Set/component data straight from the v2 catalog's own `items`/`set_parts` tables — the
/// replacement for the old scanner-set-map snapshot file. That file was written once by a
/// scanner run and never existed at all on a fresh install (nothing ever populated it before the
/// first scan), silently no-opping this whole feature for every new install; reading the live
/// catalog instead means set-vs-parts arbitrage and inventory valuation work from first launch.
fn load_scanner_sets_from_map(
    app: &tauri::AppHandle,
    _catalog_connection: &Connection,
) -> Result<Vec<(SetRootCatalogRecord, Vec<CachedSetComponentRecord>)>> {
    let connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let generated_at = format_timestamp(now_utc())?;

    let mut set_stmt = connection.prepare(
        "SELECT item_key, slug, name_en, preferred_image FROM items WHERE set_root = 1",
    )?;
    let set_roots: Vec<(String, String, String, Option<String>)> = set_stmt
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut sets = Vec::with_capacity(set_roots.len());
    for (set_item_key, set_slug, set_name, set_image) in set_roots {
        let set_root = SetRootCatalogRecord {
            item_key: set_item_key.clone(),
            slug: set_slug.clone(),
            name: set_name.clone(),
            image_path: set_image.clone(),
        };

        let mut part_stmt = connection.prepare(
            "SELECT p.item_key, p.slug, p.name_en, p.preferred_image, sp.quantity_in_set
             FROM set_parts sp JOIN items p ON p.item_key = sp.part_key
             WHERE sp.set_key = ?1
             ORDER BY p.name_en",
        )?;
        let parts: Vec<(String, String, String, Option<String>, i64)> = part_stmt
            .query_map(params![set_item_key], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut components = Vec::with_capacity(parts.len());
        for (index, (part_key, part_slug, part_name, part_image, quantity_in_set)) in
            parts.into_iter().enumerate()
        {
            components.push(CachedSetComponentRecord {
                set_item_key: set_root.item_key.clone(),
                set_slug: set_root.slug.clone(),
                set_name: set_root.name.clone(),
                set_image_path: set_root.image_path.clone(),
                component_item_key: Some(part_key),
                component_slug: part_slug,
                component_name: part_name,
                component_image_path: part_image,
                quantity_in_set: quantity_in_set.max(1),
                sort_order: index as i64,
                fetched_at: generated_at.clone(),
            });
        }

        if !components.is_empty() {
            sets.push((set_root, components));
        }
    }

    Ok(sets)
}

fn list_relic_roots_from_catalog(connection: &Connection) -> Result<Vec<RelicRootCatalogRecord>> {
    let mut statement = connection.prepare(
        "SELECT
           i.item_key,
           i.slug,
           i.name_en,
           i.preferred_image,
           wm.raw_json
         FROM items i
         LEFT JOIN wfstat_matches wm ON wm.item_key = i.item_key
         WHERE i.item_family = 'relic'
           AND i.relic_tier IS NOT NULL
           AND LOWER(i.relic_tier) <> 'requiem'
         ORDER BY i.name_en ASC",
    )?;

    let rows = statement.query_map([], |row| {
        let raw_json: Option<String> = row.get(4)?;
        Ok(RelicRootCatalogRecord {
            item_key: row.get(0)?,
            slug: row.get(1)?,
            name: row.get(2)?,
            image_path: row.get(3)?,
            vaulted: raw_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                .and_then(|value| wfstat_bool(&value, "vaulted"))
                .unwrap_or(false),
        })
    })?;

    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn relic_refinement_label(refinement_key: &str) -> &'static str {
    match refinement_key {
        RELIC_REFINEMENT_EXCEPTIONAL => "Exceptional",
        RELIC_REFINEMENT_FLAWLESS => "Flawless",
        RELIC_REFINEMENT_RADIANT => "Radiant",
        _ => "Intact",
    }
}

fn all_relic_refinement_keys() -> [&'static str; 4] {
    [
        RELIC_REFINEMENT_INTACT,
        RELIC_REFINEMENT_EXCEPTIONAL,
        RELIC_REFINEMENT_FLAWLESS,
        RELIC_REFINEMENT_RADIANT,
    ]
}

fn load_cached_set_components(
    connection: &Connection,
    set_slug: &str,
) -> Result<Vec<CachedSetComponentRecord>> {
    let mut statement = connection.prepare(
        "SELECT
           set_item_key,
           set_slug,
           set_name,
           set_image_path,
           component_item_key,
           component_slug,
           component_name,
           component_image_path,
           quantity_in_set,
           sort_order,
           fetched_at
         FROM set_component_cache
         WHERE set_slug = ?1
         ORDER BY sort_order ASC, component_name ASC",
    )?;

    let rows = statement.query_map(params![set_slug], |row| {
        Ok(CachedSetComponentRecord {
            set_item_key: row.get(0)?,
            set_slug: row.get(1)?,
            set_name: row.get(2)?,
            set_image_path: row.get(3)?,
            component_item_key: row.get(4)?,
            component_slug: row.get(5)?,
            component_name: row.get(6)?,
            component_image_path: row.get(7)?,
            quantity_in_set: row.get(8)?,
            sort_order: row.get(9)?,
            fetched_at: row.get(10)?,
        })
    })?;

    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn set_component_cache_is_fresh(entries: &[CachedSetComponentRecord]) -> bool {
    let Some(fetched_at) = entries
        .first()
        .and_then(|entry| parse_timestamp(&entry.fetched_at))
    else {
        return false;
    };

    (now_utc() - fetched_at) < TimeDuration::days(SET_COMPOSITION_CACHE_RETENTION_DAYS)
}

/// v2 replacement: `set_parts` already carries each component's real `quantity_in_set` (sourced
/// live from WFM's own `quantityInSet` at build time — see `item_catalog_v2::apply_set_details`),
/// so this is a direct join instead of the old catalog's WFStat-component detour.
fn load_catalog_set_components(
    _app: &tauri::AppHandle,
    catalog_connection: &Connection,
    set_root: &SetRootCatalogRecord,
    fetched_at: &str,
) -> Result<Vec<CachedSetComponentRecord>> {
    let mut statement = catalog_connection.prepare(
        "SELECT p.item_key, p.slug, p.name_en, p.preferred_image, sp.quantity_in_set
         FROM set_parts sp JOIN items p ON p.item_key = sp.part_key
         WHERE sp.set_key = ?1
         ORDER BY p.name_en",
    )?;
    let rows = statement.query_map(params![set_root.item_key], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;

    let mut components = Vec::new();
    for (index, row) in rows.enumerate() {
        let (component_item_key, component_slug, component_name, component_image_path, quantity_in_set) =
            row?;
        components.push(CachedSetComponentRecord {
            set_item_key: set_root.item_key.clone(),
            set_slug: set_root.slug.clone(),
            set_name: set_root.name.clone(),
            set_image_path: set_root.image_path.clone(),
            component_item_key: Some(component_item_key),
            component_slug,
            component_name,
            component_image_path,
            quantity_in_set: quantity_in_set.max(1),
            sort_order: index as i64,
            fetched_at: fetched_at.to_string(),
        });
    }

    Ok(components)
}

fn persist_set_component_cache(
    observatory_connection: &Connection,
    set_root: &SetRootCatalogRecord,
    components: &[CachedSetComponentRecord],
) -> Result<()> {
    observatory_connection.execute(
        "DELETE FROM set_component_cache
         WHERE set_slug = ?1",
        params![set_root.slug],
    )?;

    let mut statement = observatory_connection.prepare(
        "INSERT INTO set_component_cache (
           set_item_key,
           set_slug,
           set_name,
           set_image_path,
           component_item_key,
           component_slug,
           component_name,
           component_image_path,
           quantity_in_set,
           sort_order,
           fetched_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?;

    for component in components {
        statement.execute(params![
            component.set_item_key,
            component.set_slug,
            component.set_name,
            component.set_image_path,
            component.component_item_key,
            component.component_slug,
            component.component_name,
            component.component_image_path,
            component.quantity_in_set,
            component.sort_order,
            component.fetched_at
        ])?;
    }

    Ok(())
}

/// Re-points every cached row's images at the item catalog.
///
/// `set_component_cache` stores `set_image_path`/`component_image_path` alongside the rest of the
/// row, but those were written from whatever data a past scan happened to hold and are frequently
/// NULL — the direct cause of items rendering without an icon. The catalog knows the real answer
/// for every item, so the cached columns are treated as disposable and overwritten on read. A
/// component the catalog can't resolve keeps whatever it already had rather than losing an image
/// it did have.
fn refresh_component_images_from_catalog(
    catalog_connection: &Connection,
    components: &mut [CachedSetComponentRecord],
) {
    for component in components {
        if let Some(image) =
            crate::item_catalog_v2::image_for_item_key(catalog_connection, &component.set_item_key)
        {
            component.set_image_path = Some(image);
        }
        let component_image = component
            .component_item_key
            .as_deref()
            .and_then(|key| crate::item_catalog_v2::image_for_item_key(catalog_connection, key))
            .or_else(|| {
                crate::item_catalog_v2::image_for_slug(
                    catalog_connection,
                    &component.component_slug,
                )
            });
        if let Some(image) = component_image {
            component.component_image_path = Some(image);
        }
    }
}

fn ensure_set_components_cached(
    app: &tauri::AppHandle,
    catalog_connection: &Connection,
    observatory_connection: &Connection,
    set_root: &SetRootCatalogRecord,
) -> Result<(Vec<CachedSetComponentRecord>, bool)> {
    let mut cached = load_cached_set_components(observatory_connection, &set_root.slug)?;
    if !cached.is_empty() && set_component_cache_is_fresh(&cached) {
        refresh_component_images_from_catalog(catalog_connection, &mut cached);
        return Ok((cached, false));
    }

    let fetched_at = format_timestamp(now_utc())?;
    let components = load_catalog_set_components(app, catalog_connection, set_root, &fetched_at)?;

    persist_set_component_cache(observatory_connection, set_root, &components)?;
    Ok((components, true))
}

fn default_arbitrage_scanner_progress() -> Result<ArbitrageScannerProgress> {
    Ok(ArbitrageScannerProgress {
        scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
        status: "idle".to_string(),
        progress_value: 0.0,
        stage_label: "Ready".to_string(),
        status_text: "No saved arbitrage scan yet.".to_string(),
        updated_at: format_timestamp(now_utc())?,
        started_at: None,
        last_completed_at: None,
        last_error: None,
        current_set_name: None,
        current_component_name: None,
        completed_set_count: 0,
        total_set_count: 0,
        completed_component_count: 0,
        total_component_count: 0,
        skipped_entry_count: 0,
        retrying_item_name: None,
        retry_attempt: None,
    })
}

fn scanner_progress_with_runtime(
    base: &ArbitrageScannerProgress,
    runtime: &ScannerRuntimeProgress,
) -> ArbitrageScannerProgress {
    ArbitrageScannerProgress {
        scanner_key: base.scanner_key.clone(),
        status: base.status.clone(),
        progress_value: base.progress_value,
        stage_label: base.stage_label.clone(),
        status_text: base.status_text.clone(),
        updated_at: base.updated_at.clone(),
        started_at: base.started_at.clone(),
        last_completed_at: base.last_completed_at.clone(),
        last_error: base.last_error.clone(),
        current_set_name: runtime.current_set_name.clone(),
        current_component_name: runtime.current_component_name.clone(),
        completed_set_count: runtime.completed_set_count,
        total_set_count: runtime.total_set_count,
        completed_component_count: runtime.completed_component_count,
        total_component_count: runtime.total_component_count,
        skipped_entry_count: runtime.skipped_entry_count,
        retrying_item_name: runtime.retrying_item_name.clone(),
        retry_attempt: runtime.retry_attempt,
    }
}

fn total_component_count_from_response(response: &ArbitrageScannerResponse) -> usize {
    response
        .results
        .iter()
        .map(|entry| entry.components.len())
        .sum()
}

fn emit_running_scanner_progress(
    on_progress: &mut impl FnMut(ArbitrageScannerProgress),
    started_at: &str,
    completed_task_count: usize,
    total_task_count: usize,
    runtime: &ScannerRuntimeProgress,
    stage_label: &str,
    status_text: String,
) -> Result<()> {
    let progress_value = if total_task_count == 0 {
        100.0
    } else {
        ((completed_task_count as f64 / total_task_count as f64) * 100.0).clamp(0.0, 99.0)
    };
    let base = ArbitrageScannerProgress {
        scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
        status: "running".to_string(),
        progress_value,
        stage_label: stage_label.to_string(),
        status_text,
        updated_at: format_timestamp(now_utc())?,
        started_at: Some(started_at.to_string()),
        last_completed_at: None,
        last_error: None,
        current_set_name: None,
        current_component_name: None,
        completed_set_count: 0,
        total_set_count: 0,
        completed_component_count: 0,
        total_component_count: 0,
        skipped_entry_count: 0,
        retrying_item_name: None,
        retry_attempt: None,
    };
    on_progress(scanner_progress_with_runtime(&base, runtime));
    Ok(())
}

fn stale_arbitrage_scanner_progress(
    progress: &ArbitrageScannerProgress,
) -> Result<Option<ArbitrageScannerProgress>> {
    if progress.status != "running" {
        return Ok(None);
    }

    let Some(updated_at) = parse_timestamp(&progress.updated_at) else {
        return Ok(None);
    };

    if (now_utc() - updated_at) < TimeDuration::minutes(ARBITRAGE_SCANNER_STALE_MINUTES) {
        return Ok(None);
    }

    Ok(Some(ArbitrageScannerProgress {
        scanner_key: progress.scanner_key.clone(),
        status: "error".to_string(),
        progress_value: progress.progress_value,
        stage_label: "Interrupted".to_string(),
        status_text: "The previous arbitrage scan stopped updating and was reset.".to_string(),
        updated_at: format_timestamp(now_utc())?,
        started_at: progress.started_at.clone(),
        last_completed_at: progress.last_completed_at.clone(),
        last_error: Some("Previous background scan became stale.".to_string()),
        current_set_name: progress.current_set_name.clone(),
        current_component_name: progress.current_component_name.clone(),
        completed_set_count: progress.completed_set_count,
        total_set_count: progress.total_set_count,
        completed_component_count: progress.completed_component_count,
        total_component_count: progress.total_component_count,
        skipped_entry_count: progress.skipped_entry_count,
        retrying_item_name: None,
        retry_attempt: None,
    }))
}

fn persist_arbitrage_scanner_progress_with_stop_reset(
    connection: &Connection,
    progress: &ArbitrageScannerProgress,
    clear_stop_requested: bool,
) -> Result<()> {
    connection.execute(
        "INSERT INTO scanner_progress (
           scanner_key,
           status,
           progress_value,
           stage_label,
           status_text,
           updated_at,
           started_at,
           last_completed_at,
           last_error,
           current_set_name,
           current_component_name,
           completed_set_count,
           total_set_count,
           completed_component_count,
           total_component_count,
           skipped_entry_count,
           retrying_item_name,
           retry_attempt
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT(scanner_key) DO UPDATE SET
           status = excluded.status,
           progress_value = excluded.progress_value,
           stage_label = excluded.stage_label,
           status_text = excluded.status_text,
           updated_at = excluded.updated_at,
           started_at = excluded.started_at,
           last_completed_at = excluded.last_completed_at,
           last_error = excluded.last_error,
           current_set_name = excluded.current_set_name,
           current_component_name = excluded.current_component_name,
           completed_set_count = excluded.completed_set_count,
           total_set_count = excluded.total_set_count,
           completed_component_count = excluded.completed_component_count,
           total_component_count = excluded.total_component_count,
           skipped_entry_count = excluded.skipped_entry_count,
           retrying_item_name = excluded.retrying_item_name,
           retry_attempt = excluded.retry_attempt,
           stop_requested = CASE
             WHEN ?19 = 1 THEN 0
             ELSE scanner_progress.stop_requested
           END",
        params![
            progress.scanner_key,
            progress.status,
            progress.progress_value,
            progress.stage_label,
            progress.status_text,
            progress.updated_at,
            progress.started_at,
            progress.last_completed_at,
            progress.last_error,
            progress.current_set_name,
            progress.current_component_name,
            progress.completed_set_count,
            progress.total_set_count,
            progress.completed_component_count,
            progress.total_component_count,
            progress.skipped_entry_count,
            progress.retrying_item_name,
            progress.retry_attempt,
            if clear_stop_requested { 1 } else { 0 },
        ],
    )?;

    Ok(())
}

/// Atomically claims the scanner's "running" slot. This is a single conditional upsert that
/// only transitions the row to `running` when it isn't already running (and resets
/// `stop_requested`), so two concurrent `start_arbitrage_scanner` calls — e.g. a double-click,
/// or a manual start racing a programmatic one — can't both spawn a worker against the same
/// DB row. Returns `true` only for the caller that won the claim. Replaces the previous
/// read-status-then-write sequence, which had a TOCTOU window between the two steps.
fn try_claim_arbitrage_scanner_running(
    connection: &Connection,
    progress: &ArbitrageScannerProgress,
) -> Result<bool> {
    let changed = connection.execute(
        "INSERT INTO scanner_progress (
           scanner_key,
           status,
           progress_value,
           stage_label,
           status_text,
           updated_at,
           started_at,
           last_completed_at,
           last_error,
           current_set_name,
           current_component_name,
           completed_set_count,
           total_set_count,
           completed_component_count,
           total_component_count,
           skipped_entry_count,
           retrying_item_name,
           retry_attempt,
           stop_requested
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, 0)
         ON CONFLICT(scanner_key) DO UPDATE SET
           status = excluded.status,
           progress_value = excluded.progress_value,
           stage_label = excluded.stage_label,
           status_text = excluded.status_text,
           updated_at = excluded.updated_at,
           started_at = excluded.started_at,
           last_completed_at = excluded.last_completed_at,
           last_error = excluded.last_error,
           current_set_name = excluded.current_set_name,
           current_component_name = excluded.current_component_name,
           completed_set_count = excluded.completed_set_count,
           total_set_count = excluded.total_set_count,
           completed_component_count = excluded.completed_component_count,
           total_component_count = excluded.total_component_count,
           skipped_entry_count = excluded.skipped_entry_count,
           retrying_item_name = excluded.retrying_item_name,
           retry_attempt = excluded.retry_attempt,
           stop_requested = 0
         WHERE scanner_progress.status <> 'running'",
        params![
            progress.scanner_key,
            progress.status,
            progress.progress_value,
            progress.stage_label,
            progress.status_text,
            progress.updated_at,
            progress.started_at,
            progress.last_completed_at,
            progress.last_error,
            progress.current_set_name,
            progress.current_component_name,
            progress.completed_set_count,
            progress.total_set_count,
            progress.completed_component_count,
            progress.total_component_count,
            progress.skipped_entry_count,
            progress.retrying_item_name,
            progress.retry_attempt,
        ],
    )?;

    Ok(changed > 0)
}

fn persist_arbitrage_scanner_progress(
    connection: &Connection,
    progress: &ArbitrageScannerProgress,
) -> Result<()> {
    persist_arbitrage_scanner_progress_with_stop_reset(connection, progress, false)
}

fn arbitrage_scanner_stop_requested(connection: &Connection) -> Result<bool> {
    Ok(connection
        .query_row(
            "SELECT stop_requested
             FROM scanner_progress
             WHERE scanner_key = ?1
             LIMIT 1",
            params![ARBITRAGE_SCANNER_KEY],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
        .unwrap_or(0)
        != 0)
}

fn request_arbitrage_scanner_stop(connection: &Connection) -> Result<bool> {
    let updated_at = format_timestamp(now_utc())?;
    let changed = connection.execute(
        "UPDATE scanner_progress
         SET stop_requested = 1,
             status = CASE WHEN status = 'running' THEN 'running' ELSE status END,
             stage_label = CASE WHEN status = 'running' THEN 'Stopping' ELSE stage_label END,
             status_text = CASE WHEN status = 'running' THEN 'Stopping arbitrage scan…' ELSE status_text END,
             updated_at = ?2
         WHERE scanner_key = ?1
           AND status = 'running'",
        params![ARBITRAGE_SCANNER_KEY, updated_at],
    )?;

    Ok(changed > 0)
}

fn load_arbitrage_scanner_progress(connection: &Connection) -> Result<ArbitrageScannerProgress> {
    let progress = connection
        .query_row(
            "SELECT
               scanner_key,
               status,
               progress_value,
               stage_label,
               status_text,
               updated_at,
               started_at,
               last_completed_at,
               last_error,
               current_set_name,
               current_component_name,
               completed_set_count,
               total_set_count,
               completed_component_count,
               total_component_count,
               skipped_entry_count,
               retrying_item_name,
               retry_attempt
             FROM scanner_progress
             WHERE scanner_key = ?1
             LIMIT 1",
            params![ARBITRAGE_SCANNER_KEY],
            |row| {
                Ok(ArbitrageScannerProgress {
                    scanner_key: row.get(0)?,
                    status: row.get(1)?,
                    progress_value: row.get(2)?,
                    stage_label: row.get(3)?,
                    status_text: row.get(4)?,
                    updated_at: row.get(5)?,
                    started_at: row.get(6)?,
                    last_completed_at: row.get(7)?,
                    last_error: row.get(8)?,
                    current_set_name: row.get(9)?,
                    current_component_name: row.get(10)?,
                    completed_set_count: row.get::<_, i64>(11)?.max(0) as usize,
                    total_set_count: row.get::<_, i64>(12)?.max(0) as usize,
                    completed_component_count: row.get::<_, i64>(13)?.max(0) as usize,
                    total_component_count: row.get::<_, i64>(14)?.max(0) as usize,
                    skipped_entry_count: row.get::<_, i64>(15)?.max(0) as usize,
                    retrying_item_name: row.get(16)?,
                    retry_attempt: row
                        .get::<_, Option<i64>>(17)?
                        .map(|value| value.max(0) as usize),
                })
            },
        )
        .optional()?;

    match progress {
        Some(progress) => {
            if let Some(stale_progress) = stale_arbitrage_scanner_progress(&progress)? {
                persist_arbitrage_scanner_progress_with_stop_reset(
                    connection,
                    &stale_progress,
                    true,
                )?;
                Ok(stale_progress)
            } else {
                Ok(progress)
            }
        }
        None => {
            let progress = default_arbitrage_scanner_progress()?;
            persist_arbitrage_scanner_progress_with_stop_reset(connection, &progress, true)?;
            Ok(progress)
        }
    }
}

fn persist_arbitrage_scanner_cache(
    connection: &Connection,
    response: &ArbitrageScannerResponse,
) -> Result<()> {
    connection.execute(
        "INSERT INTO scanner_cache (
           scanner_key,
           computed_at,
           payload_json
         ) VALUES (?1, ?2, ?3)
         ON CONFLICT(scanner_key) DO UPDATE SET
           computed_at = excluded.computed_at,
           payload_json = excluded.payload_json",
        params![
            ARBITRAGE_SCANNER_KEY,
            response.computed_at,
            serde_json::to_string(response)?,
        ],
    )?;

    Ok(())
}

fn load_set_completion_owned_items(connection: &Connection) -> Result<Vec<SetCompletionOwnedItem>> {
    let mut statement = connection.prepare(
        "SELECT component_item_key,
                component_slug,
                component_name,
                component_image_path,
                quantity,
                updated_at
         FROM owned_set_components
         WHERE quantity > 0
         ORDER BY component_name COLLATE NOCASE ASC, component_slug ASC",
    )?;

    let rows = statement.query_map([], |row| {
        let item_key: Option<String> = row.get(0)?;
        let slug: String = row.get(1)?;
        let cached_image: Option<String> = row.get(3)?;
        Ok(SetCompletionOwnedItem {
            // The catalog is authoritative for the icon; the stored `component_image_path` is
            // only a fallback for anything the catalog can't resolve.
            image_path: crate::item_catalog_v2::item_image_or(
                &[item_key.as_deref(), Some(slug.as_str())],
                cached_image,
            ),
            item_key,
            slug,
            name: row.get(2)?,
            quantity: row.get(4)?,
            updated_at: row.get(5)?,
        })
    })?;

    rows.collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to load owned set components")
}

/// Valuation of the user's Set Completion Planner inventory (owned prime parts).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCompletionInventoryValue {
    pub total_value: i64,
    /// Distinct owned line items that had a recommended exit price.
    pub priced_count: i64,
    /// Distinct owned line items with no cached price yet (value understated).
    pub unpriced_count: i64,
    pub last_scan_at: Option<String>,
}

/// Per-owned-item recommended exit price (cache-only, no network). Used by the
/// Inventory panel to show each part's value and to sort by price.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCompletionOwnedItemValue {
    pub slug: String,
    pub item_key: Option<String>,
    pub recommended_exit_price: Option<i64>,
}

/// What a set of items really sells for, by (item key, variant). Cache-only. Used by the
/// opportunities engine for listings and holdings.
pub(crate) fn sale_prices_for_items(
    app: &tauri::AppHandle,
    items: &[(String, String)],
) -> Result<HashMap<(String, String), crate::sale_price::SalePrice>> {
    let observatory = open_market_observatory_database(app)?;
    let mut prices = crate::sale_price::SalePrices::new(&observatory);
    Ok(items
        .iter()
        .filter_map(|(key, variant)| {
            prices.get(key, variant).map(|price| ((key.clone(), variant.clone()), price))
        })
        .collect())
}

pub fn compute_set_completion_owned_item_prices(
    app: &tauri::AppHandle,
) -> Result<Vec<SetCompletionOwnedItemValue>> {
    let observatory = open_market_observatory_database(app)?;
    let owned = load_set_completion_owned_items(&observatory)?;
    let mut prices = crate::sale_price::SalePrices::new(&observatory);
    let mut values = Vec::with_capacity(owned.len());
    for item in &owned {
        let price = item
            .item_key
            .as_deref()
            .and_then(|key| prices.get(key, "base"))
            .map(|price| price.sell.round() as i64);
        values.push(SetCompletionOwnedItemValue {
            slug: item.slug.clone(),
            item_key: item.item_key.clone(),
            recommended_exit_price: price,
        });
    }
    Ok(values)
}

/// One-shot price scan: for each (item_id, slug) that lacks fresh cached statistics, fetches
/// them over the rate-limited WFM scheduler, then returns the recommended exit price per item.
/// Used by the Void Trader (Baro) inventory scan — runs once per visit. Best-effort per item:
/// a fetch/pricing failure for one item yields `None` and never aborts the whole scan.
pub fn scan_recommended_exit_prices(
    app: &tauri::AppHandle,
    items: &[(String, String)],
) -> Result<Vec<Option<i64>>> {
    let observatory = open_market_observatory_database(app)?;
    let mut prices = Vec::with_capacity(items.len());
    for (item_key, slug) in items {
        let _ =
            ensure_statistics_cached_for_scan(&observatory, item_key, slug, "base", || false);
    }
    let mut sales = crate::sale_price::SalePrices::new(&observatory);
    for (item_key, _) in items {
        prices.push(sales.get(item_key, "base").map(|price| price.sell.round() as i64));
    }
    Ok(prices)
}

/// Values the owned prime-part inventory (from the most recent Set Completion scan) at
/// what they really sell for, using stored sales only. When a complete set is owned it is
/// valued at the higher of the full-set exit price vs. the sum of its parts (the arbitrage
/// comparison); leftover loose parts are valued individually. Items with no cached price are
/// skipped from the total and reported via `unpriced_count`.
pub fn compute_set_completion_inventory_value(
    app: &tauri::AppHandle,
) -> Result<SetCompletionInventoryValue> {
    let observatory = open_market_observatory_database(app)?;
    let owned = load_set_completion_owned_items(&observatory)?;
    if owned.is_empty() {
        return Ok(SetCompletionInventoryValue {
            total_value: 0,
            priced_count: 0,
            unpriced_count: 0,
            last_scan_at: None,
        });
    }

    let last_scan_at = owned.iter().map(|item| item.updated_at.clone()).max();

    let mut sales = crate::sale_price::SalePrices::new(&observatory);
    let mut sell_price = |item_key: &str| sales.get(item_key, "base").map(|price| price.sell);

    // Distinct-item priced/unpriced counts (honesty note for the UI).
    let mut priced_count = 0_i64;
    let mut unpriced_count = 0_i64;
    for item in &owned {
        let priced = item
            .item_key
            .as_deref()
            .map(|key| sell_price(key).is_some())
            .unwrap_or(false);
        if priced {
            priced_count += 1;
        } else {
            unpriced_count += 1;
        }
    }

    // Remaining owned quantity per item key (consumed as complete sets are valued).
    let mut remaining: HashMap<String, i64> = HashMap::new();
    for item in &owned {
        if let Some(key) = &item.item_key {
            *remaining.entry(key.clone()).or_insert(0) += item.quantity.max(0);
        }
    }

    let mut total = 0.0_f64;

    // Set-vs-parts for every complete set the user fully owns. Set/component identity now comes
    // straight from item_catalog_v2's own `items`/`set_parts` tables — `load_scanner_sets_from_map`
    // already returns v2 `item_key`s directly, so no slug indirection is needed here anymore.
    if let Ok(catalog) = item_catalog_v2::open_catalog_v2_readonly(app) {
        if let Ok(sets) = load_scanner_sets_from_map(app, &catalog) {
            for (set_root, components) in &sets {
                let set_item_key = set_root.item_key.as_str();
                let comp: Vec<(&str, i64)> = components
                    .iter()
                    .filter_map(|c| {
                        c.component_item_key
                            .as_deref()
                            .map(|key| (key, c.quantity_in_set.max(1)))
                    })
                    .collect();
                // Only evaluate sets we can fully resolve.
                if comp.is_empty() || comp.len() != components.len() {
                    continue;
                }
                let complete_sets = comp
                    .iter()
                    .map(|(key, req)| remaining.get(*key).copied().unwrap_or(0) / req)
                    .min()
                    .unwrap_or(0);
                if complete_sets <= 0 {
                    continue;
                }

                let set_exit = sell_price(set_item_key);
                let parts_exit: Option<f64> = comp
                    .iter()
                    .map(|(key, req)| sell_price(key).map(|price| price * *req as f64))
                    .sum();
                let per_set = match (set_exit, parts_exit) {
                    (Some(set), Some(parts)) => Some(set.max(parts)),
                    (Some(set), None) => Some(set),
                    (None, Some(parts)) => Some(parts),
                    (None, None) => None,
                };
                if let Some(per_set) = per_set {
                    total += per_set * complete_sets as f64;
                }

                for (key, req) in &comp {
                    if let Some(qty) = remaining.get_mut(*key) {
                        *qty = (*qty - req * complete_sets).max(0);
                    }
                }
            }
        }
    }

    // Leftover loose parts (not absorbed into a complete set), valued individually.
    for (item_key, qty) in &remaining {
        if *qty <= 0 {
            continue;
        }
        if let Some(price) = sell_price(item_key) {
            total += price * *qty as f64;
        }
    }

    Ok(SetCompletionInventoryValue {
        total_value: total.round() as i64,
        priced_count,
        unpriced_count,
        last_scan_at,
    })
}

fn upsert_set_completion_owned_item(
    connection: &Connection,
    item_key: Option<String>,
    slug: &str,
    name: &str,
    image_path: Option<&str>,
    quantity: i64,
) -> Result<Vec<SetCompletionOwnedItem>> {
    if slug.trim().is_empty() {
        return Err(anyhow!("component slug is required"));
    }
    if name.trim().is_empty() {
        return Err(anyhow!("component name is required"));
    }
    if quantity < 0 {
        return Err(anyhow!("owned quantity cannot be negative"));
    }

    if quantity == 0 {
        connection.execute(
            "DELETE FROM owned_set_components
             WHERE component_slug = ?1",
            params![slug],
        )?;
        // Also remove from the protected baseline so a future trade-delta rebuild
        // doesn't re-add the item from an old baseline entry.
        connection.execute(
            "DELETE FROM set_completion_screenshot_baseline
             WHERE component_slug = ?1",
            params![slug],
        )?;
        return load_set_completion_owned_items(connection);
    }

    let updated_at = format_timestamp(now_utc())?;
    connection.execute(
        "INSERT INTO owned_set_components (
           component_slug,
           component_item_key,
           component_name,
           component_image_path,
           quantity,
           updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(component_slug) DO UPDATE SET
           component_item_key = excluded.component_item_key,
           component_name = excluded.component_name,
           component_image_path = excluded.component_image_path,
           quantity = excluded.quantity,
           updated_at = excluded.updated_at",
        params![slug, item_key, name, image_path, quantity, updated_at],
    )?;

    // Persist the manually-set quantity into the baseline so it survives
    // subsequent trade-delta rebuilds (e.g. from keep-item toggles).
    connection.execute(
        "INSERT INTO set_completion_screenshot_baseline (
           component_slug,
           component_item_key,
           component_name,
           component_image_path,
           quantity,
           imported_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(component_slug) DO UPDATE SET
           component_item_key = excluded.component_item_key,
           component_name = excluded.component_name,
           component_image_path = excluded.component_image_path,
           quantity = excluded.quantity,
           imported_at = excluded.imported_at",
        params![slug, item_key, name, image_path, quantity, updated_at],
    )?;

    load_set_completion_owned_items(connection)
}

/// Replaces the protected owned baseline.
///
/// `as_of` is the instant the data describes, and becomes the cutoff that later trade deltas
/// are filtered against. A screenshot import passes `None` (it describes *now*, because the
/// user just took it); an AlecaFrame snapshot must pass its own `last_inventory_sync`, which
/// can be far older than now — stamping that one with `now()` would silently discard every
/// trade made between the snapshot and the moment we read it.
fn replace_set_completion_owned_items(
    connection: &mut Connection,
    rows: &[SetCompletionScreenshotImportRow],
    as_of: Option<OffsetDateTime>,
) -> Result<Vec<SetCompletionOwnedItem>> {
    if rows.is_empty() {
        return load_set_completion_owned_items(connection);
    }

    let imported_at = format_timestamp(as_of.unwrap_or_else(now_utc))?;
    let mut seen_slugs = HashSet::new();
    for row in rows {
        if row.slug.trim().is_empty() {
            return Err(anyhow!("component slug is required"));
        }
        if row.name.trim().is_empty() {
            return Err(anyhow!("component name is required"));
        }
        if row.quantity <= 0 {
            return Err(anyhow!(
                "screenshot import quantity must be greater than zero"
            ));
        }
        if !seen_slugs.insert(row.slug.clone()) {
            return Err(anyhow!("duplicate screenshot import row for {}", row.slug));
        }
    }

    let transaction = connection
        .transaction()
        .context("failed to start screenshot import transaction")?;

    // Save the screenshot import timestamp so post-import trade filtering works.
    transaction.execute(
        "INSERT INTO set_completion_import_meta (meta_key, value_text)
         VALUES ('screenshot_import_at', ?1)
         ON CONFLICT(meta_key) DO UPDATE SET value_text = excluded.value_text",
        params![imported_at],
    )?;

    // Replace the screenshot baseline — this is the protected source of truth.
    transaction.execute("DELETE FROM set_completion_screenshot_baseline", [])?;

    for row in rows {
        transaction.execute(
            "INSERT INTO set_completion_screenshot_baseline (
               component_slug,
               component_item_key,
               component_name,
               component_image_path,
               quantity,
               imported_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                row.slug,
                row.item_key,
                row.name,
                row.image_path,
                row.quantity,
                imported_at,
            ],
        )?;
    }

    // Pre-import trade sync entries are now baked into the screenshot quantities —
    // wipe the sync log so future rebuilds don't double-count them.
    transaction.execute("DELETE FROM owned_set_component_trade_sync", [])?;

    // Replace owned components from the screenshot data.
    transaction.execute("DELETE FROM owned_set_components", [])?;

    for row in rows {
        transaction.execute(
            "INSERT INTO owned_set_components (
               component_slug,
               component_item_key,
               component_name,
               component_image_path,
               quantity,
               updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                row.slug,
                row.item_key,
                row.name,
                row.image_path,
                row.quantity,
                imported_at,
            ],
        )?;
    }

    transaction
        .commit()
        .context("failed to commit screenshot import transaction")?;
    load_set_completion_owned_items(connection)
}

fn apply_owned_set_component_deltas_inner(
    connection: &mut Connection,
    deltas: &[OwnedSetComponentDelta],
) -> Result<()> {
    if deltas.is_empty() {
        return Ok(());
    }

    let transaction = connection
        .transaction()
        .context("failed to start owned set component sync transaction")?;
    let applied_at = format_timestamp(now_utc())?;

    for delta in deltas {
        if delta.sync_key.trim().is_empty()
            || delta.slug.trim().is_empty()
            || delta.name.trim().is_empty()
            || delta.quantity_delta == 0
        {
            continue;
        }

        let already_applied = transaction
            .query_row(
                "SELECT 1
                 FROM owned_set_component_trade_sync
                 WHERE sync_key = ?1
                 LIMIT 1",
                params![delta.sync_key.as_str()],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .is_some();
        if already_applied {
            continue;
        }

        let current_quantity = transaction
            .query_row(
                "SELECT quantity
                 FROM owned_set_components
                 WHERE component_slug = ?1
                 LIMIT 1",
                params![delta.slug.as_str()],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0);
        let next_quantity = (current_quantity + delta.quantity_delta).max(0);

        if next_quantity == 0 {
            transaction.execute(
                "DELETE FROM owned_set_components
                 WHERE component_slug = ?1",
                params![delta.slug.as_str()],
            )?;
        } else {
            transaction.execute(
                "INSERT INTO owned_set_components (
                   component_slug,
                   component_item_key,
                   component_name,
                   component_image_path,
                   quantity,
                   updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(component_slug) DO UPDATE SET
                   component_item_key = excluded.component_item_key,
                   component_name = excluded.component_name,
                   component_image_path = excluded.component_image_path,
                   quantity = excluded.quantity,
                   updated_at = excluded.updated_at",
                params![
                    delta.slug.as_str(),
                    delta.item_key,
                    delta.name.as_str(),
                    delta.image_path.as_deref(),
                    next_quantity,
                    applied_at.as_str(),
                ],
            )?;
        }

        transaction.execute(
            "INSERT INTO owned_set_component_trade_sync (
               sync_key,
               component_slug,
               applied_at
             ) VALUES (?1, ?2, ?3)",
            params![
                delta.sync_key.as_str(),
                delta.slug.as_str(),
                applied_at.as_str()
            ],
        )?;
    }

    transaction
        .commit()
        .context("failed to commit owned set component sync transaction")
}

fn load_screenshot_import_cutoff(connection: &Connection) -> Result<Option<String>> {
    connection
        .query_row(
            "SELECT value_text
             FROM set_completion_import_meta
             WHERE meta_key = 'screenshot_import_at'
             LIMIT 1",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .context("failed to load screenshot import cutoff")
}

pub(crate) fn load_set_completion_screenshot_import_cutoff(
    app: &tauri::AppHandle,
) -> Result<Option<String>> {
    let connection = open_market_observatory_database(app)?;
    load_screenshot_import_cutoff(&connection)
}

fn replace_owned_set_component_deltas_inner(
    connection: &mut Connection,
    deltas: &[OwnedSetComponentDelta],
) -> Result<()> {
    let transaction = connection
        .transaction()
        .context("failed to start owned set component rebuild transaction")?;
    let rebuilt_at = format_timestamp(now_utc())?;

    // Load the protected baseline (screenshot imports + manual edits). Trade
    // deltas are layered on top — they never erase this baseline.
    struct BaselineRow {
        item_key: Option<String>,
        name: String,
        image_path: Option<String>,
        quantity: i64,
    }
    let baseline: BTreeMap<String, BaselineRow> = {
        let mut stmt = transaction.prepare(
            "SELECT component_slug, component_item_key, component_name,
                    component_image_path, quantity
             FROM set_completion_screenshot_baseline",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                BaselineRow {
                    item_key: row.get(1)?,
                    name: row.get(2)?,
                    image_path: row.get(3)?,
                    quantity: row.get(4)?,
                },
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load screenshot baseline")?
            .into_iter()
            .collect()
    };

    transaction.execute("DELETE FROM owned_set_component_trade_sync", [])?;
    transaction.execute("DELETE FROM owned_set_components", [])?;

    // Aggregate trade deltas per slug.
    let mut aggregated = BTreeMap::<String, OwnedSetComponentDelta>::new();
    for delta in deltas {
        if delta.sync_key.trim().is_empty()
            || delta.slug.trim().is_empty()
            || delta.name.trim().is_empty()
            || delta.quantity_delta == 0
        {
            continue;
        }

        let entry =
            aggregated
                .entry(delta.slug.clone())
                .or_insert_with(|| OwnedSetComponentDelta {
                    sync_key: String::new(),
                    item_key: delta.item_key.clone(),
                    slug: delta.slug.clone(),
                    name: delta.name.clone(),
                    image_path: delta.image_path.clone(),
                    quantity_delta: 0,
                });

        entry.quantity_delta += delta.quantity_delta;
        if entry.item_key.is_none() {
            entry.item_key = delta.item_key.clone();
        }
        if entry.name.trim().is_empty() {
            entry.name = delta.name.clone();
        }
        if entry.image_path.is_none() {
            entry.image_path = delta.image_path.clone();
        }
    }

    // Rebuild owned_set_components as: max(0, baseline_qty + trade_delta).
    // Visit every slug that appears in either the baseline or the trade deltas.
    let all_slugs: BTreeSet<&str> = baseline
        .keys()
        .map(String::as_str)
        .chain(aggregated.keys().map(String::as_str))
        .collect();

    for slug in all_slugs {
        let base_qty = baseline.get(slug).map(|b| b.quantity).unwrap_or(0);
        let trade_delta = aggregated.get(slug).map(|d| d.quantity_delta).unwrap_or(0);
        let next_quantity = (base_qty + trade_delta).max(0);

        if next_quantity <= 0 {
            continue;
        }

        // Prefer catalog-resolved metadata from the delta; fall back to baseline.
        let (item_key, name, image_path) = if let Some(d) = aggregated.get(slug) {
            (d.item_key.as_deref(), d.name.as_str(), d.image_path.as_deref())
        } else if let Some(b) = baseline.get(slug) {
            (b.item_key.as_deref(), b.name.as_str(), b.image_path.as_deref())
        } else {
            continue;
        };

        transaction.execute(
            "INSERT INTO owned_set_components (
               component_slug,
               component_item_key,
               component_name,
               component_image_path,
               quantity,
               updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![slug, item_key, name, image_path, next_quantity, rebuilt_at.as_str()],
        )?;
    }

    for delta in deltas {
        if delta.sync_key.trim().is_empty() || delta.slug.trim().is_empty() {
            continue;
        }

        transaction.execute(
            "INSERT INTO owned_set_component_trade_sync (
               sync_key,
               component_slug,
               applied_at
             ) VALUES (?1, ?2, ?3)
             ON CONFLICT(sync_key) DO UPDATE SET
               component_slug = excluded.component_slug,
               applied_at = excluded.applied_at",
            params![
                delta.sync_key.as_str(),
                delta.slug.as_str(),
                rebuilt_at.as_str()
            ],
        )?;
    }

    transaction
        .commit()
        .context("failed to commit owned set component rebuild transaction")
}

pub(crate) fn apply_owned_set_component_deltas(
    app: &tauri::AppHandle,
    deltas: &[OwnedSetComponentDelta],
) -> Result<()> {
    if deltas.is_empty() {
        return Ok(());
    }

    let mut connection = open_market_observatory_database(app)?;
    apply_owned_set_component_deltas_inner(&mut connection, deltas)
}

pub(crate) fn replace_owned_set_component_deltas(
    app: &tauri::AppHandle,
    deltas: &[OwnedSetComponentDelta],
) -> Result<()> {
    let mut connection = open_market_observatory_database(app)?;
    replace_owned_set_component_deltas_inner(&mut connection, deltas)
}

fn load_arbitrage_scanner_cache(
    connection: &Connection,
) -> Result<Option<ArbitrageScannerResponse>> {
    let payload = connection
        .query_row(
            "SELECT payload_json
             FROM scanner_cache
             WHERE scanner_key = ?1
             LIMIT 1",
            params![ARBITRAGE_SCANNER_KEY],
            |row| row.get::<_, String>(0),
        )
        .optional()?;

    payload
        .map(|json| {
            serde_json::from_str::<ArbitrageScannerResponse>(&json)
                .context("failed to parse arbitrage cache")
        })
        .transpose()
}

/// Latest cached arbitrage scan (no network), as scanned: which parts make which set.
pub(crate) fn load_latest_arbitrage_scanner(
    app: &tauri::AppHandle,
) -> Result<Option<ArbitrageScannerResponse>> {
    let connection = open_market_observatory_database(app)?;
    load_arbitrage_scanner_cache(&connection)
}

/// The latest scan at today's prices. The opportunities engine's price book: the sets, liquidity
/// and confidence are the scan's, every price comes from the newest stored sales.
pub(crate) fn load_repriced_arbitrage_scanner(
    app: &tauri::AppHandle,
) -> Result<Option<ArbitrageScannerResponse>> {
    let connection = open_market_observatory_database(app)?;
    let mut scan = load_arbitrage_scanner_cache(&connection)?;
    if let Some(scan) = &mut scan {
        reprice_scan(&connection, scan);
    }
    Ok(scan)
}

/// The user's owned prime-part inventory (quantities), from the Set Completion Planner store.
pub(crate) fn load_owned_set_components(
    app: &tauri::AppHandle,
) -> Result<Vec<SetCompletionOwnedItem>> {
    let connection = open_market_observatory_database(app)?;
    load_set_completion_owned_items(&connection)
}

/// The user's cached owned-relic inventory (with each relic's drop list). Cache-only, no network.
/// Used by the opportunities engine to mark missing set parts as farmable.
pub(crate) fn load_owned_relics(app: &tauri::AppHandle) -> Result<OwnedRelicInventoryCache> {
    let connection = open_market_observatory_database(app)?;
    load_owned_relic_inventory_cache(app, &connection)
}

const OPPORTUNITY_BOARD_CACHE_KEY: &str = "opportunity_board";

/// Persists the computed opportunity board JSON so the tab can paint instantly on next open
/// (stale-while-revalidate), and so the cache stays warm even when the tab is closed.
pub(crate) fn persist_opportunity_board(app: &tauri::AppHandle, payload_json: &str) -> Result<()> {
    let connection = open_market_observatory_database(app)?;
    let computed_at = format_timestamp(now_utc())?;
    connection
        .execute(
            "INSERT OR REPLACE INTO opportunity_board_cache (cache_key, payload_json, computed_at)
             VALUES (?1, ?2, ?3)",
            params![OPPORTUNITY_BOARD_CACHE_KEY, payload_json, computed_at],
        )
        .context("failed to persist opportunity board cache")?;
    Ok(())
}

/// The last persisted opportunity board JSON, if any.
pub(crate) fn load_opportunity_board_json(app: &tauri::AppHandle) -> Result<Option<String>> {
    let connection = open_market_observatory_database(app)?;
    connection
        .query_row(
            "SELECT payload_json FROM opportunity_board_cache WHERE cache_key = ?1",
            params![OPPORTUNITY_BOARD_CACHE_KEY],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .context("failed to load opportunity board cache")
}

const TRADE_SELL_ORDER_CACHE_KEY: &str = "trade_sell_orders";

/// Persists a slim snapshot of the user's active sell orders (with market_low/recommended price)
/// so the opportunity engine can flag mispriced listings without a live WFM fetch.
pub(crate) fn persist_trade_sell_orders(app: &tauri::AppHandle, payload_json: &str) -> Result<()> {
    let connection = open_market_observatory_database(app)?;
    let computed_at = format_timestamp(now_utc())?;
    connection
        .execute(
            "INSERT OR REPLACE INTO trade_sell_order_cache (cache_key, payload_json, computed_at)
             VALUES (?1, ?2, ?3)",
            params![TRADE_SELL_ORDER_CACHE_KEY, payload_json, computed_at],
        )
        .context("failed to persist trade sell order cache")?;
    Ok(())
}

/// Persist a batch of stream-derived order-flow samples, then prune anything older than 14 days
/// so the table can't grow without bound. Best-effort per row.
/// Formats a flow sample's collection instant (unix epoch seconds) for storage. Returns `None`
/// for a non-finite or nonsensical epoch so the caller can fall back to write-time rather than
/// persisting a garbage timestamp.
fn format_flow_sample_timestamp(epoch_seconds: f64) -> Option<String> {
    if !epoch_seconds.is_finite() || epoch_seconds <= 0.0 {
        return None;
    }
    let nanos = (epoch_seconds * 1_000_000_000.0) as i128;
    OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .ok()
        .and_then(|moment| format_timestamp(moment).ok())
}

pub(crate) fn persist_order_flow_samples(
    app: &tauri::AppHandle,
    samples: &[crate::order_flow::FlowSample],
) -> Result<()> {
    if samples.is_empty() {
        return Ok(());
    }
    let connection = open_market_observatory_database(app)?;
    // Each sample carries the instant it was actually collected. This used to stamp write-time
    // for the whole batch instead, which is indistinguishable while the flush is immediate but
    // silently collapses every sample onto one timestamp whenever persistence is delayed —
    // distorting the very history these samples exist to build.
    let write_time = format_timestamp(now_utc())?;
    for sample in samples {
        let captured_at = format_flow_sample_timestamp(sample.captured_at_epoch)
            .unwrap_or_else(|| write_time.clone());
        let _ = connection.execute(
            "INSERT INTO order_flow_sample
               (wfm_item_id, variant_key, captured_at, sell_arrivals_per_hour,
                buy_arrivals_per_hour, undercut_per_hour, observed_floor, sample_seconds)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                sample.wfm_item_id,
                sample.variant_key,
                captured_at,
                sample.sell_arrivals_per_hour,
                sample.buy_arrivals_per_hour,
                sample.undercut_per_hour,
                sample.observed_floor,
                sample.sample_seconds,
            ],
        );
    }
    let cutoff = format_timestamp(now_utc() - TimeDuration::days(14))?;
    let _ = connection.execute(
        "DELETE FROM order_flow_sample WHERE captured_at < ?1",
        params![cutoff],
    );
    Ok(())
}

/// The last persisted sell-order snapshot JSON, if any.
pub(crate) fn load_trade_sell_orders_json(app: &tauri::AppHandle) -> Result<Option<String>> {
    let connection = open_market_observatory_database(app)?;
    connection
        .query_row(
            "SELECT payload_json FROM trade_sell_order_cache WHERE cache_key = ?1",
            params![TRADE_SELL_ORDER_CACHE_KEY],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .context("failed to load trade sell order cache")
}

fn load_arbitrage_scanner_state(connection: &Connection) -> Result<ArbitrageScannerState> {
    Ok(ArbitrageScannerState {
        latest_scan: load_arbitrage_scanner_cache(connection)?,
        progress: load_arbitrage_scanner_progress(connection)?,
    })
}

/// Resolves a WFM slug to its WFM item id (the hex string the realtime firehose carries) — in
/// the v2 catalog `item_key` IS that id (WFM's own identifier), so this is a direct column read.
fn resolve_wfm_item_id(connection: &Connection, slug: &str) -> Option<String> {
    connection
        .query_row(
            "SELECT item_key FROM items WHERE slug = ?1 LIMIT 1",
            params![slug],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
}

/// Feeds a scan's component recommended-entry prices into the recommended-price store so the
/// realtime firehose can flag underpriced listings. Best-effort: a catalog/DB hiccup just skips
/// the update. Wakes the WS manager afterwards so the radar holds the firehose open.
pub(crate) fn update_recommended_prices_from_scan(
    app: &tauri::AppHandle,
    response: &ArbitrageScannerResponse,
) {
    let Ok(connection) = item_catalog_v2::open_catalog_v2_readonly(app) else {
        return;
    };

    // The scan touches many components, so load slug → item_key (WFM's own id) once.
    let mut slug_to_wfm: HashMap<String, String> = HashMap::new();
    if let Ok(mut statement) = connection.prepare("SELECT slug, item_key FROM items") {
        if let Ok(rows) = statement
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
        {
            for (slug, wfm_id) in rows.flatten() {
                slug_to_wfm.insert(slug, wfm_id);
            }
        }
    }
    if slug_to_wfm.is_empty() {
        return;
    }

    for set in &response.results {
        for component in &set.components {
            let Some(price) = component.recommended_entry_price else {
                continue;
            };
            if let Some(wfm_id) = slug_to_wfm.get(&component.slug) {
                crate::recommended_prices::set_recommended_price(
                    wfm_id,
                    "base",
                    crate::recommended_prices::RecommendedPriceEntry {
                        price,
                        slug: component.slug.clone(),
                        name: component.name.clone(),
                    },
                );
            }
        }
    }

    crate::trades::send_ws_command(crate::trades::WsCommand::RefreshSubscription);
}

/// Captures recommended entry prices from an item-analysis result (the analyzed item + its set
/// components), widening radar coverage to items the user opens in Analysis.
pub(crate) fn update_recommended_prices_from_analysis(
    app: &tauri::AppHandle,
    analysis: &ItemAnalysisResponse,
) {
    let Ok(connection) = item_catalog_v2::open_catalog_v2_readonly(app) else {
        return;
    };

    let mut updated = false;

    if let Some(price) = analysis.headline.entry_price {
        if let Some(wfm_id) = resolve_wfm_item_id(&connection, &analysis.slug) {
            crate::recommended_prices::set_recommended_price(
                &wfm_id,
                &analysis.variant_key,
                crate::recommended_prices::RecommendedPriceEntry {
                    price,
                    slug: analysis.slug.clone(),
                    name: analysis.item_details.name.clone(),
                },
            );
            updated = true;
        }
    }

    for component in &analysis.supply_context.components {
        let Some(price) = component.recommended_entry_price else {
            continue;
        };
        if let Some(wfm_id) = resolve_wfm_item_id(&connection, &component.slug) {
            crate::recommended_prices::set_recommended_price(
                &wfm_id,
                &component.variant_key,
                crate::recommended_prices::RecommendedPriceEntry {
                    price,
                    slug: component.slug.clone(),
                    name: component.name.clone(),
                },
            );
            updated = true;
        }
    }

    if updated {
        crate::trades::send_ws_command(crate::trades::WsCommand::RefreshSubscription);
    }
}

/// Primes the recommended-price store from the last cached scan at startup so the radar has
/// coverage immediately, without waiting for a fresh scan.
pub(crate) fn prime_recommended_prices_on_startup(app: &tauri::AppHandle) {
    let Ok(connection) = open_market_observatory_database(app) else {
        return;
    };
    if let Ok(Some(response)) = load_arbitrage_scanner_cache(&connection) {
        update_recommended_prices_from_scan(app, &response);
    }

    // Rebuild the durable price book from the statistics already on disk. Unlike the radar prime
    // above, this covers every item the app has ever fetched statistics for, not just the ones
    // the last scan touched — which is the point of it being durable.
    match crate::price_book::rebuild_price_book(&connection) {
        Ok(count) => log_feature_event_best_effort(
            app,
            "price-book",
            "rebuild",
            &format!("Rebuilt the price book at startup: {count} priced items."),
        ),
        Err(error) => log_feature_event_best_effort(
            app,
            "price-book",
            "rebuild-failed",
            &format!("Price book rebuild failed: {error}"),
        ),
    }
}

/// Pulls any newly published daily history and, if anything landed, rebuilds the price book.
///
/// Runs on a background timer rather than during startup: the loading screen already waits on
/// the catalogue build, and this is a network fetch whose absence degrades prices rather than
/// breaking the app. A user who opens the app and closes it inside a minute simply keeps
/// yesterday's book.
///
/// Cheap to call often. The manifest is an ETag'd conditional request, so the common outcome is
/// a zero-byte 304 and an immediate return without touching the database.
pub(crate) fn refresh_price_history_and_book(app: &tauri::AppHandle) {
    let Ok(mut connection) = open_market_observatory_database(app) else {
        return;
    };

    // WSHistory's hourly archive first: a new install's month of hourly history, or the days an
    // install missed while closed. Its own failure must not hold up the daily ingest below.
    match crate::hourly_history::ingest(&mut connection) {
        Ok(hourly) => {
            for failure in &hourly.failures {
                log_feature_event_best_effort(app, "hourly-history", "day-failed", failure);
            }
            if hourly.days_added > 0 {
                log_feature_event_best_effort(
                    app,
                    "hourly-history",
                    "ingested",
                    &format!(
                        "Hourly history: {} day(s), {} row(s) from WSHistory (newest {}).",
                        hourly.days_added,
                        hourly.rows_added,
                        hourly.newest_day.as_deref().unwrap_or("-")
                    ),
                );
                // Every sell price comes from stored sales, so new days move the board.
                crate::opportunities::signal_stale(app);
            }
        }
        Err(error) => log_feature_event_best_effort(
            app,
            "hourly-history",
            "ingest-failed",
            &format!("Hourly history ingest failed: {error}"),
        ),
    }

    let outcome = match crate::price_history::ingest(&mut connection) {
        Ok(outcome) => outcome,
        Err(error) => {
            // Logged rather than swallowed: the symptom of a silent failure here is "prices stop
            // getting fresher", which is invisible in the UI and nearly impossible to diagnose
            // after the fact.
            log_feature_event_best_effort(
                app,
                "price-history",
                "ingest-failed",
                &format!("Price history ingest failed: {error}"),
            );
            return;
        }
    };

    for failure in &outcome.failures {
        log_feature_event_best_effort(app, "price-history", "day-failed", failure);
    }

    // Retention runs on every pass, not only when a day landed: the window moves with the
    // calendar, so yesterday's newest row becomes today's compaction candidate whether or not
    // anything new arrived. It is a no-op once caught up.
    let today = now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();
    let retention_changed =
        match crate::price_history::apply_retention(&mut connection, &today[..10.min(today.len())]) {
            Ok(retention) if retention.rows_deleted > 0 || retention.rows_compacted > 0 => {
                log_feature_event_best_effort(
                    app,
                    "price-history",
                    "retention",
                    &format!(
                        "Retention: {} row(s) folded into {} week(s) ({} deleted).",
                        retention.rows_compacted, retention.weeks_compacted, retention.rows_deleted
                    ),
                );
                true
            }
            Ok(_) => false,
            Err(error) => {
                log_feature_event_best_effort(
                    app,
                    "price-history",
                    "retention-failed",
                    &format!("Price history retention failed: {error}"),
                );
                false
            }
        };

    // The other kept histories age on the same pass: statistics buckets fold hourly → daily →
    // weekly, old snapshots thin to one an hour, then one a day. Nothing is deleted outright, and
    // neither changes a price the book reads, so neither forces a rebuild.
    match crate::stats_history::apply_retention(&mut connection, now_utc()) {
        Ok(outcome) if outcome.hourly_rows_folded > 0 || outcome.daily_rows_folded > 0 => {
            log_feature_event_best_effort(
                app,
                "stats-history",
                "retention",
                &format!(
                    "Statistics history: {} hourly row(s) folded into days, {} daily row(s) into weeks.",
                    outcome.hourly_rows_folded, outcome.daily_rows_folded
                ),
            );
        }
        Ok(_) => {}
        Err(error) => log_feature_event_best_effort(
            app,
            "stats-history",
            "retention-failed",
            &format!("Statistics history retention failed: {error}"),
        ),
    }
    match thin_old_snapshots(&mut connection, now_utc()) {
        Ok(thinned) if thinned > 0 => log_feature_event_best_effort(
            app,
            "snapshots",
            "thinned",
            &format!("Order-book snapshots: {thinned} older snapshot(s) thinned."),
        ),
        Ok(_) => {}
        Err(error) => log_feature_event_best_effort(
            app,
            "snapshots",
            "thin-failed",
            &format!("Snapshot thinning failed: {error}"),
        ),
    }

    // Nothing new means nothing to rebuild — the book already reflects what is stored.
    //
    // Retention counts as a change for the long tail: an item whose only data is older than the
    // full-resolution window has its row rewritten by compaction (a weighted median under a new
    // day label), and one older than a year loses its row entirely. Both would otherwise leave a
    // price on screen that nothing in the database still supports.
    if outcome.days_added == 0 && !retention_changed {
        return;
    }

    log_feature_event_best_effort(
        app,
        "price-history",
        "ingested",
        &format!(
            "Ingested {} day(s), {} rows from {} (newest {}).",
            outcome.days_added,
            outcome.rows_added,
            if outcome.source.is_empty() { "WSHistory" } else { &outcome.source },
            outcome.newest_day.as_deref().unwrap_or("unknown"),
        ),
    );

    match crate::price_book::rebuild_price_book(&connection) {
        Ok(count) => log_feature_event_best_effort(
            app,
            "price-book",
            "rebuild",
            &format!("Rebuilt the price book after ingest: {count} priced items."),
        ),
        Err(error) => log_feature_event_best_effort(
            app,
            "price-book",
            "rebuild-failed",
            &format!("Price book rebuild failed after ingest: {error}"),
        ),
    }
}

/// What bulk price history the app currently holds.
#[tauri::command]
pub async fn get_price_history_status(
    app: tauri::AppHandle,
) -> Result<crate::price_history::PriceHistoryStatus, String> {
    let connection = open_market_observatory_database(&app).map_err(|error| error.to_string())?;
    crate::price_history::status(&connection).map_err(|error| error.to_string())
}

/// Pulls history now instead of waiting for the six-hourly timer. Exposed so a user who has just
/// been offline can refresh without restarting, and so the background path is testable by hand.
#[tauri::command]
pub async fn refresh_price_history(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || refresh_price_history_and_book(&app))
        .await
        .map_err(|error| error.to_string())
}

/// The whole price book in one call. It is ~1k rows on a well-used install, and every consumer
/// so far (the inventory grid) values a full screen of items at once — a per-item command would
/// be one IPC round trip per tile.
#[tauri::command]
pub async fn get_price_book(app: tauri::AppHandle) -> Result<Vec<crate::price_book::PriceBookEntry>, String> {
    let connection = open_market_observatory_database(&app).map_err(|error| error.to_string())?;
    crate::price_book::load_price_book(&connection).map_err(|error| error.to_string())
}

fn emit_arbitrage_scanner_progress(app: &tauri::AppHandle, progress: &ArbitrageScannerProgress) {
    let _ = app.emit(ARBITRAGE_SCANNER_PROGRESS_EVENT, progress.clone());
}

/// Reads one item's `drops` array (where the item itself drops from) plus its WFStat
/// `components[].drops` (drop tables for named sub-parts, e.g. a Zaw strike's own drop
/// locations) — both live inside the single raw WFStat JSON blob `wfstat_matches.raw_json`
/// already carries, so no separate drop tables are needed the way the old catalog needed them.
fn drop_entries_from_wfstat_value(value: &serde_json::Value) -> Vec<DropSourceEntry> {
    let mut sources = Vec::new();
    let extract = |drops: &serde_json::Value, out: &mut Vec<DropSourceEntry>| {
        let Some(drops) = drops.as_array() else { return };
        for drop in drops {
            out.push(DropSourceEntry {
                location: wfstat_str(drop, "place")
                    .or_else(|| wfstat_str(drop, "location"))
                    .unwrap_or_default(),
                chance: wfstat_f64(drop, "chance"),
                rarity: wfstat_str(drop, "rarity"),
                source_type: wfstat_str(drop, "item"),
            });
        }
    };
    if let Some(drops) = value.get("drops") {
        extract(drops, &mut sources);
    }
    if let Some(components) = value.get("components").and_then(|v| v.as_array()) {
        for component in components {
            if let Some(drops) = component.get("drops") {
                extract(drops, &mut sources);
            }
        }
    }
    sources
}

fn load_drop_sources(app: &tauri::AppHandle, slug: &str) -> Result<Vec<DropSourceEntry>> {
    let connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let item_key: Option<String> = connection
        .query_row(
            "SELECT item_key FROM items WHERE slug = ?1",
            params![slug],
            |row| row.get(0),
        )
        .optional()?;

    let mut sources = Vec::new();
    if let Some(item_key) = item_key {
        let raw_json: Option<String> = connection
            .query_row(
                "SELECT raw_json FROM wfstat_matches WHERE item_key = ?1",
                params![item_key],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        if let Some(raw_json) = raw_json {
            let value: serde_json::Value = serde_json::from_str(&raw_json)
                .context("failed to parse wfstat raw json for drop sources")?;
            sources.extend(drop_entries_from_wfstat_value(&value));
        }
    }

    let mut deduped = BTreeMap::<(String, Option<String>, Option<String>), DropSourceEntry>::new();
    for source in sources {
        let key = (
            source.location.clone(),
            source.rarity.clone(),
            source.source_type.clone(),
        );
        deduped
            .entry(key)
            .and_modify(|entry| {
                if entry.chance.unwrap_or(0.0) < source.chance.unwrap_or(0.0) {
                    entry.chance = source.chance;
                }
            })
            .or_insert(source);
    }

    let mut deduped_sources = deduped.into_values().collect::<Vec<_>>();
    deduped_sources.sort_by(|left, right| {
        let left_chance = left.chance.unwrap_or(-1.0);
        let right_chance = right.chance.unwrap_or(-1.0);

        right_chance
            .partial_cmp(&left_chance)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.location.cmp(&right.location))
            .then_with(|| left.rarity.cmp(&right.rarity))
            .then_with(|| left.source_type.cmp(&right.source_type))
    });

    Ok(deduped_sources.into_iter().take(12).collect())
}

fn build_trend_quality_breakdown(points: &[AnalyticsChartPoint]) -> TrendQualityBreakdown {
    let mut tabs = HashMap::new();
    tabs.insert(
        "lowestSell".to_string(),
        build_trend_metric_set(points, "lowestSell"),
    );
    tabs.insert(
        "medianSell".to_string(),
        build_trend_metric_set(points, "medianSell"),
    );
    tabs.insert(
        "weightedAvg".to_string(),
        build_trend_metric_set(points, "weightedAvg"),
    );
    let (stability, volatility, noise) = compute_stability(points);
    let confidence_summary = build_trend_confidence(points, tabs.get("lowestSell"));

    TrendQualityBreakdown {
        selected_tab: "lowestSell".to_string(),
        tabs,
        stability,
        volatility,
        noise,
        confidence_summary,
    }
}

fn build_trend_summary(breakdown: &TrendQualityBreakdown) -> TrendSummary {
    let lowest_sell = breakdown.tabs.get("lowestSell");
    let slope_1h = lowest_sell.and_then(|entry| entry.slope_1h);
    let slope_3h = lowest_sell.and_then(|entry| entry.slope_3h);
    let slope_6h = lowest_sell.and_then(|entry| entry.slope_6h);

    let direction = match (slope_3h.unwrap_or(0.0), slope_6h.unwrap_or(0.0)) {
        (short, medium) if short > 0.4 && medium >= 0.0 => "Rising",
        (short, medium) if short < -0.4 && medium <= 0.0 => "Falling",
        _ => "Flat",
    };

    let mut summary = match direction {
        "Rising" => "Short-term momentum is positive and the live structure is leaning upward.".to_string(),
        "Falling" => "Recent slope structure is still pointing down, so patience matters more than chase entries.".to_string(),
        _ => "Recent price structure is mixed, with neither buyers nor sellers holding a clean short-term trend.".to_string(),
    };
    if breakdown.confidence_summary.level != "high" {
        summary.push_str(&confidence_suffix(&breakdown.confidence_summary));
    }

    TrendSummary {
        direction: direction.to_string(),
        confidence: lowest_sell.map(|entry| entry.confidence),
        summary,
        slope_1h,
        slope_3h,
        slope_6h,
        confidence_summary: breakdown.confidence_summary.clone(),
    }
}

fn build_supply_context(
    app: &tauri::AppHandle,
    item_key: &str,
    slug: &str,
    item_details: &ItemDetailSummary,
    _seller_mode: &str,
) -> Result<ItemSupplyContext> {
    let looks_like_set =
        item_details.tags.iter().any(|tag| tag == "set") || item_details.name.ends_with(" Set");

    if looks_like_set {
        let catalog_connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
        let observatory_connection = open_market_observatory_database(app)?;
        let set_root = SetRootCatalogRecord {
            item_key: item_key.to_string(),
            slug: slug.to_string(),
            name: item_details.name.clone(),
            image_path: item_details.image_path.clone(),
        };
        let (cached_components, _) = ensure_set_components_cached(
            app,
            &catalog_connection,
            &observatory_connection,
            &set_root,
        )?;
        let mut components = Vec::new();
        for component in cached_components {
            let model = component
                .component_item_key
                .as_deref()
                .map(|component_item_key| {
                    build_statistics_price_model(&observatory_connection, component_item_key, "base")
                })
                .transpose()?
                .flatten();
            let current_lowest_price = model.as_ref().and_then(|entry| entry.current_stats_price);
            let recommended_entry_price = model
                .as_ref()
                .and_then(|entry| entry.recommended_entry_price.or(entry.current_stats_price));

            components.push(SetComponentAnalysisEntry {
                item_key: component.component_item_key,
                slug: component.component_slug,
                name: component.component_name,
                image_path: component.component_image_path,
                quantity_in_set: component.quantity_in_set.max(1),
                current_lowest_price,
                recommended_entry_price,
                variant_key: "base".to_string(),
                variant_label: "Base Market".to_string(),
            });
        }

        if components.is_empty() {
            return Ok(ItemSupplyContext {
                mode: "none".to_string(),
                components: Vec::new(),
                drop_sources: Vec::new(),
                confidence_summary: build_confidence_summary(
                    "low",
                    vec!["No cached set components".to_string()],
                ),
            });
        }
        let confidence_summary = build_supply_confidence("set-components", &components, &[]);

        return Ok(ItemSupplyContext {
            mode: "set-components".to_string(),
            components,
            drop_sources: Vec::new(),
            confidence_summary,
        });
    }

    let drop_sources = load_drop_sources(app, slug)?;
    let mode = if drop_sources.is_empty() {
        "none".to_string()
    } else {
        "drop-sources".to_string()
    };
    let confidence_summary = build_supply_confidence(&mode, &[], &drop_sources);
    Ok(ItemSupplyContext {
        mode: mode.clone(),
        components: Vec::new(),
        drop_sources,
        confidence_summary,
    })
}

fn confidence_percent(confidence: &MarketConfidenceSummary) -> f64 {
    match confidence.level.as_str() {
        "high" => 100.0,
        "medium" => 72.0,
        _ => 44.0,
    }
}

fn build_arbitrage_score(
    gross_margin: Option<f64>,
    roi_pct: Option<f64>,
    liquidity_score: f64,
    component_entries: &[ArbitrageScannerComponentEntry],
    confidence_summary: &MarketConfidenceSummary,
) -> f64 {
    // Score the absolute-plat margin and the percentage ROI independently, then take
    // the better of the two (the original logic was an OR across the same tiers).
    // Interpolating between the tier anchors removes the cliff effect where one extra
    // plat of margin could jump the score 18 points.
    let gross = gross_margin.unwrap_or_default();
    let roi = roi_pct.unwrap_or_default();
    let gross_component = piecewise_lerp(
        gross,
        &[(0.0, 0.0), (8.0, 46.0), (15.0, 64.0), (25.0, 82.0), (40.0, 100.0)],
    );
    let roi_component = piecewise_lerp(
        roi,
        &[(0.0, 0.0), (8.0, 46.0), (14.0, 64.0), (22.0, 82.0), (35.0, 100.0)],
    );
    let margin_score = gross_component.max(roi_component);

    let acquisition_score = if component_entries.is_empty() {
        20.0
    } else {
        let total = component_entries
            .iter()
            .map(|entry| {
                let mut score = (confidence_percent(&entry.confidence_summary) * 0.65)
                    + (entry.liquidity_score * 0.25);
                if entry.entry_at_or_below_price {
                    score += 10.0;
                }
                score.clamp(20.0, 100.0)
            })
            .sum::<f64>();
        total / component_entries.len() as f64
    };

    ((margin_score * 0.45)
        + (liquidity_score * 0.3)
        + (acquisition_score * 0.15)
        + (confidence_percent(confidence_summary) * 0.1))
        .clamp(0.0, 100.0)
}

fn build_arbitrage_note(
    priced_component_count: usize,
    total_component_count: usize,
    _entry_ready_count: usize,
    sale_state: &str,
    confidence_summary: &MarketConfidenceSummary,
) -> String {
    let mut parts = Vec::new();
    if priced_component_count < total_component_count {
        parts.push(format!(
            "Incomplete component stats ({priced_component_count}/{total_component_count})"
        ));
    }
    parts.push(format!("Set sale state: {sale_state}"));
    if confidence_summary.level != "high" && !confidence_summary.reasons.is_empty() {
        parts.push(confidence_summary.reasons.join(", "));
    }
    parts.join(" · ")
}

fn build_arbitrage_set_entry(
    set_root: &SetRootCatalogRecord,
    set_model: Option<&ScannerPriceModel>,
    component_records: &[CachedSetComponentRecord],
    component_models: &[Option<ScannerPriceModel>],
) -> ArbitrageScannerSetEntry {
    let mut basket_entry_cost = 0.0;
    let mut priced_component_count = 0;
    let mut entry_ready_count = 0;
    let mut components = Vec::new();
    let mut confidence_refs = Vec::new();
    let mut extra_reasons = Vec::new();

    for (component_record, model) in component_records.iter().zip(component_models.iter()) {
        let confidence_summary = model
            .as_ref()
            .map(|entry| entry.confidence_summary.clone())
            .unwrap_or_else(|| build_confidence_summary("low", vec!["Missing stats".to_string()]));
        if let Some(model) = model {
            confidence_refs.push(&model.confidence_summary);
            if let Some(entry_price) = model.recommended_entry_price {
                basket_entry_cost += entry_price * component_record.quantity_in_set as f64;
                priced_component_count += 1;
            }
            if model
                .current_stats_price
                .zip(model.recommended_entry_price)
                .map(|(current, entry)| current <= entry)
                .unwrap_or(false)
            {
                entry_ready_count += 1;
            }
        } else {
            extra_reasons.push("Missing component stats");
        }

        components.push(ArbitrageScannerComponentEntry {
            item_key: component_record.component_item_key.clone(),
            slug: component_record.component_slug.clone(),
            name: component_record.component_name.clone(),
            image_path: component_record.component_image_path.clone(),
            quantity_in_set: component_record.quantity_in_set,
            recommended_entry_low: model.as_ref().and_then(|entry| entry.entry_low),
            recommended_entry_high: model.as_ref().and_then(|entry| entry.entry_high),
            recommended_entry_price: model
                .as_ref()
                .and_then(|entry| entry.recommended_entry_price),
            current_stats_price: model.as_ref().and_then(|entry| entry.current_stats_price),
            entry_at_or_below_price: model
                .as_ref()
                .and_then(|entry| {
                    entry
                        .current_stats_price
                        .zip(entry.recommended_entry_price)
                        .map(|(current, recommended)| current <= recommended)
                })
                .unwrap_or(false),
            liquidity_score: model
                .as_ref()
                .map(|entry| entry.liquidity_score)
                .unwrap_or(20.0),
            confidence_summary,
        });
    }

    let fallback_set_confidence =
        build_confidence_summary("low", vec!["Missing set stats".to_string()]);
    let set_confidence = set_model
        .map(|entry| &entry.confidence_summary)
        .unwrap_or(&fallback_set_confidence);
    confidence_refs.push(set_confidence);

    if priced_component_count < component_records.len() {
        extra_reasons.push("Partial set basket");
    }
    let confidence_summary = combined_confidence(&confidence_refs, &extra_reasons);

    let basket_entry_cost =
        if priced_component_count == component_records.len() && !component_records.is_empty() {
            Some(round_platinum(basket_entry_cost))
        } else {
            None
        };
    let recommended_set_exit_price = set_model.and_then(|entry| entry.recommended_exit_price);
    let (gross_margin, roi_pct) = set_margin(recommended_set_exit_price, basket_entry_cost);
    let liquidity_score = set_model.map(|entry| entry.liquidity_score).unwrap_or(20.0);
    let sale_state = set_model
        .map(|entry| entry.sale_state.clone())
        .unwrap_or_else(|| "Thin".to_string());
    let arbitrage_score = build_arbitrage_score(
        gross_margin,
        roi_pct,
        liquidity_score,
        &components,
        &confidence_summary,
    );
    let note = build_arbitrage_note(
        priced_component_count,
        component_records.len(),
        entry_ready_count,
        &sale_state,
        &confidence_summary,
    );

    ArbitrageScannerSetEntry {
        set_item_key: set_root.item_key.clone(),
        slug: set_root.slug.clone(),
        name: set_root.name.clone(),
        image_path: set_root.image_path.clone(),
        component_count: component_records.len(),
        basket_entry_cost,
        set_exit_low: set_model.and_then(|entry| entry.exit_low),
        set_exit_high: set_model.and_then(|entry| entry.exit_high),
        recommended_set_exit_price,
        median_sale_price: None,
        sold_week: None,
        priced_at: None,
        gross_margin,
        roi_pct,
        liquidity_score,
        arbitrage_score,
        sale_state,
        confidence_summary,
        note,
        components,
    }
}

/// Replaces a set's scanned prices with what it and its parts really sell for (`sale_price`), and
/// everything worked out from them. The scan keeps what only it knows: liquidity, sale state,
/// confidence and the entry zone, which stays the target to buy at.
fn reprice_set_entry(
    entry: &mut ArbitrageScannerSetEntry,
    prices: &mut crate::sale_price::SalePrices<'_>,
) {
    let mut basket = Some(0.0);
    let mut priced_component_count = 0;
    let mut oldest: Option<OffsetDateTime> = None;
    let mut seen = |through: OffsetDateTime| {
        oldest = Some(oldest.map_or(through, |known| known.min(through)));
    };
    for component in &mut entry.components {
        let sale = component.item_key.as_deref().and_then(|key| prices.get(key, "base"));
        component.recommended_entry_price = sale.map(|sale| sale.median);
        match sale {
            Some(sale) => {
                seen(sale.through);
                priced_component_count += 1;
                basket = basket.map(|cost| cost + sale.median * component.quantity_in_set as f64);
            }
            None => basket = None,
        }
    }
    let sale = prices.get(&entry.set_item_key, "base");
    if let Some(sale) = sale {
        seen(sale.through);
    }

    entry.basket_entry_cost = basket.filter(|_| !entry.components.is_empty());
    entry.recommended_set_exit_price = sale.map(|sale| sale.sell);
    entry.set_exit_low = sale.map(|sale| sale.low);
    entry.set_exit_high = sale.map(|sale| sale.high);
    entry.median_sale_price = sale.map(|sale| sale.median);
    entry.sold_week = sale.map(|sale| sale.sold_week);
    entry.priced_at = oldest.and_then(|moment| format_timestamp(moment).ok());
    (entry.gross_margin, entry.roi_pct) =
        set_margin(entry.recommended_set_exit_price, entry.basket_entry_cost);
    entry.arbitrage_score = build_arbitrage_score(
        entry.gross_margin,
        entry.roi_pct,
        entry.liquidity_score,
        &entry.components,
        &entry.confidence_summary,
    );
    entry.note = build_arbitrage_note(
        priced_component_count,
        entry.components.len(),
        0,
        &entry.sale_state,
        &entry.confidence_summary,
    );
}

/// The same for a relic: each drop's sell price, then the value of a run at every refinement.
fn reprice_relic_entry(entry: &mut RelicRoiEntry, prices: &mut crate::sale_price::SalePrices<'_>) {
    for drop in &mut entry.drops {
        let sale = drop.item_key.as_deref().and_then(|key| prices.get(key, "base"));
        drop.recommended_exit_price = sale.map(|sale| sale.sell);
        drop.recommended_exit_low = sale.map(|sale| sale.low);
        drop.recommended_exit_high = sale.map(|sale| sale.high);
    }
    entry.refinements = relic_refinement_summaries(&entry.drops);
    if let Some((confidence, note)) = intact_summary(entry)
        .map(|summary| (summary.confidence_summary.clone(), summary.note.clone()))
    {
        entry.confidence_summary = confidence;
        entry.note = note;
    }
}

/// A saved scan at today's prices. The stored payload keeps the scan's own figures, because the
/// underpriced-listings radar compares listings with the entry zone, not with the median sale.
fn reprice_scan(connection: &Connection, response: &mut ArbitrageScannerResponse) {
    let mut prices = crate::sale_price::SalePrices::new(connection);
    for entry in &mut response.results {
        reprice_set_entry(entry, &mut prices);
    }
    for entry in &mut response.relic_roi_results {
        reprice_relic_entry(entry, &mut prices);
    }
    sort_set_entries(&mut response.results);
    sort_relic_entries(&mut response.relic_roi_results);
    response.opportunity_count = profitable_set_count(&response.results);
    response.relic_opportunity_count = valuable_relic_count(&response.relic_roi_results);
}

fn set_margin(exit: Option<f64>, cost: Option<f64>) -> (Option<f64>, Option<f64>) {
    let margin = exit.zip(cost).map(|(exit, cost)| round_platinum(exit - cost));
    let roi = margin
        .zip(cost)
        .filter(|(_, cost)| *cost > 0.0)
        .map(|(margin, cost)| ((margin / cost) * 100.0).round());
    (margin, roi)
}

fn sort_set_entries(entries: &mut [ArbitrageScannerSetEntry]) {
    entries.sort_by(|left, right| {
        right
            .arbitrage_score
            .total_cmp(&left.arbitrage_score)
            .then_with(|| {
                right
                    .gross_margin
                    .unwrap_or_default()
                    .total_cmp(&left.gross_margin.unwrap_or_default())
            })
            .then_with(|| left.name.cmp(&right.name))
    });
}

fn intact_summary(entry: &RelicRoiEntry) -> Option<&RelicRoiRefinementSummary> {
    entry
        .refinements
        .iter()
        .find(|summary| summary.refinement_key == RELIC_REFINEMENT_INTACT)
}

fn sort_relic_entries(entries: &mut [RelicRoiEntry]) {
    let score =
        |entry: &RelicRoiEntry| intact_summary(entry).map(|summary| summary.relic_roi_score).unwrap_or_default();
    entries.sort_by(|left, right| {
        score(right).total_cmp(&score(left)).then_with(|| left.name.cmp(&right.name))
    });
}

fn profitable_set_count(entries: &[ArbitrageScannerSetEntry]) -> usize {
    entries.iter().filter(|entry| entry.gross_margin.unwrap_or_default() > 0.0).count()
}

fn valuable_relic_count(entries: &[RelicRoiEntry]) -> usize {
    entries
        .iter()
        .filter(|entry| {
            intact_summary(entry).and_then(|summary| summary.run_value).unwrap_or_default() > 0.0
        })
        .count()
}

fn get_or_build_scanner_price_model<C>(
    observatory_connection: &Connection,
    shared_model_cache: &Arc<Mutex<HashMap<String, Option<ScannerPriceModel>>>>,
    write_tx: &mpsc::Sender<WriteTask>,
    item_key: &str,
    slug: &str,
    refreshed_statistics_count: &mut usize,
    mut is_cancelled: C,
) -> Result<Option<ScannerPriceModel>>
where
    C: FnMut() -> bool,
{
    // Fast path: already computed in a prior iteration.
    {
        let cache = shared_model_cache
            .lock()
            .expect("shared_model_cache lock poisoned");
        if let Some(existing) = cache.get(item_key) {
            return Ok(existing.clone());
        }
    }

    let model = if statistics_cache_is_usable(
        observatory_connection,
        item_key,
        "base",
        AnalyticsDomainKey::ThirtyDays,
    )? && latest_statistics_fetch_timestamp(observatory_connection, item_key, "base")?
        .map(|ts| (now_utc() - ts) < TimeDuration::hours(SCANNER_STATS_FRESHNESS_HOURS))
        .unwrap_or(false)
    {
        // Warm cache: build model from existing SQLite rows — no network call.
        build_statistics_price_model(observatory_connection, item_key, "base")?
    } else {
        // Cold cache: fetch from WFM, compute model from the in-memory rows
        // immediately, then hand the write task to the background writer so the
        // HTTP fetch thread is never blocked waiting for SQLite I/O.
        let task = fetch_statistics_for_pipeline(item_key, slug, "base", || is_cancelled())?;
        let model = build_price_model_from_rows(&task.rows_by_domain);
        // Best-effort: if the writer thread has already exited (e.g. during
        // cancellation) we still return the model rather than failing the scan.
        let _ = write_tx.send(task);
        *refreshed_statistics_count += 1;
        model
    };

    shared_model_cache
        .lock()
        .expect("shared_model_cache lock poisoned")
        .insert(item_key.to_string(), model.clone());
    Ok(model)
}

/// Converts a confidence level string to a numeric score (0–100).
/// Uses the same scale as `confidence_percent` to ensure consistent scoring
/// across all features (arbitrage, relic ROI, efficiency).
fn confidence_score(level: &str) -> f64 {
    let summary = build_confidence_summary(level, vec![]);
    confidence_percent(&summary)
}

fn chance_for_refinement(
    chance_profile: &RelicRefinementChanceProfile,
    refinement_key: &str,
) -> Option<f64> {
    match refinement_key {
        RELIC_REFINEMENT_EXCEPTIONAL => chance_profile.exceptional,
        RELIC_REFINEMENT_FLAWLESS => chance_profile.flawless,
        RELIC_REFINEMENT_RADIANT => chance_profile.radiant,
        _ => chance_profile.intact,
    }
}

fn normalized_relic_chance(chance_percent: f64) -> f64 {
    (chance_percent / 100.0).clamp(0.0, 1.0)
}

fn load_relic_reward_profiles(
    catalog_connection: &Connection,
    relic_item_key: &str,
    slug_to_item_key: &HashMap<String, String>,
) -> Result<Vec<RelicRoiDropEntry>> {
    let variants = item_catalog_v2::load_relic_variant_raw_json(catalog_connection, relic_item_key)?;

    let mut reward_map = BTreeMap::<String, RelicRoiDropEntry>::new();
    for (refinement, raw_json) in variants {
        let refinement_key = match refinement.trim().to_ascii_lowercase().as_str() {
            "exceptional" => RELIC_REFINEMENT_EXCEPTIONAL,
            "flawless" => RELIC_REFINEMENT_FLAWLESS,
            "radiant" => RELIC_REFINEMENT_RADIANT,
            _ => RELIC_REFINEMENT_INTACT,
        };

        let payload = serde_json::from_str::<serde_json::Value>(&raw_json)
            .context("failed to parse wfstat relic raw json")?;
        let rewards = payload
            .get("rewards")
            .and_then(|value| {
                serde_json::from_value::<Vec<WfstatRelicRewardApi>>(value.clone()).ok()
            })
            .unwrap_or_default();

        for reward in rewards {
            let Some(item) = reward.item else {
                continue;
            };
            let reward_name = item.name.unwrap_or_default();
            let reward_slug = item
                .warframe_market
                .as_ref()
                .and_then(|entry| entry.url_name.clone());
            let Some(reward_slug) = reward_slug else {
                continue;
            };

            let item_key = slug_to_item_key.get(&reward_slug).cloned();
            let image_path = catalog_connection
                .query_row(
                    "SELECT preferred_image FROM items WHERE slug = ?1",
                    params![reward_slug],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()
                .ok()
                .flatten()
                .flatten();

            let entry =
                reward_map
                    .entry(reward_slug.clone())
                    .or_insert_with(|| RelicRoiDropEntry {
                        item_key,
                        slug: reward_slug.clone(),
                        name: reward_name.clone(),
                        image_path,
                        rarity: reward.rarity.clone(),
                        chance_profile: RelicRefinementChanceProfile::default(),
                        recommended_exit_low: None,
                        recommended_exit_high: None,
                        recommended_exit_price: None,
                        current_stats_price: None,
                        liquidity_score: 20.0,
                        confidence_summary: build_confidence_summary(
                            "low",
                            vec!["Missing stats".to_string()],
                        ),
                    });

            match refinement_key {
                RELIC_REFINEMENT_EXCEPTIONAL => entry.chance_profile.exceptional = reward.chance,
                RELIC_REFINEMENT_FLAWLESS => entry.chance_profile.flawless = reward.chance,
                RELIC_REFINEMENT_RADIANT => entry.chance_profile.radiant = reward.chance,
                _ => entry.chance_profile.intact = reward.chance,
            }
            if entry.rarity.is_none() {
                entry.rarity = reward.rarity.clone();
            }
        }
    }

    let mut drops: Vec<RelicRoiDropEntry> = reward_map.into_values().collect();
    for drop in &mut drops {
        if let Some(derived) = relic_rarity_from_chances(&drop.chance_profile) {
            drop.rarity = Some(derived.to_string());
        }
    }
    drops.sort_by(|left, right| {
        relic_rarity_rank(left.rarity.as_deref())
            .cmp(&relic_rarity_rank(right.rarity.as_deref()))
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(drops)
}

/// Canonical relic reward chance brackets per refinement (percent). The rarity strings in the
/// source drop data are unreliable across refinement variants (a Radiant "common" at 16.67%
/// sits BELOW a Radiant "uncommon" at 20%, and whichever variant was processed first used to
/// win), so we classify by nearest canonical chance instead — deterministic Common/Uncommon/Rare.
fn relic_rarity_from_chances(profile: &RelicRefinementChanceProfile) -> Option<&'static str> {
    let candidates: [(Option<f64>, (f64, f64, f64)); 4] = [
        (profile.intact, (25.33, 11.0, 2.0)),
        (profile.exceptional, (23.33, 13.0, 4.0)),
        (profile.flawless, (20.0, 17.0, 6.0)),
        (profile.radiant, (16.67, 20.0, 10.0)),
    ];
    for (chance, (common, uncommon, rare)) in candidates {
        if let Some(value) = chance {
            let d_common = (value - common).abs();
            let d_uncommon = (value - uncommon).abs();
            let d_rare = (value - rare).abs();
            return Some(if d_common <= d_uncommon && d_common <= d_rare {
                "Common"
            } else if d_uncommon <= d_rare {
                "Uncommon"
            } else {
                "Rare"
            });
        }
    }
    None
}

fn relic_rarity_rank(rarity: Option<&str>) -> u8 {
    match rarity {
        Some("Common") => 0,
        Some("Uncommon") => 1,
        Some("Rare") => 2,
        _ => 3,
    }
}

/// v2 has no separate `relic_code` column (the old catalog's own derived field) — a relic's code
/// is only ever present as part of its `name_en` ("Lith K1 Relic"), so this matches on
/// `relic_tier` + the same "{tier} {code} Relic" name pattern the old catalog's own fallback
/// path already used.
fn resolve_relic_catalog_entry(
    catalog_connection: &Connection,
    relic_tier: &str,
    relic_code: &str,
) -> Result<Option<RelicCatalogEntry>> {
    let tier = relic_tier.trim();
    let code = relic_code.trim();
    let expected_name = format!("{tier} {code} Relic");

    let lookup = catalog_connection
        .query_row(
            "SELECT item_key, slug, name_en, preferred_image
             FROM items
             WHERE relic_tier = ?1 COLLATE NOCASE
               AND name_en = ?2 COLLATE NOCASE
             LIMIT 1",
            params![tier, expected_name],
            |row| {
                Ok(RelicCatalogEntry {
                    item_key: row.get(0)?,
                    slug: row.get(1)?,
                    name: row.get(2)?,
                    image_path: row.get::<_, Option<String>>(3)?,
                })
            },
        )
        .optional();

    match lookup {
        Ok(entry) => Ok(entry),
        Err(error) => {
            eprintln!("Relic catalog lookup failed for {} {}: {}", tier, code, error);
            Ok(None)
        }
    }
}

/// Maximum run value (plat/run EV) that maps to the highest run-value component score.
/// Relics with EV above this still score at max, but the scale is linear below it,
/// so a 40p/run relic and an 80p/run relic are now meaningfully differentiated.
const RELIC_ROI_MAX_RUN_VALUE: f64 = 80.0;

fn build_relic_roi_score(
    run_value: Option<f64>,
    weighted_liquidity: f64,
    confidence_summary: &MarketConfidenceSummary,
) -> f64 {
    // Scale linearly from 0 → RELIC_ROI_MAX_RUN_VALUE run value, capping at 75 points.
    // Previously capped at 50 * 1.5 = 75 but hit the cap at only 33p EV, meaning
    // all high-value relics scored identically. Now 40p ≈ 37.5 pts, 80p ≈ 75 pts.
    let run_value_component =
        (run_value.unwrap_or_default().max(0.0) / RELIC_ROI_MAX_RUN_VALUE).min(1.0) * 75.0;
    let liquidity_component = weighted_liquidity.clamp(0.0, 100.0) * 0.28;
    let confidence_component = confidence_score(&confidence_summary.level) * 0.18;
    (run_value_component + liquidity_component + confidence_component).clamp(0.0, 100.0)
}

fn build_relic_roi_note(
    _drop_count: usize,
    _priced_drop_count: usize,
    _refinement_label: &str,
    confidence_summary: &MarketConfidenceSummary,
) -> String {
    let mut parts = Vec::new();
    if confidence_summary.level != "high" && !confidence_summary.reasons.is_empty() {
        parts.push(confidence_summary.reasons.join(", "));
    }
    parts.join(" · ")
}

/// What a run is worth at each refinement, from the drops' sell prices and chances.
fn relic_refinement_summaries(drops: &[RelicRoiDropEntry]) -> Vec<RelicRoiRefinementSummary> {
    let confidence_refs =
        drops.iter().map(|drop| &drop.confidence_summary).collect::<Vec<_>>();
    let mut refinement_summaries = Vec::new();

    for refinement_key in all_relic_refinement_keys() {
        let mut run_value = 0.0;
        let mut priced_drop_count = 0usize;
        let mut weighted_liquidity_numerator = 0.0;
        let mut weighted_liquidity_denominator = 0.0;
        let mut extra_reasons = Vec::new();

        for drop in drops {
            let Some(chance) = chance_for_refinement(&drop.chance_profile, refinement_key) else {
                continue;
            };
            let Some(exit_price) = drop.recommended_exit_price else {
                extra_reasons.push(format!("Missing exit for {}", drop.name));
                continue;
            };

            let expected_contribution = normalized_relic_chance(chance) * exit_price;
            run_value += expected_contribution;
            priced_drop_count += 1;
            weighted_liquidity_numerator += expected_contribution * drop.liquidity_score;
            weighted_liquidity_denominator += expected_contribution;
        }

        let run_value = if priced_drop_count > 0 {
            Some(round_platinum(run_value))
        } else {
            None
        };
        let weighted_liquidity = if weighted_liquidity_denominator > 0.0 {
            (weighted_liquidity_numerator / weighted_liquidity_denominator).clamp(20.0, 100.0)
        } else {
            20.0
        };

        if priced_drop_count < drops.len() {
            extra_reasons.push(format!(
                "Incomplete priced drops ({priced_drop_count}/{})",
                drops.len()
            ));
        }

        let extra_reason_refs = extra_reasons.iter().map(String::as_str).collect::<Vec<_>>();
        let confidence_summary = combined_confidence(&confidence_refs, &extra_reason_refs);
        let note = build_relic_roi_note(
            drops.len(),
            priced_drop_count,
            relic_refinement_label(refinement_key),
            &confidence_summary,
        );
        refinement_summaries.push(RelicRoiRefinementSummary {
            refinement_key: refinement_key.to_string(),
            refinement_label: relic_refinement_label(refinement_key).to_string(),
            run_value,
            liquidity_score: round_platinum(weighted_liquidity),
            relic_roi_score: build_relic_roi_score(
                run_value,
                weighted_liquidity,
                &confidence_summary,
            ),
            confidence_summary,
            note,
        });
    }
    refinement_summaries
}

fn build_relic_roi_entry<F>(
    catalog_connection: &Connection,
    relic_root: &RelicRootCatalogRecord,
    slug_to_item_key: &HashMap<String, String>,
    mut fetch_price_model: F,
) -> Result<Option<RelicRoiEntry>>
where
    F: FnMut(&str, &str, &str) -> Result<Option<ScannerPriceModel>>,
{
    let mut drops =
        load_relic_reward_profiles(catalog_connection, &relic_root.item_key, slug_to_item_key)?;
    if drops.is_empty() {
        return Ok(None);
    }

    for drop in &mut drops {
        let reward_model = match drop.item_key.clone() {
            Some(reward_item_key) => {
                fetch_price_model(&reward_item_key, &drop.slug, &drop.name)?
            }
            None => None,
        };
        drop.recommended_exit_low = reward_model.as_ref().and_then(|entry| entry.exit_low);
        drop.recommended_exit_high = reward_model.as_ref().and_then(|entry| entry.exit_high);
        drop.recommended_exit_price = reward_model
            .as_ref()
            .and_then(|entry| entry.recommended_exit_price);
        drop.current_stats_price = reward_model
            .as_ref()
            .and_then(|entry| entry.current_stats_price);
        drop.liquidity_score = reward_model
            .as_ref()
            .map(|entry| entry.liquidity_score)
            .unwrap_or(20.0);
        drop.confidence_summary = reward_model
            .as_ref()
            .map(|entry| entry.confidence_summary.clone())
            .unwrap_or_else(|| build_confidence_summary("low", vec!["Missing stats".to_string()]));
    }

    let refinement_summaries = relic_refinement_summaries(&drops);
    let default_confidence = refinement_summaries
        .iter()
        .find(|entry| entry.refinement_key == RELIC_REFINEMENT_INTACT)
        .map(|entry| entry.confidence_summary.clone())
        .unwrap_or_else(|| {
            build_confidence_summary("low", vec!["Missing ROI summary".to_string()])
        });
    let default_note = refinement_summaries
        .iter()
        .find(|entry| entry.refinement_key == RELIC_REFINEMENT_INTACT)
        .map(|entry| entry.note.clone())
        .unwrap_or_else(|| "No intact ROI summary available.".to_string());

    Ok(Some(RelicRoiEntry {
        relic_item_id: relic_root.item_key.clone(),
        slug: relic_root.slug.clone(),
        name: relic_root.name.clone(),
        image_path: relic_root.image_path.clone(),
        is_unvaulted: !relic_root.vaulted,
        drop_count: drops.len(),
        confidence_summary: default_confidence,
        note: default_note,
        refinements: refinement_summaries,
        drops,
    }))
}

fn build_arbitrage_scanner_inner(
    app: tauri::AppHandle,
    mut on_progress: impl FnMut(ArbitrageScannerProgress),
) -> Result<ArbitrageScannerRunOutcome> {
    let catalog_connection = item_catalog_v2::open_catalog_v2_readonly(&app)?;
    let observatory_connection = open_market_observatory_database(&app)?;
    let slug_to_item_key = crate::item_catalog_v2::load_slug_to_item_key_map(&app)
        .context("failed to load the item catalog v2 slug map for the arbitrage scanner")?;

    // Resolve the DB path once so prefetch threads can open their own connections
    // without needing the AppHandle (avoids cloning a non-trivial handle per thread).
    let observatory_db_path = resolve_market_observatory_db_path(&app)?;

    // Shared stop signal — set true to ask all active worker threads to cancel
    // their in-flight WFM request as soon as the scheduler checks cancellation.
    let scanner_stop = Arc::new(AtomicBool::new(false));

    // Channel for handing SQLite write tasks from worker threads to the single
    // background writer.
    let (write_tx, write_rx) = mpsc::channel::<WriteTask>();

    // Unbounded channel: worker threads send their result back to the main loop.
    let (result_tx, result_rx) = mpsc::channel::<ScannerItemResult>();

    // Shared price model cache populated by worker threads and read by the
    // results-building phase after the scan completes.
    // Using Arc<Mutex<_>> so multiple worker threads can write concurrently.
    let shared_price_model_cache =
        Arc::new(Mutex::new(HashMap::<String, Option<ScannerPriceModel>>::new()));

    let scanned_sets = load_scanner_sets_from_map(&app, &catalog_connection)?;
    let relic_roots = list_relic_roots_from_catalog(&catalog_connection)?;
    let started_at = format_timestamp(now_utc())?;
    let total_set_count = scanned_sets.len();
    let total_component_count = scanned_sets
        .iter()
        .map(|(_, components)| components.len())
        .sum::<usize>();
    let scanned_component_count = scanned_sets
        .iter()
        .map(|(_, components)| {
            components
                .iter()
                .map(|entry| entry.quantity_in_set.max(1) as usize)
                .sum::<usize>()
        })
        .sum::<usize>();
    let total_task_count = total_set_count + total_component_count + relic_roots.len();

    // Spawn the background writer thread that persists WriteTask items to SQLite.
    // Using a dedicated thread with its own connection means all SQLite writes are
    // serialised on a single connection, eliminating WAL write-lock contention between
    // the main thread and any prefetch threads.
    let writer_db_path = observatory_db_path.clone();
    let writer_thread = std::thread::spawn(move || run_statistics_writer(writer_db_path, write_rx));

    let mut refreshed_set_count = 0;
    let mut refreshed_statistics_count = 0;
    let mut was_stopped = false;
    let mut skipped_entry_count = 0usize;
    let mut skipped_entries = Vec::<ScannerSkippedEntry>::new();
    let mut runtime = ScannerRuntimeProgress {
        total_set_count,
        total_component_count,
        ..Default::default()
    };
    let mut completed_task_count = 0usize;

    emit_running_scanner_progress(
        &mut on_progress,
        &started_at,
        completed_task_count,
        total_task_count,
        &runtime,
        "Preparing",
        format!(
            "Loaded {} sets, {} components, and {} relics for scanner analysis.",
            total_set_count,
            total_component_count,
            relic_roots.len()
        ),
    )?;

    let mut work_queue = VecDeque::<ScannerWorkUnit>::new();
    for (set_root, components) in &scanned_sets {
        work_queue.push_back(ScannerWorkUnit {
            item_key: Some(set_root.item_key.clone()),
            slug: set_root.slug.clone(),
            display_name: set_root.name.clone(),
            stage_label: "Scanning Sets",
            current_set_name: Some(set_root.name.clone()),
            current_component_name: None,
            completion_text: format!("Completed set {}", set_root.name),
            kind: ScannerWorkKind::Set,
            attempt: 0,
        });
        for component in components {
            work_queue.push_back(ScannerWorkUnit {
                item_key: component.component_item_key.clone(),
                slug: component.component_slug.clone(),
                display_name: component.component_name.clone(),
                stage_label: "Scanning Sets",
                current_set_name: Some(set_root.name.clone()),
                current_component_name: Some(component.component_name.clone()),
                completion_text: format!(
                    "Completed component {} for {}",
                    component.component_name, set_root.name
                ),
                kind: ScannerWorkKind::Component,
                attempt: 0,
            });
        }
    }

    // Sliding-window scan: at most SCANNER_WINDOW_SIZE items are in-flight at once.
    // Each worker thread holds one Low-priority WFM scheduler ticket; when it
    // finishes (success or error) it sends its result back and the main loop
    // immediately dispatches the next queued item.  This keeps the scheduler queue
    // shallow so Instant/High-priority requests from other features never have to
    // wait behind a wall of scanner tickets.
    {
        // Closure that spawns one worker thread per item.  Borrows shared state
        // by reference (non-move) and clones the necessary handles for the thread.
        let spawn_item = |work_unit: ScannerWorkUnit| {
            let db_path = observatory_db_path.clone();
            let cache = Arc::clone(&shared_price_model_cache);
            let tx = write_tx.clone();
            let stop = Arc::clone(&scanner_stop);
            let rtx = result_tx.clone();
            std::thread::spawn(move || {
                let item_started = Instant::now();
                let (error, refreshed_delta) = match work_unit.item_key.clone() {
                    Some(item_key) => {
                        let mut refreshed = 0_usize;
                        let result = Connection::open(&db_path)
                            .map_err(|e| anyhow::anyhow!("{e}"))
                            .and_then(|conn| {
                                get_or_build_scanner_price_model(
                                    &conn,
                                    &cache,
                                    &tx,
                                    &item_key,
                                    &work_unit.slug,
                                    &mut refreshed,
                                    || {
                                        item_started.elapsed().as_secs()
                                            >= SCANNER_ITEM_TOTAL_DEADLINE_SECONDS
                                            || stop.load(AtomicOrdering::Relaxed)
                                    },
                                )
                            });
                        (result.err().map(|e| e.to_string()), refreshed)
                    }
                    None => (None, 0),
                };
                let _ = rtx.send(ScannerItemResult {
                    work_unit,
                    error,
                    refreshed_delta,
                });
            });
        };

        // Seed the window.
        let mut in_flight: usize = 0;
        while in_flight < SCANNER_WINDOW_SIZE {
            if let Some(work_unit) = work_queue.pop_front() {
                spawn_item(work_unit);
                in_flight += 1;
            } else {
                break;
            }
        }

        // Process results as they arrive and feed the next queued item.
        while in_flight > 0 {
            let result = match result_rx.recv() {
                Ok(r) => r,
                Err(_) => break,
            };
            in_flight -= 1;
            refreshed_statistics_count += result.refreshed_delta;

            // Check for a stop request after each result.
            if scanner_stop.load(AtomicOrdering::Relaxed)
                || arbitrage_scanner_stop_requested(&observatory_connection)?
            {
                scanner_stop.store(true, AtomicOrdering::Relaxed);
                was_stopped = true;
                break;
            }

            match result.error {
                None => {
                    if matches!(result.work_unit.kind, ScannerWorkKind::Set) {
                        refreshed_set_count += 1;
                        runtime.completed_set_count += 1;
                        runtime.current_component_name = None;
                    } else {
                        runtime.completed_component_count += 1;
                    }
                    completed_task_count += 1;
                    runtime.retrying_item_name = None;
                    runtime.retry_attempt = None;
                    runtime.current_set_name = result.work_unit.current_set_name.clone();
                    runtime.current_component_name =
                        result.work_unit.current_component_name.clone();
                    emit_running_scanner_progress(
                        &mut on_progress,
                        &started_at,
                        completed_task_count,
                        total_task_count,
                        &runtime,
                        result.work_unit.stage_label,
                        format!(
                            "{}. {} item(s) skipped so far.",
                            result.work_unit.completion_text, runtime.skipped_entry_count
                        ),
                    )?;
                }
                Some(ref error_msg) => {
                    let next_attempt = result.work_unit.attempt + 1;
                    if next_attempt < SCANNER_ITEM_MAX_ATTEMPTS {
                        eprintln!(
                            "[scanner] deferring '{}' (item_key={:?}) attempt {}/{} after error: {}",
                            result.work_unit.slug,
                            result.work_unit.item_key,
                            next_attempt,
                            SCANNER_ITEM_MAX_ATTEMPTS,
                            error_msg,
                        );
                        runtime.retrying_item_name =
                            Some(result.work_unit.display_name.clone());
                        runtime.retry_attempt = Some(next_attempt);
                        emit_running_scanner_progress(
                            &mut on_progress,
                            &started_at,
                            completed_task_count,
                            total_task_count,
                            &runtime,
                            result.work_unit.stage_label,
                            format!(
                                "Deferred {} after a temporary failure. It will be retried later ({}/{}).",
                                result.work_unit.display_name,
                                next_attempt,
                                SCANNER_ITEM_MAX_ATTEMPTS,
                            ),
                        )?;
                        let mut retry = result.work_unit;
                        retry.attempt = next_attempt;
                        work_queue.push_back(retry);
                    } else {
                        skipped_entry_count += 1;
                        runtime.skipped_entry_count = skipped_entry_count;
                        skipped_entries.push(ScannerSkippedEntry {
                            name: result.work_unit.display_name.clone(),
                            reason: error_msg.clone(),
                        });
                        if matches!(result.work_unit.kind, ScannerWorkKind::Set) {
                            runtime.completed_set_count += 1;
                            runtime.current_component_name = None;
                        } else {
                            runtime.completed_component_count += 1;
                        }
                        completed_task_count += 1;
                        runtime.retrying_item_name = None;
                        runtime.retry_attempt = None;
                        eprintln!(
                            "[scanner] skipped '{}' (item_key={:?}) after {} attempts: {}",
                            result.work_unit.slug,
                            result.work_unit.item_key,
                            SCANNER_ITEM_MAX_ATTEMPTS,
                            error_msg,
                        );
                        emit_running_scanner_progress(
                            &mut on_progress,
                            &started_at,
                            completed_task_count,
                            total_task_count,
                            &runtime,
                            result.work_unit.stage_label,
                            format!(
                                "Skipped {} after {} attempts. {} item(s) skipped so far.",
                                result.work_unit.display_name,
                                SCANNER_ITEM_MAX_ATTEMPTS,
                                runtime.skipped_entry_count,
                            ),
                        )?;
                    }
                }
            }

            // Dispatch next item into the now-free window slot.
            if let Some(work_unit) = work_queue.pop_front() {
                spawn_item(work_unit);
                in_flight += 1;
            }
        }
    } // spawn_item (and its borrows) dropped here

    // Drop main's sender so the writer thread sees EOF and exits cleanly once
    // it has drained all queued tasks.
    drop(write_tx);
    let _ = writer_thread.join();

    // Take a snapshot of the completed price model cache for the results-building phase.
    let price_model_snapshot = shared_price_model_cache
        .lock()
        .expect("shared_model_cache lock poisoned")
        .clone();

    let mut results = Vec::new();
    for (set_root, components) in &scanned_sets {
        let set_model = price_model_snapshot
            .get(&set_root.item_key)
            .cloned()
            .flatten();
        let component_models = components
            .iter()
            .map(|component| {
                component
                    .component_item_key
                    .as_ref()
                    .and_then(|item_key| price_model_snapshot.get(item_key).cloned().flatten())
            })
            .collect::<Vec<_>>();
        results.push(build_arbitrage_set_entry(
            set_root,
            set_model.as_ref(),
            components,
            &component_models,
        ));
    }

    let relic_roi_results = if was_stopped {
        Vec::new()
    } else {
        let mut relic_entries = Vec::new();
        for (index, relic_root) in relic_roots.iter().enumerate() {
            if arbitrage_scanner_stop_requested(&observatory_connection)? {
                was_stopped = true;
                break;
            }

            runtime.current_set_name = Some(relic_root.name.clone());
            runtime.current_component_name = None;
            runtime.retrying_item_name = None;
            runtime.retry_attempt = None;
            emit_running_scanner_progress(
                &mut on_progress,
                &started_at,
                completed_task_count,
                total_task_count,
                &runtime,
                "Scanning Relics",
                format!(
                    "Scanning relic {} ({}/{})",
                    relic_root.name,
                    index + 1,
                    relic_roots.len()
                ),
            )?;
            match build_relic_roi_entry(
                &catalog_connection,
                relic_root,
                &slug_to_item_key,
                |item_key, slug, name| {
                    let _ = slug;
                    let _ = name;
                    Ok(price_model_snapshot.get(item_key).cloned().flatten())
                },
            ) {
                Ok(Some(entry)) => relic_entries.push(entry),
                Ok(None) => {}
                Err(error) => {
                    skipped_entry_count += 1;
                    runtime.skipped_entry_count = skipped_entry_count;
                    skipped_entries.push(ScannerSkippedEntry {
                        name: relic_root.name.clone(),
                        reason: error.to_string(),
                    });
                    eprintln!(
                        "[scanner] failed to process relic '{}' (item_key={}): {}",
                        relic_root.slug, relic_root.item_key, error
                    );
                }
            }
            completed_task_count += 1;
            emit_running_scanner_progress(
                &mut on_progress,
                &started_at,
                completed_task_count,
                total_task_count,
                &runtime,
                "Scanning Relics",
                format!(
                    "Completed relic {} ({}/{}). {} item(s) skipped so far.",
                    relic_root.name,
                    index + 1,
                    relic_roots.len(),
                    runtime.skipped_entry_count
                ),
            )?;
        }

        if was_stopped {
            Vec::new()
        } else {
            // A relic without a reward table is passed over silently, so a catalog with none at
            // all would otherwise finish as a successful scan of zero relics.
            if relic_entries.is_empty() && !relic_roots.is_empty() {
                skipped_entry_count += 1;
                runtime.skipped_entry_count = skipped_entry_count;
                skipped_entries.push(ScannerSkippedEntry {
                    name: "Relic ROI".to_string(),
                    reason: "The item catalog has no relic reward tables. Restart WarStonks to rebuild it, then scan again.".to_string(),
                });
            }
            sort_relic_entries(&mut relic_entries);
            relic_entries
        }
    };

    sort_set_entries(&mut results);

    let opportunity_count = profitable_set_count(&results);
    let relic_opportunity_count = valuable_relic_count(&relic_roi_results);

    let computed_at = format_timestamp(now_utc())?;
    let skipped_summary_text = if skipped_entries.is_empty() {
        None
    } else {
        Some(format!(
            "{} scanner entr{} skipped.",
            skipped_entries.len(),
            if skipped_entries.len() == 1 {
                "y was"
            } else {
                "ies were"
            }
        ))
    };

    Ok(ArbitrageScannerRunOutcome {
        response: ArbitrageScannerResponse {
            computed_at: computed_at.clone(),
            scan_started_at: started_at.clone(),
            scan_finished_at: computed_at.clone(),
            scanned_set_count: scanned_sets.len(),
            scanned_component_count,
            opportunity_count,
            refreshed_set_count,
            refreshed_statistics_count,
            skipped_entry_count,
            skipped_entries,
            skipped_summary_text,
            scanned_relic_count: relic_roi_results.len(),
            relic_opportunity_count,
            results,
            relic_roi_results,
        },
        was_stopped,
        skipped_entry_count,
    })
}

fn build_item_analysis_inner(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    source: AnalysisSource,
    force_statistics: bool,
) -> Result<ItemAnalysisResponse> {
    let variant_key = normalize_variant_key(variant_key.as_deref());
    let seller_mode = normalize_seller_mode(seller_mode.as_deref());
    let perf = crate::perf_log::PerfSpan::start(
        "analysis",
        format!("{item_key}/{variant_key}/{}", if source.is_live() { "live" } else { "cached" }),
    );
    // Everything the analysis needs from the network — the order book, and the snapshot built
    // from it — arrives from the analytics build. This used to fetch the same order book again
    // right after the build had returned it (a full extra round trip on every live analysis, and
    // one the build had already paid for). A cached build makes no request, so `sell_orders` is
    // empty there and `current_snapshot` is the last one captured, exactly as before.
    //
    // Also the connection and the 30-day closed rows, rather than a second handle and a third
    // read of the same rows.
    let AnalyticsBuild {
        response: analytics,
        connection,
        support_closed_rows: stats_rows,
        snapshot: current_snapshot,
        live_sell_orders: sell_orders,
    } = build_item_analytics_with_context(
        app.clone(),
        item_key.clone(),
        slug.clone(),
        Some(variant_key.clone()),
        Some(seller_mode.clone()),
        Some("48h".to_string()),
        Some("1h".to_string()),
        source,
        // The Overview panels read the derived signals, never the plotted series. Asking for the
        // series here is what kept them showing `cached` until the graph had finished building.
        ChartDetail::SignalsOnly,
        force_statistics,
    )?;
    perf.mark("analytics-build");
    let recent_snapshots = recent_snapshots(&connection, &item_key, &variant_key, &seller_mode, 12)?;
    perf.mark("recent-snapshots");

    let manipulation_risk = build_manipulation_risk(&current_snapshot, &recent_snapshots);
    let liquidity_score = liquidity_score_percent(&current_snapshot);
    let liquidity_confidence = build_liquidity_confidence(&current_snapshot, &recent_snapshots);
    let shared_price_model = build_statistics_price_model(&connection, &item_key, &variant_key)?;
    let current_floor_price = round_price_option(current_snapshot.lowest_sell);
    let entry_price = resolved_recommended_entry_price(
        shared_price_model
            .as_ref()
            .and_then(|entry| entry.recommended_entry_price),
        current_floor_price,
    );
    let exit_price = round_price_option(recommended_exit_price(
        entry_price,
        &sell_orders,
        &current_snapshot,
        &stats_rows,
        &analytics.entry_exit_zone_overview,
    ));
    let gross_margin = match (
        shared_price_model
            .as_ref()
            .and_then(|entry| entry.recommended_exit_price),
        entry_price,
    ) {
        (Some(exit_ceiling), Some(entry)) => Some(exit_ceiling - entry),
        _ => None,
    };
    let net_margin = match (exit_price, entry_price) {
        (Some(exit), Some(entry)) => Some(exit - entry),
        _ => None,
    };
    let efficiency_score = efficiency_score_percent(
        entry_price,
        exit_price,
        liquidity_score,
        manipulation_risk.efficiency_penalty_pct,
    );
    let demand_ratio = compute_pressure_ratio(
        current_snapshot.buy_quantity,
        current_snapshot.sell_quantity,
        current_snapshot.buy_order_count,
        current_snapshot.sell_order_count,
    );
    let quantity_weighted_demand = if current_snapshot.sell_quantity > 0 {
        Some(
            (current_snapshot.buy_quantity as f64
                / (current_snapshot.buy_quantity + current_snapshot.sell_quantity) as f64)
                * 100.0,
        )
    } else {
        None
    };
    let liquidity_state = match demand_ratio {
        Some(value) if value >= 1.1 => "Demand Heavy",
        Some(value) if value <= 0.9 => "Supply Heavy",
        Some(_) => "Balanced",
        None => "Balanced",
    };
    let trend = build_trend_summary(&analytics.trend_quality_breakdown);
    let item_details = load_item_detail_summary(&app, &item_key, &slug)?;
    let supply_context = build_supply_context(&app, &item_key, &slug, &item_details, &seller_mode)?;
    let headline_confidence = combined_confidence(
        &[
            &analytics.entry_exit_zone_overview.confidence_summary,
            &liquidity_confidence,
            &trend.confidence_summary,
            &manipulation_risk.confidence_summary,
            &supply_context.confidence_summary,
        ],
        &[],
    );
    let flip_confidence = combined_confidence(
        &[
            &analytics.action_card.confidence_summary,
            &liquidity_confidence,
            &manipulation_risk.confidence_summary,
        ],
        &[],
    );

    let price_range_30d = build_price_range_30d(&stats_rows, current_snapshot.lowest_sell, now_utc());
    let (rows_90d, _, _) = load_statistics_rows_for_domain(&connection, &item_key, &variant_key, "90days")?;
    let market_age = build_market_age(&rows_90d, item_details.release_date.as_deref(), now_utc());

    perf.finish("total");
    Ok(ItemAnalysisResponse {
        item_key: item_key.clone(),
        slug,
        variant_key: analytics.variant_key.clone(),
        variant_label: analytics.variant_label.clone(),
        computed_at: format_timestamp(now_utc())?,
        source_snapshot_at: Some(current_snapshot.captured_at.clone()),
        source_stats_fetched_at: analytics.source_stats_fetched_at.clone(),
        headline: AnalysisHeadline {
            sold_48h: closed_volume_last_48h(&connection, &item_key, &variant_key)?,
            top_bid: current_snapshot.highest_buy,
            entry_price,
            exit_price,
            exit_percentile_label: "Adaptive".to_string(),
            net_margin,
            liquidity_score: Some(liquidity_score),
            liquidity_label: liquidity_label(liquidity_score),
            confidence_summary: headline_confidence,
        },
        flip_analysis: FlipAnalysisSummary {
            entry_price,
            exit_price,
            gross_margin,
            net_margin,
            efficiency_score,
            efficiency_label: efficiency_label(efficiency_score),
            confidence_summary: flip_confidence,
        },
        liquidity_detail: LiquidityDetailSummary {
            demand_ratio,
            state: liquidity_state.to_string(),
            sellers_within_two_pt: current_snapshot.near_floor_seller_count,
            undercut_velocity: undercut_velocity_per_hour(&recent_snapshots),
            quantity_weighted_demand,
            liquidity_score: Some(liquidity_score),
            confidence_summary: liquidity_confidence,
        },
        trend,
        manipulation_risk,
        time_of_day_liquidity: build_time_of_day_liquidity(
            &connection,
            &item_key,
            &variant_key,
            &seller_mode,
        )?,
        item_details,
        supply_context,
        action_card: analytics.action_card.clone(),
        price_range_30d,
        market_age,
    })
}

/// Statistics older than this make "Sold 48h" unknown rather than a number: the stored window is
/// the 48 hours before its fetch, so past a day it no longer describes "the last 48 hours".
const SOLD_48H_MAX_AGE_HOURS: i64 = 24;

/// Closed trades in the latest stored 48-hour statistics window (WFM replaces the window on every
/// fetch, so it is always 48 hours ending at its fetch). `None` when there is no window, or when it
/// is too old to call recent — never 0 for "unknown". The first version counted only rows inside
/// 48h of *now*, which undercounted any window fetched a few hours ago and said "0 sold" for one
/// fetched more than two days ago.
fn closed_volume_last_48h(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
) -> Result<Option<f64>> {
    let (closed_rows, _, fetched_at) =
        load_statistics_rows_for_domain(connection, item_key, variant_key, "48hours")?;
    Ok(sold_48h_from_window(
        &closed_rows,
        fetched_at.as_deref().and_then(parse_timestamp),
        now_utc(),
    ))
}

fn sold_48h_from_window(
    closed_rows: &[InternalStatsRow],
    fetched_at: Option<OffsetDateTime>,
    now: OffsetDateTime,
) -> Option<f64> {
    let fetched_at = fetched_at?;
    if closed_rows.is_empty() || now - fetched_at > TimeDuration::hours(SOLD_48H_MAX_AGE_HOURS) {
        return None;
    }
    Some(closed_rows.iter().map(|row| row.volume.max(0.0)).sum())
}

/// Fewer days than this and the 30-day bar says nothing: one or two days are not a range.
const PRICE_RANGE_MIN_DAYS: usize = 5;

/// One price per UTC day from the 30-day statistics rows (daily rows, plus the latest window's
/// hourly ones), then where `current` sits among them.
fn build_price_range_30d(
    rows: &[InternalStatsRow],
    current: Option<f64>,
    now: OffsetDateTime,
) -> PriceRange30d {
    let cutoff = now - TimeDuration::days(30);
    let mut by_day: std::collections::BTreeMap<time::Date, Vec<f64>> = std::collections::BTreeMap::new();
    for row in rows {
        if row.bucket_at < cutoff || row.volume <= 0.0 {
            continue;
        }
        let price = row
            .median
            .or(row.wa_price)
            .or(row.avg_price)
            .or(row.closed_price)
            .filter(|value| value.is_finite() && *value > 0.0);
        if let Some(price) = price {
            by_day.entry(row.bucket_at.date()).or_default().push(price);
        }
    }
    let mut daily: Vec<f64> = by_day.into_values().filter_map(|values| median_of(&values)).collect();
    let days = daily.len();
    if days < PRICE_RANGE_MIN_DAYS {
        return PriceRange30d { days, ..PriceRange30d::default() };
    }
    daily.sort_by(|left, right| left.total_cmp(right));
    let cheaper_than_pct = current.filter(|value| value.is_finite() && *value > 0.0).map(|now_price| {
        let above = daily.iter().filter(|day| **day > now_price + 0.5).count() as f64;
        let ties = daily.iter().filter(|day| (**day - now_price).abs() <= 0.5).count() as f64;
        ((above + ties / 2.0) / days as f64 * 100.0).round()
    });
    PriceRange30d {
        low: round_price_option(daily.first().copied()),
        high: round_price_option(daily.last().copied()),
        median: round_price_option(median_of(&daily)),
        cheaper_than_pct,
        days,
    }
}

fn median_of(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.total_cmp(right));
    let middle = sorted.len() / 2;
    Some(if sorted.len() % 2 == 0 {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    } else {
        sorted[middle]
    })
}

/// An item is new for three weeks: long enough for the launch price to settle.
const NEW_ITEM_MAX_AGE_DAYS: i64 = 21;
/// Without a release date, a first trade inside three weeks only means "new" when the item has
/// traded like a launch since. An old, thin item whose first trade in the 90-day window happens to
/// be recent has a handful of trades, not dozens.
const NEW_ITEM_MIN_LAUNCH_VOLUME: f64 = 30.0;

fn build_market_age(
    rows_90d: &[InternalStatsRow],
    release_date: Option<&str>,
    now: OffsetDateTime,
) -> MarketAge {
    let traded: Vec<&InternalStatsRow> = rows_90d.iter().filter(|row| row.volume > 0.0).collect();
    let first_trade = traded.iter().map(|row| row.bucket_at).min();
    let released = release_date.and_then(parse_release_date);
    let today = now.date();

    if let Some(released) = released {
        let age_days = (today - released).whole_days().max(0);
        return MarketAge {
            first_trade_at: first_trade.and_then(|at| format_timestamp(at).ok()),
            age_days: Some(age_days),
            is_new: age_days < NEW_ITEM_MAX_AGE_DAYS,
        };
    }

    let Some(first_trade) = first_trade else {
        return MarketAge::default();
    };
    let age_days = (today - first_trade.date()).whole_days().max(0);
    // A window that starts at its own edge says nothing about age: the item may be far older.
    let window_start = now - TimeDuration::days(85);
    let launch_volume: f64 = traded.iter().map(|row| row.volume).sum();
    MarketAge {
        first_trade_at: format_timestamp(first_trade).ok(),
        age_days: if first_trade > window_start { Some(age_days) } else { None },
        is_new: first_trade > window_start
            && age_days < NEW_ITEM_MAX_AGE_DAYS
            && launch_volume >= NEW_ITEM_MIN_LAUNCH_VOLUME,
    }
}

/// The slugs among `slugs` that are new items, by the same `build_market_age` rule as Market's
/// New item badge (one definition; the Opportunities board penalises these). Reads the catalog's
/// release date and the stored 90-day statistics: no WFM call. Best-effort per slug: an unknown
/// item or a failed read counts as not new. Statistics are read at the `base` variant, which is
/// every set and part; a ranked item still gets caught by its release date.
pub(crate) fn new_item_slugs(app: &tauri::AppHandle, slugs: &[String]) -> Result<HashSet<String>> {
    let observatory = open_market_observatory_database(app)?;
    let now = now_utc();
    let mut out = HashSet::new();
    for slug in slugs {
        let Ok(details) = load_item_detail_summary(app, "", slug) else {
            continue;
        };
        let Ok((rows_90d, _, _)) =
            load_statistics_rows_for_domain(&observatory, &details.item_key, "base", "90days")
        else {
            continue;
        };
        if build_market_age(&rows_90d, details.release_date.as_deref(), now).is_new {
            out.insert(slug.clone());
        }
    }
    Ok(out)
}

/// The catalog's `YYYY-MM-DD` (anything after the date is ignored).
fn parse_release_date(value: &str) -> Option<time::Date> {
    let mut parts = value.get(..10)?.split('-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month: u8 = parts.next()?.parse().ok()?;
    let day: u8 = parts.next()?.parse().ok()?;
    time::Date::from_calendar_date(year, time::Month::try_from(month).ok()?, day).ok()
}

fn load_cached_analytics(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
    domain_key: AnalyticsDomainKey,
    bucket_size_key: AnalyticsBucketSizeKey,
    source_snapshot_at: Option<&str>,
    source_stats_fetched_at: Option<&str>,
) -> Result<Option<ItemAnalyticsResponse>> {
    let cached_row = connection
        .query_row(
            "SELECT payload_json, source_snapshot_at, source_stats_fetched_at, cache_version
             FROM analytics_cache
             WHERE item_key = ?1
               AND variant_key = ?2
               AND seller_mode = ?3
               AND domain_key = ?4
               AND bucket_size_key = ?5",
            params![
                item_key,
                variant_key,
                seller_mode,
                domain_key.as_str(),
                bucket_size_key.as_str()
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?;

    let Some((payload_json, cached_snapshot_at, cached_stats_at, cache_version)) = cached_row
    else {
        return Ok(None);
    };

    if cached_snapshot_at.as_deref() != source_snapshot_at
        || cached_stats_at.as_deref() != source_stats_fetched_at
        || cache_version != ANALYTICS_CACHE_VERSION
    {
        return Ok(None);
    }

    let parsed = serde_json::from_str::<ItemAnalyticsResponse>(&payload_json)
        .context("failed to parse analytics cache payload")?;

    Ok(Some(parsed))
}

fn load_latest_trade_health_analytics(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
) -> Result<Option<ItemAnalyticsResponse>> {
    // Only trust a cache row computed by the current pricing version, for the matching
    // seller_mode — otherwise trade health would surface stale/old-formula zones.
    let payload_json = connection
        .query_row(
            "SELECT payload_json
             FROM analytics_cache
             WHERE item_key = ?1
               AND variant_key = ?2
               AND seller_mode = ?3
               AND domain_key = '48h'
               AND bucket_size_key = '1h'
               AND cache_version = ?4
             ORDER BY computed_at DESC
             LIMIT 1",
            params![item_key, variant_key, seller_mode, ANALYTICS_CACHE_VERSION],
            |row| row.get::<_, String>(0),
        )
        .optional()?;

    let Some(payload_json) = payload_json else {
        return Ok(None);
    };

    let parsed = serde_json::from_str::<ItemAnalyticsResponse>(&payload_json)
        .context("failed to parse trade health analytics cache payload")?;
    Ok(Some(parsed))
}

fn snapshot_age_minutes(snapshot_at: Option<&str>) -> Option<i64> {
    snapshot_at
        .and_then(parse_timestamp)
        .map(|timestamp| (now_utc() - timestamp).whole_minutes())
}

fn build_fallback_trade_health_context(recent_snapshots: &[MarketSnapshot]) -> Option<CachedTradeHealthContext> {
    let latest = recent_snapshots.last()?;
    let latest_floor = latest.lowest_sell?;
    let first_floor = recent_snapshots
        .first()
        .and_then(|entry| entry.lowest_sell)
        .unwrap_or(latest_floor);
    let change_pct = if first_floor > 0.0 {
        ((latest_floor - first_floor) / first_floor) * 100.0
    } else {
        0.0
    };
    let trend_direction = if change_pct >= 2.5 {
        "Rising"
    } else if change_pct <= -2.5 {
        "Falling"
    } else {
        "Flat"
    };
    let trend_summary = match trend_direction {
        "Rising" => "Recent tracked floors are drifting upward, which supports patient exits into strength.".to_string(),
        "Falling" => "Recent tracked floors are still slipping, so forcing a reprice into weakness is often premature.".to_string(),
        _ => "Recent tracked floors are broadly stable, so queue position matters more than directional momentum right now.".to_string(),
    };
    let liquidity_score = liquidity_score_percent(latest);
    let latest_age_minutes = snapshot_age_minutes(Some(&latest.captured_at)).unwrap_or(999);
    let is_degraded = recent_snapshots.len() < 4 || latest_age_minutes > 360;

    Some(CachedTradeHealthContext {
        trend_direction: trend_direction.to_string(),
        trend_summary,
        liquidity_score: Some(liquidity_score),
        liquidity_label: liquidity_label(liquidity_score),
        pressure_label: pressure_label(latest.pressure_ratio, latest.buy_order_count),
        exit_zone_low: None,
        exit_zone_high: None,
        // The snapshot-only fallback has no trade-volume history to estimate velocity from.
        daily_volume: None,
        current_hour_volume_factor: None,
        undercut_velocity: undercut_velocity_per_hour(recent_snapshots),
        // Snapshot-only fallback is inherently the low-confidence path.
        confidence_level: "low".to_string(),
        confidence_label: "Low confidence".to_string(),
        is_degraded,
    })
}

/// Fold several section confidence summaries into one graded health confidence. Levels are
/// "high" / "medium" / "low"; the result is the weakest input, dropped one notch further when
/// the underlying data is stale (older than 6h).
fn derive_trade_health_confidence(
    summaries: &[&MarketConfidenceSummary],
    latest_age_minutes: i64,
) -> (String, String) {
    let rank = |level: &str| match level.to_ascii_lowercase().as_str() {
        "high" => 2,
        "medium" => 1,
        _ => 0,
    };
    let mut worst = 2;
    for summary in summaries {
        worst = worst.min(rank(&summary.level));
    }
    if latest_age_minutes > 360 {
        worst = 0;
    }
    match worst {
        2 => ("high".to_string(), "High confidence".to_string()),
        1 => ("medium".to_string(), "Medium confidence".to_string()),
        _ => ("low".to_string(), "Low confidence".to_string()),
    }
}

pub(crate) fn load_cached_trade_health_context(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
) -> Result<Option<CachedTradeHealthContext>> {
    if let Some(analytics) =
        load_latest_trade_health_analytics(connection, item_key, variant_key, seller_mode)?
    {
        let trend = build_trend_summary(&analytics.trend_quality_breakdown);
        let latest_snapshot = analytics.current_snapshot.as_ref();
        let liquidity_score = latest_snapshot.map(liquidity_score_percent);
        let latest_age_minutes = snapshot_age_minutes(
            analytics
                .source_snapshot_at
                .as_deref()
                .or(Some(analytics.computed_at.as_str())),
        )
        .unwrap_or(999);
        let is_degraded = latest_age_minutes > 360
            || analytics.entry_exit_zone_overview.confidence_summary.is_degraded
            || analytics.orderbook_pressure.confidence_summary.is_degraded
            || trend.confidence_summary.is_degraded;

        // Undercut velocity + time-of-day factor both need recent snapshot history.
        let recent = recent_snapshots(connection, item_key, variant_key, seller_mode, 24)?;
        let undercut_velocity = undercut_velocity_per_hour(&recent);
        let current_hour_volume_factor =
            build_time_of_day_liquidity(connection, item_key, variant_key, seller_mode)
                .ok()
                .and_then(|summary| current_hour_volume_factor(&summary));
        // Graded confidence: take the weakest of the section confidences (a chain is only as
        // trustworthy as its shakiest link), then downgrade further if data is stale.
        let (confidence_level, confidence_label) = derive_trade_health_confidence(
            &[
                &analytics.entry_exit_zone_overview.confidence_summary,
                &analytics.orderbook_pressure.confidence_summary,
                &trend.confidence_summary,
            ],
            latest_age_minutes,
        );

        return Ok(Some(CachedTradeHealthContext {
            trend_direction: trend.direction,
            trend_summary: trend.summary,
            liquidity_score,
            liquidity_label: liquidity_score
                .map(liquidity_label)
                .unwrap_or_else(|| "Thin".to_string()),
            pressure_label: analytics.orderbook_pressure.pressure_label,
            exit_zone_low: analytics.entry_exit_zone_overview.exit_zone_low,
            exit_zone_high: analytics.entry_exit_zone_overview.exit_zone_high,
            daily_volume: estimate_daily_volume(&analytics.chart_points),
            current_hour_volume_factor,
            undercut_velocity,
            confidence_level,
            confidence_label,
            is_degraded,
        }));
    }

    let recent = recent_snapshots(connection, item_key, variant_key, seller_mode, 12)?;
    Ok(build_fallback_trade_health_context(&recent))
}

fn persist_analytics_cache(
    connection: &Connection,
    response: &ItemAnalyticsResponse,
    seller_mode: &str,
    domain_key: AnalyticsDomainKey,
    bucket_size_key: AnalyticsBucketSizeKey,
) -> Result<()> {
    connection.execute(
        "INSERT INTO analytics_cache (
           item_key,
           slug,
           variant_key,
           seller_mode,
           domain_key,
           bucket_size_key,
           cache_version,
           computed_at,
           payload_json,
           source_snapshot_at,
           source_stats_fetched_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(item_key, variant_key, seller_mode, domain_key, bucket_size_key) DO UPDATE SET
           slug = excluded.slug,
           seller_mode = excluded.seller_mode,
           cache_version = excluded.cache_version,
           computed_at = excluded.computed_at,
           payload_json = excluded.payload_json,
           source_snapshot_at = excluded.source_snapshot_at,
           source_stats_fetched_at = excluded.source_stats_fetched_at",
        params![
            response.item_key,
            response.slug,
            response.variant_key,
            seller_mode,
            domain_key.as_str(),
            bucket_size_key.as_str(),
            ANALYTICS_CACHE_VERSION,
            response.computed_at,
            serde_json::to_string(response).context("failed to serialize analytics payload")?,
            response.source_snapshot_at,
            response.source_stats_fetched_at
        ],
    )?;

    Ok(())
}

/// Where an analysis/analytics build is allowed to get its numbers.
///
/// Selecting an item used to cost THREE `RequestPriority::Instant` WFM calls
/// (`fetch_and_cache_statistics`, `capture_tracking_snapshot_with_orders_priority`,
/// `fetch_filtered_orders`) before a single panel could render — through a scheduler capped at
/// 3 req/sec. That is why the page felt like one long load: everything waited on the slowest.
///
/// `Cached` skips all three and reads only what SQLite already holds, so the UI can paint almost
/// immediately; `Live` is the original behaviour and upgrades the result once the network answers.
/// This is safe to do because every consumer already tolerates missing live data — `current_snapshot`
/// falls back to the cached snapshot and `sell_orders` defaults to empty.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AnalysisSource {
    Cached,
    Live,
}

impl AnalysisSource {
    fn is_live(self) -> bool {
        self == AnalysisSource::Live
    }
}

/// How much of the analytics response the caller actually needs.
///
/// The Charts tab wants the plotted series. **The analysis path does not** — `zone_overview`,
/// `orderbook_pressure`, `trend_quality_breakdown` and `action_card` are all derived from the
/// snapshot, the 48-hour trend points and the zone bands, and none of them reads `chart_points`.
///
/// Building them anyway meant the Overview panels waited on a resample of the whole chart domain,
/// a second snapshot query and the merge — which is why the numbers stayed marked `cached` until
/// the graph finished. They are two different questions and only one of them needs the series.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ChartDetail {
    /// Everything, including the plotted series. What `get_item_analytics` returns.
    Full,
    /// The derived signals only; `chart_points` comes back empty.
    SignalsOnly,
}

/// What `build_item_analysis_inner` would otherwise recompute from scratch.
///
/// The analysis builder runs the analytics builder and then needs two things it has already
/// produced: an open database handle, and the 30-day closed rows behind its price model. It used
/// to open a second connection and re-read those rows. Handing them over is the whole point of
/// this struct.
///
/// It also hands over the order book it fetched. The analysis builder used to download the same
/// `/orders/item/{slug}` a second time, straight after this one had returned it — a full extra
/// round trip (~0.6s) on the critical path of every live analysis. `live_sell_orders` is empty on
/// a cached build, which makes no request.
struct AnalyticsBuild {
    response: ItemAnalyticsResponse,
    connection: Connection,
    support_closed_rows: Vec<InternalStatsRow>,
    snapshot: MarketSnapshot,
    live_sell_orders: Vec<WfmDetailedOrder>,
}

fn build_item_analytics_inner(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    domain_key: Option<String>,
    bucket_size_key: Option<String>,
    source: AnalysisSource,
    force_statistics: bool,
) -> Result<ItemAnalyticsResponse> {
    Ok(build_item_analytics_with_context(
        app,
        item_key,
        slug,
        variant_key,
        seller_mode,
        domain_key,
        bucket_size_key,
        source,
        ChartDetail::Full,
        force_statistics,
    )?
    .response)
}

fn build_item_analytics_with_context(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    domain_key: Option<String>,
    bucket_size_key: Option<String>,
    source: AnalysisSource,
    chart_detail: ChartDetail,
    force_statistics: bool,
) -> Result<AnalyticsBuild> {
    let analytics_domain_key = domain_key
        .as_deref()
        .map(AnalyticsDomainKey::try_from)
        .transpose()?
        .unwrap_or(AnalyticsDomainKey::FortyEightHours);
    let analytics_bucket_size_key = bucket_size_key
        .as_deref()
        .map(AnalyticsBucketSizeKey::try_from)
        .transpose()?
        .unwrap_or(AnalyticsBucketSizeKey::OneHour);
    let variant_key = normalize_variant_key(variant_key.as_deref());
    let seller_mode = normalize_seller_mode(seller_mode.as_deref());
    let variant_label = derive_variant_label(&variant_key);
    // Cumulative marks against one start, so each `stage=` line reads as "time since the command
    // began" — which is what tells you where the wall clock actually goes.
    let perf = crate::perf_log::PerfSpan::start(
        "analytics",
        format!("{item_key}/{variant_key}/{}", if source.is_live() { "live" } else { "cached" }),
    );
    let connection = open_market_observatory_database(&app)?;
    // One cache for the whole request: the chart domain and the 30-day support rows below read
    // the same source domains out of SQLite.
    let mut stats_row_cache = StatisticsRowCache::default();
    perf.mark("db-open");

    // `fetch_and_cache_statistics` caches every domain for this item+variant at once, so the
    // most recent fetch stamp for the pair is exactly the right freshness signal.
    let statistics_are_fresh = !force_statistics
        && latest_statistics_fetch_timestamp(&connection, &item_key, &variant_key)?
            .map(|fetched_at| {
                (now_utc() - fetched_at)
                    < TimeDuration::minutes(MARKET_STATS_FRESHNESS_MINUTES)
            })
            .unwrap_or(false);
    if statistics_are_fresh {
        perf.mark("statistics-fresh-skip");
    }

    // The statistics and order-book requests are independent, so the order book starts now and
    // runs alongside the statistics request instead of queueing behind it. Only the network fetch
    // moves to the thread; every SQLite write stays on this one, since the connection is not
    // shared. On a cold item this was two sequential round trips; it is now the slower of the two.
    let pending_orders = source.is_live().then(|| {
        let (slug, variant_key, seller_mode) =
            (slug.clone(), variant_key.clone(), seller_mode.clone());
        std::thread::spawn(move || {
            fetch_filtered_orders(&slug, &variant_key, &seller_mode, RequestPriority::Instant)
        })
    });

    if source.is_live() && !statistics_are_fresh {
        if let Err(error) = fetch_and_cache_statistics(
            &connection,
            &item_key,
            &slug,
            &variant_key,
            RequestPriority::Instant,
        ) {
            if !statistics_cache_is_usable(
                &connection,
                &item_key,
                &variant_key,
                AnalyticsDomainKey::FortyEightHours,
            )? {
                return Err(error);
            }
        }
    }

    let (live_sell_orders, snapshot) = if let Some(pending_orders) = pending_orders {
        let (_, sell_orders, _, snapshot) = pending_orders
            .join()
            .map_err(|_| anyhow!("the order book request thread panicked"))??;
        persist_tracking_snapshot(&connection, &item_key, &slug, &variant_key, &seller_mode, &snapshot)?;
        (sell_orders, snapshot)
    } else {
        // Cached build: whatever the last capture stored. No snapshot yet means this item has
        // never been looked at, so there is genuinely nothing to paint early — the caller falls
        // back to the live build and the UI stays in its loading state until that answers.
        let snapshot = latest_snapshot_for_item(&connection, &item_key, &variant_key, &seller_mode)?
            .ok_or_else(|| anyhow!("no cached market snapshot for item"))?;
        (Vec::new(), snapshot)
    };
    perf.mark("snapshot");
    let (hourly_closed_rows, hourly_live_buy_rows, hourly_stats_fetched_at) =
        load_statistics_rows_for_domain(&connection, &item_key, &variant_key, "48hours")?;
    perf.mark("load-48h");
    let trend_points = resample_rows(
        &hourly_closed_rows,
        &hourly_live_buy_rows,
        AnalyticsDomainKey::FortyEightHours,
        AnalyticsBucketSizeKey::OneHour,
    );
    perf.mark("resample-trend");
    let (chart_closed_rows, chart_live_buy_rows, chart_stats_fetched_at) =
        load_chart_statistics_rows_with_history(
            &mut stats_row_cache,
            &connection,
            &item_key,
            &variant_key,
            analytics_domain_key,
        )?;
    perf.mark("load-chart");
    // Hits the cache above rather than re-reading SQLite: for any domain from 7d up this reads
    // the same source rows and differs only in the cutoff.
    let (support_closed_rows, _, _) = load_chart_statistics_rows_cached(
        &mut stats_row_cache,
        &connection,
        &item_key,
        &variant_key,
        AnalyticsDomainKey::ThirtyDays,
    )?;
    perf.mark("load-support-30d");
    let historical_zone_anchors = build_historical_zone_anchors(&support_closed_rows);
    perf.mark("zone-anchors");
    let historical_zone_bands = historical_zone_anchors.as_ref().and_then(|anchors| {
        compute_zone_bands(
            anchors.support_floor.or(anchors.fair_low),
            anchors.fair_high,
            anchors.support_recurrence,
            anchors.fair_center,
        )
    });
    let shared_exit_pricing = build_shared_exit_pricing(
        recommended_entry_price_from_zone(historical_zone_bands.as_ref()),
        &support_closed_rows,
        historical_zone_bands.as_ref(),
        None,
        Some(&snapshot),
        &live_sell_orders,
    );
    // The cache check moved ABOVE the chart assembly. It used to sit below it, so a cache hit
    // still paid for the resample, the snapshot-points query and the merge before throwing all
    // of it away. Nothing in the cache key depends on the chart points — only on the snapshot
    // and the statistics fetch stamps, both of which are already in hand.
    let latest_stats_fetched_at =
        merge_latest_fetched_at(hourly_stats_fetched_at, chart_stats_fetched_at);
    let source_snapshot_at = Some(snapshot.captured_at.clone());
    if let Some(cached) = load_cached_analytics(
        &connection,
        &item_key,
        &variant_key,
        &seller_mode,
        analytics_domain_key,
        analytics_bucket_size_key,
        source_snapshot_at.as_deref(),
        latest_stats_fetched_at.as_deref(),
    )? {
        // Carries the connection and support rows, so the analysis builder above does not reopen
        // or reload either.
        perf.finish("total-analytics-cache-hit");
        return Ok(AnalyticsBuild {
            response: cached,
            connection,
            support_closed_rows,
            snapshot,
            live_sell_orders,
        });
    }
    perf.mark("analytics-cache-miss");

    let chart_points = if chart_detail == ChartDetail::Full {
        let mut points = merge_snapshot_chart_points(
            resample_rows(
                &chart_closed_rows,
                &chart_live_buy_rows,
                analytics_domain_key,
                analytics_bucket_size_key,
            ),
            load_snapshot_chart_points(
                &connection,
                &item_key,
                &variant_key,
                &seller_mode,
                analytics_domain_key,
                analytics_bucket_size_key,
            )?,
        );
        if let Some(zone_bands) = historical_zone_bands.as_ref() {
            for point in &mut points {
                point.entry_zone = Some(zone_bands.entry_target);
                point.exit_zone = Some(zone_bands.exit_target);
            }
        }
        if let Some(zone_bands) = shared_exit_pricing.zone_bands.as_ref() {
            if let Some(last_point) = points.last_mut() {
                last_point.entry_zone = Some(zone_bands.entry_target);
                last_point.exit_zone = Some(zone_bands.exit_target);
            }
        }
        points
    } else {
        Vec::new()
    };
    let warmup_points = if chart_detail == ChartDetail::Full {
        resample_warmup_rows(
            &chart_closed_rows,
            &chart_live_buy_rows,
            analytics_domain_key,
            analytics_bucket_size_key,
        )
    } else {
        Vec::new()
    };
    perf.mark("chart-points");

    let recent_snapshots = recent_snapshots(&connection, &item_key, &variant_key, &seller_mode, 12)?;
    let liquidity_confidence = build_liquidity_confidence(&snapshot, &recent_snapshots);
    let manipulation_confidence = build_manipulation_confidence(&recent_snapshots);
    let zone_overview = build_entry_exit_zone_overview(
        Some(&snapshot),
        &trend_points,
        shared_exit_pricing.zone_bands.as_ref(),
    );
    let orderbook_pressure = build_orderbook_pressure(Some(&snapshot));
    let trend_quality_breakdown = build_trend_quality_breakdown(&trend_points);
    let manipulation_risk_level = build_manipulation_risk(&snapshot, &recent_snapshots).risk_level;
    let action_card = build_action_card(
        &zone_overview,
        &orderbook_pressure,
        &trend_quality_breakdown,
        &liquidity_confidence,
        &manipulation_confidence,
        Some(&snapshot),
        &manipulation_risk_level,
        liquidity_score_percent(&snapshot),
    );
    let response = ItemAnalyticsResponse {
        item_key: item_key.clone(),
        slug,
        variant_key: variant_key.clone(),
        variant_label,
        chart_domain_key: analytics_domain_key.as_str().to_string(),
        chart_bucket_size_key: analytics_bucket_size_key.as_str().to_string(),
        computed_at: format_timestamp(now_utc())?,
        source_snapshot_at,
        source_stats_fetched_at: latest_stats_fetched_at,
        current_snapshot: Some(snapshot.clone()),
        chart_points,
        warmup_points,
        entry_exit_zone_overview: zone_overview,
        orderbook_pressure,
        trend_quality_breakdown,
        action_card,
    };

    perf.mark("assemble");
    // Only a complete response may be cached. A `SignalsOnly` build has no chart points, and
    // caching it would serve an empty graph to the Charts tab.
    if chart_detail == ChartDetail::Full {
        persist_analytics_cache(
            &connection,
            &response,
            &seller_mode,
            analytics_domain_key,
            analytics_bucket_size_key,
        )?;
        perf.mark("persist-cache");
    }
    // Best-effort: errors here must never fail the analytics response.
    let _ = maybe_emit_recommendation_outcome(&connection, &response, &seller_mode);
    // The chart points are the bulk of what crosses the Tauri bridge as JSON, and no stage timer
    // can see serialization — so the size is recorded alongside the timings.
    crate::perf_log::log_payload_size(
        "analytics",
        &format!("{item_key}/chartPoints"),
        response.chart_points.len(),
    );
    perf.finish("total");
    Ok(AnalyticsBuild {
        response,
        connection,
        support_closed_rows,
        snapshot,
        live_sell_orders,
    })
}

// ─── Backtest / recommendation outcome tracking ───────────────────────────────

const OUTCOME_EMIT_INTERVAL_HOURS: i64 = 6;
const OUTCOME_ENTRY_WINDOW_HOURS: i64 = 48;
const OUTCOME_HOLDING_WINDOW_DAYS: i64 = 7;

/// Emit one outcome row per item per seller_mode per 6 hours if no open (ungraded)
/// row already exists for this item. Errors are suppressed — the caller must not fail.
///
/// Every recommendation the analytics engine produces is a buy/enter decision at a
/// confidence level ("Buy" / "Hold" / "Caution" / "Wait"); the engine has no "Sell"
/// action, so every recorded row is a buy_trade. Tracking the weaker actions too lets
/// the calibration answer "if I had entered despite a Wait signal, how did it go?".
fn maybe_emit_recommendation_outcome(
    connection: &Connection,
    response: &ItemAnalyticsResponse,
    seller_mode: &str,
) -> Result<()> {
    let snapshot = match response.current_snapshot.as_ref() {
        Some(s) => s,
        None => return Ok(()),
    };

    let zone = &response.entry_exit_zone_overview;
    // A gradeable buy thesis needs both an entry trigger (entry_zone_high) and an
    // exit target (exit_zone_low). Without both, the row could never be scored.
    let (Some(entry_zone_high), Some(exit_zone_low)) = (zone.entry_zone_high, zone.exit_zone_low)
    else {
        return Ok(());
    };

    let now = now_utc();
    let emit_cutoff = format_timestamp(now - TimeDuration::hours(OUTCOME_EMIT_INTERVAL_HOURS))?;

    // Guard 1: skip if we emitted a row for this item recently.
    let recent_exists: bool = connection.query_row(
        "SELECT COUNT(*) > 0 FROM recommendation_outcomes
         WHERE item_key = ?1 AND variant_key = ?2 AND seller_mode = ?3
           AND recommended_at > ?4
           AND rule_version = ?5",
        params![response.item_key, response.variant_key, seller_mode, emit_cutoff, ACTION_RULE_VERSION],
        |row| row.get(0),
    )?;
    if recent_exists {
        return Ok(());
    }

    // Guard 2: skip if there's an open (ungraded, entry not yet triggered) trade —
    // enforces non-overlapping trades so autocorrelated snapshots aren't double-counted.
    let open_trade_exists: bool = connection.query_row(
        "SELECT COUNT(*) > 0 FROM recommendation_outcomes
         WHERE item_key = ?1 AND variant_key = ?2 AND seller_mode = ?3
           AND outcome_graded_at IS NULL
           AND (entry_triggered IS NULL OR entry_triggered = 0)
           AND rule_version = ?4",
        params![response.item_key, response.variant_key, seller_mode, ACTION_RULE_VERSION],
        |row| row.get(0),
    )?;
    if open_trade_exists {
        return Ok(());
    }

    let action = response.action_card.suggested_action.as_str();
    let liquidity_score = liquidity_score_percent(snapshot);
    let recommended_at = format_timestamp(now)?;

    connection.execute(
        "INSERT INTO recommendation_outcomes (
           item_key, slug, variant_key, seller_mode, outcome_type,
           recommended_at,
           liquidity_score, liquidity_label,
           pressure_label, suggested_action, action_tone,
           entry_zone_low, entry_zone_high, exit_zone_low, exit_zone_high,
           floor_at_rec,
           entry_window_hours, holding_window_days,
           rule_version
         ) VALUES (
           ?1, ?2, ?3, ?4, 'buy_trade',
           ?5,
           ?6, ?7,
           ?8, ?9, ?10,
           ?11, ?12, ?13, ?14,
           ?15,
           ?16, ?17,
           ?18
         )",
        params![
            response.item_key,
            response.slug,
            response.variant_key,
            seller_mode,
            recommended_at,
            liquidity_score,
            liquidity_label(liquidity_score),
            response.action_card.pressure_label,
            action,
            response.action_card.tone,
            zone.entry_zone_low,
            entry_zone_high,
            exit_zone_low,
            zone.exit_zone_high,
            snapshot.lowest_sell,
            OUTCOME_ENTRY_WINDOW_HOURS,
            OUTCOME_HOLDING_WINDOW_DAYS,
            ACTION_RULE_VERSION,
        ],
    )?;
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacktestBucketStats {
    pub label: String,
    pub trade_count: i64,
    pub hit_rate: Option<f64>,
    pub median_return_pct: Option<f64>,
    pub median_days_held: Option<f64>,
    pub p25_return_pct: Option<f64>,
    pub p75_return_pct: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacktestSummary {
    pub total_graded: i64,
    pub total_pending: i64,
    pub total_open: i64,
    pub buy_trade_stats: Vec<BacktestBucketStats>,
    pub rolling_30d_hit_rate: Option<f64>,
    pub rolling_30d_trade_count: i64,
    pub generated_at: String,
}

fn grade_pending_outcomes_inner(connection: &Connection) -> Result<i64> {
    let now = now_utc();
    let window_cutoff =
        format_timestamp(now - TimeDuration::days(OUTCOME_HOLDING_WINDOW_DAYS))?;

    // Load outcomes that are past their holding window and have not been graded.
    let mut stmt = connection.prepare(
        "SELECT outcome_id, item_key, variant_key, seller_mode,
                recommended_at, entry_zone_high, exit_zone_low,
                entry_window_hours, holding_window_days
         FROM recommendation_outcomes
         WHERE outcome_graded_at IS NULL
           AND recommended_at <= ?1",
    )?;

    struct PendingOutcome {
        outcome_id: i64,
        item_key: String,
        variant_key: String,
        seller_mode: String,
        recommended_at: String,
        entry_zone_high: Option<f64>,
        exit_zone_low: Option<f64>,
        entry_window_hours: i64,
        holding_window_days: i64,
    }

    let pending: Vec<PendingOutcome> = stmt
        .query_map(params![window_cutoff], |row| {
            Ok(PendingOutcome {
                outcome_id: row.get(0)?,
                item_key: row.get(1)?,
                variant_key: row.get(2)?,
                seller_mode: row.get(3)?,
                recommended_at: row.get(4)?,
                entry_zone_high: row.get(5)?,
                exit_zone_low: row.get(6)?,
                entry_window_hours: row.get(7)?,
                holding_window_days: row.get(8)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();

    let graded_at = format_timestamp(now)?;
    let mut graded_count = 0i64;

    for outcome in pending {
        let Some(rec_time) = parse_timestamp(&outcome.recommended_at) else {
            continue;
        };
        let entry_deadline = rec_time + TimeDuration::hours(outcome.entry_window_hours);
        let holding_deadline_dt = rec_time + TimeDuration::days(outcome.holding_window_days);

        // Fetch the snapshots in the holding window. RFC3339 fractional seconds are
        // variable-length, so raw string comparison isn't reliably ordered near a boundary —
        // we widen the SQL bounds by a full day on each side (a guaranteed superset, since a
        // day of margin dwarfs any sub-second ambiguity) and then apply the exact
        // chronological bounds on the parsed timestamps below.
        let coarse_lower = format_timestamp(rec_time - TimeDuration::days(1))?;
        let coarse_upper = format_timestamp(holding_deadline_dt + TimeDuration::days(1))?;
        let mut snap_stmt = connection.prepare(
            "SELECT captured_at, lowest_sell
             FROM orderbook_snapshots
             WHERE item_key = ?1 AND variant_key = ?2 AND seller_mode = ?3
               AND captured_at >= ?4 AND captured_at <= ?5
             ORDER BY captured_at ASC",
        )?;
        let snapshots: Vec<(OffsetDateTime, Option<f64>)> = snap_stmt
            .query_map(
                params![
                    &outcome.item_key,
                    outcome.variant_key,
                    outcome.seller_mode,
                    coarse_lower,
                    coarse_upper
                ],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<f64>>(1)?)),
            )?
            .filter_map(|r| r.ok())
            .filter_map(|(ts, floor)| parse_timestamp(&ts).map(|dt| (dt, floor)))
            // The SQL bounds above are only a coarse superset; enforce the exact holding
            // window on the parsed datetimes.
            .filter(|(dt, _)| *dt >= rec_time && *dt <= holding_deadline_dt)
            .collect();

        // No usable snapshots in a fully-elapsed window (item untracked or snapshots
        // pruned). Mark it graded-as-abandoned so it stops blocking new emissions and
        // doesn't accumulate as permanent pending state. realized_return stays NULL so
        // it never pollutes the calibration buckets.
        if snapshots.is_empty() {
            connection.execute(
                "UPDATE recommendation_outcomes SET
                   entry_triggered = 0, exit_triggered = 0, outcome_graded_at = ?1
                 WHERE outcome_id = ?2",
                params![graded_at, outcome.outcome_id],
            )?;
            graded_count += 1;
            continue;
        }

        let entry_hit = snapshots.iter().find(|(ts, floor)| {
            *ts <= entry_deadline
                && floor
                    .zip(outcome.entry_zone_high)
                    .map(|(f, z)| f <= z)
                    .unwrap_or(false)
        });
        let (entry_triggered, entry_price, entry_time): (i64, Option<f64>, Option<OffsetDateTime>) =
            match entry_hit {
                Some((ts, floor)) => (1, *floor, Some(*ts)),
                None => (0, None, None),
            };

        let last_floor = snapshots.last().and_then(|(_, f)| *f);
        let (exit_triggered, exit_price, exit_time): (i64, Option<f64>, Option<OffsetDateTime>) =
            if entry_triggered == 1 && entry_price.is_some() {
                let entry_ts = entry_time.unwrap_or(rec_time);
                match snapshots.iter().find(|(ts, floor)| {
                    *ts >= entry_ts
                        && floor
                            .zip(outcome.exit_zone_low)
                            .map(|(f, z)| f >= z)
                            .unwrap_or(false)
                }) {
                    Some((ts, floor)) => (1, *floor, Some(*ts)),
                    None => (0, None, None),
                }
            } else {
                (0, None, None)
            };

        // Mark to market at the last observed floor when no exit fired (only relevant
        // for entered trades — capital that got stuck still counts against the score).
        let mark_to_market = if entry_triggered == 1 { last_floor } else { None };
        let effective_exit = exit_price.or(mark_to_market);
        let realized_return = entry_price.zip(effective_exit).and_then(|(entry, exit)| {
            if entry > 0.0 {
                Some((exit - entry) / entry)
            } else {
                None
            }
        });

        let days_held = entry_time.map(|start| {
            let end = exit_time.unwrap_or(holding_deadline_dt);
            (end - start).whole_seconds().max(0) as f64 / 86400.0
        });

        let return_per_day = realized_return.zip(days_held).and_then(|(ret, days)| {
            if days > 0.0 { Some(ret / days) } else { None }
        });

        let entry_triggered_at = entry_time.map(format_timestamp).transpose()?;
        let exit_triggered_at = exit_time.map(format_timestamp).transpose()?;

        connection.execute(
            "UPDATE recommendation_outcomes SET
               entry_triggered = ?1, entry_price = ?2, entry_triggered_at = ?3,
               exit_triggered = ?4, exit_price = ?5, exit_triggered_at = ?6,
               mark_to_market_price = ?7,
               realized_return = ?8, return_per_day = ?9, days_held = ?10,
               outcome_graded_at = ?11
             WHERE outcome_id = ?12",
            params![
                entry_triggered,
                entry_price,
                entry_triggered_at,
                exit_triggered,
                exit_price,
                exit_triggered_at,
                mark_to_market,
                realized_return,
                return_per_day,
                days_held,
                graded_at,
                outcome.outcome_id,
            ],
        )?;
        graded_count += 1;
    }

    Ok(graded_count)
}

fn percentile_from_sorted(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let idx = ((p / 100.0) * (sorted.len() - 1) as f64).round() as usize;
    Some(sorted[idx.min(sorted.len() - 1)])
}

fn build_bucket_stats(label: &str, returns: &mut Vec<f64>, hit_count: i64) -> BacktestBucketStats {
    returns.sort_by(|a, b| a.total_cmp(b));
    let trade_count = returns.len() as i64;
    let hit_rate = if trade_count > 0 {
        Some(hit_count as f64 / trade_count as f64)
    } else {
        None
    };
    BacktestBucketStats {
        label: label.to_string(),
        trade_count,
        hit_rate,
        median_return_pct: percentile_from_sorted(returns, 50.0).map(|r| r * 100.0),
        median_days_held: None, // filled separately when needed
        p25_return_pct: percentile_from_sorted(returns, 25.0).map(|r| r * 100.0),
        p75_return_pct: percentile_from_sorted(returns, 75.0).map(|r| r * 100.0),
    }
}

fn build_backtest_summary_inner(connection: &Connection) -> Result<BacktestSummary> {
    let now = now_utc();
    let generated_at = format_timestamp(now)?;

    let total_graded: i64 = connection.query_row(
        "SELECT COUNT(*) FROM recommendation_outcomes
         WHERE outcome_graded_at IS NOT NULL AND rule_version = ?1",
        params![ACTION_RULE_VERSION],
        |row| row.get(0),
    )?;
    let total_pending: i64 = connection.query_row(
        "SELECT COUNT(*) FROM recommendation_outcomes
         WHERE outcome_graded_at IS NULL AND rule_version = ?1",
        params![ACTION_RULE_VERSION],
        |row| row.get(0),
    )?;
    let total_open: i64 = connection.query_row(
        "SELECT COUNT(*) FROM recommendation_outcomes
         WHERE outcome_graded_at IS NULL AND (entry_triggered IS NULL OR entry_triggered = 0)
           AND rule_version = ?1",
        params![ACTION_RULE_VERSION],
        |row| row.get(0),
    )?;

    // Rolling 30d hit rate over entered buy trades (fraction that reached exit).
    // Filter to entry_triggered = 1 so trades that never opened — and abandoned rows
    // with no snapshot data — don't drag the denominator down.
    let rolling_cutoff = format_timestamp(now - TimeDuration::days(30))?;
    let (rolling_hit_count, rolling_total): (i64, i64) = connection.query_row(
        "SELECT
           SUM(CASE WHEN exit_triggered = 1 THEN 1 ELSE 0 END),
           COUNT(*)
         FROM recommendation_outcomes
         WHERE outcome_type = 'buy_trade'
           AND outcome_graded_at IS NOT NULL
           AND entry_triggered = 1
           AND recommended_at >= ?1
           AND rule_version = ?2",
        params![rolling_cutoff, ACTION_RULE_VERSION],
        |row| Ok((row.get::<_, i64>(0).unwrap_or(0), row.get::<_, i64>(1).unwrap_or(0))),
    )?;
    let rolling_30d_hit_rate = if rolling_total > 0 {
        Some(rolling_hit_count as f64 / rolling_total as f64)
    } else {
        None
    };

    // Per-action-label bucket stats for buy trades
    let mut stmt = connection.prepare(
        "SELECT suggested_action, realized_return, exit_triggered
         FROM recommendation_outcomes
         WHERE outcome_type = 'buy_trade' AND outcome_graded_at IS NOT NULL
           AND entry_triggered = 1 AND realized_return IS NOT NULL
           AND rule_version = ?1",
    )?;

    struct GradedRow {
        action: String,
        realized_return: f64,
        exit_triggered: i64,
    }
    let graded_rows: Vec<GradedRow> = stmt
        .query_map(params![ACTION_RULE_VERSION], |row| {
            Ok(GradedRow {
                action: row.get(0)?,
                realized_return: row.get(1)?,
                exit_triggered: row.get::<_, i64>(2).unwrap_or(0),
            })
        })?
        .filter_map(|r| r.ok())
        .collect();

    let actions = ["Buy", "Hold", "Caution", "Wait"];
    let mut buy_trade_stats: Vec<BacktestBucketStats> = actions
        .iter()
        .map(|label| {
            let mut returns: Vec<f64> = graded_rows
                .iter()
                .filter(|r| r.action == *label)
                .map(|r| r.realized_return)
                .collect();
            let hits = graded_rows
                .iter()
                .filter(|r| r.action == *label && r.exit_triggered == 1)
                .count() as i64;
            build_bucket_stats(label, &mut returns, hits)
        })
        .collect();

    // Fill in median_days_held per bucket
    let mut days_stmt = connection.prepare(
        "SELECT suggested_action, days_held
         FROM recommendation_outcomes
         WHERE outcome_type = 'buy_trade' AND outcome_graded_at IS NOT NULL
           AND entry_triggered = 1 AND days_held IS NOT NULL
           AND rule_version = ?1
         ORDER BY days_held ASC",
    )?;
    let days_rows: Vec<(String, f64)> = days_stmt
        .query_map(params![ACTION_RULE_VERSION], |row| Ok((row.get(0)?, row.get(1)?)))?
        .filter_map(|r| r.ok())
        .collect();

    for stat in &mut buy_trade_stats {
        let mut days: Vec<f64> = days_rows
            .iter()
            .filter(|(a, _)| a == &stat.label)
            .map(|(_, d)| *d)
            .collect();
        days.sort_by(|a, b| a.total_cmp(b));
        stat.median_days_held = percentile_from_sorted(&days, 50.0);
    }

    Ok(BacktestSummary {
        total_graded,
        total_pending,
        total_open,
        buy_trade_stats,
        rolling_30d_hit_rate,
        rolling_30d_trade_count: rolling_total,
        generated_at,
    })
}

#[tauri::command]
pub async fn grade_recommendation_outcomes(
    app: tauri::AppHandle,
) -> Result<i64, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app)
            .map_err(|e| e.to_string())?;
        grade_pending_outcomes_inner(&connection).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_backtest_summary(
    app: tauri::AppHandle,
) -> Result<BacktestSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app)
            .map_err(|e| e.to_string())?;
        // Grade any newly-eligible outcomes first so the summary is current.
        let _ = grade_pending_outcomes_inner(&connection);
        build_backtest_summary_inner(&connection).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_item_variants_for_market(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
) -> Result<Vec<MarketVariant>, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || resolve_variants_from_catalog(&app_for_work, &item_key, &slug))
        .await
        .map_err(|error| {
            let error = anyhow!("failed to join market variant worker: {error}");
            log_market_error_and_build_message(
                &app,
                "market-analysis",
                "load-market-variants-join",
                "Failed to join the market variant load worker.",
                "Couldn’t load market variants right now. Please try again.",
                &error,
            )
        })?
        .map_err(|error| {
            log_market_error_and_build_message(
                &app,
                "market-analysis",
                "load-market-variants",
                "Failed to resolve market variants for the selected item.",
                "Couldn’t load market variants right now. Please try again.",
                &error,
            )
        })
}

#[tauri::command]
pub async fn get_wfm_item_orders(
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    request_priority: Option<String>,
    request_source: Option<String>,
) -> Result<WfmItemOrdersResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let variant_key = normalize_variant_key(variant_key.as_deref());
        let seller_mode = normalize_seller_mode(seller_mode.as_deref());
        let request_priority =
            RequestPriority::from_wire(request_priority.as_deref(), RequestPriority::Instant);
        let request_label = match request_source
            .as_deref()
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("watchlist") => "request WFM watchlist orders",
            Some("quick-view") => "request WFM quick view orders",
            Some("trades") => "request WFM trade orders",
            _ => "request WFM orders",
        };
        let (api_version, sell_orders, buy_orders, snapshot) = fetch_filtered_orders_labeled(
            &slug,
            &variant_key,
            &seller_mode,
            request_priority,
            request_label,
        )?;
        Ok::<_, anyhow::Error>(WfmItemOrdersResponse {
            api_version,
            slug,
            variant_key,
            sell_orders: sell_orders.into_iter().take(50).collect(),
            buy_orders: buy_orders.into_iter().take(50).collect(),
            snapshot,
        })
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn ensure_market_tracking(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    source: MarketTrackingSource,
) -> Result<MarketSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let variant_key = normalize_variant_key(variant_key.as_deref());
        let seller_mode = normalize_seller_mode(seller_mode.as_deref());
        let variant_label = derive_variant_label(&variant_key);
        let connection = open_market_observatory_database(&app)?;
        let mut sources = get_existing_sources(&connection, &item_key, &slug, &variant_key)?;
        sources.insert(source);
        update_tracking_row(
            &connection,
            &item_key,
            &slug,
            &variant_key,
            &seller_mode,
            &variant_label,
            &sources,
            true,
            None,
        )?;
        let snapshot = capture_tracking_snapshot_with_priority(
            &connection,
            &item_key,
            &slug,
            &variant_key,
            &seller_mode,
            RequestPriority::Instant,
        )?;
        Ok::<_, anyhow::Error>(snapshot)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn stop_market_tracking(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    source: MarketTrackingSource,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let variant_key = normalize_variant_key(variant_key.as_deref());
        let variant_label = derive_variant_label(&variant_key);
        let connection = open_market_observatory_database(&app)?;
        let seller_mode = get_tracking_seller_mode(&connection, &item_key, &slug, &variant_key)?;
        let mut sources = get_existing_sources(&connection, &item_key, &slug, &variant_key)?;
        if sources.is_empty() {
            return Ok::<_, anyhow::Error>(());
        }
        sources.remove(&source);
        if !sources.is_empty()
            || latest_snapshot_for_item(&connection, &item_key, &variant_key, &seller_mode)?.is_some()
        {
            let _ =
                capture_tracking_snapshot(&connection, &item_key, &slug, &variant_key, &seller_mode);
        }
        update_tracking_row(
            &connection,
            &item_key,
            &slug,
            &variant_key,
            &seller_mode,
            &variant_label,
            &sources,
            false,
            latest_snapshot_for_item(&connection, &item_key, &variant_key, &seller_mode)?
                .as_ref()
                .map(|entry| entry.captured_at.as_str()),
        )?;
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn refresh_market_tracking(
    app: tauri::AppHandle,
    seller_mode: Option<String>,
) -> Result<TrackingRefreshSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app)?;
        let seller_mode = normalize_seller_mode(seller_mode.as_deref());
        connection.execute(
            "UPDATE tracked_items
             SET seller_mode = ?1
             WHERE is_active = 1
               AND seller_mode <> ?1",
            params![seller_mode],
        )?;
        let mut statement = connection.prepare(
            "SELECT item_key, slug, variant_key, seller_mode
             FROM tracked_items
             WHERE is_active = 1
               AND next_snapshot_at IS NOT NULL
               AND next_snapshot_at <= ?1
             ORDER BY next_snapshot_at ASC
             LIMIT 8",
        )?;
        let now = format_timestamp(now_utc())?;
        let rows = statement.query_map(params![now], |row| {
            let stored_seller_mode = row.get::<_, String>(3)?;
            Ok(TrackingTarget {
                item_key: row.get(0)?,
                slug: row.get(1)?,
                variant_key: row.get(2)?,
                seller_mode: normalize_seller_mode(Some(stored_seller_mode.as_str())),
            })
        })?;
        let targets = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        let due_items = targets.len();
        let mut refreshed_items = 0;

        for target in targets {
            if capture_tracking_snapshot(
                &connection,
                &target.item_key,
                &target.slug,
                &target.variant_key,
                &target.seller_mode,
            )
            .is_ok()
            {
                refreshed_items += 1;
            }
        }

        // Grade outcomes whose holding window has elapsed. Best-effort: errors
        // here must not block the snapshot refresh result.
        let _ = grade_pending_outcomes_inner(&connection);

        Ok::<_, anyhow::Error>(TrackingRefreshSummary {
            refreshed_items,
            due_items,
        })
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Analytics from **SQLite only** — no WFM calls, so it answers in milliseconds.
///
/// The mirror of `get_item_analysis_cached`, and the reason the Charts tab was slow: analysis had
/// a cached wave to paint from while the network answered, and analytics had none. Every open of
/// the tab and every range or bucket change therefore waited on two sequential rate-limited
/// requests with nothing on screen.
///
/// A cache miss **rejects**, exactly as the analysis version does — normal for an item never
/// opened, and deliberately not routed through `log_market_error_and_build_message` or the error
/// log fills with non-events.
#[tauri::command]
pub async fn get_item_analytics_cached(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    domain_key: Option<String>,
    bucket_size_key: Option<String>,
) -> Result<ItemAnalyticsResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        build_item_analytics_inner(
            app,
            item_key,
            slug,
            variant_key,
            seller_mode,
            domain_key,
            bucket_size_key,
            AnalysisSource::Cached,
            // A cached build makes no requests, so there is nothing to force.
            false,
        )
    })
    .await
    .map_err(|error| format!("failed to join market analytics worker: {error}"))?
    .map_err(|error| error.to_string())
}

/// `force` is set by the Refresh button. It bypasses the statistics freshness window so an
/// explicit refresh always goes to WFM — otherwise pressing Refresh twice inside the window would
/// be a no-op, which is exactly the moment a user wants it to mean something.
#[tauri::command]
pub async fn get_item_analytics(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    domain_key: Option<String>,
    bucket_size_key: Option<String>,
    force: Option<bool>,
) -> Result<ItemAnalyticsResponse, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        build_item_analytics_inner(
            app_for_work,
            item_key,
            slug,
            variant_key,
            seller_mode,
            domain_key,
            bucket_size_key,
            AnalysisSource::Live,
            force.unwrap_or(false),
        )
    })
    .await
    .map_err(|error| {
        let error = anyhow!("failed to join market analytics worker: {error}");
        log_market_error_and_build_message(
            &app,
            "market-analytics",
            "load-market-analytics-join",
            "Failed to join the market analytics worker.",
            "Couldn’t load market analytics right now. Please try again.",
            &error,
        )
    })?
    .map_err(|error| {
        log_market_error_and_build_message(
            &app,
            "market-analytics",
            "load-market-analytics",
            "Failed to build market analytics for the selected item.",
            "Couldn’t load market analytics right now. Please try again.",
            &error,
        )
    })
}

#[tauri::command]
pub async fn get_item_detail_summary(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
) -> Result<ItemDetailSummary, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || load_item_detail_summary(&app_for_work, &item_key, &slug))
        .await
        .map_err(|error| {
            let error = anyhow!("failed to join item detail worker: {error}");
            log_market_error_and_build_message(
                &app,
                "market-analysis",
                "load-item-details-join",
                "Failed to join the item detail summary worker.",
                "Couldn’t load item details right now.",
                &error,
            )
        })?
        .map_err(|error| {
            log_market_error_and_build_message(
                &app,
                "market-analysis",
                "load-item-details",
                "Failed to load item detail summary for the selected item.",
                "Couldn’t load item details right now.",
                &error,
            )
        })
}

/// `force` bypasses the statistics freshness window; see `get_item_analytics`.
#[tauri::command]
pub async fn get_item_analysis(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    force: Option<bool>,
) -> Result<ItemAnalysisResponse, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        build_item_analysis_inner(
            app_for_work,
            item_key,
            slug,
            variant_key,
            seller_mode,
            AnalysisSource::Live,
            force.unwrap_or(false),
        )
    })
    .await
    .map_err(|error| {
        let error = anyhow!("failed to join market analysis worker: {error}");
        log_market_error_and_build_message(
            &app,
            "market-analysis",
            "load-market-analysis-join",
            "Failed to join the market analysis worker.",
            "Couldn’t build the market analysis right now. Please try again.",
            &error,
        )
    })?
    .map_err(|error| {
        log_market_error_and_build_message(
            &app,
            "market-analysis",
            "load-market-analysis",
            "Failed to build market analysis for the selected item.",
            "Couldn’t build the market analysis right now. Please try again.",
            &error,
        )
    })
    // On success, capture the recommended prices for the underpriced-listings radar.
    .inspect(|analysis| update_recommended_prices_from_analysis(&app, analysis))
}

/// The fast half of the Market page: everything SQLite already knows, with no WFM calls at all.
///
/// Returns the same `ItemAnalysisResponse` as `get_item_analysis`, so the frontend binds one shape
/// and simply replaces it when the live build answers. Errors when the item has never been
/// captured before — there is no cached snapshot to build from — which the caller treats as
/// "stay in the loading state until live arrives" rather than as a failure worth surfacing.
#[tauri::command]
pub async fn get_item_analysis_cached(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
) -> Result<ItemAnalysisResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        build_item_analysis_inner(
            app,
            item_key,
            slug,
            variant_key,
            seller_mode,
            AnalysisSource::Cached,
            // A cached build makes no requests, so there is nothing to force.
            false,
        )
    })
    .await
    .map_err(|error| format!("failed to join cached market analysis worker: {error}"))?
    // Deliberately NOT routed through `log_market_error_and_build_message`: a cache miss is the
    // normal state for an item you have never opened, and logging it as a market error would fill
    // the error log with non-events.
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_arbitrage_scanner(
    app: tauri::AppHandle,
) -> Result<ArbitrageScannerResponse, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut response = build_arbitrage_scanner_inner(app_for_work.clone(), |_| {})?.response;
        reprice_scan(&open_market_observatory_database(&app_for_work)?, &mut response);
        Ok(response)
    })
    .await
    .map_err(|error| {
        let error = anyhow!("failed to join scanner snapshot worker: {error}");
        log_scanner_error_and_build_message(
            &app,
            "load-snapshot-join",
            "Failed to join the scanner snapshot worker.",
            "Couldn’t load the latest scanner snapshot right now. Please try again.",
            &error,
        )
    })?
    .map_err(|error| {
        log_scanner_error_and_build_message(
            &app,
            "load-snapshot",
            "Failed to build the latest scanner snapshot.",
            "Couldn’t load the latest scanner snapshot right now. Please try again.",
            &error,
        )
    })
}

#[tauri::command]
pub async fn get_arbitrage_scanner_state(
    app: tauri::AppHandle,
) -> Result<ArbitrageScannerState, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app_for_work)?;
        let mut state = load_arbitrage_scanner_state(&connection)?;
        if let Some(scan) = &mut state.latest_scan {
            reprice_scan(&connection, scan);
        }
        Ok(state)
    })
    .await
    .map_err(|error| {
        let error = anyhow!("failed to join scanner state worker: {error}");
        log_scanner_error_and_build_message(
            &app,
            "load-state-join",
            "Failed to join the scanner state worker.",
            "Couldn’t load scanner data right now. Please try again.",
            &error,
        )
    })?
    .map_err(|error| {
        log_scanner_error_and_build_message(
            &app,
            "load-state",
            "Failed to load the current scanner state.",
            "Couldn’t load scanner data right now. Please try again.",
            &error,
        )
    })
}

#[tauri::command]
pub async fn get_set_completion_owned_items(
    app: tauri::AppHandle,
) -> Result<Vec<SetCompletionOwnedItem>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app)?;
        load_set_completion_owned_items(&connection)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn set_set_completion_owned_item_quantity(
    app: tauri::AppHandle,
    item_key: Option<String>,
    slug: String,
    name: String,
    image_path: Option<String>,
    quantity: i64,
) -> Result<Vec<SetCompletionOwnedItem>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app)?;
        let result = upsert_set_completion_owned_item(
            &connection,
            item_key,
            &slug,
            &name,
            image_path.as_deref(),
            quantity,
        )?;
        crate::opportunities::signal_stale(&app); // Owned parts changed → board is stale.
        Ok::<_, anyhow::Error>(result)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// The `last_inventory_sync` stamp of the snapshot we last wrote to `owned_set_components`.
///
/// AlecaFrame only writes at session boundaries, so the overwhelming majority of background
/// passes see the same snapshot they saw a minute ago. Remembering the stamp keeps those
/// passes from rewriting identical rows and needlessly invalidating the opportunity board.
static LAST_SYNCED_INVENTORY_STAMP: OnceLock<Mutex<Option<i64>>> = OnceLock::new();

fn last_synced_inventory_stamp() -> &'static Mutex<Option<i64>> {
    LAST_SYNCED_INVENTORY_STAMP.get_or_init(|| Mutex::new(None))
}

/// Rebuilds owned set components from AlecaFrame, skipping the write when nothing has changed.
///
/// This runs on the background cadence rather than only when the Set Completion planner is
/// opened. The planner and the opportunity board both read `owned_set_components`, and the
/// board recomputes on a timer whether or not anyone is looking at the planner — so gating the
/// refresh on a tab being open meant the board could run indefinitely against a stale manual
/// import. Being the same snapshot-replace as the tab path, running it more often is safe.
///
/// `None` means AlecaFrame is off or unavailable — distinct from `Some(false)`, which means
/// it is on and its snapshot simply hasn't advanced. Callers must not confuse the two: the
/// first has to leave the manual baseline alone, the second can read what is already stored.
pub(crate) fn sync_owned_items_from_alecaframe_if_changed(
    app: &tauri::AppHandle,
) -> Result<Option<bool>> {
    let Some(inventory) = crate::alecaframe::load_inventory_for_internal_use(app)? else {
        return Ok(None);
    };

    // `None` means AlecaFrame gave us no stamp; treat that as "always sync" rather than
    // caching against an unknown, so a missing stamp degrades to the old behaviour.
    if let Some(stamp) = inventory.last_inventory_sync {
        let last = last_synced_inventory_stamp()
            .lock()
            .map_err(|_| anyhow!("owned-items sync stamp lock was poisoned"))?;
        if *last == Some(stamp) {
            return Ok(Some(false));
        }
    }

    let rows = owned_set_component_rows_from_inventory(&inventory);
    if rows.is_empty() {
        return Ok(Some(false));
    }

    let as_of = inventory
        .last_inventory_sync
        .and_then(|seconds| OffsetDateTime::from_unix_timestamp(seconds).ok());

    let mut connection = open_market_observatory_database(app)?;
    replace_set_completion_owned_items(&mut connection, &rows, as_of)?;
    drop(connection);

    // The snapshot is authoritative only up to its own stamp. Trades detected after it are
    // still pending and have to be layered back on — see §5.1.
    crate::trades::rebuild_owned_set_components_from_trade_log(app)?;

    // Recorded only once the write has actually landed. Marking it up front would make a
    // failed write permanent — the next pass would see a matching stamp and skip forever.
    if let Some(stamp) = inventory.last_inventory_sync {
        if let Ok(mut last) = last_synced_inventory_stamp().lock() {
            *last = Some(stamp);
        }
    }

    crate::opportunities::signal_stale(app);
    Ok(Some(true))
}

/// Prime parts only. Mods, arcanes and relics are tradable but are not set components, and
/// adding them here would corrupt set-completion maths.
///
/// **Aggregates by slug**, which is not optional. AlecaFrame's inventory is a list of stacks,
/// not of items: the same slug legitimately appears more than once — the same part held in two
/// buckets, or two `uniqueName`s that resolve to one Warframe.Market entry. Passing those
/// through raw made `replace_set_completion_owned_items` reject the whole batch with
/// "duplicate screenshot import row", and every caller swallowed the error, so the planner
/// silently kept serving the old manual import. Zero and negative counts are dropped for the
/// same reason: that function rejects them outright, failing the entire sync over one bad row.
fn owned_set_component_rows_from_inventory(
    inventory: &crate::alecaframe::AlecaframeInventory,
) -> Vec<SetCompletionScreenshotImportRow> {
    let mut by_slug: BTreeMap<String, SetCompletionScreenshotImportRow> = BTreeMap::new();

    for item in &inventory.items {
        if item.category != crate::alecaframe::ItemCategory::Blueprint {
            continue;
        }
        let slug = item.slug.trim();
        if slug.is_empty() || item.name.trim().is_empty() || item.count <= 0 {
            continue;
        }

        by_slug
            .entry(slug.to_string())
            .and_modify(|row| row.quantity = row.quantity.saturating_add(item.count))
            .or_insert_with(|| SetCompletionScreenshotImportRow {
                item_key: Some(item.item_key.clone()),
                slug: slug.to_string(),
                name: item.name.clone(),
                image_path: None,
                quantity: item.count,
            });
    }

    by_slug.into_values().collect()
}

/// A hash of what the set planner shows from this PC: owned parts and quantities, and which
/// arbitrage scan is saved. The planner reloads only when it changes.
fn set_planner_stamp(connection: &Connection) -> Result<String> {
    let owned: String = connection.query_row(
        "SELECT COALESCE(group_concat(component_slug || ':' || quantity, ','), '')
         FROM (SELECT component_slug, quantity FROM owned_set_components ORDER BY component_slug)",
        [],
        |row| row.get(0),
    )?;
    let scan: Option<String> = connection
        .query_row(
            "SELECT computed_at FROM scanner_cache WHERE scanner_key = ?1",
            params![ARBITRAGE_SCANNER_KEY],
            |row| row.get(0),
        )
        .optional()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&(owned, scan), &mut hasher);
    Ok(format!("{:016x}", std::hash::Hasher::finish(&hasher)))
}

#[tauri::command]
pub async fn get_set_planner_stamp(app: tauri::AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_planner_stamp(&open_market_observatory_database(&app)?)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Rebuilds owned set components from AlecaFrame's inventory.
///
/// Reuses the screenshot-import path deliberately: that is already the "replace the owned
/// baseline wholesale" operation, and AlecaFrame is the same kind of source — a full snapshot,
/// never a delta. Going through it means set completion, the planner and Opportunities all
/// pick the data up without changes.
///
/// Only prime parts are written. Mods, arcanes and relics are tradable but are not set
/// components, and adding them here would corrupt set-completion maths.
#[tauri::command]
pub async fn sync_owned_items_from_alecaframe(
    app: tauri::AppHandle,
) -> Result<Option<Vec<SetCompletionOwnedItem>>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        // Delegates so the tab-open refresh and the background pass cannot drift apart. A
        // `None` result means AlecaFrame is off or unavailable, and the caller must then leave
        // the manual baseline exactly as the user entered it.
        let Some(_wrote) = sync_owned_items_from_alecaframe_if_changed(&app)? else {
            return Ok::<_, anyhow::Error>(None);
        };

        let connection = open_market_observatory_database(&app)?;
        load_set_completion_owned_items(&connection).map(Some)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn apply_set_completion_screenshot_import_rows(
    app: tauri::AppHandle,
    rows: Vec<SetCompletionScreenshotImportRow>,
) -> Result<Vec<SetCompletionOwnedItem>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut connection = open_market_observatory_database(&app)?;
        // A screenshot describes the inventory as of right now, so `None` (= now) is correct.
        let result = replace_set_completion_owned_items(&mut connection, &rows, None)?;
        crate::opportunities::signal_stale(&app); // Owned parts changed → board is stale.
        Ok::<_, anyhow::Error>(result)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[derive(Debug, Clone)]
struct OwnedRelicCacheRow {
    tier: String,
    code: String,
    counts: OwnedRelicRefinementCounts,
}

fn fetch_owned_relic_inventory_rows(app: &tauri::AppHandle) -> Result<Vec<OwnedRelicCacheRow>> {
    // Sourced from AlecaFrame's local app data rather than its API: same numbers, no network
    // request, and it carries every refinement rather than the API's narrower view.
    // With detected trades applied: relics bought or sold this session count straight away.
    let inventory = crate::alecaframe::load_live_inventory(app)?.ok_or_else(|| {
        anyhow!("No AlecaFrame inventory to read yet. Check that app data is on in Settings and open Warframe.")
    })?;

    let mut aggregates = BTreeMap::<(String, String), OwnedRelicRefinementCounts>::new();
    for (tier, code, refinement, count) in crate::alecaframe::owned_relic_counts(&inventory) {
        // The cache counts are u32; a negative or absurd count would be corrupt data.
        let count = count.clamp(0, u32::MAX as i64) as u32;
        let counts = aggregates
            .entry((tier, code))
            .or_insert_with(|| OwnedRelicRefinementCounts {
                intact: 0,
                exceptional: 0,
                flawless: 0,
                radiant: 0,
                total: 0,
            });
        match refinement {
            crate::alecaframe::RelicRefinement::Intact => counts.intact += count,
            crate::alecaframe::RelicRefinement::Exceptional => counts.exceptional += count,
            crate::alecaframe::RelicRefinement::Flawless => counts.flawless += count,
            crate::alecaframe::RelicRefinement::Radiant => counts.radiant += count,
        }
        counts.total += count;
    }

    Ok(aggregates
        .into_iter()
        .map(|((tier, code), counts)| OwnedRelicCacheRow { tier, code, counts })
        .collect())
}

fn load_owned_relic_inventory_cache(
    app: &tauri::AppHandle,
    connection: &Connection,
) -> Result<OwnedRelicInventoryCache> {
    let updated_at = connection
        .query_row(
            "SELECT updated_at
             FROM owned_relic_inventory_meta
             WHERE cache_key = 'owned_relic_inventory'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .context("failed to load owned relic inventory cache timestamp")?;

    let mut statement = connection.prepare(
        "SELECT relic_tier,
                relic_code,
                intact_count,
                exceptional_count,
                flawless_count,
                radiant_count,
                total_count
         FROM owned_relic_inventory_cache
         ORDER BY relic_tier ASC, relic_code ASC",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok(OwnedRelicCacheRow {
                tier: row.get(0)?,
                code: row.get(1)?,
                counts: OwnedRelicRefinementCounts {
                    intact: row.get::<_, i64>(2)?.max(0) as u32,
                    exceptional: row.get::<_, i64>(3)?.max(0) as u32,
                    flawless: row.get::<_, i64>(4)?.max(0) as u32,
                    radiant: row.get::<_, i64>(5)?.max(0) as u32,
                    total: row.get::<_, i64>(6)?.max(0) as u32,
                },
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to read owned relic inventory cache")?;

    let catalog_connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let mut entries = Vec::new();
    for row in rows {
        let catalog_entry = resolve_relic_catalog_entry(&catalog_connection, &row.tier, &row.code)?;
        let (relic_item_id, slug, name, image_path) = match catalog_entry {
            Some(entry) => (
                Some(entry.item_key),
                Some(entry.slug),
                entry.name,
                entry.image_path,
            ),
            None => (None, None, format!("{} {} Relic", row.tier, row.code), None),
        };

        let drops = if let Some(item_key) = &relic_item_id {
            let slug_to_item_key = crate::item_catalog_v2::load_slug_to_item_key_map(app)
                .context("failed to load the item catalog v2 slug map for owned relics")?;
            load_relic_reward_profiles(&catalog_connection, item_key, &slug_to_item_key)?
                .into_iter()
                .map(|drop| OwnedRelicDropEntry {
                    item_key: drop.item_key,
                    slug: drop.slug,
                    name: drop.name,
                    image_path: drop.image_path,
                    rarity: drop.rarity,
                })
                .collect()
        } else {
            Vec::new()
        };

        entries.push(OwnedRelicEntry {
            relic_item_id,
            slug,
            name,
            tier: row.tier,
            code: row.code,
            image_path,
            counts: row.counts,
            drops,
        });
    }

    Ok(OwnedRelicInventoryCache {
        entries,
        updated_at,
    })
}

fn save_owned_relic_inventory_cache(
    connection: &mut Connection,
    rows: &[OwnedRelicCacheRow],
    updated_at: &str,
) -> Result<()> {
    let transaction = connection
        .transaction()
        .context("failed to start owned relic cache transaction")?;
    transaction
        .execute("DELETE FROM owned_relic_inventory_cache", [])
        .context("failed to clear owned relic cache")?;
    {
        let mut insert = transaction.prepare(
            "INSERT INTO owned_relic_inventory_cache (
              relic_tier,
              relic_code,
              intact_count,
              exceptional_count,
              flawless_count,
              radiant_count,
              total_count,
              updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for row in rows {
            insert.execute(params![
                row.tier,
                row.code,
                row.counts.intact as i64,
                row.counts.exceptional as i64,
                row.counts.flawless as i64,
                row.counts.radiant as i64,
                row.counts.total as i64,
                updated_at,
            ])?;
        }
    }
    transaction.execute(
        "INSERT INTO owned_relic_inventory_meta (cache_key, updated_at)
         VALUES ('owned_relic_inventory', ?1)
         ON CONFLICT(cache_key) DO UPDATE SET updated_at = excluded.updated_at",
        params![updated_at],
    )?;
    transaction
        .commit()
        .context("failed to save owned relic cache")?;
    Ok(())
}

pub(crate) fn refresh_owned_relic_inventory_cache_inner(
    app: &tauri::AppHandle,
) -> Result<OwnedRelicInventoryCache> {
    let mut connection = open_market_observatory_database(app)?;
    let rows = fetch_owned_relic_inventory_rows(app)?;
    let updated_at = format_timestamp(now_utc())?;
    save_owned_relic_inventory_cache(&mut connection, &rows, &updated_at)?;
    load_owned_relic_inventory_cache(app, &connection)
}

#[tauri::command]
pub async fn get_owned_relic_inventory_cache(
    app: tauri::AppHandle,
) -> Result<OwnedRelicInventoryCache, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app)?;
        load_owned_relic_inventory_cache(&app, &connection)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn refresh_owned_relic_inventory(
    app: tauri::AppHandle,
) -> Result<OwnedRelicInventoryCache, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let result = refresh_owned_relic_inventory_cache_inner(&app)?;
        crate::opportunities::signal_stale(&app); // Owned relics changed → farmable parts changed.
        Ok::<_, anyhow::Error>(result)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn start_arbitrage_scanner(app: tauri::AppHandle) -> Result<bool, String> {
    let state_connection = open_market_observatory_database(&app).map_err(|error| {
        log_scanner_error_and_build_message(
            &app,
            "start-open-database",
            "Failed to open the market observatory database before starting the scanner.",
            "Couldn’t start the scanner right now. Please try again.",
            &error,
        )
    })?;
    let current_state = load_arbitrage_scanner_state(&state_connection).map_err(|error| {
        log_scanner_error_and_build_message(
            &app,
            "start-load-state",
            "Failed to load the existing scanner state before starting a new run.",
            "Couldn’t start the scanner right now. Please try again.",
            &error,
        )
    })?;
    // The "already running" guard is enforced atomically by try_claim_arbitrage_scanner_running
    // below (a single conditional upsert), not by this read — so two concurrent starts can't
    // both pass. We still load the existing state to carry forward last_completed_at.

    let started_at = format_timestamp(now_utc()).map_err(|error| {
        log_scanner_error_and_build_message(
            &app,
            "start-build-timestamp",
            "Failed to build the scanner start timestamp.",
            "Couldn’t start the scanner right now. Please try again.",
            &error,
        )
    })?;
    let initial_progress = ArbitrageScannerProgress {
        scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
        status: "running".to_string(),
        progress_value: 0.0,
        stage_label: "Queued".to_string(),
        status_text: "Arbitrage scan queued.".to_string(),
        updated_at: started_at.clone(),
        started_at: Some(started_at.clone()),
        last_completed_at: current_state.progress.last_completed_at.clone(),
        last_error: None,
        current_set_name: None,
        current_component_name: None,
        completed_set_count: 0,
        total_set_count: 0,
        completed_component_count: 0,
        total_component_count: 0,
        skipped_entry_count: 0,
        retrying_item_name: None,
        retry_attempt: None,
    };
    let claimed = try_claim_arbitrage_scanner_running(&state_connection, &initial_progress)
        .map_err(|error| {
            log_scanner_error_and_build_message(
                &app,
                "start-persist-initial-progress",
                "Failed to persist the initial scanner progress state.",
                "Couldn’t start the scanner right now. Please try again.",
                &error,
            )
        })?;
    if !claimed {
        // Another start already won the running slot — don't spawn a second worker.
        return Ok(false);
    }
    emit_arbitrage_scanner_progress(&app, &initial_progress);

    let worker_app = app.clone();
    let started_at_for_worker = started_at.clone();
    let current_progress_for_worker = current_state.progress.clone();
    std::thread::Builder::new()
        .name("warstonks-arbitrage-scanner".to_string())
        .spawn(move || {
        let progress_connection = match open_market_observatory_database(&worker_app) {
            Ok(connection) => connection,
            Err(error) => {
                log_feature_error_best_effort(
                    &worker_app,
                    "scanner",
                    "worker-open-database",
                    "Failed to open the market observatory database inside the scanner worker.",
                    &error,
                );
                let updated_at =
                    format_timestamp(now_utc()).unwrap_or_else(|_| started_at_for_worker.clone());
                let progress = ArbitrageScannerProgress {
                    scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
                    status: "error".to_string(),
                    progress_value: 0.0,
                    stage_label: "Failed".to_string(),
                    status_text: "Arbitrage scan failed to start.".to_string(),
                    updated_at,
                    started_at: Some(started_at_for_worker.clone()),
                    last_completed_at: current_progress_for_worker.last_completed_at.clone(),
                    last_error: Some(build_support_error_message(
                        "Couldn’t start the scanner right now. Please try again.",
                    )),
                    current_set_name: None,
                    current_component_name: None,
                    completed_set_count: 0,
                    total_set_count: 0,
                    completed_component_count: 0,
                    total_component_count: 0,
                    skipped_entry_count: 0,
                    retrying_item_name: None,
                    retry_attempt: None,
                };
                emit_arbitrage_scanner_progress(&worker_app, &progress);
                return;
            }
        };
        let live_progress = Arc::new(Mutex::new(initial_progress.clone()));
        let heartbeat_stop = Arc::new(AtomicBool::new(false));
        let heartbeat_progress = Arc::clone(&live_progress);
        let heartbeat_stop_flag = Arc::clone(&heartbeat_stop);
        let heartbeat_app = worker_app.clone();
        let heartbeat_handle = std::thread::Builder::new()
            .name("warstonks-arbitrage-scanner-heartbeat".to_string())
            .spawn(move || {
                let heartbeat_connection = match open_market_observatory_database(&heartbeat_app) {
                    Ok(connection) => connection,
                    Err(error) => {
                        log_feature_error_best_effort(
                            &heartbeat_app,
                            "scanner",
                            "heartbeat-open-database",
                            "Failed to open the market observatory database for scanner heartbeat updates.",
                            &error,
                        );
                        return;
                    }
                };
                while !heartbeat_stop_flag.load(AtomicOrdering::Relaxed) {
                    std::thread::sleep(Duration::from_secs(ARBITRAGE_SCANNER_HEARTBEAT_SECONDS));
                    if heartbeat_stop_flag.load(AtomicOrdering::Relaxed) {
                        break;
                    }

                    // Hold the lock across the status re-check AND the persist so a terminal
                    // status the worker writes (also under this lock) can't be overwritten by a
                    // stale "running" heartbeat — which would leave the UI stuck on "running".
                    let Ok(mut guard) = heartbeat_progress.lock() else {
                        break;
                    };
                    if guard.status != "running" {
                        continue;
                    }
                    guard.updated_at = format_timestamp(now_utc())
                        .unwrap_or_else(|_| guard.updated_at.clone());
                    let _ = persist_arbitrage_scanner_progress(&heartbeat_connection, &guard);
                    emit_arbitrage_scanner_progress(&heartbeat_app, &guard);
                }
            })
            .ok();
        let emit_progress = |progress: ArbitrageScannerProgress,
                             connection: &Connection,
                             app: &tauri::AppHandle| {
            if let Ok(mut guard) = live_progress.lock() {
                *guard = progress.clone();
            }
            let _ = persist_arbitrage_scanner_progress(connection, &progress);
            emit_arbitrage_scanner_progress(app, &progress);
        };

        let run_result = build_arbitrage_scanner_inner(worker_app.clone(), |progress| {
            emit_progress(progress, &progress_connection, &worker_app);
        });

        match run_result {
            Ok(outcome) => {
                if outcome.was_stopped {
                    let progress = ArbitrageScannerProgress {
                        scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
                        status: "idle".to_string(),
                        progress_value: 0.0,
                        stage_label: "Stopped".to_string(),
                        status_text: "Arbitrage scan stopped.".to_string(),
                        updated_at: outcome.response.computed_at.clone(),
                        started_at: Some(started_at_for_worker.clone()),
                        last_completed_at: current_progress_for_worker.last_completed_at.clone(),
                        last_error: None,
                        current_set_name: None,
                        current_component_name: None,
                        completed_set_count: outcome.response.scanned_set_count.min(
                            outcome.response.results.len(),
                        ),
                        total_set_count: outcome.response.scanned_set_count,
                        completed_component_count: 0,
                        total_component_count: outcome.response.scanned_component_count,
                        skipped_entry_count: outcome.skipped_entry_count,
                        retrying_item_name: None,
                        retry_attempt: None,
                    };
                    if let Ok(mut guard) = live_progress.lock() {
                        *guard = progress.clone();
                        // Persist under the lock so a concurrent heartbeat tick can't overwrite
                        // this terminal status with a stale "running" snapshot.
                        let _ = persist_arbitrage_scanner_progress_with_stop_reset(
                            &progress_connection,
                            &progress,
                            true,
                        );
                    }
                    emit_arbitrage_scanner_progress(&worker_app, &progress);
                    heartbeat_stop.store(true, AtomicOrdering::Relaxed);
                    if let Some(handle) = heartbeat_handle {
                        let _ = handle.join();
                    }
                    return;
                }

                let response = outcome.response;
                let skipped_entry_count = outcome.skipped_entry_count;
                let _ = persist_arbitrage_scanner_cache(&progress_connection, &response);
                // Feed the fresh recommended prices into the underpriced-listings radar.
                update_recommended_prices_from_scan(&worker_app, &response);
                // Saved as scanned; from here on it is only counted for the status line, which has
                // to agree with the page.
                let mut response = response;
                reprice_scan(&progress_connection, &mut response);
                // Fresh prices → the opportunity board's price book moved; recompute it.
                crate::opportunities::signal_stale(&worker_app);
                let progress = ArbitrageScannerProgress {
                    scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
                    status: "success".to_string(),
                    progress_value: 100.0,
                    stage_label: "Complete".to_string(),
                    status_text: format!(
                        "Scanned {} sets and {} relics. {} set opportunities and {} positive relic ROI entries{}.",
                        response.scanned_set_count,
                        response.scanned_relic_count,
                        response.opportunity_count,
                        response.relic_opportunity_count,
                        if skipped_entry_count > 0 {
                            format!(" ({skipped_entry_count} entries skipped)")
                        } else {
                            String::new()
                        }
                    ),
                    updated_at: response.computed_at.clone(),
                    started_at: Some(started_at_for_worker.clone()),
                    last_completed_at: Some(response.computed_at.clone()),
                    last_error: None,
                    current_set_name: None,
                    current_component_name: None,
                    completed_set_count: response.scanned_set_count,
                    total_set_count: response.scanned_set_count,
                    completed_component_count: total_component_count_from_response(&response),
                    total_component_count: total_component_count_from_response(&response),
                    skipped_entry_count,
                    retrying_item_name: None,
                    retry_attempt: None,
                };
                if let Ok(mut guard) = live_progress.lock() {
                    *guard = progress.clone();
                    // Persist under the lock so a concurrent heartbeat tick can't overwrite this
                    // terminal status with a stale "running" snapshot.
                    let _ = persist_arbitrage_scanner_progress_with_stop_reset(
                        &progress_connection,
                        &progress,
                        true,
                    );
                }
                emit_arbitrage_scanner_progress(&worker_app, &progress);
            }
            Err(error) => {
                let friendly_error = log_scanner_error_and_build_message(
                    &worker_app,
                    "run-scan",
                    "Failed to build a fresh arbitrage scanner snapshot.",
                    "Couldn’t complete the scanner right now. Please try again.",
                    &error,
                );
                let updated_at =
                    format_timestamp(now_utc()).unwrap_or_else(|_| started_at_for_worker.clone());
                let progress = ArbitrageScannerProgress {
                    scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
                    status: "error".to_string(),
                    progress_value: current_progress_for_worker.progress_value,
                    stage_label: "Failed".to_string(),
                    status_text: "Arbitrage scan failed.".to_string(),
                    updated_at,
                    started_at: Some(started_at_for_worker.clone()),
                    last_completed_at: current_progress_for_worker.last_completed_at.clone(),
                    last_error: Some(friendly_error),
                    current_set_name: None,
                    current_component_name: None,
                    completed_set_count: current_progress_for_worker.completed_set_count,
                    total_set_count: current_progress_for_worker.total_set_count,
                    completed_component_count: current_progress_for_worker.completed_component_count,
                    total_component_count: current_progress_for_worker.total_component_count,
                    skipped_entry_count: current_progress_for_worker.skipped_entry_count,
                    retrying_item_name: None,
                    retry_attempt: None,
                };
                if let Ok(mut guard) = live_progress.lock() {
                    *guard = progress.clone();
                    // Persist under the lock so a concurrent heartbeat tick can't overwrite this
                    // terminal status with a stale "running" snapshot.
                    let _ = persist_arbitrage_scanner_progress_with_stop_reset(
                        &progress_connection,
                        &progress,
                        true,
                    );
                }
                emit_arbitrage_scanner_progress(&worker_app, &progress);
            }
        }
        heartbeat_stop.store(true, AtomicOrdering::Relaxed);
        if let Some(handle) = heartbeat_handle {
            let _ = handle.join();
        }
    })
    .map_err(|error| {
        let error = anyhow!("failed to spawn arbitrage scanner worker: {error}");
        let friendly_message = log_scanner_error_and_build_message(
            &app,
            "start-spawn-worker",
            "Failed to spawn the arbitrage scanner worker thread.",
            "Couldn’t start the scanner right now. Please try again.",
            &error,
        );
        let updated_at = format_timestamp(now_utc()).unwrap_or_else(|_| started_at.clone());
        let failed_progress = ArbitrageScannerProgress {
            scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
            status: "error".to_string(),
            progress_value: 0.0,
            stage_label: "Failed".to_string(),
            status_text: "Arbitrage scan failed to start.".to_string(),
            updated_at,
            started_at: Some(started_at.clone()),
            last_completed_at: current_state.progress.last_completed_at.clone(),
            last_error: Some(friendly_message.clone()),
            current_set_name: None,
            current_component_name: None,
            completed_set_count: 0,
            total_set_count: 0,
            completed_component_count: 0,
            total_component_count: 0,
            skipped_entry_count: 0,
            retrying_item_name: None,
            retry_attempt: None,
        };
        let _ = persist_arbitrage_scanner_progress_with_stop_reset(
            &state_connection,
            &failed_progress,
            true,
        );
        emit_arbitrage_scanner_progress(&app, &failed_progress);
        friendly_message
    })?;

    Ok(true)
}

#[tauri::command]
pub async fn stop_arbitrage_scanner(app: tauri::AppHandle) -> Result<bool, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app_for_work)?;
        let stopped = request_arbitrage_scanner_stop(&connection)?;
        if stopped {
            let progress = load_arbitrage_scanner_progress(&connection)?;
            emit_arbitrage_scanner_progress(&app_for_work, &progress);
        }
        Ok::<_, anyhow::Error>(stopped)
    })
    .await
    .map_err(|error| {
        let error = anyhow!("failed to join scanner stop worker: {error}");
        log_scanner_error_and_build_message(
            &app,
            "stop-join",
            "Failed to join the scanner stop worker.",
            "Couldn’t stop the scanner right now. Please try again.",
            &error,
        )
    })?
    .map_err(|error| {
        log_scanner_error_and_build_message(
            &app,
            "stop",
            "Failed to stop the active scanner run.",
            "Couldn’t stop the scanner right now. Please try again.",
            &error,
        )
    })
}

#[cfg(test)]
mod tests {

    use super::{
        build_action_card, build_confidence_summary, build_entry_exit_zone_overview,
        build_liquidity_confidence, build_manipulation_risk, build_market_snapshot,
        build_orderbook_pressure, build_relic_roi_score, build_supply_confidence,
        apply_action_vetoes, build_time_of_day_liquidity, build_trend_quality_breakdown,
        chance_for_refinement, VETO_RATIONALE_NO_EDGE, VETO_RATIONALE_RISK, VETO_RATIONALE_THIN,
        compute_pressure_ratio, compute_stability, compute_zone_bands, confidence_percent,
        confidence_score, efficiency_score_percent, extract_rank_stat_highlights,
        initialize_market_observatory_schema, insert_statistics_rows_for_domain,
        liquidity_score_percent, normalize_variant_key, persist_snapshot, pressure_label,
        resample_rows, scoped_wfm_coalesce_key, scoped_wfm_orders_coalesce_key,
        stale_arbitrage_scanner_progress, weighted_sell_percentile_price, AnalyticsBucketSizeKey,
        AnalyticsChartPoint, AnalyticsDomainKey, ArbitrageScannerProgress, InternalStatsRow,
        MarketConfidenceSummary, MarketSnapshot, RelicRefinementChanceProfile, WfmDetailedOrder,
        WfmStatisticsRowApi,
    };
    use crate::wfm_scheduler::RequestPriority;
    use rusqlite::Connection;
    fn sample_order(
        order_type: &str,
        platinum: f64,
        quantity: i64,
        username: &str,
    ) -> WfmDetailedOrder {
        WfmDetailedOrder {
            order_id: format!("{order_type}-{platinum}-{username}"),
            order_type: order_type.to_string(),
            platinum,
            quantity,
            per_trade: 1,
            rank: None,
            username: username.to_string(),
            user_slug: Some(username.to_string()),
            status: Some("online".to_string()),
            updated_at: None,
        }
    }

    #[test]
    fn marks_stale_arbitrage_scan_as_error() {
        let stale_progress = ArbitrageScannerProgress {
            scanner_key: "arbitrage".to_string(),
            status: "running".to_string(),
            progress_value: 42.0,
            stage_label: "Scanning".to_string(),
            status_text: "Scanning stalled".to_string(),
            updated_at: super::format_timestamp(super::now_utc() - super::TimeDuration::minutes(3))
                .unwrap(),
            started_at: None,
            last_completed_at: None,
            last_error: None,
            current_set_name: Some("Example Set".to_string()),
            current_component_name: Some("Example Component".to_string()),
            completed_set_count: 1,
            total_set_count: 10,
            completed_component_count: 2,
            total_component_count: 40,
            skipped_entry_count: 0,
            retrying_item_name: Some("Example Component".to_string()),
            retry_attempt: Some(1),
        };

        let normalized = stale_arbitrage_scanner_progress(&stale_progress)
            .expect("stale progress check should succeed")
            .expect("stale running scan should be reset");

        assert_eq!(normalized.status, "error");
        assert_eq!(normalized.stage_label, "Interrupted");
        assert_eq!(
            normalized.last_error.as_deref(),
            Some("Previous background scan became stale.")
        );
        assert_eq!(normalized.current_set_name.as_deref(), Some("Example Set"));
        assert_eq!(
            normalized.current_component_name.as_deref(),
            Some("Example Component")
        );
        assert_eq!(normalized.retrying_item_name, None);
        assert_eq!(normalized.retry_attempt, None);
    }

    #[test]
    fn preserves_scanner_stop_request_during_running_progress_updates() {
        let connection = Connection::open_in_memory().expect("in-memory connection");
        initialize_market_observatory_schema(&connection).expect("schema");

        let running_progress = ArbitrageScannerProgress {
            scanner_key: "arbitrage".to_string(),
            status: "running".to_string(),
            progress_value: 12.0,
            stage_label: "Scanning".to_string(),
            status_text: "Scanning components".to_string(),
            updated_at: super::format_timestamp(super::now_utc()).unwrap(),
            started_at: None,
            last_completed_at: None,
            last_error: None,
            current_set_name: Some("Akgmagnus Prime Set".to_string()),
            current_component_name: Some("Akmagnus Prime Barrel".to_string()),
            completed_set_count: 0,
            total_set_count: 10,
            completed_component_count: 1,
            total_component_count: 40,
            skipped_entry_count: 0,
            retrying_item_name: None,
            retry_attempt: None,
        };

        super::persist_arbitrage_scanner_progress_with_stop_reset(
            &connection,
            &running_progress,
            true,
        )
        .expect("initial progress");
        super::request_arbitrage_scanner_stop(&connection).expect("request stop");

        let updated_progress = ArbitrageScannerProgress {
            progress_value: 18.0,
            status_text: "Scanning next component".to_string(),
            updated_at: super::format_timestamp(super::now_utc()).unwrap(),
            completed_component_count: 2,
            ..running_progress
        };
        super::persist_arbitrage_scanner_progress(&connection, &updated_progress)
            .expect("heartbeat progress");

        assert!(super::arbitrage_scanner_stop_requested(&connection).expect("stop requested"));
    }

    #[test]
    fn scanner_running_claim_admits_a_single_winner() {
        let connection = Connection::open_in_memory().expect("in-memory connection");
        initialize_market_observatory_schema(&connection).expect("schema");

        let progress = ArbitrageScannerProgress {
            scanner_key: super::ARBITRAGE_SCANNER_KEY.to_string(),
            status: "running".to_string(),
            progress_value: 0.0,
            stage_label: "Queued".to_string(),
            status_text: "Arbitrage scan queued.".to_string(),
            updated_at: super::format_timestamp(super::now_utc()).unwrap(),
            started_at: None,
            last_completed_at: None,
            last_error: None,
            current_set_name: None,
            current_component_name: None,
            completed_set_count: 0,
            total_set_count: 0,
            completed_component_count: 0,
            total_component_count: 0,
            skipped_entry_count: 0,
            retrying_item_name: None,
            retry_attempt: None,
        };

        // First start wins the running slot (no row yet).
        assert!(super::try_claim_arbitrage_scanner_running(&connection, &progress).unwrap());
        // A concurrent second start must lose while the scanner is already running.
        assert!(!super::try_claim_arbitrage_scanner_running(&connection, &progress).unwrap());

        // Once the run reaches a terminal status, a fresh start can claim again.
        let finished = ArbitrageScannerProgress {
            status: "success".to_string(),
            ..progress.clone()
        };
        super::persist_arbitrage_scanner_progress(&connection, &finished).unwrap();
        assert!(super::try_claim_arbitrage_scanner_running(&connection, &progress).unwrap());
    }

    fn sample_snapshot(captured_at: &str) -> MarketSnapshot {
        MarketSnapshot {
            captured_at: captured_at.to_string(),
            lowest_sell: Some(58.0),
            median_sell: Some(63.0),
            highest_buy: Some(56.0),
            spread: Some(2.0),
            spread_pct: Some(3.4),
            sell_order_count: 8,
            sell_quantity: 24,
            buy_order_count: 5,
            buy_quantity: 18,
            near_floor_seller_count: 3,
            near_floor_quantity: 8,
            unique_sell_users: 6,
            unique_buy_users: 4,
            pressure_ratio: Some(1.08),
            entry_depth: 18.0,
            exit_depth: 12.0,
            depth_levels: vec![],
        }
    }

    #[test]
    fn normalizes_variant_key_defaults_to_base() {
        assert_eq!(normalize_variant_key(None), "base");
        assert_eq!(normalize_variant_key(Some("  ")), "base");
        assert_eq!(normalize_variant_key(Some("rank:5")), "rank:5");
    }

    #[test]
    fn scopes_coalesce_keys_by_priority() {
        assert_eq!(
            scoped_wfm_coalesce_key("orders", RequestPriority::Instant, "wisp_prime_set"),
            "orders:instant:wisp_prime_set"
        );
        assert_eq!(
            scoped_wfm_coalesce_key("statistics", RequestPriority::Low, "wisp_prime_set"),
            "statistics:low:wisp_prime_set"
        );
        assert_eq!(
            scoped_wfm_orders_coalesce_key(
                RequestPriority::Instant,
                "barrel_diffusion",
                "rank:5",
                "ingame-online",
            ),
            "orders:instant:barrel_diffusion:rank:5:ingame-online"
        );
    }

    #[test]
    fn computes_pressure_ratio_and_labels() {
        let strong_entry = compute_pressure_ratio(100, 40, 20, 10).expect("ratio");
        assert!(strong_entry > 1.1);
        // With enough buy orders the directional reading comes through.
        assert_eq!(pressure_label(Some(strong_entry), 10), "Entry Pressure");
        assert_eq!(pressure_label(Some(0.5), 10), "Exit Pressure");
        // Below the minimum buy-order count the signal is gated to Balanced.
        assert_eq!(pressure_label(Some(strong_entry), 2), "Balanced");
        assert_eq!(pressure_label(Some(0.5), 2), "Balanced");
    }

    #[test]
    fn builds_snapshot_metrics_from_filtered_orders() {
        let snapshot = build_market_snapshot(
            "2026-03-11T00:00:00Z",
            &[
                sample_order("sell", 10.0, 2, "alpha"),
                sample_order("sell", 12.0, 1, "bravo"),
                sample_order("sell", 11.0, 3, "charlie"),
            ],
            &[
                sample_order("buy", 8.0, 2, "delta"),
                sample_order("buy", 9.0, 1, "echo"),
            ],
        );

        assert_eq!(snapshot.lowest_sell, Some(10.0));
        assert_eq!(snapshot.highest_buy, Some(9.0));
        assert_eq!(snapshot.spread, Some(1.0));
        assert_eq!(snapshot.sell_order_count, 3);
        assert_eq!(snapshot.buy_order_count, 2);
    }

    #[test]
    fn resamples_native_rows_into_chart_points() {
        let base_time = super::floor_timestamp(
            super::now_utc() - time::Duration::hours(2),
            AnalyticsBucketSizeKey::ThreeHours,
        );
        let rows = vec![
            InternalStatsRow {
                bucket_at: base_time,
                source_kind: "closed".to_string(),
                volume: 5.0,
                min_price: Some(10.0),
                max_price: Some(14.0),
                open_price: Some(10.0),
                closed_price: Some(12.0),
                avg_price: Some(11.5),
                wa_price: Some(11.8),
                median: Some(12.0),
                moving_avg: Some(11.0),
                donch_top: Some(14.0),
                donch_bot: Some(9.0),
            },
            InternalStatsRow {
                bucket_at: base_time + time::Duration::hours(1),
                source_kind: "closed".to_string(),
                volume: 7.0,
                min_price: Some(11.0),
                max_price: Some(15.0),
                open_price: Some(12.0),
                closed_price: Some(13.0),
                avg_price: Some(12.5),
                wa_price: Some(12.8),
                median: Some(12.0),
                moving_avg: Some(11.5),
                donch_top: Some(15.0),
                donch_bot: Some(9.0),
            },
        ];

        let points = resample_rows(
            &rows,
            &[],
            AnalyticsDomainKey::FortyEightHours,
            AnalyticsBucketSizeKey::ThreeHours,
        );

        assert_eq!(points.len(), 1);
        assert_eq!(points[0].lowest_sell, Some(10.0));
        assert_eq!(points[0].volume, 12.0);
    }

    #[test]
    fn resamples_sparse_rows_into_visible_chart_points() {
        let base_time = super::floor_timestamp(
            super::now_utc() - time::Duration::days(2),
            AnalyticsBucketSizeKey::TwentyFourHours,
        );
        let rows = vec![
            InternalStatsRow {
                bucket_at: base_time,
                source_kind: "closed".to_string(),
                volume: 12.0,
                min_price: None,
                max_price: None,
                open_price: None,
                closed_price: None,
                avg_price: None,
                wa_price: None,
                median: Some(67.0),
                moving_avg: None,
                donch_top: None,
                donch_bot: None,
            },
            InternalStatsRow {
                bucket_at: base_time + time::Duration::hours(6),
                source_kind: "closed".to_string(),
                volume: 18.0,
                min_price: None,
                max_price: None,
                open_price: None,
                closed_price: None,
                avg_price: None,
                wa_price: Some(69.0),
                median: Some(68.0),
                moving_avg: None,
                donch_top: None,
                donch_bot: None,
            },
        ];

        let points = resample_rows(
            &rows,
            &[],
            AnalyticsDomainKey::SevenDays,
            AnalyticsBucketSizeKey::TwentyFourHours,
        );

        assert_eq!(points.len(), 1);
        assert_eq!(points[0].lowest_sell, Some(67.0));
        assert_eq!(points[0].median_sell, Some(67.6));
        assert_eq!(points[0].weighted_avg, Some(68.2));
        assert_eq!(points[0].fair_value_high, Some(69.0));
    }

    #[test]
    fn computes_short_term_slopes_from_hourly_points() {
        let base_time = super::now_utc() - time::Duration::hours(6);
        let points = (0..7)
            .map(|index| AnalyticsChartPoint {
                bucket_at: super::format_timestamp(base_time + time::Duration::hours(index as i64))
                    .expect("timestamp"),
                open_price: Some(60.0 + index as f64),
                closed_price: Some(60.5 + index as f64),
                low_price: Some(60.0 + index as f64),
                high_price: Some(61.8 + index as f64),
                lowest_sell: Some(60.0 + index as f64),
                median_sell: Some(61.0 + index as f64),
                moving_avg: Some(60.5 + index as f64),
                weighted_avg: Some(60.8 + index as f64),
                average_price: Some(60.6 + index as f64),
                highest_buy: Some(58.0 + index as f64),
                fair_value_low: Some(59.0),
                fair_value_high: Some(66.0),
                entry_zone: Some(61.0),
                exit_zone: Some(65.0),
                volume: 10.0,
            })
            .collect::<Vec<_>>();

        let breakdown = build_trend_quality_breakdown(&points);
        let lowest_sell = breakdown.tabs.get("lowestSell").expect("lowest sell tab");

        assert!(lowest_sell.slope_1h.unwrap_or_default() > 0.0);
        assert!(lowest_sell.slope_3h.unwrap_or_default() > 0.0);
        assert!(lowest_sell.slope_6h.unwrap_or_default() > 0.0);
    }

    #[test]
    fn merge_snapshot_chart_points_preserves_closed_fields_and_refreshes_live_fields() {
        let stats_points = vec![AnalyticsChartPoint {
            bucket_at: "2026-03-11T00:00:00Z".to_string(),
            open_price: Some(20.0),
            closed_price: Some(21.0),
            low_price: Some(20.0),
            high_price: Some(28.0),
            lowest_sell: Some(20.0),
            median_sell: Some(28.0),
            moving_avg: Some(22.0),
            weighted_avg: Some(23.0),
            average_price: Some(24.0),
            highest_buy: Some(18.0),
            fair_value_low: Some(19.0),
            fair_value_high: Some(25.0),
            entry_zone: Some(20.0),
            exit_zone: Some(24.0),
            volume: 10.0,
        }];
        // Live snapshot points only carry the live floor and highest-buy; closed-trade
        // fields are None (mirrors load_snapshot_chart_points).
        let snapshot_points = vec![AnalyticsChartPoint {
            bucket_at: "2026-03-11T00:00:00Z".to_string(),
            open_price: None,
            closed_price: None,
            low_price: None,
            high_price: None,
            lowest_sell: Some(20.0),
            median_sell: None,
            moving_avg: None,
            weighted_avg: None,
            average_price: None,
            highest_buy: Some(19.0),
            fair_value_low: None,
            fair_value_high: None,
            entry_zone: None,
            exit_zone: None,
            volume: 0.0,
        }];

        let merged = super::merge_snapshot_chart_points(stats_points, snapshot_points);

        assert_eq!(merged.len(), 1);
        // Closed-trade fields stay sourced from the closed statistics line.
        assert_eq!(merged[0].open_price, Some(20.0));
        assert_eq!(merged[0].closed_price, Some(21.0));
        assert_eq!(merged[0].low_price, Some(20.0));
        assert_eq!(merged[0].high_price, Some(28.0));
        assert_eq!(merged[0].median_sell, Some(28.0));
        assert_eq!(merged[0].average_price, Some(24.0));
        // Live fields refreshed from the snapshot.
        assert_eq!(merged[0].lowest_sell, Some(20.0));
        assert_eq!(merged[0].highest_buy, Some(19.0));
        assert_eq!(merged[0].fair_value_high, Some(25.0));
    }

    #[test]
    fn filter_variant_statistics_rows_treats_rank_zero_as_base_market() {
        let rows = vec![
            WfmStatisticsRowApi {
                datetime: "2026-03-11T00:00:00Z".to_string(),
                volume: Some(1.0),
                min_price: Some(10.0),
                max_price: Some(12.0),
                open_price: Some(10.0),
                closed_price: Some(11.0),
                avg_price: Some(11.0),
                wa_price: Some(11.0),
                median: Some(11.0),
                moving_avg: Some(11.0),
                donch_top: None,
                donch_bot: None,
                order_type: Some("sell".to_string()),
                mod_rank: Some(0),
            },
            WfmStatisticsRowApi {
                datetime: "2026-03-11T01:00:00Z".to_string(),
                volume: Some(1.0),
                min_price: Some(20.0),
                max_price: Some(22.0),
                open_price: Some(20.0),
                closed_price: Some(21.0),
                avg_price: Some(21.0),
                wa_price: Some(21.0),
                median: Some(21.0),
                moving_avg: Some(21.0),
                donch_top: None,
                donch_bot: None,
                order_type: Some("sell".to_string()),
                mod_rank: Some(2),
            },
        ];

        let filtered_base = super::filter_variant_statistics_rows(rows.clone(), "base");
        let filtered_rank_two = super::filter_variant_statistics_rows(rows, "rank:2");

        assert_eq!(filtered_base.len(), 1);
        assert_eq!(filtered_base[0].mod_rank, Some(0));
        assert_eq!(filtered_rank_two.len(), 1);
        assert_eq!(filtered_rank_two[0].mod_rank, Some(2));
    }

    #[test]
    fn builds_analytics_panels_without_panicking() {
        let snapshot = MarketSnapshot {
            captured_at: "2026-03-11T00:00:00Z".to_string(),
            lowest_sell: Some(10.0),
            median_sell: Some(12.0),
            highest_buy: Some(9.0),
            spread: Some(1.0),
            spread_pct: Some(10.0),
            sell_order_count: 3,
            sell_quantity: 6,
            buy_order_count: 2,
            buy_quantity: 4,
            near_floor_seller_count: 2,
            near_floor_quantity: 3,
            unique_sell_users: 3,
            unique_buy_users: 2,
            pressure_ratio: Some(1.2),
            entry_depth: 9.0,
            exit_depth: 5.0,
            depth_levels: vec![],
        };
        let points = vec![
            AnalyticsChartPoint {
                bucket_at: "2026-03-10T21:00:00Z".to_string(),
                open_price: Some(11.2),
                closed_price: Some(11.0),
                low_price: Some(11.0),
                high_price: Some(12.1),
                lowest_sell: Some(11.0),
                median_sell: Some(12.0),
                moving_avg: Some(11.5),
                weighted_avg: Some(11.7),
                average_price: Some(11.6),
                highest_buy: Some(10.0),
                fair_value_low: Some(11.2),
                fair_value_high: Some(12.5),
                entry_zone: Some(11.0),
                exit_zone: Some(12.0),
                volume: 8.0,
            },
            AnalyticsChartPoint {
                bucket_at: "2026-03-11T00:00:00Z".to_string(),
                open_price: Some(10.8),
                closed_price: Some(10.0),
                low_price: Some(10.0),
                high_price: Some(12.0),
                lowest_sell: Some(10.0),
                median_sell: Some(12.0),
                moving_avg: Some(11.4),
                weighted_avg: Some(11.6),
                average_price: Some(11.5),
                highest_buy: Some(9.0),
                fair_value_low: Some(11.1),
                fair_value_high: Some(12.6),
                entry_zone: Some(11.0),
                exit_zone: Some(12.0),
                volume: 10.0,
            },
        ];

        let zone = build_entry_exit_zone_overview(Some(&snapshot), &points, None);
        let pressure = build_orderbook_pressure(Some(&snapshot));
        let trend = build_trend_quality_breakdown(&points);
        let action = build_action_card(
            &zone,
            &pressure,
            &trend,
            &build_confidence_summary("high", Vec::new()),
            &build_confidence_summary("high", Vec::new()),
            Some(&snapshot),
            "Low",
            80.0,
        );

        // The exact pressure label depends on tunable thresholds; this test only
        // guarantees the panels build and produce valid, non-empty labels.
        assert!(!pressure.pressure_label.is_empty());
        assert!(!action.suggested_action.is_empty());
        assert!(!zone.zone_quality.is_empty());

        // The vetoes reach the finished card: action, tone and reason agree (rule version 2).
        let vetoed = build_action_card(
            &zone,
            &pressure,
            &trend,
            &build_confidence_summary("high", Vec::new()),
            &build_confidence_summary("high", Vec::new()),
            Some(&snapshot),
            "High",
            80.0,
        );
        assert_eq!(vetoed.suggested_action, "Caution");
        assert_eq!(vetoed.tone, "red");
        assert!(vetoed.rationale.starts_with(VETO_RATIONALE_RISK));
    }

    #[test]
    fn backtest_counts_only_the_current_rule_version() {
        let connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");
        let now = super::format_timestamp(super::now_utc()).expect("timestamp");
        for version in [1_i64, super::ACTION_RULE_VERSION] {
            connection
                .execute(
                    "INSERT INTO recommendation_outcomes (
                       item_key, slug, variant_key, seller_mode, recommended_at, suggested_action,
                       entry_triggered, exit_triggered, realized_return, days_held,
                       outcome_graded_at, rule_version
                     ) VALUES ('k', 's', 'base', 'ingame', ?1, 'Buy', 1, 1, 0.1, 2.0, ?1, ?2)",
                    rusqlite::params![now, version],
                )
                .expect("insert outcome");
        }
        let summary = super::build_backtest_summary_inner(&connection).expect("summary");
        assert_eq!(summary.total_graded, 1, "old-rule rows must not count");
        let buy = summary
            .buy_trade_stats
            .iter()
            .find(|stats| stats.label == "Buy")
            .expect("buy bucket");
        assert_eq!(buy.trade_count, 1);
    }

    #[test]
    fn sold_48h_is_the_whole_window_and_unknown_when_stale() {
        let now = super::parse_timestamp("2026-12-12T12:00:00Z").unwrap();
        let row = |at: &str, volume: f64| InternalStatsRow {
            bucket_at: super::parse_timestamp(at).unwrap(),
            source_kind: "closed".to_string(),
            volume,
            min_price: None,
            max_price: None,
            open_price: None,
            closed_price: None,
            avg_price: None,
            wa_price: None,
            median: None,
            moving_avg: None,
            donch_top: None,
            donch_bot: None,
        };
        // Fetched 10 hours ago: the window's oldest hour is 58 hours old and still counts.
        let rows = vec![row("2026-12-10T02:00:00Z", 3.0), row("2026-12-12T01:00:00Z", 4.0)];
        let fetched = super::parse_timestamp("2026-12-12T02:00:00Z");
        assert_eq!(super::sold_48h_from_window(&rows, fetched, now), Some(7.0));
        // A window fetched more than a day ago is unknown, not 0.
        let stale = super::parse_timestamp("2026-12-10T12:00:00Z");
        assert_eq!(super::sold_48h_from_window(&rows, stale, now), None);
        assert_eq!(super::sold_48h_from_window(&[], fetched, now), None);
        assert_eq!(super::sold_48h_from_window(&rows, None, now), None);
    }

    fn stats_row(at: &str, volume: f64, median: Option<f64>) -> InternalStatsRow {
        InternalStatsRow {
            bucket_at: super::parse_timestamp(at).unwrap(),
            source_kind: "closed".to_string(),
            volume,
            min_price: None,
            max_price: None,
            open_price: None,
            closed_price: None,
            avg_price: None,
            wa_price: None,
            median,
            moving_avg: None,
            donch_top: None,
            donch_bot: None,
        }
    }

    #[test]
    fn warmup_buckets_end_where_the_range_begins() {
        // 60 daily rows ending today: a 30-day chart has ~30 older days to warm up from.
        let today = super::floor_timestamp(super::now_utc(), AnalyticsBucketSizeKey::TwentyFourHours);
        let rows: Vec<InternalStatsRow> = (0..60)
            .map(|day| {
                let at = (today - time::Duration::days(day))
                    .format(&time::format_description::well_known::Rfc3339)
                    .unwrap();
                stats_row(&at, 2.0, Some(50.0))
            })
            .collect();
        let visible = super::resample_rows(
            &rows,
            &[],
            super::AnalyticsDomainKey::ThirtyDays,
            AnalyticsBucketSizeKey::TwentyFourHours,
        );
        let warmup = super::resample_warmup_rows(
            &rows,
            &[],
            super::AnalyticsDomainKey::ThirtyDays,
            AnalyticsBucketSizeKey::TwentyFourHours,
        );
        assert!(!warmup.is_empty() && warmup.len() <= super::INDICATOR_WARMUP_BUCKETS as usize);
        let first_visible = visible.first().unwrap().bucket_at.clone();
        assert!(
            warmup.iter().all(|point| point.bucket_at < first_visible),
            "no warm-up bucket is also a visible one"
        );
        // 48h statistics hold nothing older than the range: no warm-up, never invented.
        let hourly: Vec<InternalStatsRow> = (0..48)
            .map(|hour| {
                let at = (super::now_utc() - time::Duration::hours(hour))
                    .format(&time::format_description::well_known::Rfc3339)
                    .unwrap();
                stats_row(&at, 1.0, Some(50.0))
            })
            .collect();
        assert!(super::resample_warmup_rows(
            &hourly,
            &[],
            super::AnalyticsDomainKey::FortyEightHours,
            AnalyticsBucketSizeKey::OneHour,
        )
        .is_empty());
    }

    #[test]
    fn price_range_takes_one_price_per_day() {
        let now = super::parse_timestamp("2026-12-12T12:00:00Z").unwrap();
        let mut rows: Vec<InternalStatsRow> = (1..=10)
            .map(|day| stats_row(&format!("2026-12-{day:02}T00:00:00Z"), 5.0, Some(50.0 + day as f64)))
            .collect();
        // 24 hourly rows on the 12th, all at 90: still one day, not 24.
        for hour in 0..12 {
            rows.push(stats_row(&format!("2026-12-12T{hour:02}:00:00Z"), 1.0, Some(90.0)));
        }
        // Outside the window, and a day with no trades: both ignored.
        rows.push(stats_row("2026-10-01T00:00:00Z", 5.0, Some(1.0)));
        rows.push(stats_row("2026-12-11T00:00:00Z", 0.0, Some(500.0)));
        let range = super::build_price_range_30d(&rows, Some(55.0), now);
        assert_eq!(range.days, 11);
        assert_eq!(range.low, Some(51.0));
        assert_eq!(range.high, Some(90.0));
        assert_eq!(range.median, Some(56.0));
        // Days above 55: 56..60 and 90 = 6, one tie (55) counts half: 6.5 / 11.
        assert_eq!(range.cheaper_than_pct, Some(59.0));
    }

    #[test]
    fn price_range_needs_five_days_and_a_price() {
        let now = super::parse_timestamp("2026-12-12T12:00:00Z").unwrap();
        let rows: Vec<InternalStatsRow> = (1..=3)
            .map(|day| stats_row(&format!("2026-12-{day:02}T00:00:00Z"), 5.0, Some(60.0)))
            .collect();
        let range = super::build_price_range_30d(&rows, Some(60.0), now);
        assert_eq!((range.days, range.low, range.cheaper_than_pct), (3, None, None));
        let rows: Vec<InternalStatsRow> = (1..=6)
            .map(|day| stats_row(&format!("2026-12-{day:02}T00:00:00Z"), 5.0, Some(60.0)))
            .collect();
        assert_eq!(super::build_price_range_30d(&rows, None, now).cheaper_than_pct, None);
    }

    #[test]
    fn market_age_prefers_the_release_date() {
        let now = super::parse_timestamp("2026-12-12T12:00:00Z").unwrap();
        let rows = vec![stats_row("2026-12-05T00:00:00Z", 2.0, Some(60.0))];
        let fresh = super::build_market_age(&rows, Some("2026-12-01"), now);
        assert_eq!((fresh.age_days, fresh.is_new), (Some(11), true));
        // An old release is never new, however recent its first trade in the window.
        let old = super::build_market_age(&rows, Some("2019-03-04"), now);
        assert!(!old.is_new);
    }

    #[test]
    fn market_age_without_release_needs_a_launch() {
        let now = super::parse_timestamp("2026-12-12T12:00:00Z").unwrap();
        let launch: Vec<InternalStatsRow> = (2..=11)
            .map(|day| stats_row(&format!("2026-12-{day:02}T00:00:00Z"), 40.0, Some(300.0 - day as f64 * 20.0)))
            .collect();
        let age = super::build_market_age(&launch, None, now);
        assert_eq!((age.age_days, age.is_new), (Some(10), true));
        // A thin old item whose first trade in the window is recent: a few trades, not new.
        let thin = vec![stats_row("2026-12-05T00:00:00Z", 2.0, Some(20.0))];
        assert!(!super::build_market_age(&thin, None, now).is_new);
        // Trades from the window's start: age unknown, not new.
        let mut old = launch.clone();
        old.push(stats_row("2026-09-14T00:00:00Z", 3.0, Some(40.0)));
        let age = super::build_market_age(&old, None, now);
        assert_eq!((age.age_days, age.is_new), (None, false));
        assert!(!super::build_market_age(&[], None, now).is_new);
    }

    #[test]
    fn high_manipulation_risk_overrides_any_action() {
        for action in ["Buy", "Hold", "Wait", "Caution"] {
            assert_eq!(
                apply_action_vetoes(action, "High", Some(10.0), 90.0),
                ("Caution", Some(VETO_RATIONALE_RISK))
            );
        }
    }

    #[test]
    fn no_edge_at_the_current_floor_means_wait() {
        assert_eq!(
            apply_action_vetoes("Buy", "Low", Some(0.0), 90.0),
            ("Wait", Some(VETO_RATIONALE_NO_EDGE))
        );
        assert_eq!(
            apply_action_vetoes("Hold", "Moderate", Some(-3.0), 90.0),
            ("Wait", Some(VETO_RATIONALE_NO_EDGE))
        );
        // Unknown edge is not a veto: the zone check already ran on the data that exists.
        assert_eq!(apply_action_vetoes("Buy", "Low", None, 90.0), ("Buy", None));
    }

    #[test]
    fn thin_liquidity_caps_the_verdict() {
        assert_eq!(
            apply_action_vetoes("Buy", "Low", Some(5.0), 30.0),
            ("Wait", Some(VETO_RATIONALE_THIN))
        );
        assert_eq!(
            apply_action_vetoes("Buy", "Low", Some(5.0), 50.0),
            ("Hold", Some(VETO_RATIONALE_THIN))
        );
        assert_eq!(apply_action_vetoes("Hold", "Low", Some(5.0), 50.0), ("Hold", None));
        assert_eq!(apply_action_vetoes("Buy", "Low", Some(5.0), 60.0), ("Buy", None));
    }

    #[test]
    fn vetoes_never_raise_a_weak_verdict() {
        assert_eq!(apply_action_vetoes("Wait", "Low", Some(-5.0), 10.0), ("Wait", None));
        assert_eq!(apply_action_vetoes("Caution", "Moderate", Some(-5.0), 10.0), ("Caution", None));
    }

    #[test]
    fn computes_integer_zone_bands_inside_the_historical_range() {
        let zone =
            compute_zone_bands(Some(55.0), Some(70.0), Some(58.0), Some(63.0)).expect("zone bands");

        assert_eq!(zone.entry_low, 55.0);
        assert_eq!(zone.entry_high, 58.0);
        assert_eq!(zone.exit_low, 67.0);
        assert_eq!(zone.exit_high, 70.0);
        assert_eq!(zone.entry_target, 57.0);
        assert_eq!(zone.exit_target, 69.0);
    }

    #[test]
    fn keeps_entry_zone_from_climbing_too_high_when_market_bias_rises() {
        let zone =
            compute_zone_bands(Some(55.0), Some(70.0), Some(60.0), Some(66.0)).expect("zone bands");

        assert_eq!(zone.entry_low, 57.0);
        assert_eq!(zone.entry_high, 60.0);
        assert_eq!(zone.exit_low, 67.0);
        assert_eq!(zone.exit_high, 70.0);
    }

    #[test]
    fn downgrades_zone_quality_when_history_is_sparse() {
        let snapshot = sample_snapshot("2026-03-11T00:00:00Z");
        let points = vec![AnalyticsChartPoint {
            bucket_at: "2026-03-11T00:00:00Z".to_string(),
            open_price: Some(58.0),
            closed_price: Some(59.0),
            low_price: Some(58.0),
            high_price: Some(63.0),
            lowest_sell: Some(58.0),
            median_sell: Some(60.0),
            moving_avg: Some(59.0),
            weighted_avg: Some(60.0),
            average_price: Some(59.5),
            highest_buy: Some(56.0),
            fair_value_low: Some(57.0),
            fair_value_high: Some(61.0),
            entry_zone: Some(58.0),
            exit_zone: Some(60.0),
            volume: 6.0,
        }];

        let zone = build_entry_exit_zone_overview(Some(&snapshot), &points, None);

        assert_eq!(zone.zone_quality, "Watch");
        assert_eq!(zone.confidence_summary.level, "low");
    }

    #[test]
    fn downgrades_trend_confidence_when_hourly_history_is_sparse() {
        let points = vec![
            AnalyticsChartPoint {
                bucket_at: "2026-03-11T00:00:00Z".to_string(),
                open_price: Some(60.0),
                closed_price: Some(60.0),
                low_price: Some(60.0),
                high_price: Some(61.0),
                lowest_sell: Some(60.0),
                median_sell: Some(61.0),
                moving_avg: Some(60.5),
                weighted_avg: Some(60.7),
                average_price: Some(60.6),
                highest_buy: Some(58.0),
                fair_value_low: Some(59.0),
                fair_value_high: Some(62.0),
                entry_zone: Some(59.0),
                exit_zone: Some(61.0),
                volume: 4.0,
            },
            AnalyticsChartPoint {
                bucket_at: "2026-03-11T01:00:00Z".to_string(),
                open_price: Some(60.0),
                closed_price: Some(60.1),
                low_price: Some(60.0),
                high_price: Some(61.1),
                lowest_sell: Some(60.0),
                median_sell: Some(61.0),
                moving_avg: Some(60.5),
                weighted_avg: Some(60.7),
                average_price: Some(60.6),
                highest_buy: Some(58.0),
                fair_value_low: Some(59.0),
                fair_value_high: Some(62.0),
                entry_zone: Some(59.0),
                exit_zone: Some(61.0),
                volume: 4.0,
            },
        ];

        let breakdown = build_trend_quality_breakdown(&points);

        assert_eq!(breakdown.confidence_summary.level, "low");
    }

    #[test]
    fn liquidity_confidence_respects_tape_depth() {
        let base_time = super::now_utc() - time::Duration::hours(7);
        let snapshot = sample_snapshot(
            &super::format_timestamp(base_time + time::Duration::hours(7)).expect("timestamp"),
        );
        let sparse_confidence = build_liquidity_confidence(&snapshot, &[snapshot.clone()]);
        let dense_history = vec![
            sample_snapshot(&super::format_timestamp(base_time).expect("timestamp")),
            sample_snapshot(
                &super::format_timestamp(base_time + time::Duration::hours(1)).expect("timestamp"),
            ),
            sample_snapshot(
                &super::format_timestamp(base_time + time::Duration::hours(2)).expect("timestamp"),
            ),
            sample_snapshot(
                &super::format_timestamp(base_time + time::Duration::hours(3)).expect("timestamp"),
            ),
            sample_snapshot(
                &super::format_timestamp(base_time + time::Duration::hours(4)).expect("timestamp"),
            ),
            sample_snapshot(
                &super::format_timestamp(base_time + time::Duration::hours(5)).expect("timestamp"),
            ),
            sample_snapshot(
                &super::format_timestamp(base_time + time::Duration::hours(6)).expect("timestamp"),
            ),
            sample_snapshot(
                &super::format_timestamp(base_time + time::Duration::hours(7)).expect("timestamp"),
            ),
        ];
        let dense_confidence = build_liquidity_confidence(&snapshot, &dense_history);

        assert_eq!(sparse_confidence.level, "low");
        assert_eq!(dense_confidence.level, "high");
    }

    #[test]
    fn time_of_day_liquidity_builds_weekday_grid_with_normalized_heat_scores() {
        let connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");
        // Two days ago: inside both the 30-day snapshot window and the 28-day hourly history.
        let day = (super::now_utc() - super::TimeDuration::days(2)).date();
        let at = |time: &str| format!("{day}T{time}Z");

        let item_key = "42";
        let variant_key = "base";
        let seller_mode = "ingame";
        let slug = "test_item";
        let first_snapshot = sample_snapshot(&at("00:15:00"));
        let second_snapshot = sample_snapshot(&at("12:30:00"));

        persist_snapshot(
            &connection,
            item_key,
            slug,
            variant_key,
            seller_mode,
            &first_snapshot,
        )
        .expect("persist first snapshot");
        persist_snapshot(
            &connection,
            item_key,
            slug,
            variant_key,
            seller_mode,
            &second_snapshot,
        )
        .expect("persist second snapshot");

        let stat_rows = vec![
            InternalStatsRow {
                bucket_at: super::parse_timestamp(&at("00:00:00")).expect("timestamp"),
                source_kind: "closed".to_string(),
                volume: 18.0,
                min_price: Some(10.0),
                max_price: Some(12.0),
                open_price: Some(10.0),
                closed_price: Some(11.0),
                avg_price: Some(11.0),
                wa_price: Some(11.0),
                median: Some(11.0),
                moving_avg: Some(11.0),
                donch_top: Some(12.0),
                donch_bot: Some(10.0),
            },
            InternalStatsRow {
                bucket_at: super::parse_timestamp(&at("12:00:00")).expect("timestamp"),
                source_kind: "closed".to_string(),
                volume: 36.0,
                min_price: Some(10.0),
                max_price: Some(12.0),
                open_price: Some(10.0),
                closed_price: Some(11.0),
                avg_price: Some(11.0),
                wa_price: Some(11.0),
                median: Some(11.0),
                moving_avg: Some(11.0),
                donch_top: Some(12.0),
                donch_bot: Some(10.0),
            },
        ];

        insert_statistics_rows_for_domain(
            &connection,
            item_key,
            slug,
            variant_key,
            "48hours",
            &stat_rows,
            &at("13:00:00"),
        )
        .expect("insert 48h stats");

        let summary = build_time_of_day_liquidity(&connection, item_key, variant_key, seller_mode)
            .expect("time of day summary");

        // 7 weekdays × 12 two-hour blocks.
        assert_eq!(summary.buckets.len(), 84);
        assert!(summary
            .buckets
            .iter()
            .all(|bucket| (0.0..=1.0).contains(&bucket.heat_score)));

        // Both snapshots are on the same weekday: 00:15 → block 0, 12:30 → block 6.
        let weekday = super::parse_timestamp(&at("00:15:00"))
            .expect("timestamp")
            .weekday()
            .number_days_from_monday() as i64;
        let early = summary
            .buckets
            .iter()
            .find(|bucket| bucket.weekday == weekday && bucket.bucket_index == 0)
            .expect("early block");
        let midday = summary
            .buckets
            .iter()
            .find(|bucket| bucket.weekday == weekday && bucket.bucket_index == 6)
            .expect("midday block");
        assert_eq!(early.sample_count, 1);
        assert_eq!(midday.sample_count, 1);
        assert!(midday.avg_hourly_volume > early.avg_hourly_volume);
        assert!(midday.heat_score >= early.heat_score);

        // The per-hour cells carry the same evidence, unscored, for local-time display.
        assert_eq!(summary.hour_of_week.len(), 168);
        let noon = summary
            .hour_of_week
            .iter()
            .find(|cell| cell.weekday == weekday && cell.hour == 12)
            .expect("noon cell");
        assert_eq!(noon.volume_samples, 1);
        assert_eq!(noon.avg_hourly_volume, 36.0);
        assert_eq!(noon.liquidity_samples, 1);
    }

    #[test]
    fn manipulation_risk_degrades_when_tape_is_sparse() {
        let snapshot = sample_snapshot("2026-03-11T00:00:00Z");
        let sparse_recent = vec![
            sample_snapshot("2026-03-10T23:00:00Z"),
            sample_snapshot("2026-03-11T00:00:00Z"),
        ];

        let risk = build_manipulation_risk(&snapshot, &sparse_recent);

        assert_eq!(risk.confidence_summary.level, "low");
        assert!(
            risk.signals
                .iter()
                .find(|signal| signal.key == "liquidity_withdrawal")
                .map(|signal| signal.active)
                .unwrap_or(false)
                == false
        );
    }

    #[test]
    fn persistent_thin_market_escalates_manipulation_risk() {
        let mut snapshot = sample_snapshot("2026-03-11T06:00:00Z");
        snapshot.sell_order_count = 3;
        snapshot.unique_sell_users = 2;
        snapshot.buy_order_count = 1;

        let recent = (0..6)
            .map(|hour| {
                let mut entry = sample_snapshot(
                    &super::format_timestamp(
                        super::parse_timestamp("2026-03-11T00:00:00Z").unwrap()
                            + time::Duration::hours(hour),
                    )
                    .unwrap(),
                );
                entry.sell_order_count = 3;
                entry.unique_sell_users = 2;
                entry.buy_order_count = 1;
                entry
            })
            .collect::<Vec<_>>();

        let risk = build_manipulation_risk(&snapshot, &recent);

        assert_eq!(risk.risk_level, "High");
        assert_eq!(risk.efficiency_penalty_pct, 45);
    }

    #[test]
    fn supply_confidence_stays_variant_agnostic_for_drop_sources() {
        let low_confidence = build_supply_confidence("drop-sources", &[], &[]);
        let high_confidence = build_supply_confidence(
            "drop-sources",
            &[],
            &[super::DropSourceEntry {
                location: "Void Capture".to_string(),
                chance: Some(0.02),
                rarity: Some("Rare".to_string()),
                source_type: Some("Mission Reward".to_string()),
            }],
        );

        assert_eq!(low_confidence.level, "low");
        assert_eq!(high_confidence.level, "high");
    }

    #[test]
    fn extracts_rank_stat_highlights_from_raw_json() {
        let raw_json = r#"{
          "levelStats": [
            { "stats": ["Increase Critical Chance by 5%."] },
            { "stats": ["Increase Critical Chance by 75%."] }
          ]
        }"#;

        let (label, highlights) = extract_rank_stat_highlights(raw_json).expect("highlights");

        assert_eq!(label.as_deref(), Some("Rank 0 -> Rank 1"));
        assert_eq!(highlights, vec!["Increase Critical Chance by 5 -> 75%."]);
    }

    #[test]
    fn dedupes_duplicate_statistics_rows_within_domain_insert() {
        let connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");
        let bucket_at = super::floor_timestamp(
            super::now_utc() - time::Duration::hours(1),
            AnalyticsBucketSizeKey::OneHour,
        );
        let duplicate_rows = vec![
            InternalStatsRow {
                bucket_at,
                source_kind: "closed".to_string(),
                volume: 5.0,
                min_price: Some(10.0),
                max_price: Some(14.0),
                open_price: Some(10.0),
                closed_price: Some(12.0),
                avg_price: Some(11.0),
                wa_price: Some(11.1),
                median: Some(11.5),
                moving_avg: Some(11.2),
                donch_top: Some(14.0),
                donch_bot: Some(9.0),
            },
            InternalStatsRow {
                bucket_at,
                source_kind: "closed".to_string(),
                volume: 7.0,
                min_price: Some(11.0),
                max_price: Some(15.0),
                open_price: Some(11.0),
                closed_price: Some(13.0),
                avg_price: Some(12.0),
                wa_price: Some(12.1),
                median: Some(12.5),
                moving_avg: Some(12.2),
                donch_top: Some(15.0),
                donch_bot: Some(9.0),
            },
        ];

        insert_statistics_rows_for_domain(
            &connection,
            "1",
            "test_item",
            "base",
            "48hours",
            &duplicate_rows,
            "2026-03-11T00:00:00Z",
        )
        .expect("insert deduped rows");

        let row_count: i64 = connection
            .query_row(
                "SELECT COUNT(*)
                 FROM statistics_cache
                 WHERE item_key = '1'
                   AND variant_key = 'base'
                   AND domain_key = '48hours'",
                [],
                |row| row.get(0),
            )
            .expect("count row");

        assert_eq!(row_count, 1);
    }

    fn alecaframe_item(
        slug: &str,
        count: i64,
        category: crate::alecaframe::ItemCategory,
    ) -> crate::alecaframe::AlecaframeItem {
        crate::alecaframe::AlecaframeItem {
            unique_name: format!("/Lotus/Types/Recipes/{slug}"),
            name: slug.replace('_', " "),
            slug: slug.to_string(),
            item_key: format!("key-{slug}"),
            count,
            rank: None,
            max_rank: None,
            refinement: None,
            image_path: None,
            bucket: "MiscItems".to_string(),
            category,
        }
    }

    fn inventory_of(items: Vec<crate::alecaframe::AlecaframeItem>) -> crate::alecaframe::AlecaframeInventory {
        crate::alecaframe::AlecaframeInventory {
            account: crate::alecaframe::AlecaframeAccount {
                platinum: 0,
                credits: 0,
                fusion_points: 0,
                prime_tokens: 0,
                mastery_rank: 0,
                trades_remaining: 0,
            },
            last_inventory_sync: None,
            items,
            untradable_count: 0,
            pending_trade_count: 0,
            revision: String::new(),
        }
    }

    /// AlecaFrame reports stacks, not items — one slug can appear twice (two buckets, or two
    /// `uniqueName`s resolving to one WFM entry). `replace_set_completion_owned_items` rejects
    /// a batch containing a duplicate slug, so passing these through raw failed the *entire*
    /// sync, and every caller swallowed the error. That is why the planner kept showing the
    /// old manual import while the Inventory tab looked correct.
    #[test]
    fn duplicate_slugs_are_summed_rather_than_failing_the_whole_sync() {
        let inventory = inventory_of(vec![
            alecaframe_item("grendel_prime_systems", 2, crate::alecaframe::ItemCategory::Blueprint),
            alecaframe_item("grendel_prime_systems", 3, crate::alecaframe::ItemCategory::Blueprint),
        ]);

        let rows = super::owned_set_component_rows_from_inventory(&inventory);

        assert_eq!(rows.len(), 1, "one slug must produce one row");
        assert_eq!(rows[0].quantity, 5, "owned quantity is the sum of every stack");

        // The real proof: the replace now accepts it instead of erroring.
        let mut connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");
        let owned = super::replace_set_completion_owned_items(&mut connection, &rows, None)
            .expect("replace must not reject AlecaFrame's own inventory");
        assert_eq!(owned.len(), 1);
        assert_eq!(owned[0].quantity, 5);
    }

    /// A single zero-count stack used to reject the whole batch, taking every other part with
    /// it. Only prime parts belong here at all.
    #[test]
    fn empty_stacks_and_non_components_are_dropped_not_fatal() {
        let inventory = inventory_of(vec![
            alecaframe_item("grendel_prime_systems", 0, crate::alecaframe::ItemCategory::Blueprint),
            alecaframe_item("wisp_prime_chassis", 4, crate::alecaframe::ItemCategory::Blueprint),
            alecaframe_item("primed_flow", 1, crate::alecaframe::ItemCategory::Mod),
            alecaframe_item("lith_c11", 9, crate::alecaframe::ItemCategory::Relic),
        ]);

        let rows = super::owned_set_component_rows_from_inventory(&inventory);

        assert_eq!(rows.len(), 1, "only the positive-count prime part survives");
        assert_eq!(rows[0].slug, "wisp_prime_chassis");
        assert_eq!(rows[0].quantity, 4);
    }

    /// The cutoff a baseline replace stores decides which trades are considered already
    /// baked into it. AlecaFrame snapshots describe an instant that can be far in the past
    /// (it only writes at session boundaries), so stamping one with `now()` would mark trades
    /// made *after* the snapshot as already-counted and silently drop them.
    #[test]
    fn alecaframe_baseline_is_stamped_as_of_the_snapshot_not_now() {
        let mut connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");

        let snapshot_taken_at = super::now_utc() - super::TimeDuration::minutes(45);
        let rows = vec![super::SetCompletionScreenshotImportRow {
            item_key: Some("42".to_string()),
            slug: "wisp_prime_chassis".to_string(),
            name: "Wisp Prime Chassis".to_string(),
            image_path: None,
            quantity: 2,
        }];

        super::replace_set_completion_owned_items(&mut connection, &rows, Some(snapshot_taken_at))
            .expect("replace owned items");

        let cutoff = super::load_screenshot_import_cutoff(&connection)
            .expect("cutoff")
            .and_then(|value| crate::trades::parse_timestamp(&value))
            .expect("cutoff parses");

        // Within a second of the snapshot, and unambiguously not "now".
        assert!((cutoff - snapshot_taken_at).whole_seconds().abs() <= 1);
        assert!((super::now_utc() - cutoff).whole_minutes() >= 44);
    }

    /// A screenshot describes the inventory the user is looking at, so its cutoff is now.
    #[test]
    fn screenshot_baseline_is_stamped_now() {
        let mut connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");

        let rows = vec![super::SetCompletionScreenshotImportRow {
            item_key: Some("42".to_string()),
            slug: "wisp_prime_chassis".to_string(),
            name: "Wisp Prime Chassis".to_string(),
            image_path: None,
            quantity: 2,
        }];

        super::replace_set_completion_owned_items(&mut connection, &rows, None)
            .expect("replace owned items");

        let cutoff = super::load_screenshot_import_cutoff(&connection)
            .expect("cutoff")
            .and_then(|value| crate::trades::parse_timestamp(&value))
            .expect("cutoff parses");

        assert!((super::now_utc() - cutoff).whole_seconds().abs() <= 5);
    }

    #[test]
    fn owned_set_components_upsert_and_remove_cleanly() {
        let connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");

        let items = super::upsert_set_completion_owned_item(
            &connection,
            Some("42".to_string()),
            "wisp_prime_chassis",
            "Wisp Prime Chassis",
            Some("items/images/en/thumbs/wisp_prime_chassis.png"),
            2,
        )
        .expect("upsert owned item");

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].slug, "wisp_prime_chassis");
        assert_eq!(items[0].quantity, 2);

        let items = super::upsert_set_completion_owned_item(
            &connection,
            Some("42".to_string()),
            "wisp_prime_chassis",
            "Wisp Prime Chassis",
            Some("items/images/en/thumbs/wisp_prime_chassis.png"),
            0,
        )
        .expect("remove owned item");

        assert!(items.is_empty());
    }

    #[test]
    fn owned_set_component_trade_sync_applies_once() {
        let mut connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");

        let delta = super::OwnedSetComponentDelta {
            sync_key: "trade-owned:wfm:abc:wisp_prime_chassis".to_string(),
            item_key: Some("42".to_string()),
            slug: "wisp_prime_chassis".to_string(),
            name: "Wisp Prime Chassis".to_string(),
            image_path: Some("items/images/en/thumbs/wisp_prime_chassis.png".to_string()),
            quantity_delta: 2,
        };

        super::apply_owned_set_component_deltas_inner(&mut connection, &[delta.clone()])
            .expect("apply initial delta");
        super::apply_owned_set_component_deltas_inner(&mut connection, &[delta])
            .expect("ignore duplicate sync delta");

        let items = super::load_set_completion_owned_items(&connection).expect("load items");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].quantity, 2);

        let sync_count: i64 = connection
            .query_row(
                "SELECT COUNT(*)
                 FROM owned_set_component_trade_sync
                 WHERE component_slug = 'wisp_prime_chassis'",
                [],
                |row| row.get(0),
            )
            .expect("count sync rows");
        assert_eq!(sync_count, 1);
    }

    #[test]
    fn replacing_owned_set_component_deltas_rebuilds_inventory() {
        let mut connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");

        super::apply_owned_set_component_deltas_inner(
            &mut connection,
            &[super::OwnedSetComponentDelta {
                sync_key: "trade-owned:wfm:old:wisp_prime_chassis".to_string(),
                item_key: Some("42".to_string()),
                slug: "wisp_prime_chassis".to_string(),
                name: "Wisp Prime Chassis".to_string(),
                image_path: None,
                quantity_delta: 2,
            }],
        )
        .expect("apply initial delta");

        super::replace_owned_set_component_deltas_inner(
            &mut connection,
            &[super::OwnedSetComponentDelta {
                sync_key: "trade-owned:wfm:new:wisp_prime_systems".to_string(),
                item_key: Some("84".to_string()),
                slug: "wisp_prime_systems".to_string(),
                name: "Wisp Prime Systems".to_string(),
                image_path: None,
                quantity_delta: 1,
            }],
        )
        .expect("replace inventory");

        let items = super::load_set_completion_owned_items(&connection).expect("load items");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].slug, "wisp_prime_systems");
        assert_eq!(items[0].quantity, 1);
    }

    #[test]
    fn flags_sparse_closed_cache_as_unusable() {
        let connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");
        let base_time = super::floor_timestamp(
            super::now_utc() - time::Duration::days(20),
            AnalyticsBucketSizeKey::TwentyFourHours,
        );

        let sparse_rows = (0..12)
            .map(|index| InternalStatsRow {
                bucket_at: base_time + time::Duration::days(index),
                source_kind: "closed".to_string(),
                volume: 10.0,
                min_price: None,
                max_price: None,
                open_price: None,
                closed_price: None,
                avg_price: None,
                wa_price: None,
                median: Some(69.0),
                moving_avg: None,
                donch_top: None,
                donch_bot: None,
            })
            .collect::<Vec<_>>();

        insert_statistics_rows_for_domain(
            &connection,
            "5",
            "wisp_prime_set",
            "base",
            "90days",
            &sparse_rows,
            "2026-03-11T00:00:00Z",
        )
        .expect("insert sparse rows");

        assert!(!super::statistics_cache_is_usable(
            &connection,
            "5",
            "base",
            AnalyticsDomainKey::ThirtyDays
        )
        .expect("cache usability"),);
    }

    #[test]
    fn arbitrage_basket_cost_respects_component_quantities() {
        let set_root = super::SetRootCatalogRecord {
            item_key: "1".to_string(),
            slug: "example_set".to_string(),
            name: "Example Set".to_string(),
            image_path: None,
        };
        let component_records = vec![
            super::CachedSetComponentRecord {
                set_item_key: "1".to_string(),
                set_slug: "example_set".to_string(),
                set_name: "Example Set".to_string(),
                set_image_path: None,
                component_item_key: Some("2".to_string()),
                component_slug: "first_part".to_string(),
                component_name: "First Part".to_string(),
                component_image_path: None,
                quantity_in_set: 2,
                sort_order: 0,
                fetched_at: "2026-03-12T00:00:00Z".to_string(),
            },
            super::CachedSetComponentRecord {
                set_item_key: "1".to_string(),
                set_slug: "example_set".to_string(),
                set_name: "Example Set".to_string(),
                set_image_path: None,
                component_item_key: Some("3".to_string()),
                component_slug: "second_part".to_string(),
                component_name: "Second Part".to_string(),
                component_image_path: None,
                quantity_in_set: 1,
                sort_order: 1,
                fetched_at: "2026-03-12T00:00:00Z".to_string(),
            },
        ];
        let component_models = vec![
            Some(super::ScannerPriceModel {
                entry_low: Some(10.0),
                entry_high: Some(12.0),
                recommended_entry_price: Some(12.0),
                exit_low: Some(18.0),
                exit_high: Some(20.0),
                recommended_exit_price: Some(18.0),
                current_stats_price: Some(11.0),
                liquidity_score: 70.0,
                sale_state: "Healthy".to_string(),
                confidence_summary: super::build_confidence_summary("high", Vec::new()),
            }),
            Some(super::ScannerPriceModel {
                entry_low: Some(5.0),
                entry_high: Some(6.0),
                recommended_entry_price: Some(6.0),
                exit_low: Some(9.0),
                exit_high: Some(10.0),
                recommended_exit_price: Some(9.0),
                current_stats_price: Some(5.0),
                liquidity_score: 64.0,
                sale_state: "Healthy".to_string(),
                confidence_summary: super::build_confidence_summary("high", Vec::new()),
            }),
        ];
        let set_model = super::ScannerPriceModel {
            entry_low: Some(28.0),
            entry_high: Some(30.0),
            recommended_entry_price: Some(30.0),
            exit_low: Some(42.0),
            exit_high: Some(46.0),
            recommended_exit_price: Some(42.0),
            current_stats_price: Some(41.0),
            liquidity_score: 82.0,
            sale_state: "Fast mover".to_string(),
            confidence_summary: super::build_confidence_summary("high", Vec::new()),
        };

        let entry = super::build_arbitrage_set_entry(
            &set_root,
            Some(&set_model),
            &component_records,
            &component_models,
        );

        assert_eq!(entry.basket_entry_cost, Some(30.0));
        assert_eq!(entry.gross_margin, Some(12.0));
        assert_eq!(entry.components[0].quantity_in_set, 2);
        assert!(entry.note.contains("Set sale state: Fast mover"));
    }

    /// The scan promised 42p for a set costing 30p; its sales since say otherwise.
    #[test]
    fn a_scanned_set_and_relic_are_shown_at_what_they_sell_for() {
        let connection = Connection::open_in_memory().expect("in-memory connection");
        crate::stats_history::ensure_schema(&connection).unwrap();
        crate::hourly_history::ensure_schema(&connection).unwrap();
        crate::price_history::ensure_schema(&connection).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE statistics_cache (item_key TEXT, variant_key TEXT, domain_key TEXT, bucket_at TEXT, source_kind TEXT, volume REAL, median REAL, wa_price REAL, avg_price REAL, fetched_at TEXT);",
            )
            .unwrap();
        let yesterday = (super::now_utc().unix_timestamp() / 86_400 - 1) * 86_400;
        for (key, price) in [("set", 40.0), ("part", 14.0)] {
            connection
                .execute(
                    "INSERT INTO stats_history (item_key, variant_key, source_kind, bucket_hours, bucket_at, volume, median, origin, fetched_at)
                     VALUES (?1, 'base', 'closed', 24, ?2, 20, ?3, 'wsh', 1)",
                    rusqlite::params![key, yesterday, price],
                )
                .unwrap();
        }
        let confidence = super::build_confidence_summary("high", Vec::new());
        let mut entry = super::ArbitrageScannerSetEntry {
            set_item_key: "set".to_string(),
            slug: "example_set".to_string(),
            name: "Example Set".to_string(),
            image_path: None,
            component_count: 1,
            basket_entry_cost: Some(20.0),
            set_exit_low: Some(70.0),
            set_exit_high: Some(80.0),
            recommended_set_exit_price: Some(73.0),
            median_sale_price: None,
            sold_week: None,
            priced_at: None,
            gross_margin: Some(53.0),
            roi_pct: Some(265.0),
            liquidity_score: 80.0,
            arbitrage_score: 90.0,
            sale_state: "Fast mover".to_string(),
            confidence_summary: confidence.clone(),
            note: String::new(),
            components: vec![super::ArbitrageScannerComponentEntry {
                item_key: Some("part".to_string()),
                slug: "example_part".to_string(),
                name: "Example Part".to_string(),
                image_path: None,
                quantity_in_set: 2,
                recommended_entry_low: Some(9.0),
                recommended_entry_high: Some(11.0),
                recommended_entry_price: Some(10.0),
                current_stats_price: Some(10.0),
                entry_at_or_below_price: true,
                liquidity_score: 70.0,
                confidence_summary: confidence.clone(),
            }],
        };
        let mut prices = crate::sale_price::SalePrices::new(&connection);
        super::reprice_set_entry(&mut entry, &mut prices);
        assert_eq!(entry.recommended_set_exit_price, Some(40.0));
        assert_eq!(entry.basket_entry_cost, Some(28.0));
        assert_eq!((entry.gross_margin, entry.roi_pct), (Some(12.0), Some(43.0)));
        assert_eq!((entry.median_sale_price, entry.sold_week), (Some(40.0), Some(20)));
        assert_eq!(entry.components[0].recommended_entry_low, Some(9.0), "the zone stays the target");
        assert!(entry.priced_at.is_some());
        let priced_score = entry.arbitrage_score;

        // A part nobody sold in a month leaves the cost unknown, never too low.
        entry.components[0].item_key = Some("unsold".to_string());
        super::reprice_set_entry(&mut entry, &mut prices);
        assert_eq!((entry.basket_entry_cost, entry.gross_margin), (None, None));
        assert!(entry.arbitrage_score < priced_score);

        let mut relic = super::RelicRoiEntry {
            relic_item_id: "relic".to_string(),
            slug: "relic".to_string(),
            name: "Relic".to_string(),
            image_path: None,
            is_unvaulted: true,
            drop_count: 1,
            confidence_summary: confidence.clone(),
            note: String::new(),
            refinements: Vec::new(),
            drops: vec![super::RelicRoiDropEntry {
                item_key: Some("part".to_string()),
                slug: "example_part".to_string(),
                name: "Example Part".to_string(),
                image_path: None,
                rarity: None,
                chance_profile: RelicRefinementChanceProfile {
                    intact: Some(50.0),
                    ..Default::default()
                },
                recommended_exit_low: None,
                recommended_exit_high: None,
                recommended_exit_price: Some(30.0),
                current_stats_price: None,
                liquidity_score: 70.0,
                confidence_summary: confidence,
            }],
        };
        super::reprice_relic_entry(&mut relic, &mut prices);
        assert_eq!(relic.drops[0].recommended_exit_price, Some(14.0));
        assert_eq!(super::intact_summary(&relic).and_then(|summary| summary.run_value), Some(7.0));
    }

    #[test]
    fn relic_refinement_chance_lookup_and_score_behave() {
        let profile = RelicRefinementChanceProfile {
            intact: Some(25.33),
            exceptional: Some(23.33),
            flawless: Some(20.0),
            radiant: Some(16.67),
        };
        assert_eq!(chance_for_refinement(&profile, "intact"), Some(25.33));
        assert_eq!(chance_for_refinement(&profile, "radiant"), Some(16.67));
        assert_eq!(super::normalized_relic_chance(20.0), 0.2);
        assert_eq!(super::normalized_relic_chance(2.5), 0.025);

        let high_confidence = MarketConfidenceSummary {
            level: "high".to_string(),
            label: "High confidence".to_string(),
            reasons: Vec::new(),
            is_degraded: false,
        };
        let low_confidence = MarketConfidenceSummary {
            level: "low".to_string(),
            label: "Low confidence".to_string(),
            reasons: vec!["Thin history".to_string()],
            is_degraded: true,
        };

        let strong_score = build_relic_roi_score(Some(22.0), 78.0, &high_confidence);
        let weak_score = build_relic_roi_score(Some(3.0), 28.0, &low_confidence);

        assert!(strong_score > weak_score);
        assert!(strong_score > 50.0);
    }

    #[test]
    fn relic_roi_expected_value_uses_percent_chance() {
        let expected_contribution = super::normalized_relic_chance(20.0) * 50.0;
        assert!((expected_contribution - 10.0).abs() < f64::EPSILON);
    }

    #[test]
    fn relic_roi_opportunity_uses_run_value() {
        let summary = super::RelicRoiRefinementSummary {
            refinement_key: super::RELIC_REFINEMENT_INTACT.to_string(),
            refinement_label: "Intact".to_string(),
            run_value: Some(14.0),
            liquidity_score: 72.0,
            relic_roi_score: 80.0,
            confidence_summary: super::build_confidence_summary("high", Vec::new()),
            note: "example".to_string(),
        };

        assert_eq!(summary.run_value, Some(14.0));
        assert!(summary.relic_roi_score > 0.0);
    }

    #[test]
    fn scanner_price_model_cache_reuses_existing_prime_item_model() {
        let connection = Connection::open_in_memory().expect("in-memory connection");
        let cached_model = Some(super::ScannerPriceModel {
            entry_low: Some(12.0),
            entry_high: Some(14.0),
            recommended_entry_price: Some(13.0),
            exit_low: Some(18.0),
            exit_high: Some(20.0),
            recommended_exit_price: Some(19.0),
            current_stats_price: Some(12.0),
            liquidity_score: 61.0,
            sale_state: "Healthy".to_string(),
            confidence_summary: super::build_confidence_summary("high", Vec::new()),
        });
        let mut shared_price_model_cache = std::collections::HashMap::new();
        shared_price_model_cache.insert("42".to_string(), cached_model.clone());
        let shared_price_model_cache =
            std::sync::Arc::new(std::sync::Mutex::new(shared_price_model_cache));
        let (write_tx, _write_rx) = std::sync::mpsc::channel();
        let mut refreshed_statistics_count = 0usize;

        let reused = super::get_or_build_scanner_price_model(
            &connection,
            &shared_price_model_cache,
            &write_tx,
            "42",
            "example_prime_part",
            &mut refreshed_statistics_count,
            || false,
        )
        .expect("cached model should resolve");

        assert_eq!(
            reused
                .as_ref()
                .and_then(|entry| entry.recommended_exit_price),
            cached_model
                .as_ref()
                .and_then(|entry| entry.recommended_exit_price)
        );
        assert_eq!(refreshed_statistics_count, 0);
    }

    #[test]
    fn resolved_recommended_entry_price_prefers_better_live_floor() {
        assert_eq!(
            super::resolved_recommended_entry_price(Some(58.0), Some(55.0)),
            Some(55.0)
        );
        assert_eq!(
            super::resolved_recommended_entry_price(Some(58.0), Some(61.0)),
            Some(58.0)
        );
    }

    /// Minimal stats row for exit-pricing tests: only price + volume matter to the anchors.
    fn build_stats_row(bucket_at: time::OffsetDateTime, price: f64, volume: f64) -> InternalStatsRow {
        InternalStatsRow {
            bucket_at,
            source_kind: "closed".to_string(),
            volume,
            min_price: Some(price - 1.0),
            max_price: Some(price + 1.0),
            open_price: Some(price),
            closed_price: Some(price),
            avg_price: Some(price),
            wa_price: Some(price),
            median: Some(price),
            moving_avg: Some(price),
            donch_top: Some(price + 1.0),
            donch_bot: Some(price - 1.0),
        }
    }

    #[test]
    fn volume_weighting_ignores_a_thin_spike_bucket() {
        // Two busy buckets at ~100 and one single-trade bucket at 300: the weighted median must
        // stay with the volume, not the loudest print.
        let points = [(100.0, 40.0), (102.0, 35.0), (300.0, 1.0)];
        let weighted = super::volume_weighted_percentile(&points, 0.5).expect("weighted median");
        assert!(
            weighted <= 102.0,
            "one thin 300p bucket should not set the price, got {weighted}"
        );

        // With volume data missing entirely it must still produce a sane plain median.
        let unweighted = super::volume_weighted_percentile(
            &[(100.0, 0.0), (102.0, 0.0), (300.0, 0.0)],
            0.5,
        )
        .expect("fallback median");
        assert_eq!(unweighted, 102.0);
    }

    #[test]
    fn winsorizing_clamps_outliers_without_reordering() {
        let series = [100.0, 101.0, 99.0, 100.0, 102.0, 98.0, 300.0];
        let clamped = super::winsorized_series(&series);
        assert_eq!(clamped.len(), series.len(), "length must be preserved");
        // Chronology intact — the spike is still the newest bucket, just pulled back.
        assert!(clamped[6] < 130.0, "spike should be clamped, got {}", clamped[6]);
        assert_eq!(&clamped[..6], &series[..6], "normal values must pass through");
    }

    #[test]
    fn a_sustained_rise_still_moves_the_anchor() {
        // Guard against over-correcting: winsorizing must not flatten a genuine trend, or the
        // app would under-price every rising item — the opposite failure, and a costlier one.
        let series = [100.0, 104.0, 108.0, 112.0, 116.0, 120.0, 124.0, 128.0];
        let clamped = super::winsorized_series(&series);
        let recent = super::median_recent_prices(&clamped, 3).expect("recent median");
        assert!(
            recent >= 120.0,
            "a real uptrend must still lift the anchor, got {recent}"
        );
    }

    #[test]
    fn exit_price_tracks_traded_volume_not_a_lone_recent_print() {
        // A steady ~100p item whose newest bucket holds a single 300p trade. No zone bands, so
        // the anchors alone decide — this is the case the old unfiltered mean got badly wrong.
        let base_time = super::now_utc() - time::Duration::days(12);
        let mut rows = Vec::new();
        for day in 0..11 {
            let price = 100.0 + ((day % 3) as f64) - 1.0;
            rows.push(build_stats_row(base_time + time::Duration::days(day), price, 30.0));
        }
        rows.push(build_stats_row(base_time + time::Duration::days(11), 300.0, 1.0));

        let recommended = super::historical_recommended_exit_price(Some(90.0), &rows, None, None)
            .expect("recommended exit");

        assert!(
            recommended <= 110.0,
            "a single thin 300p print must not drive the exit price, got {recommended}"
        );
        assert!(
            recommended >= 95.0,
            "must not over-correct below the real market, got {recommended}"
        );
    }

    #[test]
    fn exit_price_follows_a_real_sustained_move() {
        // Same shape, but the rise is real and traded at volume across many buckets. Here the
        // recommendation SHOULD follow it up — recency is the feature, outliers are the bug.
        let base_time = super::now_utc() - time::Duration::days(12);
        let mut rows = Vec::new();
        for day in 0..6 {
            rows.push(build_stats_row(base_time + time::Duration::days(day), 100.0, 30.0));
        }
        for day in 6..12 {
            rows.push(build_stats_row(base_time + time::Duration::days(day), 150.0, 30.0));
        }

        let recommended = super::historical_recommended_exit_price(Some(90.0), &rows, None, None)
            .expect("recommended exit");

        assert!(
            recommended >= 120.0,
            "a genuine volume-backed rise must lift the exit price, got {recommended}"
        );
    }

    #[test]
    fn historical_recommended_exit_price_ignores_single_spiky_bucket() {
        let base_time = super::now_utc() - time::Duration::days(10);
        let rows = vec![
            InternalStatsRow {
                bucket_at: base_time,
                source_kind: "closed".to_string(),
                volume: 12.0,
                min_price: Some(61.0),
                max_price: Some(67.0),
                open_price: Some(62.0),
                closed_price: Some(63.0),
                avg_price: Some(63.0),
                wa_price: Some(63.0),
                median: Some(63.0),
                moving_avg: Some(63.0),
                donch_top: Some(67.0),
                donch_bot: Some(61.0),
            },
            InternalStatsRow {
                bucket_at: base_time + time::Duration::days(2),
                source_kind: "closed".to_string(),
                volume: 10.0,
                min_price: Some(62.0),
                max_price: Some(68.0),
                open_price: Some(63.0),
                closed_price: Some(64.0),
                avg_price: Some(64.0),
                wa_price: Some(64.0),
                median: Some(64.0),
                moving_avg: Some(64.0),
                donch_top: Some(68.0),
                donch_bot: Some(62.0),
            },
            InternalStatsRow {
                bucket_at: base_time + time::Duration::days(4),
                source_kind: "closed".to_string(),
                volume: 9.0,
                min_price: Some(63.0),
                max_price: Some(69.0),
                open_price: Some(64.0),
                closed_price: Some(65.0),
                avg_price: Some(65.0),
                wa_price: Some(65.0),
                median: Some(65.0),
                moving_avg: Some(65.0),
                donch_top: Some(69.0),
                donch_bot: Some(63.0),
            },
            InternalStatsRow {
                bucket_at: base_time + time::Duration::days(6),
                source_kind: "closed".to_string(),
                volume: 11.0,
                min_price: Some(64.0),
                max_price: Some(70.0),
                open_price: Some(65.0),
                closed_price: Some(66.0),
                avg_price: Some(66.0),
                wa_price: Some(66.0),
                median: Some(66.0),
                moving_avg: Some(66.0),
                donch_top: Some(70.0),
                donch_bot: Some(64.0),
            },
            InternalStatsRow {
                bucket_at: base_time + time::Duration::days(8),
                source_kind: "closed".to_string(),
                volume: 1.0,
                min_price: Some(80.0),
                max_price: Some(95.0),
                open_price: Some(86.0),
                closed_price: Some(90.0),
                avg_price: Some(90.0),
                wa_price: Some(90.0),
                median: Some(90.0),
                moving_avg: Some(90.0),
                donch_top: Some(95.0),
                donch_bot: Some(80.0),
            },
        ];

        let zone = super::ZoneBands {
            entry_low: 57.0,
            entry_high: 60.0,
            exit_low: 67.0,
            exit_high: 71.0,
            entry_target: 59.0,
            exit_target: 69.0,
        };

        let recommended =
            super::historical_recommended_exit_price(Some(59.0), &rows, Some(&zone), None)
                .expect("recommended exit");

        // The single 90-plat spike bucket is ignored: the result stays near the
        // ~65-67 cluster / zone exit, nowhere near the spike.
        assert_eq!(recommended, 67.0);
        assert!(recommended < 75.0);
    }

    #[test]
    fn shared_exit_pricing_caps_zone_and_target_with_live_ladder() {
        let base_time = super::now_utc() - time::Duration::days(10);
        let rows = vec![
            InternalStatsRow {
                bucket_at: base_time,
                source_kind: "closed".to_string(),
                volume: 12.0,
                min_price: Some(61.0),
                max_price: Some(69.0),
                open_price: Some(62.0),
                closed_price: Some(64.0),
                avg_price: Some(64.0),
                wa_price: Some(64.0),
                median: Some(64.0),
                moving_avg: Some(64.0),
                donch_top: Some(69.0),
                donch_bot: Some(61.0),
            },
            InternalStatsRow {
                bucket_at: base_time + time::Duration::days(2),
                source_kind: "closed".to_string(),
                volume: 10.0,
                min_price: Some(63.0),
                max_price: Some(70.0),
                open_price: Some(64.0),
                closed_price: Some(65.0),
                avg_price: Some(65.0),
                wa_price: Some(65.0),
                median: Some(65.0),
                moving_avg: Some(65.0),
                donch_top: Some(70.0),
                donch_bot: Some(63.0),
            },
            InternalStatsRow {
                bucket_at: base_time + time::Duration::days(4),
                source_kind: "closed".to_string(),
                volume: 10.0,
                min_price: Some(64.0),
                max_price: Some(71.0),
                open_price: Some(65.0),
                closed_price: Some(66.0),
                avg_price: Some(66.0),
                wa_price: Some(66.0),
                median: Some(66.0),
                moving_avg: Some(66.0),
                donch_top: Some(71.0),
                donch_bot: Some(64.0),
            },
        ];

        let zone = super::ZoneBands {
            entry_low: 57.0,
            entry_high: 60.0,
            exit_low: 67.0,
            exit_high: 71.0,
            entry_target: 59.0,
            exit_target: 69.0,
        };
        let snapshot = MarketSnapshot {
            captured_at: "2026-03-11T00:00:00Z".to_string(),
            lowest_sell: Some(61.0),
            median_sell: Some(67.0),
            highest_buy: Some(58.0),
            spread: Some(3.0),
            spread_pct: Some(4.7),
            sell_order_count: 9,
            sell_quantity: 9,
            buy_order_count: 6,
            buy_quantity: 8,
            near_floor_seller_count: 2,
            near_floor_quantity: 2,
            unique_sell_users: 9,
            unique_buy_users: 6,
            pressure_ratio: Some(0.82),
            entry_depth: 8.0,
            exit_depth: 5.0,
            depth_levels: Vec::new(),
        };
        let sell_orders = vec![
            WfmDetailedOrder {
                order_id: "1".to_string(),
                order_type: "sell".to_string(),
                platinum: 61.0,
                quantity: 1,
                per_trade: 1,
                rank: None,
                username: "a".to_string(),
                user_slug: Some("a".to_string()),
                status: Some("ingame".to_string()),
                updated_at: None,
            },
            WfmDetailedOrder {
                order_id: "2".to_string(),
                order_type: "sell".to_string(),
                platinum: 62.0,
                quantity: 1,
                per_trade: 1,
                rank: None,
                username: "b".to_string(),
                user_slug: Some("b".to_string()),
                status: Some("ingame".to_string()),
                updated_at: None,
            },
            WfmDetailedOrder {
                order_id: "3".to_string(),
                order_type: "sell".to_string(),
                platinum: 63.0,
                quantity: 1,
                per_trade: 1,
                rank: None,
                username: "c".to_string(),
                user_slug: Some("c".to_string()),
                status: Some("ingame".to_string()),
                updated_at: None,
            },
            WfmDetailedOrder {
                order_id: "4".to_string(),
                order_type: "sell".to_string(),
                platinum: 64.0,
                quantity: 1,
                per_trade: 1,
                rank: None,
                username: "d".to_string(),
                user_slug: Some("d".to_string()),
                status: Some("ingame".to_string()),
                updated_at: None,
            },
        ];

        let pricing = super::build_shared_exit_pricing(
            Some(59.0),
            &rows,
            Some(&zone),
            None,
            Some(&snapshot),
            &sell_orders,
        );

        assert_eq!(pricing.recommended_exit_price, Some(63.0));
        assert_eq!(
            pricing.zone_bands.as_ref().map(|entry| entry.exit_high),
            Some(64.0)
        );
        assert_eq!(
            pricing.zone_bands.as_ref().map(|entry| entry.exit_target),
            Some(63.0)
        );
    }

    #[test]
    fn shared_exit_pricing_preserves_historical_zone_without_live_cap() {
        let rows = vec![InternalStatsRow {
            bucket_at: super::now_utc() - time::Duration::days(2),
            source_kind: "closed".to_string(),
            volume: 10.0,
            min_price: Some(62.0),
            max_price: Some(70.0),
            open_price: Some(63.0),
            closed_price: Some(65.0),
            avg_price: Some(65.0),
            wa_price: Some(65.0),
            median: Some(65.0),
            moving_avg: Some(65.0),
            donch_top: Some(70.0),
            donch_bot: Some(62.0),
        }];
        let zone = super::ZoneBands {
            entry_low: 57.0,
            entry_high: 60.0,
            exit_low: 67.0,
            exit_high: 71.0,
            entry_target: 59.0,
            exit_target: 69.0,
        };

        let pricing =
            super::build_shared_exit_pricing(Some(59.0), &rows, Some(&zone), None, None, &[]);

        assert_eq!(
            pricing.zone_bands.as_ref().map(|entry| entry.exit_high),
            Some(69.0)
        );
        assert_eq!(
            pricing.zone_bands.as_ref().map(|entry| entry.exit_target),
            Some(67.0)
        );
        assert_eq!(pricing.recommended_exit_price, Some(67.0));
    }

    // ── Calculation audit tests ─────────────────────────────────────────────

    #[test]
    fn confidence_score_and_confidence_percent_agree() {
        // confidence_score must delegate to confidence_percent so all features
        // use the same numeric scale regardless of which helper they call.
        let high = build_confidence_summary("high", vec![]);
        let medium = build_confidence_summary("medium", vec![]);
        let low = build_confidence_summary("low", vec![]);
        assert_eq!(confidence_score("high"), confidence_percent(&high));
        assert_eq!(confidence_score("medium"), confidence_percent(&medium));
        assert_eq!(confidence_score("low"), confidence_percent(&low));
        // Unknown levels normalise to medium (the safe default); both helpers agree.
        let unknown = build_confidence_summary("unknown", vec![]);
        assert_eq!(confidence_score("unknown"), confidence_percent(&unknown));
        assert_eq!(confidence_percent(&unknown), confidence_percent(&medium));
    }

    #[test]
    fn wall_quantity_cap_prevents_bot_listing_from_dominating_exit_price() {
        // A realistic bot wall scenario: one seller with 9000 units at the floor price,
        // plus many normal sellers at higher prices.
        let mut orders = vec![
            sample_order("sell", 85.0, 9000, "bot_seller"), // wall
        ];
        for i in 0..89 {
            orders.push(sample_order(
                "sell",
                89.0 + (i % 5) as f64,
                2,
                &format!("seller_{i}"),
            ));
        }

        // Without wall capping the wall dominates and percentile returns floor (≈85).
        // With the cap the wall weight is sqrt(50)≈7 vs 89 sellers at sqrt(2)≈1.4 each,
        // so the 40th percentile should land above the floor at 89p.
        let price_at_40 =
            weighted_sell_percentile_price(&orders, 40.0).expect("should return a price");
        assert!(
            price_at_40 >= 89.0,
            "expected exit percentile above floor (got {price_at_40})"
        );
    }

    #[test]
    fn market_depth_not_inflated_by_wall_listing() {
        // A market dominated by a bot wall: 1 seller with 9000 qty, 3 tiny buy orders.
        // Without the cap, activity_index exceeds 120 (max depth tier) solely from quantity.
        // With the cap, depth correctly reflects the sparse real participation.
        let wall_snapshot = MarketSnapshot {
            captured_at: "2026-01-01T00:00:00Z".to_string(),
            lowest_sell: Some(85.0),
            median_sell: Some(107.0),
            highest_buy: Some(82.0),
            spread: Some(3.0),
            spread_pct: Some(3.5),
            sell_order_count: 1,
            sell_quantity: 9000,
            buy_order_count: 3,
            buy_quantity: 6,
            near_floor_seller_count: 1,
            near_floor_quantity: 9000,
            unique_sell_users: 1,
            unique_buy_users: 3,
            pressure_ratio: Some(0.3),
            entry_depth: 6.0,
            exit_depth: 9000.0,
            depth_levels: vec![],
        };
        let score = liquidity_score_percent(&wall_snapshot);
        // Without fix: activity_index ≈ 0.5×9006 = 4503 → max depth tier = 100
        // With fix: capped_qty = min(9000, 1×10)=10, capped_buy=min(6,3×10)=6 → activity_index = 0.35×4 + 0.45×16 + 0.20×4 = 9.6 → depth=20
        // Even after demand_balance=20 (weak buy side), score should be well below 80.
        assert!(
            score < 80.0,
            "wall-dominated market should not score as highly liquid (got {score})"
        );
    }

    #[test]
    fn compute_stability_uses_fallback_prices_when_median_sell_absent() {
        fn make_point(weighted_avg: f64, closed_price: f64) -> AnalyticsChartPoint {
            AnalyticsChartPoint {
                bucket_at: "2026-01-01T00:00:00Z".to_string(),
                open_price: None,
                closed_price: Some(closed_price),
                low_price: None,
                high_price: None,
                lowest_sell: None,
                median_sell: None, // ← absent as in stats-only path
                moving_avg: None,
                weighted_avg: Some(weighted_avg),
                average_price: None,
                highest_buy: None,
                fair_value_low: None,
                fair_value_high: None,
                entry_zone: None,
                exit_zone: None,
                volume: 10.0,
            }
        }
        let points = vec![
            make_point(90.0, 90.0),
            make_point(91.0, 91.0),
            make_point(90.5, 90.5),
        ];
        let (stability, _volatility, _noise) = compute_stability(&points);
        assert!(
            stability > 50.0,
            "stability should reflect fallback price series, not default 50 (got {stability})"
        );
    }

    #[test]
    fn relic_roi_score_differentiates_high_value_relics() {
        let high_confidence = build_confidence_summary("high", vec![]);
        let score_low_ev = build_relic_roi_score(Some(5.0), 80.0, &high_confidence);
        let score_mid_ev = build_relic_roi_score(Some(30.0), 80.0, &high_confidence);
        let score_high_ev = build_relic_roi_score(Some(60.0), 80.0, &high_confidence);
        let score_max_ev = build_relic_roi_score(Some(80.0), 80.0, &high_confidence);

        // Scores must be strictly increasing with EV
        assert!(
            score_low_ev < score_mid_ev,
            "5p EV ({score_low_ev}) should score lower than 30p EV ({score_mid_ev})"
        );
        assert!(
            score_mid_ev < score_high_ev,
            "30p EV ({score_mid_ev}) should score lower than 60p EV ({score_high_ev})"
        );
        assert!(
            score_high_ev < score_max_ev,
            "60p EV ({score_high_ev}) should score lower than 80p EV ({score_max_ev})"
        );
        // The old formula capped at 33p EV; verify we no longer plateau early
        assert!(
            (score_max_ev - score_mid_ev) > 5.0,
            "there should be meaningful score gap between 30p and 80p EV"
        );
        // All scores stay in valid range
        assert!(score_max_ev <= 100.0);
        assert!(score_low_ev >= 0.0);
    }

    #[test]
    fn efficiency_score_penalizes_high_risk_and_rewards_high_liquidity() {
        // Low risk, good liquidity, decent margin → should score well
        let good =
            efficiency_score_percent(Some(80.0), Some(96.0), 75.0, 0).expect("efficiency score");
        // High risk (45% penalty) → should score much lower
        let risky =
            efficiency_score_percent(Some(80.0), Some(96.0), 75.0, 45).expect("efficiency score");
        assert!(good > risky, "high risk should reduce efficiency score");
        assert!(good <= 100.0 && good >= 0.0);
        assert!(risky <= 100.0 && risky >= 0.0);
    }

    fn history_row(ts: &str, median: f64) -> super::InternalStatsRow {
        super::InternalStatsRow {
            bucket_at: super::parse_timestamp(ts).expect("timestamp"),
            source_kind: "closed".to_string(),
            volume: 2.0,
            min_price: Some(median),
            max_price: Some(median),
            open_price: Some(median),
            closed_price: Some(median),
            avg_price: Some(median),
            wa_price: Some(median),
            median: Some(median),
            moving_avg: None,
            donch_top: None,
            donch_bot: None,
        }
    }

    /// The reason `stats_history` exists: a refetch replaces `statistics_cache`'s 48 hours, but
    /// the hours it no longer covers stay in the history.
    #[test]
    fn a_refetch_replaces_the_cache_but_the_history_keeps_every_hour() {
        let connection = rusqlite::Connection::open_in_memory().expect("db");
        super::initialize_market_observatory_schema(&connection).expect("schema");
        let first = [history_row("2026-12-10T05:00:00Z", 10.0), history_row("2026-12-10T06:00:00Z", 11.0)];
        super::insert_statistics_rows_for_domain(
            &connection, "item", "slug", "base", "48hours", &first, "2026-12-10T07:00:00Z",
        )
        .expect("first fetch");
        let second = [history_row("2026-12-12T05:00:00Z", 12.0)];
        super::insert_statistics_rows_for_domain(
            &connection, "item", "slug", "base", "48hours", &second, "2026-12-12T07:00:00Z",
        )
        .expect("second fetch");

        let cached: i64 = connection
            .query_row("SELECT COUNT(*) FROM statistics_cache WHERE item_key = 'item'", [], |row| row.get(0))
            .expect("count");
        assert_eq!(cached, 1, "the cache still holds only the latest fetch");
        let kept = crate::stats_history::load_hourly(
            &connection,
            "item",
            "base",
            "closed",
            super::parse_timestamp("2026-12-01T00:00:00Z").unwrap(),
            super::parse_timestamp("2026-12-13T00:00:00Z").unwrap(),
        )
        .expect("history");
        let medians: Vec<f64> = kept.iter().filter_map(|row| row.median).collect();
        assert_eq!(medians, vec![10.0, 11.0, 12.0]);
    }

    #[test]
    fn old_snapshots_thin_to_one_an_hour_then_one_a_day_and_keep_their_levels() {
        let mut connection = rusqlite::Connection::open_in_memory().expect("db");
        super::initialize_market_observatory_schema(&connection).expect("schema");
        let now = super::parse_timestamp("2026-12-16T12:00:00Z").unwrap();
        let stamps = [
            // Recent: all kept.
            "2026-12-15T10:00:00Z", "2026-12-15T10:04:00Z",
            // 40 days old: one per hour.
            "2026-11-06T10:00:00Z", "2026-11-06T10:04:00Z", "2026-11-06T11:00:00Z",
            // 200 days old: one per day.
            "2026-05-30T10:00:00Z", "2026-05-30T15:00:00Z", "2026-05-31T10:00:00Z",
        ];
        for stamp in stamps {
            connection
                .execute(
                    "INSERT INTO orderbook_snapshots (item_key, slug, variant_key, seller_mode, captured_at,
                       sell_order_count, sell_quantity, buy_order_count, buy_quantity,
                       near_floor_seller_count, near_floor_quantity, unique_sell_users,
                       unique_buy_users, entry_depth, exit_depth)
                     VALUES ('i', 's', 'base', 'ingame', ?1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0)",
                    rusqlite::params![stamp],
                )
                .expect("snapshot");
            let id = connection.last_insert_rowid();
            connection
                .execute(
                    "INSERT INTO orderbook_snapshot_levels (snapshot_id, side, price, quantity, order_count, band_kind)
                     VALUES (?1, 'sell', 10, 1, 1, 'near')",
                    rusqlite::params![id],
                )
                .expect("level");
        }
        assert_eq!(super::thin_old_snapshots(&mut connection, now).expect("thin"), 2);
        let kept: Vec<String> = connection
            .prepare("SELECT captured_at FROM orderbook_snapshots ORDER BY captured_at")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(
            kept,
            vec![
                "2026-05-30T10:00:00Z", "2026-05-31T10:00:00Z",
                "2026-11-06T10:00:00Z", "2026-11-06T11:00:00Z",
                "2026-12-15T10:00:00Z", "2026-12-15T10:04:00Z",
            ]
        );
        let orphans: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM orderbook_snapshot_levels
                 WHERE snapshot_id NOT IN (SELECT snapshot_id FROM orderbook_snapshots)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0);
        let levels: i64 = connection
            .query_row("SELECT COUNT(*) FROM orderbook_snapshot_levels", [], |row| row.get(0))
            .unwrap();
        assert_eq!(levels, 6, "a kept snapshot keeps its levels");
        assert_eq!(super::thin_old_snapshots(&mut connection, now).expect("again"), 0, "idempotent");
    }
}
