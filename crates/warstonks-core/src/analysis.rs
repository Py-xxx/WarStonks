//! The wiring of the per-item analysis: which rows and snapshots feed which calculation, in
//! which order. This is what `build_item_analytics_with_context` and `build_item_analysis_inner`
//! did between their database reads; most drift risk lives here (plan-v2 §0.2), so the bot and
//! the app share it rather than each wiring the formulas themselves.
//!
//! Callers fill an [`ItemInput`] (the app from SQLite, the bot from its own store and Warframe.Market)
//! and call [`item_analytics`] / [`item_analysis`], or [`analyze_item`] for both.
#![allow(unused_imports)]

use crate::*;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use time::{Duration as TimeDuration, OffsetDateTime};

/// How many of the newest snapshots feed the manipulation and liquidity signals.
pub const RECENT_SNAPSHOT_COUNT: usize = 12;
/// The time-of-day grid reads this many days of snapshots.
pub const TIME_OF_DAY_DAYS: i64 = 30;
/// The time-of-day grid reads this many days of hourly closed trades.
pub const HOURLY_TRADE_DAYS: i64 = 28;

/// One hour of closed trades, as Warframe.Market reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct HourlyTrade {
    pub bucket_at: OffsetDateTime,
    pub volume: f64,
    pub median: Option<f64>,
}

/// One statistics domain (`48hours` or `90days`) as the app stores it: one row per bucket and
/// source, each list oldest first.
#[derive(Debug, Clone, Default)]
pub struct StatisticsDomain {
    pub closed: Vec<InternalStatsRow>,
    pub live_buy: Vec<InternalStatsRow>,
    pub live_sell: Vec<InternalStatsRow>,
    /// When the domain was fetched (RFC 3339); `None` when nothing is stored.
    pub fetched_at: Option<String>,
}

/// An item variant's stored Warframe.Market statistics, both domains.
#[derive(Debug, Clone, Default)]
pub struct StoredStatistics {
    pub hours_48: StatisticsDomain,
    pub days_90: StatisticsDomain,
}

impl StoredStatistics {
    pub fn domain(&self, source_domain: &str) -> Option<&StatisticsDomain> {
        match source_domain {
            "48hours" => Some(&self.hours_48),
            "90days" => Some(&self.days_90),
            _ => None,
        }
    }
}

/// A WFM `/v1/items/{slug}/statistics` body → the statistics exactly as the app would read them
/// back after storing it: one row per bucket and source (the later wins), timestamps through
/// their stored RFC 3339 form, sorted as the stored text sorts.
pub fn stored_statistics_from_body(
    body: &[u8],
    variant_key: &str,
    fetched_at: &str,
) -> Result<StoredStatistics> {
    let mut rows_by_domain = statistics_rows_by_domain(body, variant_key)?;
    let mut stored = StoredStatistics::default();
    if let Some(rows) = rows_by_domain.remove("48hours") {
        stored.hours_48 = statistics_domain_as_stored(rows, fetched_at)?;
    }
    if let Some(rows) = rows_by_domain.remove("90days") {
        stored.days_90 = statistics_domain_as_stored(rows, fetched_at)?;
    }
    Ok(stored)
}

/// One domain's parsed rows as the cache write and read would leave them.
pub fn statistics_domain_as_stored(
    rows: Vec<InternalStatsRow>,
    fetched_at: &str,
) -> Result<StatisticsDomain> {
    let mut deduped = BTreeMap::<(String, String), InternalStatsRow>::new();
    for row in rows {
        deduped.insert((format_timestamp(row.bucket_at)?, row.source_kind.clone()), row);
    }
    let mut domain = StatisticsDomain::default();
    if !deduped.is_empty() {
        domain.fetched_at = Some(fetched_at.to_string());
    }
    for ((bucket_at, source_kind), mut row) in deduped {
        let Some(stored_at) = parse_timestamp(&bucket_at) else {
            continue;
        };
        row.bucket_at = stored_at;
        match source_kind.as_str() {
            "closed" => domain.closed.push(row),
            "live_buy" => domain.live_buy.push(row),
            "live_sell" => domain.live_sell.push(row),
            _ => {}
        }
    }
    Ok(domain)
}

/// Closed rows, live-buy rows and the latest fetch stamp behind a chart domain.
pub type ChartRows = (Vec<InternalStatsRow>, Vec<InternalStatsRow>, Option<String>);

