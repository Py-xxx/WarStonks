//! Trend, liquidity, manipulation, confidence and the verdict (action card).
#![allow(unused_imports)]

use crate::*;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use time::format_description::well_known::Rfc3339;
use time::{Duration as TimeDuration, OffsetDateTime};

/// Liquidity below this caps the verdict at Wait; below `ACTION_FULL_LIQUIDITY`, at Hold. The
/// thresholds the retired frontend posture used for "Selective" and "Buy bias".
pub const ACTION_MIN_LIQUIDITY: f64 = 42.0;

pub const ACTION_FULL_LIQUIDITY: f64 = 60.0;

pub const VETO_RATIONALE_RISK: &str = "Manipulation risk is high, so the floor may not hold.";

pub const VETO_RATIONALE_NO_EDGE: &str = "No edge: the exit zone is not above the cheapest listing.";

pub const VETO_RATIONALE_THIN: &str = "Too little trading to sell reliably.";

pub fn slope_over_hours(points: &[AnalyticsChartPoint], series_key: &str, hours: i64) -> Option<f64> {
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

pub fn value_from_series(point: &AnalyticsChartPoint, series_key: &str) -> Option<f64> {
    match series_key {
        "lowestSell" => point.lowest_sell,
        "medianSell" => point.median_sell,
        "weightedAvg" => point.weighted_avg,
        _ => None,
    }
}

pub fn build_trend_metric_set(points: &[AnalyticsChartPoint], series_key: &str) -> TrendMetricSet {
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

pub fn compute_stability(points: &[AnalyticsChartPoint]) -> (f64, f64, f64) {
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

pub fn build_entry_exit_zone_overview(
    snapshot: Option<&MarketSnapshot>,
    points: &[AnalyticsChartPoint],
    zone_bands: Option<&ZoneBands>,
    now: OffsetDateTime,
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
    let confidence_summary = build_zone_confidence(points, fair_value_low, fair_value_high, now);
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

pub fn build_orderbook_pressure(snapshot: Option<&MarketSnapshot>) -> OrderbookPressureSummary {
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
pub fn apply_action_vetoes(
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

pub fn build_action_card(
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

pub fn round_price_option(value: Option<f64>) -> Option<f64> {
    value.map(round_platinum)
}

pub fn build_confidence_summary(level: &str, mut reasons: Vec<String>) -> MarketConfidenceSummary {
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

pub fn confidence_rank(confidence: &MarketConfidenceSummary) -> i32 {
    match confidence.level.as_str() {
        "high" => 2,
        "medium" => 1,
        _ => 0,
    }
}

pub fn combined_confidence(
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

pub fn confidence_suffix(confidence: &MarketConfidenceSummary) -> String {
    if confidence.reasons.is_empty() {
        String::new()
    } else {
        format!(
            " Confidence is reduced because {}.",
            confidence.reasons.join(", ").to_lowercase()
        )
    }
}

pub fn latest_point_age_hours(points: &[AnalyticsChartPoint], now: OffsetDateTime) -> Option<i64> {
    let latest_bucket = points.last()?;
    let timestamp = parse_timestamp(&latest_bucket.bucket_at)?;
    Some((now - timestamp).whole_hours())
}

pub fn build_zone_confidence(
    points: &[AnalyticsChartPoint],
    fair_value_low: Option<f64>,
    fair_value_high: Option<f64>,
    now: OffsetDateTime,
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
    let age_hours = latest_point_age_hours(points, now);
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

pub fn clamp_zone_quality(base_quality: &str, confidence: &MarketConfidenceSummary) -> String {
    match (base_quality, confidence.level.as_str()) {
        ("Excellent", "high") => "Excellent".to_string(),
        ("Excellent", "medium") => "Good".to_string(),
        ("Excellent", _) => "Watch".to_string(),
        ("Good", "low") => "Watch".to_string(),
        (quality, _) => quality.to_string(),
    }
}

pub fn build_pressure_confidence(snapshot: Option<&MarketSnapshot>) -> MarketConfidenceSummary {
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

/// Enough tape for medium and high confidence, counted in our own order book snapshots…
pub const TAPE_MEDIUM_SNAPSHOTS: usize = 4;
pub const TAPE_FULL_SNAPSHOTS: usize = 8;
/// …or in tape hours (`tape_hours`). The counts trend confidence asks of its hourly points.
pub const TAPE_MEDIUM_HOURS: usize = 8;
pub const TAPE_FULL_HOURS: usize = 16;

/// The snapshots the manipulation pattern checks (liquidity withdrawal, undercut cycling, unstable
/// buy pressure) compare. They read order counts and floors, which the hourly rows don't carry.
pub const PATTERN_CHECK_SNAPSHOTS: usize = 6;
/// A pattern has lasted only when its two separate windows cover this long: at the app's 4-minute
/// tracking twelve snapshots cover 44 minutes, a burst of manual refreshes a few seconds.
pub const LASTING_MINUTES: i64 = 30;

/// The hours of the last 48 in which the item traded while Warframe.Market listed it on both
/// sides: the tape an item has before we ever looked at it.
///
/// Only the presence of the rows counts, never their prices or quantities. They are not the
/// in-game book at one moment: they take in listings a buyer could not reach then. And a listing
/// alone proves nothing: three in four item variants have a sell row in 40 or more of the 48
/// hours, traded or not (measured over the whole game, 2026-12-19). Hence the trade.
pub fn tape_hours(hours_48: &StatisticsDomain, now: OffsetDateTime) -> usize {
    let from = now - TimeDuration::hours(48);
    let hours = |rows: &[InternalStatsRow]| -> HashSet<i64> {
        rows.iter()
            .filter(|row| row.bucket_at >= from && row.bucket_at <= now && row.volume > 0.0)
            .map(|row| row.bucket_at.unix_timestamp())
            .collect()
    };
    let (buys, sells) = (hours(&hours_48.live_buy), hours(&hours_48.live_sell));
    hours(&hours_48.closed)
        .iter()
        .filter(|hour| buys.contains(hour) && sells.contains(hour))
        .count()
}

/// How far the tape supports a verdict: the better of the two counts, so hourly rows can raise
/// the confidence our snapshots give and never lower it.
pub fn tape_level(snapshot_count: usize, tape_hours: usize) -> &'static str {
    if snapshot_count >= TAPE_FULL_SNAPSHOTS || tape_hours >= TAPE_FULL_HOURS {
        "high"
    } else if snapshot_count >= TAPE_MEDIUM_SNAPSHOTS || tape_hours >= TAPE_MEDIUM_HOURS {
        "medium"
    } else {
        "low"
    }
}

pub fn build_liquidity_confidence(
    snapshot: &MarketSnapshot,
    recent_snapshots: &[MarketSnapshot],
    tape_hours: usize,
    now: OffsetDateTime,
) -> MarketConfidenceSummary {
    let mut reasons = Vec::new();
    let mut level = tape_level(recent_snapshots.len(), tape_hours);
    match level {
        "low" => reasons.push("Sparse tape".to_string()),
        "medium" => reasons.push("Shallow tape".to_string()),
        _ => {}
    }

    let latest_snapshot_age = recent_snapshots
        .last()
        .and_then(|entry| parse_timestamp(&entry.captured_at))
        .map(|timestamp| (now - timestamp).whole_hours())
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

pub fn build_trend_confidence(
    points: &[AnalyticsChartPoint],
    selected_metric: Option<&TrendMetricSet>,
    now: OffsetDateTime,
) -> MarketConfidenceSummary {
    let usable_points = points
        .iter()
        .filter(|point| {
            point.lowest_sell.is_some()
                || point.median_sell.is_some()
                || point.weighted_avg.is_some()
        })
        .count();
    let latest_age = latest_point_age_hours(points, now).unwrap_or(999);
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

/// The verdict's confidence in the manipulation reading. `build_manipulation_risk` reports its own
/// confidence from the snapshots alone (`tape_hours` 0), because its pattern checks need them.
pub fn build_manipulation_confidence(
    recent_snapshots: &[MarketSnapshot],
    tape_hours: usize,
    now: OffsetDateTime,
) -> MarketConfidenceSummary {
    let mut reasons = Vec::new();
    let mut level = tape_level(recent_snapshots.len(), tape_hours);
    match level {
        "low" => reasons.push("Sparse tape".to_string()),
        "medium" => reasons.push("Limited tape".to_string()),
        _ => {}
    }

    let latest_snapshot_age = recent_snapshots
        .last()
        .and_then(|entry| parse_timestamp(&entry.captured_at))
        .map(|timestamp| (now - timestamp).whole_hours())
        .unwrap_or(999);
    if latest_snapshot_age > 24 {
        reasons.push("Stale tape".to_string());
        level = "low";
    }

    build_confidence_summary(level, reasons)
}

pub fn thin_market_active(snapshot: &MarketSnapshot) -> bool {
    snapshot.sell_order_count < 6 || snapshot.unique_sell_users < 4 || snapshot.buy_order_count < 3
}

pub fn liquidity_withdrawal_active(snapshots: &[MarketSnapshot]) -> bool {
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

pub fn volatile_undercut_active(snapshots: &[MarketSnapshot]) -> bool {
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

pub fn unstable_buy_pressure_active(snapshots: &[MarketSnapshot]) -> bool {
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

/// Whether a pattern check has lasted: it fires on the latest snapshots as a whole, and on each of
/// two separate windows of them, `LASTING_MINUTES` or more from first to last. The windows share no
/// snapshot, so one wobble cannot count twice, and a burst of refreshes does not count as lasting.
pub fn pattern_lasted<F>(snapshots: &[MarketSnapshot], is_active: F) -> bool
where
    F: Fn(&[MarketSnapshot]) -> bool,
{
    let Some(start) = snapshots.len().checked_sub(2 * PATTERN_CHECK_SNAPSHOTS) else {
        return false;
    };
    let latest = &snapshots[start..];
    let (earlier, later) = latest.split_at(PATTERN_CHECK_SNAPSHOTS);
    spans_lasting_minutes(latest) && is_active(snapshots) && is_active(earlier) && is_active(later)
}

fn spans_lasting_minutes(snapshots: &[MarketSnapshot]) -> bool {
    let at = |entry: Option<&MarketSnapshot>| entry.and_then(|entry| parse_timestamp(&entry.captured_at));
    match (at(snapshots.first()), at(snapshots.last())) {
        (Some(first), Some(last)) => (last - first).whole_minutes() >= LASTING_MINUTES,
        _ => false,
    }
}

pub fn append_persistence_detail(base: &str, streak: usize) -> String {
    if streak >= 6 {
        format!("{base} This has stayed active across the latest {streak} snapshots.")
    } else if streak >= 3 {
        format!("{base} This has persisted across the latest {streak} snapshots.")
    } else {
        base.to_string()
    }
}

pub fn latest_signal_streak<F>(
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

pub fn build_time_of_day_confidence(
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

pub fn build_supply_confidence(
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
pub fn piecewise_lerp(x: f64, anchors: &[(f64, f64)]) -> f64 {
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

pub fn liquidity_score_percent(snapshot: &MarketSnapshot) -> f64 {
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

pub fn liquidity_label(score: f64) -> String {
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

pub fn efficiency_score_percent(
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

pub fn efficiency_label(score: Option<f64>) -> String {
    match score {
        Some(value) if value >= 75.0 => "Plat Machine".to_string(),
        Some(value) if value >= 50.0 => "Balanced".to_string(),
        Some(value) if value >= 25.0 => "Slow Burn".to_string(),
        Some(_) => "Capital Trap".to_string(),
        None => "Pending".to_string(),
    }
}

pub fn undercut_velocity_per_hour(snapshots: &[MarketSnapshot]) -> Option<f64> {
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

pub fn snapshot_std_dev(values: &[f64]) -> Option<f64> {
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

pub fn build_manipulation_risk(
    snapshot: &MarketSnapshot,
    recent_snapshots: &[MarketSnapshot],
    now: OffsetDateTime,
) -> ManipulationRiskSummary {
    let confidence_summary = build_manipulation_confidence(recent_snapshots, 0, now);
    let mut snapshots = recent_snapshots.to_vec();
    match snapshots.last() {
        Some(last) if last.captured_at == snapshot.captured_at => {
            if let Some(last_mut) = snapshots.last_mut() {
                *last_mut = snapshot.clone();
            }
        }
        _ => snapshots.push(snapshot.clone()),
    }

    let allow_pattern_signals =
        confidence_summary.level != "low" && snapshots.len() >= PATTERN_CHECK_SNAPSHOTS;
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
    let withdrawal_lasted =
        allow_pattern_signals && pattern_lasted(&snapshots, liquidity_withdrawal_active);
    let undercut_lasted = allow_pattern_signals && pattern_lasted(&snapshots, volatile_undercut_active);
    let unstable_buy_lasted =
        allow_pattern_signals && pattern_lasted(&snapshots, unstable_buy_pressure_active);
    // The snapshots a lasting pattern was seen in; 1 adds no "stayed active" sentence.
    let pattern_streak = |lasted: bool| if lasted { 2 * PATTERN_CHECK_SNAPSHOTS } else { 1 };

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
                    pattern_streak(withdrawal_lasted),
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
                    pattern_streak(undercut_lasted),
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
                    pattern_streak(unstable_buy_lasted),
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
    let pattern_lasts = withdrawal_lasted || undercut_lasted || unstable_buy_lasted;
    // A thin book is a standing state: looking again sees the same few listings, so it never makes
    // High on its own, however long it lasts.
    let thin_market_lasts = thin_market_streak >= 2 * PATTERN_CHECK_SNAPSHOTS && spans_lasting_minutes(&snapshots);
    let risk_level = if active_signals >= 3 || pattern_lasts {
        "High"
    } else if active_signals >= 2 || thin_market_lasts {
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
        pattern_checks_ran: allow_pattern_signals,
        confidence_summary,
    }
}

pub fn build_trend_quality_breakdown(points: &[AnalyticsChartPoint], now: OffsetDateTime) -> TrendQualityBreakdown {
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
    let confidence_summary = build_trend_confidence(points, tabs.get("lowestSell"), now);

    TrendQualityBreakdown {
        selected_tab: "lowestSell".to_string(),
        tabs,
        stability,
        volatility,
        noise,
        confidence_summary,
    }
}

pub fn build_trend_summary(breakdown: &TrendQualityBreakdown) -> TrendSummary {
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

pub fn confidence_percent(confidence: &MarketConfidenceSummary) -> f64 {
    match confidence.level.as_str() {
        "high" => 100.0,
        "medium" => 72.0,
        _ => 44.0,
    }
}
