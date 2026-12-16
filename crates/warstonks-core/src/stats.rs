//! Statistics rows: resampling to chart buckets, the 30-day price model, sold in 48h, the 30-day range, market age.
#![allow(unused_imports)]

use crate::*;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use time::format_description::well_known::Rfc3339;
use time::{Duration as TimeDuration, OffsetDateTime};

/// Current-hour activity multiplier from the time-of-day grid: the current 2-hour block's
/// normalized volume divided by the mean normalized volume across populated blocks. Clamped so
/// a single sparse bucket can't wildly distort the sell-time estimate.
pub fn current_hour_volume_factor(summary: &TimeOfDayLiquiditySummary, now: OffsetDateTime) -> Option<f64> {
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
pub fn estimate_daily_volume(chart_points: &[AnalyticsChartPoint], now: OffsetDateTime) -> Option<f64> {
    let cutoff = now - TimeDuration::days(14);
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

pub fn merge_latest_fetched_at(current: Option<String>, candidate: Option<String>) -> Option<String> {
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

/// Derives the live-sell reference price directly from in-memory parsed rows,
/// as `live_sell_reference_price` reads it.
pub fn live_sell_price_from_rows(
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
pub fn build_price_model_from_rows(
    rows_by_domain: &HashMap<String, Vec<InternalStatsRow>>,
    now: OffsetDateTime,
) -> Option<ScannerPriceModel> {
    // Mirror the time-range filtering that `chart_statistics_rows` applies
    // for ThirtyDays: include rows from both source domains within the last
    // 30 days, but exclude the most recent 48 h from the 90-day domain to
    // avoid double-counting with the 48-hour domain.
    let domain_cutoff = now - AnalyticsDomainKey::ThirtyDays.lookback();
    let recent_cutoff = now - TimeDuration::hours(48);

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

    price_model_from_closed_rows(&closed_rows, live_sell_price_from_rows(rows_by_domain), now)
}

/// The 30-day price model (zones, recommended entry and exit, stats liquidity) from the closed
/// rows of the last 30 days, oldest first. `live_sell_reference` is the newest 48-hour `live_sell`
/// row's price (`live_sell_reference_price`). `None` when there are no rows.
pub fn price_model_from_closed_rows(
    closed_rows: &[InternalStatsRow],
    live_sell_reference: Option<f64>,
    now: OffsetDateTime,
) -> Option<ScannerPriceModel> {
    if closed_rows.is_empty() {
        return None;
    }

    let anchors = build_historical_zone_anchors(closed_rows, now);
    let zone_bands = anchors.as_ref().and_then(|a| {
        compute_zone_bands(
            a.support_floor.or(a.fair_low),
            a.fair_high,
            a.support_recurrence,
            a.fair_center,
        )
    });
    let chart_points = resample_rows(
        closed_rows,
        &[],
        AnalyticsDomainKey::ThirtyDays,
        AnalyticsBucketSizeKey::TwentyFourHours,
        now,
    );
    let confidence_summary = if let Some(a) = anchors.as_ref() {
        build_zone_confidence(&chart_points, a.fair_low, a.fair_high, now)
    } else {
        build_confidence_summary("low", vec!["Thin history".to_string()])
    };
    let current_stats_price = live_sell_reference.map(round_platinum);
    let (liquidity_score, sale_state) = score_stats_liquidity(closed_rows, now);
    let recommended_entry_price = recommended_entry_price_from_zone(zone_bands.as_ref());
    let shared_exit_pricing = build_shared_exit_pricing(
        recommended_entry_price,
        closed_rows,
        zone_bands.as_ref(),
        None,
        None,
        &[],
        now,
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

pub fn score_stats_liquidity(rows: &[InternalStatsRow], now: OffsetDateTime) -> (f64, String) {
    if rows.is_empty() {
        return (20.0, "Thin".to_string());
    }

    let cutoff_48h = now - TimeDuration::hours(48);
    let cutoff_30d = now - TimeDuration::days(30);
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
        now,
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

pub fn merge_snapshot_chart_points(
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

pub fn last_defined_value(
    rows: &[InternalStatsRow],
    selector: impl Fn(&InternalStatsRow) -> Option<f64>,
) -> Option<f64> {
    rows.iter().rev().find_map(selector)
}

pub fn floor_timestamp(
    timestamp: OffsetDateTime,
    bucket_size_key: AnalyticsBucketSizeKey,
) -> OffsetDateTime {
    let unix = timestamp.unix_timestamp();
    let bucket_seconds = bucket_size_key.duration().whole_seconds();
    let floored = unix - (unix.rem_euclid(bucket_seconds));
    OffsetDateTime::from_unix_timestamp(floored).unwrap_or(timestamp)
}

pub fn resample_rows(
    rows: &[InternalStatsRow],
    live_buy_rows: &[InternalStatsRow],
    domain_key: AnalyticsDomainKey,
    bucket_size_key: AnalyticsBucketSizeKey,
    now: OffsetDateTime,
) -> Vec<AnalyticsChartPoint> {
    let cutoff = now - domain_key.lookback();
    resample_rows_between(rows, live_buy_rows, cutoff, None, bucket_size_key, now)
}

/// Buckets of indicator warm-up Market › Charts asks for: MACD's 26 + 9 − 1, the longest.
pub const INDICATOR_WARMUP_BUCKETS: i32 = 34;

/// The buckets just before the range, for indicator warm-up (see `warmup_points`). Only whole
/// buckets that end before the range's first bucket starts, so none of them is drawn twice.
pub fn resample_warmup_rows(
    rows: &[InternalStatsRow],
    live_buy_rows: &[InternalStatsRow],
    domain_key: AnalyticsDomainKey,
    bucket_size_key: AnalyticsBucketSizeKey,
    now: OffsetDateTime,
) -> Vec<AnalyticsChartPoint> {
    let range_start = now - domain_key.lookback();
    let first_visible_bucket = floor_timestamp(range_start, bucket_size_key);
    let from = first_visible_bucket - bucket_size_key.duration() * INDICATOR_WARMUP_BUCKETS;
    resample_rows_between(rows, live_buy_rows, from, Some(first_visible_bucket), bucket_size_key, now)
}

pub fn resample_rows_between(
    rows: &[InternalStatsRow],
    live_buy_rows: &[InternalStatsRow],
    cutoff: OffsetDateTime,
    until: Option<OffsetDateTime>,
    bucket_size_key: AnalyticsBucketSizeKey,
    now: OffsetDateTime,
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
                OffsetDateTime::from_unix_timestamp(bucket_start).unwrap_or_else(|_| now);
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
            let historical_anchors = build_historical_zone_anchors(&bucket_rows, now);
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

/// Statistics older than this make "Sold 48h" unknown rather than a number: the stored window is
/// the 48 hours before its fetch, so past a day it no longer describes "the last 48 hours".
pub const SOLD_48H_MAX_AGE_HOURS: i64 = 24;

pub fn sold_48h_from_window(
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
pub const PRICE_RANGE_MIN_DAYS: usize = 5;

/// One price per UTC day from the 30-day statistics rows (daily rows, plus the latest window's
/// hourly ones), then where `current` sits among them.
pub fn build_price_range_30d(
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

pub fn median_of(values: &[f64]) -> Option<f64> {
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
pub const NEW_ITEM_MAX_AGE_DAYS: i64 = 21;

/// Without a release date, a first trade inside three weeks only means "new" when the item has
/// traded like a launch since. An old, thin item whose first trade in the 90-day window happens to
/// be recent has a handful of trades, not dozens.
pub const NEW_ITEM_MIN_LAUNCH_VOLUME: f64 = 30.0;

pub fn build_market_age(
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

/// The catalog's `YYYY-MM-DD` (anything after the date is ignored).
pub fn parse_release_date(value: &str) -> Option<time::Date> {
    let mut parts = value.get(..10)?.split('-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month: u8 = parts.next()?.parse().ok()?;
    let day: u8 = parts.next()?.parse().ok()?;
    time::Date::from_calendar_date(year, time::Month::try_from(month).ok()?, day).ok()
}

/// The price model from kept closed history alone (no Warframe.Market statistics fetched): the
/// last 48 hours stand in for the `48hours` domain, the rest for `90days`, so
/// `build_price_model_from_rows`'s guard against counting the last 48 hours twice keeps them.
pub fn price_model_from_history_rows(rows: Vec<InternalStatsRow>, now: OffsetDateTime) -> Option<ScannerPriceModel> {
    if rows.is_empty() {
        return None;
    }
    let recent_cutoff = now - TimeDuration::hours(48);
    let mut rows_by_domain: HashMap<String, Vec<InternalStatsRow>> = HashMap::new();
    for row in rows {
        let domain = if row.bucket_at >= recent_cutoff { "48hours" } else { "90days" };
        rows_by_domain.entry(domain.to_string()).or_default().push(row);
    }
    build_price_model_from_rows(&rows_by_domain, now)
}
