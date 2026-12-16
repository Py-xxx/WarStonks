//! Entry and exit zones: historical anchors, zone bands, exit pricing.
#![allow(unused_imports)]

use crate::*;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use time::format_description::well_known::Rfc3339;
use time::{Duration as TimeDuration, OffsetDateTime};

/// Maximum per-order quantity used for weight in the sell ladder percentile calculation.
/// Orders above this size (typically bot walls) get capped so one large listing
/// cannot dominate the weighted exit price.
pub const SELL_ORDER_WALL_QTY_CAP: i64 = 50;

pub fn aggregate_weighted(values: impl Iterator<Item = (Option<f64>, f64)>) -> Option<f64> {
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

pub fn row_low_anchor(row: &InternalStatsRow) -> Option<f64> {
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

pub fn row_high_anchor(row: &InternalStatsRow) -> Option<f64> {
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

pub fn row_median_anchor(row: &InternalStatsRow) -> Option<f64> {
    row.median
        .or(row.wa_price)
        .or(row.avg_price)
        .or(row.closed_price)
        .or(row.open_price)
        .or(row.moving_avg)
        .or(row.min_price)
        .or(row.max_price)
}

pub fn row_open_anchor(row: &InternalStatsRow) -> Option<f64> {
    row.open_price
        .or(row.closed_price)
        .or(row.min_price)
        .or(row.max_price)
        .or(row.avg_price)
        .or(row.wa_price)
        .or(row.median)
        .or(row.moving_avg)
}

pub fn row_close_anchor(row: &InternalStatsRow) -> Option<f64> {
    row.closed_price
        .or(row.open_price)
        .or(row.max_price)
        .or(row.min_price)
        .or(row.avg_price)
        .or(row.wa_price)
        .or(row.median)
        .or(row.moving_avg)
}

pub fn fair_center_anchor(row: &InternalStatsRow) -> Option<f64> {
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

pub fn round_platinum(value: f64) -> f64 {
    value.round()
}

pub fn percentile_price(sorted_values: &[f64], percentile: f64) -> Option<f64> {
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
pub const ZONE_HISTORY_WINDOW_DAYS: i64 = 30;

pub const ZONE_RECENT_WINDOW_DAYS: i64 = 7;

pub const ZONE_RECENCY_HALF_LIFE_DAYS: f64 = 7.0;

pub const ZONE_VOLUME_WEIGHT_CAP: f64 = 50.0;

// A regime shift discards the whole 30-day window and trusts only the last
// `ZONE_RECENT_WINDOW_DAYS` — so it needs real, sustained evidence, not a single spiky bucket.
// Requiring 5+ recent daily buckets (most of the 7-day recent window) means one outlier day can no
// longer dominate the coarse median; the threshold is raised to 35% so ordinary week-to-week noise
// doesn't trip it either.
pub const ZONE_REGIME_SHIFT_THRESHOLD: f64 = 0.35;

pub const ZONE_REGIME_MIN_RECENT_ROWS: usize = 5;

pub fn zone_row_weight(row: &InternalStatsRow, now: OffsetDateTime) -> f64 {
    let age_days = (now - row.bucket_at).whole_seconds().max(0) as f64 / 86_400.0;
    // `libm::pow`, not `powf`: `powf` is the platform's own `pow`, which may round differently
    // on Windows, macOS and WASM. One implementation keeps the app and the bot identical.
    let recency = libm::pow(0.5, age_days / ZONE_RECENCY_HALF_LIFE_DAYS);
    // Floor at 1 so a zero-volume bucket still contributes a small amount, cap so one
    // huge-volume day can't dominate the distribution.
    let volume_weight = row.volume.clamp(0.0, ZONE_VOLUME_WEIGHT_CAP).max(1.0);
    recency * volume_weight
}

/// Weighted percentile over (value, weight) pairs. Sorts in place; returns `None` only
/// when there are no values.
pub fn weighted_percentile(pairs: &mut [(f64, f64)], percentile: f64) -> Option<f64> {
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

pub fn zone_fair_value(row: &InternalStatsRow) -> Option<f64> {
    row.median
        .or(row.wa_price)
        .or(row.avg_price)
        .or(row.moving_avg)
}

/// Coarse unweighted median of the fair value across rows — used only for the
/// regime-shift comparison.
pub fn rows_fair_median(rows: &[&InternalStatsRow]) -> Option<f64> {
    let mut values: Vec<f64> = rows.iter().filter_map(|row| zone_fair_value(row)).collect();
    if values.is_empty() {
        return None;
    }
    values.sort_by(|left, right| left.total_cmp(right));
    Some(values[values.len() / 2])
}

pub fn build_historical_zone_anchors(rows: &[InternalStatsRow], now: OffsetDateTime) -> Option<HistoricalZoneAnchors> {
    if rows.is_empty() {
        return None;
    }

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

pub fn compute_zone_bands(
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

pub fn recommended_entry_price_from_zone(zone_bands: Option<&ZoneBands>) -> Option<f64> {
    zone_bands.map(|entry| round_platinum(entry.entry_target))
}

pub fn resolved_recommended_entry_price(
    recommended_entry_price: Option<f64>,
    current_floor_price: Option<f64>,
) -> Option<f64> {
    match (recommended_entry_price, current_floor_price) {
        (Some(recommended), Some(current)) if current <= recommended => Some(current),
        (Some(recommended), _) => Some(recommended),
        (None, current) => current,
    }
}

pub fn average_recent_prices(values: &[f64], take: usize) -> Option<f64> {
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
pub fn median_recent_prices(values: &[f64], take: usize) -> Option<f64> {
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
pub fn volume_weighted_percentile(points: &[(f64, f64)], percentile: f64) -> Option<f64> {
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
pub fn volume_weighted_recent_median(points: &[(f64, f64)], take: usize) -> Option<f64> {
    if points.is_empty() {
        return None;
    }
    let start = points.len().saturating_sub(take);
    volume_weighted_percentile(&points[start..], 0.5)
}

/// Median absolute deviation. Unlike standard deviation (and, on small samples, the IQR), a
/// single extreme value cannot inflate it — so it stays a usable yardstick for "how far from
/// normal is this price?" precisely when there IS an outlier to judge.
pub fn median_absolute_deviation(values: &[f64]) -> Option<f64> {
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
pub fn robust_price_bounds(values: &[f64]) -> Option<(f64, f64)> {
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
pub fn winsorized_series(values: &[f64]) -> Vec<f64> {
    let Some((lower, upper)) = robust_price_bounds(values) else {
        return values.to_vec();
    };
    values
        .iter()
        .map(|value| value.clamp(lower, upper))
        .collect()
}

pub fn interquartile_bounds(sorted_values: &[f64]) -> Option<(f64, f64)> {
    if sorted_values.len() < 4 {
        return None;
    }

    let q1 = percentile_price(sorted_values, 0.25)?;
    let q3 = percentile_price(sorted_values, 0.75)?;
    let iqr = q3 - q1;
    Some((q1 - (iqr * 1.5), q3 + (iqr * 1.5)))
}

pub fn weighted_average_pairs(pairs: &[(Option<f64>, f64)]) -> Option<f64> {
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

pub fn build_historical_exit_profile(rows: &[InternalStatsRow], now: OffsetDateTime) -> HistoricalExitProfile {
    let cutoff = now - TimeDuration::days(14);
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

    let recent_volume_cutoff = now - TimeDuration::days(7);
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

pub fn historical_recommended_exit_price(
    entry_price: Option<f64>,
    rows: &[InternalStatsRow],
    zone_bands: Option<&ZoneBands>,
    zone_overview: Option<&EntryExitZoneOverview>,
    now: OffsetDateTime,
) -> Option<f64> {
    if rows.is_empty() {
        return zone_bands
            .map(|entry| round_platinum(entry.exit_target))
            .or_else(|| zone_overview.and_then(|entry| entry.exit_zone_low));
    }

    let profile = build_historical_exit_profile(rows, now);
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

pub fn choose_live_exit_percentile(snapshot: &MarketSnapshot, liquidity_score: f64) -> f64 {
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

pub fn live_exit_cap_price(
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

pub fn align_exit_zone_bands_to_target(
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

pub fn build_shared_exit_pricing(
    entry_price: Option<f64>,
    rows: &[InternalStatsRow],
    zone_bands: Option<&ZoneBands>,
    zone_overview: Option<&EntryExitZoneOverview>,
    snapshot: Option<&MarketSnapshot>,
    sell_orders: &[WfmDetailedOrder],
    now: OffsetDateTime,
) -> SharedExitPricing {
    let historical_target =
        historical_recommended_exit_price(entry_price, rows, zone_bands, zone_overview, now);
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

pub fn weighted_sell_percentile_price(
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

pub fn recommended_exit_price(
    entry_price: Option<f64>,
    sell_orders: &[WfmDetailedOrder],
    snapshot: &MarketSnapshot,
    stats_rows: &[InternalStatsRow],
    zone_overview: &EntryExitZoneOverview,
    now: OffsetDateTime,
) -> Option<f64> {
    build_shared_exit_pricing(
        entry_price,
        stats_rows,
        None,
        Some(zone_overview),
        Some(snapshot),
        sell_orders,
        now,
    )
    .recommended_exit_price
}
