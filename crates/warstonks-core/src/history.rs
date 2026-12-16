//! Kept statistics history: which resolution wins for a day, and how rows fold into coarser
//! buckets as they age. The app and the bot both keep history this way, so they compress
//! identically (plan-v2 §3.1, D4).
#![allow(unused_imports)]

use crate::*;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use time::format_description::well_known::Rfc3339;
use time::{Duration as TimeDuration, OffsetDateTime};

/// Hourly rows are kept this long before being folded into days.
pub const HOURLY_DAYS: i64 = 30;

/// Daily rows are kept this long before being folded into weeks.
pub const DAILY_DAYS: i64 = 180;

pub const HOUR: i64 = 3_600;
pub const DAY: i64 = 86_400;
pub const WEEK: i64 = 7 * DAY;

/// Where a row came from. `wfm`: this app's own Warframe.Market fetch. `wsh`: WSHistory's hourly
/// archive (Warframe.Market's rows, fetched by the Pi). `agg`: folded here from finer rows.
pub const ORIGIN_WFM: &str = "wfm";
pub const ORIGIN_WSH: &str = "wsh";
pub const ORIGIN_AGG: &str = "agg";

/// A stored history row with the resolution and variant it was kept under.
pub struct StoredRow {
    pub variant_key: String,
    pub bucket_hours: i64,
    pub row: InternalStatsRow,
}

/// The rows to read for `[from_ts, to_ts)`: one per bucket (the requested variant over `rank:0`),
/// and per UTC day the finest resolution kept, so no day is counted at two resolutions. Weekly
/// rows fill only weeks with no daily or hourly row at all.
pub fn pick_finest(
    stored: Vec<StoredRow>,
    variant_key: &str,
    from_ts: i64,
    to_ts: i64,
) -> Vec<InternalStatsRow> {
    // One row per (source, resolution, bucket): the requested variant wins over `rank:0`.
    let mut unique = BTreeMap::<(String, i64, i64), StoredRow>::new();
    for entry in stored {
        let key = (
            entry.row.source_kind.clone(),
            entry.bucket_hours,
            entry.row.bucket_at.unix_timestamp(),
        );
        let replace = match unique.get(&key) {
            Some(existing) => existing.variant_key != variant_key && entry.variant_key == variant_key,
            None => true,
        };
        if replace {
            unique.insert(key, entry);
        }
    }

    let day_of = |ts: i64| ts.div_euclid(DAY);
    let mut hourly_days = HashSet::<(String, i64)>::new();
    let mut covered_days = HashSet::<(String, i64)>::new();
    for ((source, hours, at), _) in &unique {
        if *hours == 1 {
            hourly_days.insert((source.clone(), day_of(*at)));
        }
        if *hours <= 24 {
            covered_days.insert((source.clone(), day_of(*at)));
        }
    }

    let mut out = Vec::new();
    for ((source, hours, at), entry) in unique {
        let keep = match hours {
            1 => at >= from_ts,
            24 => at >= from_ts && !hourly_days.contains(&(source.clone(), day_of(at))),
            _ => {
                let first_day = day_of(at);
                at + WEEK > from_ts
                    && at >= from_ts - WEEK
                    && (0..7).all(|offset| !covered_days.contains(&(source.clone(), first_day + offset)))
            }
        };
        if keep && at < to_ts {
            out.push(entry.row);
        }
    }
    out.sort_by_key(|row| row.bucket_at);
    out
}

/// Folds several rows of one source into one coarser bucket starting at `bucket_at`.
///
/// The rules `price_history::compact_group` uses for the daily archive, with one difference for
/// live rows: a live row's `volume` is how much was listed that hour (a level, not a flow), so it
/// is averaged rather than summed.
///
/// | Field | Rule |
/// |---|---|
/// | `volume` | closed: sum; live: mean |
/// | `min_price` / `max_price` | min / max |
/// | `open_price` / `closed_price` | first bucket's open, last bucket's close |
/// | `avg_price` / `wa_price` / `median` | volume-weighted mean (a median of medians is an approximation) |
/// | `moving_avg`, `donch_top`, `donch_bot` | dropped: rolling indicators over Warframe.Market's own window |
pub fn fold(rows: &[InternalStatsRow], bucket_at: OffsetDateTime) -> Option<InternalStatsRow> {
    let first = rows.iter().min_by_key(|row| row.bucket_at)?;
    let last = rows.iter().max_by_key(|row| row.bucket_at)?;
    let is_closed = first.source_kind == "closed";
    let total_volume: f64 = rows.iter().map(|row| row.volume.max(0.0)).sum();
    let weighted = |pick: fn(&InternalStatsRow) -> Option<f64>| -> Option<f64> {
        let samples: Vec<(f64, f64)> = rows
            .iter()
            .filter_map(|row| pick(row).map(|value| (value, row.volume.max(0.0))))
            .collect();
        if samples.is_empty() {
            return None;
        }
        let weight: f64 = samples.iter().map(|(_, weight)| weight).sum();
        if weight > 0.0 {
            Some(samples.iter().map(|(value, weight)| value * weight).sum::<f64>() / weight)
        } else {
            Some(samples.iter().map(|(value, _)| value).sum::<f64>() / samples.len() as f64)
        }
    };
    let fold_min = |pick: fn(&InternalStatsRow) -> Option<f64>| {
        rows.iter().filter_map(pick).fold(None::<f64>, |best, value| Some(best.map_or(value, |b| b.min(value))))
    };
    let fold_max = |pick: fn(&InternalStatsRow) -> Option<f64>| {
        rows.iter().filter_map(pick).fold(None::<f64>, |best, value| Some(best.map_or(value, |b| b.max(value))))
    };
    Some(InternalStatsRow {
        bucket_at,
        source_kind: first.source_kind.clone(),
        volume: if is_closed { total_volume } else { total_volume / rows.len() as f64 },
        min_price: fold_min(|row| row.min_price),
        max_price: fold_max(|row| row.max_price),
        open_price: first.open_price,
        closed_price: last.closed_price,
        avg_price: weighted(|row| row.avg_price),
        wa_price: weighted(|row| row.wa_price),
        median: weighted(|row| row.median),
        moving_avg: None,
        donch_top: None,
        donch_bot: None,
    })
}