/// The statistics rows behind a chart domain. Every domain from 7d up reads both source domains
/// and differs only in the cutoff: the 90-day daily rows before the last 48 hours, the 48-hour
/// hourly rows after.
pub fn chart_statistics_rows(
    statistics: &StoredStatistics,
    domain_key: AnalyticsDomainKey,
    now: OffsetDateTime,
) -> ChartRows {
    let domain_cutoff = now - domain_key.lookback();
    let recent_cutoff = now - TimeDuration::hours(48);
    let source_domains = match domain_key {
        AnalyticsDomainKey::FortyEightHours => vec!["48hours"],
        AnalyticsDomainKey::SevenDays
        | AnalyticsDomainKey::ThirtyDays
        | AnalyticsDomainKey::NinetyDays => vec!["90days", "48hours"],
    };

    let mut closed_rows = Vec::new();
    let mut live_buy_rows = Vec::new();
    let mut latest_fetched_at = None;

    for source_domain in source_domains {
        let domain = statistics.domain(source_domain).expect("known source domain");
        latest_fetched_at = merge_latest_fetched_at(latest_fetched_at, domain.fetched_at.clone());

        let include_row = |row: &&InternalStatsRow| -> bool {
            if row.bucket_at < domain_cutoff {
                return false;
            }
            if source_domain == "90days" {
                return row.bucket_at < recent_cutoff;
            }
            true
        };

        closed_rows.extend(domain.closed.iter().filter(include_row).cloned());
        live_buy_rows.extend(domain.live_buy.iter().filter(include_row).cloned());
    }

    closed_rows.sort_by_key(|row| row.bucket_at);
    live_buy_rows.sort_by_key(|row| row.bucket_at);

    (closed_rows, live_buy_rows, latest_fetched_at)
}

/// The window of kept history a chart domain reads: `pick_finest(rows, variant, from, to)`.
pub fn history_window(domain_key: AnalyticsDomainKey, now: OffsetDateTime) -> (OffsetDateTime, OffsetDateTime) {
    (now - domain_key.lookback(), now + TimeDuration::hours(1))
}

/// `chart_statistics_rows` with the kept history merged in, for the **chart series only**:
/// hourly detail beyond 48 hours where the history holds it, Warframe.Market's daily rows where it
/// does not. Per source and UTC day, the history's rows replace the statistics' when the history
/// has any for that day, so no day is counted at two resolutions. `history` is the kept history
/// for `history_window(domain_key, now)`, `history_fetched_at` its newest fetch (RFC 3339).
///
/// The price zones deliberately keep reading `chart_statistics_rows`: switching them changes
/// verdicts (`ACTION_RULE_VERSION`, the track record), which waits for a measured comparison.
pub fn chart_statistics_rows_with_history(
    statistics: &StoredStatistics,
    history: &[InternalStatsRow],
    history_fetched_at: Option<&str>,
    domain_key: AnalyticsDomainKey,
    now: OffsetDateTime,
) -> ChartRows {
    let (closed_rows, live_buy_rows, latest_fetched_at) =
        chart_statistics_rows(statistics, domain_key, now);
    if matches!(domain_key, AnalyticsDomainKey::FortyEightHours) || history.is_empty() {
        return (closed_rows, live_buy_rows, latest_fetched_at);
    }
    let latest_fetched_at =
        merge_latest_fetched_at(latest_fetched_at, history_fetched_at.map(str::to_string));

    let pick = |source: &str, legacy: Vec<InternalStatsRow>| -> Vec<InternalStatsRow> {
        let from_history: Vec<InternalStatsRow> =
            history.iter().filter(|row| row.source_kind == source).cloned().collect();
        let history_days: HashSet<i64> = from_history
            .iter()
            .map(|row| row.bucket_at.unix_timestamp().div_euclid(DAY))
            .collect();
        let mut merged: Vec<InternalStatsRow> = legacy
            .into_iter()
            .filter(|row| !history_days.contains(&row.bucket_at.unix_timestamp().div_euclid(DAY)))
            .chain(from_history)
            .collect();
        merged.sort_by_key(|row| row.bucket_at);
        merged
    };
    (pick("closed", closed_rows), pick("live_buy", live_buy_rows), latest_fetched_at)
}

/// The price a `live_sell` statistics row stands for: its low, else its first defined price.
pub fn live_sell_reference_price(row: &InternalStatsRow) -> Option<f64> {
    row.min_price
        .or(row.median)
        .or(row.avg_price)
        .or(row.wa_price)
        .or(row.closed_price)
        .or(row.open_price)
}

