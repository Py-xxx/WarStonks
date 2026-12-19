//! Types shared by the app, the frontend (camelCase JSON) and the bot.
#![allow(unused_imports)]

use crate::*;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use time::format_description::well_known::Rfc3339;
use time::{Duration as TimeDuration, OffsetDateTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AnalyticsDomainKey {
    FortyEightHours,
    SevenDays,
    ThirtyDays,
    NinetyDays,
}

impl AnalyticsDomainKey {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FortyEightHours => "48h",
            Self::SevenDays => "7d",
            Self::ThirtyDays => "30d",
            Self::NinetyDays => "90d",
        }
    }

    pub fn lookback(self) -> TimeDuration {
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
    pub fn as_str(self) -> &'static str {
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

    pub fn duration(self) -> TimeDuration {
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
    /// Whether the checks that compare snapshots over time ran (withdrawal, undercut cycling,
    /// unstable buy pressure). False on a first look: a "Low" risk then rests on the current book.
    pub pattern_checks_ran: bool,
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

#[derive(Debug, Clone)]
pub struct CachedSetComponentRecord {
    pub set_item_key: String,
    pub set_slug: String,
    pub set_name: String,
    pub set_image_path: Option<String>,
    pub component_item_key: Option<String>,
    pub component_slug: String,
    pub component_name: String,
    pub component_image_path: Option<String>,
    pub quantity_in_set: i64,
    pub sort_order: i64,
    pub fetched_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannerPriceModel {
    pub entry_low: Option<f64>,
    pub entry_high: Option<f64>,
    pub recommended_entry_price: Option<f64>,
    pub exit_low: Option<f64>,
    pub exit_high: Option<f64>,
    pub recommended_exit_price: Option<f64>,
    pub current_stats_price: Option<f64>,
    pub liquidity_score: f64,
    pub sale_state: String,
    pub confidence_summary: MarketConfidenceSummary,
}

/// One statistics bucket, as the analysis reads it. Shared with `stats_history`, which stores
/// the same shape for good.
#[derive(Debug, Clone, PartialEq)]
pub struct InternalStatsRow {
    pub bucket_at: OffsetDateTime,
    pub source_kind: String,
    pub volume: f64,
    pub min_price: Option<f64>,
    pub max_price: Option<f64>,
    pub open_price: Option<f64>,
    pub closed_price: Option<f64>,
    pub avg_price: Option<f64>,
    pub wa_price: Option<f64>,
    pub median: Option<f64>,
    pub moving_avg: Option<f64>,
    pub donch_top: Option<f64>,
    pub donch_bot: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct ZoneBands {
    pub entry_low: f64,
    pub entry_high: f64,
    pub exit_low: f64,
    pub exit_high: f64,
    pub entry_target: f64,
    pub exit_target: f64,
}

pub struct HistoricalZoneAnchors {
    pub support_floor: Option<f64>,
    pub support_recurrence: Option<f64>,
    pub fair_low: Option<f64>,
    pub fair_high: Option<f64>,
    pub fair_center: Option<f64>,
}

pub struct HistoricalExitProfile {
    pub fair_high_anchor: Option<f64>,
    pub recent_fair_anchor: Option<f64>,
    pub recent_mid_anchor: Option<f64>,
    pub drift_pct: Option<f64>,
    pub relative_volume: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct SharedExitPricing {
    pub zone_bands: Option<ZoneBands>,
    pub recommended_exit_price: Option<f64>,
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
pub enum ChartDetail {
    /// Everything, including the plotted series. What `get_item_analytics` returns.
    Full,
    /// The derived signals only; `chart_points` comes back empty.
    SignalsOnly,
}