// `tier_history_rows` holds no storage and no clock, so the app and the Pulse bot run the
// identical tiering on their own stores and the two histories stay comparable.

/// One kept row with its identity, as tiering sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct TierRow {
    pub item_key: String,
    pub variant_key: String,
    /// 1 (hourly), 24 (daily) or 168 (weekly).
    pub bucket_hours: i64,
    /// `wfm`, `wsh` (Warframe.Market's own figures) or `agg` (folded here).
    pub origin: String,
    pub fetched_at: i64,
    pub row: InternalStatsRow,
}

/// Applies the tiers to a set of rows and returns the rows to keep. Pure and idempotent.
///
/// Per (item, variant, source):
/// 1. Hourly rows of any UTC day that ended more than `HOURLY_DAYS` ago become one daily row.
///    Warframe.Market's own daily row for that day (origin `wfm`/`wsh`) wins and the hours are
///    dropped in its favour; otherwise the hours are folded (`fold`) together with any folded
///    daily row already there.
/// 2. Daily rows of any whole 7-day week (fixed boundaries from the Unix epoch) that ended more
///    than `DAILY_DAYS` ago become one weekly row, folded with any weekly row already there.
/// Every other row is returned unchanged. New rows get origin `agg` and `fetched_at = now`.
pub fn tier_history_rows(rows: Vec<TierRow>, now: OffsetDateTime) -> Vec<TierRow> {
    let now_ts = now.unix_timestamp();
    let hourly_cutoff = (now_ts - HOURLY_DAYS * DAY).div_euclid(DAY) * DAY;
    let daily_cutoff = (now_ts - DAILY_DAYS * DAY).div_euclid(WEEK) * WEEK;

    let mut by_key = BTreeMap::<(String, String, String), Vec<TierRow>>::new();
    for row in rows {
        by_key
            .entry((row.item_key.clone(), row.variant_key.clone(), row.row.source_kind.clone()))
            .or_default()
            .push(row);
    }

    let mut out = Vec::new();
    for ((item_key, variant_key, _), rows) in by_key {
        let rows = fold_level(rows, 1, 24, hourly_cutoff, DAY, true, &item_key, &variant_key, now_ts);
        let rows = fold_level(rows, 24, 168, daily_cutoff, WEEK, false, &item_key, &variant_key, now_ts);
        out.extend(rows);
    }
    out.sort_by(|left, right| {
        (&left.item_key, &left.variant_key, &left.row.source_kind, left.bucket_hours, left.row.bucket_at)
            .cmp(&(&right.item_key, &right.variant_key, &right.row.source_kind, right.bucket_hours, right.row.bucket_at))
    });
    out
}