/// The 30-day price model of a stored item variant: zones and recommended prices from the
/// closed rows of the last 30 days, the current price from the newest 48-hour `live_sell` row.
pub fn price_model(statistics: &StoredStatistics, now: OffsetDateTime) -> Option<ScannerPriceModel> {
    let (closed_rows, _, _) = chart_statistics_rows(statistics, AnalyticsDomainKey::ThirtyDays, now);
    let live_sell = statistics
        .hours_48
        .live_sell
        .last()
        .and_then(live_sell_reference_price);
    price_model_from_closed_rows(&closed_rows, live_sell, now)
}

/// Chart points from stored snapshots: the live floor and the highest buy per bucket, for the
/// snapshots captured inside the domain. Closed-trade fields stay empty: open listings are not
/// sales.
pub fn snapshot_chart_points(
    snapshots: &[MarketSnapshot],
    domain_key: AnalyticsDomainKey,
    bucket_size_key: AnalyticsBucketSizeKey,
    now: OffsetDateTime,
) -> Result<Vec<AnalyticsChartPoint>> {
    // Compared as text, as the stored snapshots are selected.
    let cutoff = format_timestamp(now - domain_key.lookback())?;
    let mut buckets = BTreeMap::<i64, Vec<(Option<f64>, Option<f64>, Option<f64>)>>::new();

    for snapshot in snapshots.iter().filter(|snapshot| snapshot.captured_at.as_str() >= cutoff.as_str()) {
        let Some(captured_at) = parse_timestamp(&snapshot.captured_at) else {
            continue;
        };
        let bucket_start = floor_timestamp(captured_at, bucket_size_key).unix_timestamp();
        buckets.entry(bucket_start).or_default().push((
            snapshot.lowest_sell,
            snapshot.median_sell,
            snapshot.highest_buy,
        ));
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

            // Snapshots are LIVE open listings, not confirmed closed trades. Only the live floor
            // (lowest_sell) and the live highest buy are genuine live signals. The closed-trade
            // fields (median/average/OHLC candle) must come exclusively from the statistics
            // (closed sales): an open-order median here spiked the latest bucket, since unsold
            // overpriced asks dominate the open book.
            AnalyticsChartPoint {
                bucket_at: format_timestamp(
                    OffsetDateTime::from_unix_timestamp(bucket_start).unwrap_or(now),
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

/// The time-of-day grid (7 days × 12 two-hour blocks, plus the 168-hour heat map): liquidity
/// from the snapshots of the last `TIME_OF_DAY_DAYS`, trade volume from `hourly_trades` (the
/// last `HOURLY_TRADE_DAYS` of hourly closed trades, oldest first).
pub fn time_of_day_liquidity(
    snapshots: &[MarketSnapshot],
    hourly_trades: &[HourlyTrade],
    now: OffsetDateTime,
) -> Result<TimeOfDayLiquiditySummary> {
    // Selected and ordered as text, as the stored snapshots are.
    let cutoff = format_timestamp(now - TimeDuration::days(TIME_OF_DAY_DAYS))?;
    let mut snapshots: Vec<&MarketSnapshot> = snapshots
        .iter()
        .filter(|snapshot| snapshot.captured_at.as_str() >= cutoff.as_str())
        .collect();
    snapshots.sort_by(|left, right| left.captured_at.cmp(&right.captured_at));

    Ok(time_of_day_grid(&snapshots, hourly_trades, now))
}

fn time_of_day_grid(
    snapshots: &[&MarketSnapshot],
    hourly_trades: &[HourlyTrade],
    now: OffsetDateTime,
) -> TimeOfDayLiquiditySummary {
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
    for snapshot in snapshots {
        let Some(timestamp) = parse_timestamp(&snapshot.captured_at) else {
            continue;
        };
        let weekday = timestamp.weekday().number_days_from_monday() as i64;
        let entry = per_hour.entry((weekday, timestamp.hour() as i64)).or_default();
        entry.sample_count += 1;
        entry.liquidity_sum += liquidity_score_percent(snapshot);
        entry.visible_quantity_sum += (snapshot.sell_quantity + snapshot.buy_quantity) as f64;
        entry.sell_order_sum += snapshot.sell_order_count as f64;
        if let Some(spread_pct) = snapshot.spread_pct {
            entry.spread_sum += spread_pct;
            entry.spread_count += 1;
        }
    }

    // Closed trades per hour, from the kept hourly history (four weeks), not just the latest
    // 48-hour statistics window.
    for row in hourly_trades {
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
    let today_weekday = now.weekday().number_days_from_monday() as i64;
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

    let current_hour_label = format!("{:02}:00", now.hour());
    let confidence_summary =
        build_time_of_day_confidence(populated_bucket_count, total_sample_count);

    TimeOfDayLiquiditySummary {
        current_hour_label,
        strongest_window_label,
        weakest_window_label,
        today_weekday,
        today_best_labels,
        buckets: raw_buckets,
        hour_of_week,
        confidence_summary,
    }
}

/// Whether the catalog facts describe a set (its supply is its parts, not drop sources).
pub fn item_looks_like_set(item_details: &ItemDetailSummary) -> bool {
    item_details.tags.iter().any(|tag| tag == "set") || item_details.name.ends_with(" Set")
}

/// A set part with its 30-day price model (`price_model`), `None` when it has no statistics.
#[derive(Debug, Clone)]
pub struct SetComponentInput {
    pub component: CachedSetComponentRecord,
    pub price_model: Option<ScannerPriceModel>,
}

/// Where an item's supply comes from: a set's parts, or an item's drop sources.
#[derive(Debug, Clone)]
pub enum SupplyInput {
    SetComponents(Vec<SetComponentInput>),
    DropSources(Vec<DropSourceEntry>),
}

impl Default for SupplyInput {
    fn default() -> Self {
        SupplyInput::DropSources(Vec::new())
    }
}

/// The supply panel: a set's parts priced by their price models, or an item's drop sources.
pub fn supply_context(supply: &SupplyInput) -> ItemSupplyContext {
    match supply {
        SupplyInput::SetComponents(parts) => {
            let mut components = Vec::new();
            for part in parts {
                let component = &part.component;
                let model = part.price_model.as_ref();
                let current_lowest_price = model.and_then(|entry| entry.current_stats_price);
                let recommended_entry_price =
                    model.and_then(|entry| entry.recommended_entry_price.or(entry.current_stats_price));

                components.push(SetComponentAnalysisEntry {
                    item_key: component.component_item_key.clone(),
                    slug: component.component_slug.clone(),
                    name: component.component_name.clone(),
                    image_path: component.component_image_path.clone(),
                    quantity_in_set: component.quantity_in_set.max(1),
                    current_lowest_price,
                    recommended_entry_price,
                    variant_key: "base".to_string(),
                    variant_label: "Base Market".to_string(),
                });
            }

            if components.is_empty() {
                return ItemSupplyContext {
                    mode: "none".to_string(),
                    components: Vec::new(),
                    drop_sources: Vec::new(),
                    confidence_summary: build_confidence_summary(
                        "low",
                        vec!["No cached set components".to_string()],
                    ),
                };
            }
            let confidence_summary = build_supply_confidence("set-components", &components, &[]);
            ItemSupplyContext {
                mode: "set-components".to_string(),
                components,
                drop_sources: Vec::new(),
                confidence_summary,
            }
        }
        SupplyInput::DropSources(drop_sources) => {
            let mode = if drop_sources.is_empty() {
                "none".to_string()
            } else {
                "drop-sources".to_string()
            };
            let confidence_summary = build_supply_confidence(&mode, &[], drop_sources);
            ItemSupplyContext {
                mode,
                components: Vec::new(),
                drop_sources: drop_sources.clone(),
                confidence_summary,
            }
        }
    }
}

/// Everything the per-item analysis reads, for one item variant at one moment.
#[derive(Debug, Clone)]
pub struct ItemInput {
    pub now: OffsetDateTime,
    pub item_key: String,
    pub slug: String,
    /// `base` or `rank:N` (`normalize_variant_key`).
    pub variant_key: String,
    /// `ingame` or `ingame-online` (`normalize_seller_mode`).
    pub seller_mode: String,
    pub statistics: StoredStatistics,
    /// Kept history for the chart domain (`history_window`); only the chart series reads it.
    pub history: Vec<InternalStatsRow>,
    pub history_fetched_at: Option<String>,
    /// The order book's snapshot: just captured (live) or the last stored one (cached).
    pub snapshot: MarketSnapshot,
    /// The live sell orders, cheapest first; empty for a cached build.
    pub live_sell_orders: Vec<WfmDetailedOrder>,
    /// The newest `RECENT_SNAPSHOT_COUNT` stored snapshots (the current one included), oldest first.
    pub recent_snapshots: Vec<MarketSnapshot>,
    /// Stored snapshots of at least the chart domain and `TIME_OF_DAY_DAYS`, oldest first.
    pub snapshot_history: Vec<MarketSnapshot>,
    /// The last `HOURLY_TRADE_DAYS` of hourly closed trades, oldest first.
    pub hourly_trades: Vec<HourlyTrade>,
    /// Catalog facts; the analysis needs them, the analytics do not.
    pub item_details: Option<ItemDetailSummary>,
    pub supply: SupplyInput,
}

/// The statistics stamp an analytics response for `domain_key` will carry (the app's cache key).
pub fn analytics_stats_fetched_at(input: &ItemInput, domain_key: AnalyticsDomainKey) -> Option<String> {
    let (_, _, chart_stats_fetched_at) = chart_statistics_rows_with_history(
        &input.statistics,
        &input.history,
        input.history_fetched_at.as_deref(),
        domain_key,
        input.now,
    );
    merge_latest_fetched_at(input.statistics.hours_48.fetched_at.clone(), chart_stats_fetched_at)
}

/// The analytics response: chart series (with `ChartDetail::Full`), zones, order-book pressure,
/// trend quality and the verdict.
pub fn item_analytics(
    input: &ItemInput,
    domain_key: AnalyticsDomainKey,
    bucket_size_key: AnalyticsBucketSizeKey,
    chart_detail: ChartDetail,
) -> Result<ItemAnalyticsResponse> {
    let now = input.now;
    let snapshot = &input.snapshot;
    let hours_48 = &input.statistics.hours_48;
    let trend_points = resample_rows(
        &hours_48.closed,
        &hours_48.live_buy,
        AnalyticsDomainKey::FortyEightHours,
        AnalyticsBucketSizeKey::OneHour,
        now,
    );
    let (chart_closed_rows, chart_live_buy_rows, chart_stats_fetched_at) =
        chart_statistics_rows_with_history(
            &input.statistics,
            &input.history,
            input.history_fetched_at.as_deref(),
            domain_key,
            now,
        );
    let (support_closed_rows, _, _) =
        chart_statistics_rows(&input.statistics, AnalyticsDomainKey::ThirtyDays, now);
    let historical_zone_anchors = build_historical_zone_anchors(&support_closed_rows, now);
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
        Some(snapshot),
        &input.live_sell_orders,
        now,
    );
    let latest_stats_fetched_at =
        merge_latest_fetched_at(hours_48.fetched_at.clone(), chart_stats_fetched_at);

    let chart_points = if chart_detail == ChartDetail::Full {
        let mut points = merge_snapshot_chart_points(
            resample_rows(
                &chart_closed_rows,
                &chart_live_buy_rows,
                domain_key,
                bucket_size_key,
                now,
            ),
            snapshot_chart_points(&input.snapshot_history, domain_key, bucket_size_key, now)?,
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
            domain_key,
            bucket_size_key,
            now,
        )
    } else {
        Vec::new()
    };

    let recent_snapshots = &input.recent_snapshots;
    let tape_hours = tape_hours(hours_48, now);
    let liquidity_confidence = build_liquidity_confidence(snapshot, recent_snapshots, tape_hours, now);
    let manipulation_confidence = build_manipulation_confidence(recent_snapshots, tape_hours, now);
    let zone_overview = build_entry_exit_zone_overview(
        Some(snapshot),
        &trend_points,
        shared_exit_pricing.zone_bands.as_ref(),
        now,
    );
    let orderbook_pressure = build_orderbook_pressure(Some(snapshot));
    let trend_quality_breakdown = build_trend_quality_breakdown(&trend_points, now);
    let manipulation_risk_level = build_manipulation_risk(snapshot, recent_snapshots, now).risk_level;
    let action_card = build_action_card(
        &zone_overview,
        &orderbook_pressure,
        &trend_quality_breakdown,
        &liquidity_confidence,
        &manipulation_confidence,
        Some(snapshot),
        &manipulation_risk_level,
        liquidity_score_percent(snapshot),
    );
    Ok(ItemAnalyticsResponse {
        item_key: input.item_key.clone(),
        slug: input.slug.clone(),
        variant_key: input.variant_key.clone(),
        variant_label: derive_variant_label(&input.variant_key),
        chart_domain_key: domain_key.as_str().to_string(),
        chart_bucket_size_key: bucket_size_key.as_str().to_string(),
        computed_at: format_timestamp(now)?,
        source_snapshot_at: Some(snapshot.captured_at.clone()),
        source_stats_fetched_at: latest_stats_fetched_at,
        current_snapshot: Some(snapshot.clone()),
        chart_points,
        warmup_points,
        entry_exit_zone_overview: zone_overview,
        orderbook_pressure,
        trend_quality_breakdown,
        action_card,
    })
}

/// The Overview analysis: headline, flip, liquidity, trend, manipulation, time of day, supply,
/// the 30-day range and market age. `analytics` is the 48h/1h analytics response for the same
/// input (`item_analytics`, signals only is enough).
pub fn item_analysis(input: &ItemInput, analytics: &ItemAnalyticsResponse) -> Result<ItemAnalysisResponse> {
    let now = input.now;
    let current_snapshot = &input.snapshot;
    let recent_snapshots = &input.recent_snapshots;
    let statistics = &input.statistics;
    let item_details = input
        .item_details
        .clone()
        .ok_or_else(|| anyhow!("the analysis needs the item's catalog details"))?;
    let (stats_rows, _, _) = chart_statistics_rows(statistics, AnalyticsDomainKey::ThirtyDays, now);

    let manipulation_risk = build_manipulation_risk(current_snapshot, recent_snapshots, now);
    let liquidity_score = liquidity_score_percent(current_snapshot);
    let tape_hours = tape_hours(&statistics.hours_48, now);
    let liquidity_confidence = build_liquidity_confidence(current_snapshot, recent_snapshots, tape_hours, now);
    // The verdict's, not `manipulation_risk`'s own: that one answers for its pattern checks.
    let manipulation_confidence = build_manipulation_confidence(recent_snapshots, tape_hours, now);
    let shared_price_model = price_model(statistics, now);
    let current_floor_price = round_price_option(current_snapshot.lowest_sell);
    let entry_price = resolved_recommended_entry_price(
        shared_price_model
            .as_ref()
            .and_then(|entry| entry.recommended_entry_price),
        current_floor_price,
    );
    let exit_price = round_price_option(recommended_exit_price(
        entry_price,
        &input.live_sell_orders,
        current_snapshot,
        &stats_rows,
        &analytics.entry_exit_zone_overview,
        now,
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
    let supply_context = supply_context(&input.supply);
    let headline_confidence = combined_confidence(
        &[
            &analytics.entry_exit_zone_overview.confidence_summary,
            &liquidity_confidence,
            &trend.confidence_summary,
            &manipulation_confidence,
            &supply_context.confidence_summary,
        ],
        &[],
    );
    let flip_confidence = combined_confidence(
        &[
            &analytics.action_card.confidence_summary,
            &liquidity_confidence,
            &manipulation_confidence,
        ],
        &[],
    );

    let price_range_30d = build_price_range_30d(&stats_rows, current_snapshot.lowest_sell, now);
    let market_age = build_market_age(&statistics.days_90.closed, item_details.release_date.as_deref(), now);
    let sold_48h = sold_48h_from_window(
        &statistics.hours_48.closed,
        statistics.hours_48.fetched_at.as_deref().and_then(parse_timestamp),
        now,
    );
    let time_of_day_liquidity = time_of_day_liquidity(&input.snapshot_history, &input.hourly_trades, now)?;

    Ok(ItemAnalysisResponse {
        item_key: input.item_key.clone(),
        slug: input.slug.clone(),
        variant_key: analytics.variant_key.clone(),
        variant_label: analytics.variant_label.clone(),
        computed_at: format_timestamp(now)?,
        source_snapshot_at: Some(current_snapshot.captured_at.clone()),
        source_stats_fetched_at: analytics.source_stats_fetched_at.clone(),
        headline: AnalysisHeadline {
            sold_48h,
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
            undercut_velocity: undercut_velocity_per_hour(recent_snapshots),
            quantity_weighted_demand,
            liquidity_score: Some(liquidity_score),
            confidence_summary: liquidity_confidence,
        },
        trend,
        manipulation_risk,
        time_of_day_liquidity,
        item_details,
        supply_context,
        action_card: analytics.action_card.clone(),
        price_range_30d,
        market_age,
    })
}

/// Both responses, as the app's Overview shows them: what `/price` and `/analyze` call.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisOutput {
    pub analytics: ItemAnalyticsResponse,
    pub analysis: ItemAnalysisResponse,
}

pub fn analyze_item(input: &ItemInput) -> Result<AnalysisOutput> {
    let analytics = item_analytics(
        input,
        AnalyticsDomainKey::FortyEightHours,
        AnalyticsBucketSizeKey::OneHour,
        ChartDetail::SignalsOnly,
    )?;
    let analysis = item_analysis(input, &analytics)?;
    Ok(AnalysisOutput { analytics, analysis })
}