/// One tier step for one (item, variant, source): `from_hours` rows older than `cutoff` into
/// `to_hours` buckets of `span` seconds. `exact_wins`: a coarser row of Warframe.Market's own
/// (not `agg`) replaces the finer rows instead of being folded with them.
#[allow(clippy::too_many_arguments)]
pub fn fold_level(
    rows: Vec<TierRow>,
    from_hours: i64,
    to_hours: i64,
    cutoff: i64,
    span: i64,
    exact_wins: bool,
    item_key: &str,
    variant_key: &str,
    now_ts: i64,
) -> Vec<TierRow> {
    let mut kept = Vec::new();
    let mut finer = BTreeMap::<i64, Vec<InternalStatsRow>>::new();
    let mut coarser = BTreeMap::<i64, TierRow>::new();
    for row in rows {
        let at = row.row.bucket_at.unix_timestamp();
        if row.bucket_hours == from_hours && at < cutoff {
            finer.entry(at.div_euclid(span) * span).or_default().push(row.row);
        } else if row.bucket_hours == to_hours {
            coarser.insert(at, row);
        } else {
            kept.push(row);
        }
    }
    for (bucket, finer_rows) in finer {
        let existing = coarser.remove(&bucket);
        if exact_wins {
            if let Some(exact) = existing.as_ref().filter(|row| row.origin != ORIGIN_AGG) {
                coarser.insert(bucket, exact.clone());
                continue;
            }
        }
        let mut inputs = finer_rows;
        if let Some(existing) = existing {
            inputs.push(existing.row);
        }
        let Ok(start) = OffsetDateTime::from_unix_timestamp(bucket) else { continue };
        if let Some(folded) = fold(&inputs, start) {
            coarser.insert(
                bucket,
                TierRow {
                    item_key: item_key.to_string(),
                    variant_key: variant_key.to_string(),
                    bucket_hours: to_hours,
                    origin: ORIGIN_AGG.to_string(),
                    fetched_at: now_ts,
                    row: folded,
                },
            );
        }
    }
    kept.extend(coarser.into_values());
    kept
}

// Moved here with their code from the app's `stats_history.rs`.
#[cfg(test)]
mod tests {
    use super::*;

    const DAY0: i64 = 20_000 * DAY; // a Unix day boundary, 2024-10-04

    fn at(ts: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(ts).unwrap()
    }

    fn row(source: &str, ts: i64, median: f64, volume: f64) -> InternalStatsRow {
        InternalStatsRow {
            bucket_at: at(ts),
            source_kind: source.to_string(),
            volume,
            min_price: Some(median - 1.0),
            max_price: Some(median + 1.0),
            open_price: Some(median),
            closed_price: Some(median),
            avg_price: Some(median),
            wa_price: Some(median),
            median: Some(median),
            moving_avg: Some(median),
            donch_top: Some(median + 5.0),
            donch_bot: Some(median - 5.0),
        }
    }

    fn tier(item: &str, hours: i64, origin: &str, row: InternalStatsRow) -> TierRow {
        TierRow { item_key: item.into(), variant_key: "base".into(), bucket_hours: hours, origin: origin.into(), fetched_at: 1, row }
    }

    /// The pure function on its own, as `warstonks-core` will carry it: no database involved.
    #[test]
    fn tier_history_rows_is_pure_idempotent_and_leaves_recent_rows_alone() {
        let now = at(DAY0 + (HOURLY_DAYS + 1) * DAY + HOUR);
        let mut rows: Vec<TierRow> = (0..24)
            .map(|hour| tier("i", 1, ORIGIN_WSH, row("closed", DAY0 + hour * HOUR, 10.0, 1.0)))
            .collect();
        let recent = tier("i", 1, ORIGIN_WFM, row("closed", DAY0 + 20 * DAY, 50.0, 1.0));
        rows.push(recent.clone());
        // A second item whose old day has Warframe.Market's own daily row.
        rows.push(tier("j", 1, ORIGIN_WFM, row("live_sell", DAY0 + 2 * HOUR, 7.0, 3.0)));
        rows.push(tier("j", 24, ORIGIN_WSH, row("live_sell", DAY0, 8.0, 30.0)));

        let tiered = tier_history_rows(rows, now);
        assert_eq!(tiered.len(), 3);
        let daily_i = tiered.iter().find(|row| row.item_key == "i" && row.bucket_hours == 24).unwrap();
        assert_eq!((daily_i.origin.as_str(), daily_i.fetched_at), (ORIGIN_AGG, now.unix_timestamp()));
        assert_eq!(daily_i.row.volume, 24.0);
        assert!(tiered.contains(&recent));
        let daily_j = tiered.iter().find(|row| row.item_key == "j").unwrap();
        assert_eq!((daily_j.origin.as_str(), daily_j.row.median), (ORIGIN_WSH, Some(8.0)));

        assert_eq!(tier_history_rows(tiered.clone(), now), tiered, "idempotent");
        // Much later, the days become weeks, chained in one call from raw hours too.
        let later = at(DAY0 + (DAILY_DAYS + 15) * DAY);
        let weekly = tier_history_rows(tiered, later);
        assert!(weekly.iter().filter(|row| row.item_key != "i" || row.row.median != Some(50.0)).all(|row| row.bucket_hours == 168));
    }

    #[test]
    fn live_volume_is_a_level_so_it_is_averaged() {
        let folded = fold(&[row("live_sell", DAY0, 10.0, 100.0), row("live_sell", DAY0 + HOUR, 10.0, 300.0)], at(DAY0)).unwrap();
        assert_eq!(folded.volume, 200.0);
        let folded = fold(&[row("closed", DAY0, 10.0, 2.0), row("closed", DAY0 + HOUR, 10.0, 3.0)], at(DAY0)).unwrap();
        assert_eq!(folded.volume, 5.0);
    }
}
