//! Every Warframe.Market statistics row the app has ever seen, kept for good and compacted as
//! it ages.
//!
//! ## Why this exists
//!
//! Warframe.Market's `/v1/items/{slug}/statistics` serves hourly buckets for the **last 48 hours
//! only**, and `statistics_cache` replaces an item's rows on every fetch, so hourly detail never
//! outlived those two days. This table accumulates instead: every fetch upserts its rows, and
//! WSHistory's hourly archive (`hourly_history.rs`) fills in every item for the last month, so a
//! new install starts with history rather than an empty chart.
//!
//! `statistics_cache` is left exactly as it was, a cache of the latest fetch. About ten readers
//! assume it holds 48 hours of hourly rows plus 90 days of daily rows; accumulating there would
//! have made them count the same period twice.
//!
//! ## Tiers (user decision, 2026-12-16: never deleted, only compacted)
//!
//! | Age | Resolution |
//! |---|---|
//! | up to 30 days | hourly, as fetched |
//! | 30 to 180 days | daily: Warframe.Market's own daily row when we have it, else the hours folded |
//! | beyond 180 days | weekly, forever |
//!
//! ## Shape
//!
//! WITHOUT ROWID with integer timestamps: ~95 bytes a row, against ~360 for `statistics_cache`
//! with its two indexes (measured 2026-12-16). `bucket_at` is the bucket's start in Unix seconds;
//! weeks start on fixed 7-day boundaries from the epoch, so grouping never depends on locale.
//!
//! Variants follow the live statistics path (`filter_variant_statistics_rows`): `rank:N` for a
//! ranked row, `base` otherwise, and `base` also reads `rank:0`. Subtypes are not split, matching
//! what the app already does with live statistics.

use std::collections::{BTreeMap, HashSet};

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::market_observatory::InternalStatsRow;

/// Hourly rows are kept this long before being folded into days.
pub(crate) const HOURLY_DAYS: i64 = 30;
/// Daily rows are kept this long before being folded into weeks.
pub(crate) const DAILY_DAYS: i64 = 180;

#[cfg(test)]
pub(crate) const HOUR: i64 = 3_600;
pub(crate) const DAY: i64 = 86_400;
pub(crate) const WEEK: i64 = 7 * DAY;

/// Where a row came from. `wfm`: this app's own Warframe.Market fetch. `wsh`: WSHistory's hourly
/// archive (Warframe.Market's rows, fetched by the Pi). `agg`: folded here from finer rows.
pub(crate) const ORIGIN_WFM: &str = "wfm";
pub(crate) const ORIGIN_WSH: &str = "wsh";
const ORIGIN_AGG: &str = "agg";

pub(crate) fn ensure_schema(connection: &Connection) -> Result<()> {
    connection
        .execute_batch(
            "
            CREATE TABLE IF NOT EXISTS stats_history (
              item_key     TEXT NOT NULL,
              variant_key  TEXT NOT NULL,
              source_kind  TEXT NOT NULL,
              bucket_hours INTEGER NOT NULL,
              bucket_at    INTEGER NOT NULL,
              volume       REAL NOT NULL,
              min_price    REAL,
              max_price    REAL,
              open_price   REAL,
              closed_price REAL,
              avg_price    REAL,
              wa_price     REAL,
              median       REAL,
              moving_avg   REAL,
              donch_top    REAL,
              donch_bot    REAL,
              origin       TEXT NOT NULL,
              fetched_at   INTEGER NOT NULL,
              PRIMARY KEY (item_key, variant_key, source_kind, bucket_hours, bucket_at)
            ) WITHOUT ROWID;
            ",
        )
        .context("failed to create the statistics history schema")
}

/// The variant a raw Warframe.Market row belongs to, as the live statistics path files it.
pub(crate) fn variant_for_rank(mod_rank: Option<i64>) -> String {
    match mod_rank {
        Some(rank) => format!("rank:{rank}"),
        None => "base".to_string(),
    }
}

/// Upserts rows of one resolution for one item. A row already stored is replaced only by one
/// fetched at the same time or later: the bucket for the current hour is partial when the app
/// fetches it, and the archive's copy, fetched after the hour closed, must win over it.
pub(crate) fn record(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    bucket_hours: i64,
    rows: &[InternalStatsRow],
    origin: &str,
    fetched_at: i64,
) -> Result<usize> {
    let mut statement = connection.prepare_cached(
        "INSERT INTO stats_history (
           item_key, variant_key, source_kind, bucket_hours, bucket_at, volume, min_price,
           max_price, open_price, closed_price, avg_price, wa_price, median, moving_avg,
           donch_top, donch_bot, origin, fetched_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT(item_key, variant_key, source_kind, bucket_hours, bucket_at) DO UPDATE SET
           volume = excluded.volume, min_price = excluded.min_price,
           max_price = excluded.max_price, open_price = excluded.open_price,
           closed_price = excluded.closed_price, avg_price = excluded.avg_price,
           wa_price = excluded.wa_price, median = excluded.median,
           moving_avg = excluded.moving_avg, donch_top = excluded.donch_top,
           donch_bot = excluded.donch_bot, origin = excluded.origin,
           fetched_at = excluded.fetched_at
         WHERE excluded.fetched_at >= stats_history.fetched_at",
    )?;
    let mut written = 0;
    for row in rows {
        written += statement.execute(params![
            item_key,
            variant_key,
            row.source_kind,
            bucket_hours,
            row.bucket_at.unix_timestamp(),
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
            origin,
            fetched_at,
        ])?;
    }
    Ok(written)
}

struct StoredRow {
    variant_key: String,
    bucket_hours: i64,
    row: InternalStatsRow,
}

fn read_stored(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredRow> {
    let bucket_at: i64 = row.get(3)?;
    Ok(StoredRow {
        variant_key: row.get(0)?,
        bucket_hours: row.get(2)?,
        row: InternalStatsRow {
            bucket_at: OffsetDateTime::from_unix_timestamp(bucket_at)
                .unwrap_or(OffsetDateTime::UNIX_EPOCH),
            source_kind: row.get(1)?,
            volume: row.get(4)?,
            min_price: row.get(5)?,
            max_price: row.get(6)?,
            open_price: row.get(7)?,
            closed_price: row.get(8)?,
            avg_price: row.get(9)?,
            wa_price: row.get(10)?,
            median: row.get(11)?,
            moving_avg: row.get(12)?,
            donch_top: row.get(13)?,
            donch_bot: row.get(14)?,
        },
    })
}

const SELECT_COLUMNS: &str = "variant_key, source_kind, bucket_hours, bucket_at, volume, min_price,
    max_price, open_price, closed_price, avg_price, wa_price, median, moving_avg, donch_top,
    donch_bot";

/// The finest rows available for `[from, to)`, every source kind, oldest first.
///
/// Per source and UTC day: the hours when any are kept, else that day's daily row, else the
/// week's row (when no day of that week has finer data). Never two resolutions for one period,
/// so nothing is counted twice.
pub(crate) fn load_best(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    from: OffsetDateTime,
    to: OffsetDateTime,
) -> Result<Vec<InternalStatsRow>> {
    let from_ts = from.unix_timestamp();
    let to_ts = to.unix_timestamp();
    // `base` also reads `rank:0`, as the live path's `mod_rank.unwrap_or(0) == 0` does.
    let alternate = if variant_key == "base" { "rank:0" } else { variant_key };
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {SELECT_COLUMNS} FROM stats_history
         WHERE item_key = ?1 AND variant_key IN (?2, ?3)
           AND bucket_at >= ?4 AND bucket_at < ?5
         ORDER BY bucket_at ASC"
    ))?;
    let stored = statement
        .query_map(
            params![item_key, variant_key, alternate, from_ts - WEEK, to_ts],
            read_stored,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(pick_finest(stored, variant_key, from_ts, to_ts))
}

fn pick_finest(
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

/// Hourly rows only, for one source, oldest first. For readers that need real hours (the
/// time-of-day grid), where a daily row standing in for a day would read as one busy hour.
pub(crate) fn load_hourly(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    source_kind: &str,
    from: OffsetDateTime,
    to: OffsetDateTime,
) -> Result<Vec<InternalStatsRow>> {
    let alternate = if variant_key == "base" { "rank:0" } else { variant_key };
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {SELECT_COLUMNS} FROM stats_history
         WHERE item_key = ?1 AND variant_key IN (?2, ?3) AND source_kind = ?4
           AND bucket_hours = 1 AND bucket_at >= ?5 AND bucket_at < ?6
         ORDER BY bucket_at ASC"
    ))?;
    let stored = statement
        .query_map(
            params![item_key, variant_key, alternate, source_kind, from.unix_timestamp(), to.unix_timestamp()],
            read_stored,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(pick_finest(stored, variant_key, from.unix_timestamp(), to.unix_timestamp()))
}

/// When anything in an item's history last changed, in Unix seconds. Part of the analytics
/// cache key, so a backfilled day rebuilds the charts it feeds.
pub(crate) fn latest_fetched_at(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
) -> Result<Option<i64>> {
    let alternate = if variant_key == "base" { "rank:0" } else { variant_key };
    Ok(connection
        .query_row(
            "SELECT MAX(fetched_at) FROM stats_history WHERE item_key = ?1 AND variant_key IN (?2, ?3)",
            params![item_key, variant_key, alternate],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten())
}

// ── compaction ──────────────────────────────────────────────────────────────────────────────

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
pub(crate) fn fold(rows: &[InternalStatsRow], bucket_at: OffsetDateTime) -> Option<InternalStatsRow> {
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionOutcome {
    /// Net hourly rows removed: folded into, or superseded by, daily rows.
    pub hourly_rows_folded: usize,
    /// Net daily rows removed by folding into weekly rows.
    pub daily_rows_folded: usize,
}

// ── tiering (pure) ──────────────────────────────────────────────────────────────────────────
//
// `tier_history_rows` is the calculation; `apply_retention` below is only storage around it. The
// function holds no SQLite and no clock, so the Pulse bot (plan-v2 §3.1, `warstonks-core`) runs
// the identical tiering on its own store and the two histories stay comparable.

/// One kept row with its identity, as tiering sees it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TierRow {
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
pub(crate) fn tier_history_rows(rows: Vec<TierRow>, now: OffsetDateTime) -> Vec<TierRow> {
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
fn fold_level(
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

// ── retention (storage around `tier_history_rows`) ──────────────────────────────────────────

/// Applies the tiers to the database. Loads each (item, variant, source) that has a row due,
/// runs `tier_history_rows` on that key's rows older than the hourly window, and writes back only
/// what changed. Cheap once caught up. `now` is passed in so the policy is testable.
pub(crate) fn apply_retention(connection: &mut Connection, now: OffsetDateTime) -> Result<RetentionOutcome> {
    let now_ts = now.unix_timestamp();
    let hourly_cutoff = (now_ts - HOURLY_DAYS * DAY).div_euclid(DAY) * DAY;
    let daily_cutoff = (now_ts - DAILY_DAYS * DAY).div_euclid(WEEK) * WEEK;
    let transaction = connection.transaction()?;
    let keys: Vec<(String, String, String)> = {
        let mut statement = transaction.prepare(
            "SELECT DISTINCT item_key, variant_key, source_kind FROM stats_history
             WHERE (bucket_hours = 1 AND bucket_at < ?1) OR (bucket_hours = 24 AND bucket_at < ?2)",
        )?;
        let keys = statement
            .query_map(params![hourly_cutoff, daily_cutoff], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        keys
    };

    let mut outcome = RetentionOutcome::default();
    for (item_key, variant_key, source_kind) in keys {
        let before: Vec<TierRow> = {
            let mut statement = transaction.prepare_cached(&format!(
                "SELECT {SELECT_COLUMNS}, origin, fetched_at FROM stats_history
                 WHERE item_key = ?1 AND variant_key = ?2 AND source_kind = ?3 AND bucket_at < ?4"
            ))?;
            let rows = statement
                .query_map(params![item_key, variant_key, source_kind, hourly_cutoff], |row| {
                    let stored = read_stored(row)?;
                    Ok(TierRow {
                        item_key: item_key.clone(),
                        variant_key: stored.variant_key,
                        bucket_hours: stored.bucket_hours,
                        origin: row.get(15)?,
                        fetched_at: row.get(16)?,
                        row: stored.row,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let after = tier_history_rows(before.clone(), now);
        let count = |rows: &[TierRow], hours: i64| rows.iter().filter(|row| row.bucket_hours == hours).count();
        outcome.hourly_rows_folded += count(&before, 1).saturating_sub(count(&after, 1));
        outcome.daily_rows_folded += count(&before, 24).saturating_sub(count(&after, 24));

        let key_of = |row: &TierRow| (row.bucket_hours, row.row.bucket_at.unix_timestamp());
        let after_keys: HashSet<(i64, i64)> = after.iter().map(key_of).collect();
        for row in before.iter().filter(|row| !after_keys.contains(&key_of(row))) {
            transaction.execute(
                "DELETE FROM stats_history WHERE item_key = ?1 AND variant_key = ?2
                   AND source_kind = ?3 AND bucket_hours = ?4 AND bucket_at = ?5",
                params![item_key, variant_key, source_kind, row.bucket_hours, row.row.bucket_at.unix_timestamp()],
            )?;
        }
        for row in after.iter().filter(|row| !before.contains(row)) {
            let r = &row.row;
            transaction.execute(
                "INSERT OR REPLACE INTO stats_history (
                   item_key, variant_key, source_kind, bucket_hours, bucket_at, volume, min_price,
                   max_price, open_price, closed_price, avg_price, wa_price, median, moving_avg,
                   donch_top, donch_bot, origin, fetched_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
                params![
                    row.item_key, row.variant_key, r.source_kind, row.bucket_hours,
                    r.bucket_at.unix_timestamp(), r.volume, r.min_price, r.max_price, r.open_price,
                    r.closed_price, r.avg_price, r.wa_price, r.median, r.moving_avg, r.donch_top,
                    r.donch_bot, row.origin, row.fetched_at
                ],
            )?;
        }
    }
    transaction.commit()?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        ensure_schema(&connection).unwrap();
        connection
    }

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

    const DAY0: i64 = 20_000 * DAY; // a Unix day boundary, 2024-10-04

    #[test]
    fn a_later_fetch_replaces_a_partial_hour_but_an_earlier_one_does_not() {
        let connection = memory_db();
        record(&connection, "i", "base", 1, &[row("closed", DAY0, 10.0, 1.0)], ORIGIN_WFM, 100).unwrap();
        record(&connection, "i", "base", 1, &[row("closed", DAY0, 12.0, 4.0)], ORIGIN_WSH, 200).unwrap();
        record(&connection, "i", "base", 1, &[row("closed", DAY0, 99.0, 9.0)], ORIGIN_WFM, 150).unwrap();
        let rows = load_best(&connection, "i", "base", at(DAY0), at(DAY0 + DAY)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].median, Some(12.0));
        assert_eq!(rows[0].volume, 4.0);
    }

    #[test]
    fn load_best_never_returns_two_resolutions_for_one_day() {
        let connection = memory_db();
        // Day 0: hours and a daily row. Day 1: daily only. Days 2..8: one weekly row.
        record(&connection, "i", "base", 1, &[row("closed", DAY0 + 3 * HOUR, 10.0, 1.0)], ORIGIN_WFM, 1).unwrap();
        record(&connection, "i", "base", 24, &[row("closed", DAY0, 11.0, 5.0), row("closed", DAY0 + DAY, 12.0, 5.0)], ORIGIN_WFM, 1).unwrap();
        let week = (DAY0 + 2 * DAY).div_euclid(WEEK) * WEEK + WEEK;
        record(&connection, "i", "base", 168, &[row("closed", week, 13.0, 30.0)], ORIGIN_AGG, 1).unwrap();
        let rows = load_best(&connection, "i", "base", at(DAY0), at(week + WEEK)).unwrap();
        let medians: Vec<f64> = rows.iter().filter_map(|row| row.median).collect();
        assert_eq!(medians, vec![10.0, 12.0, 13.0]);
    }

    #[test]
    fn base_reads_rank_zero_and_prefers_its_own_rows() {
        let connection = memory_db();
        record(&connection, "m", "rank:0", 1, &[row("closed", DAY0, 5.0, 1.0), row("closed", DAY0 + HOUR, 6.0, 1.0)], ORIGIN_WSH, 1).unwrap();
        record(&connection, "m", "base", 1, &[row("closed", DAY0, 7.0, 1.0)], ORIGIN_WFM, 1).unwrap();
        let rows = load_best(&connection, "m", "base", at(DAY0), at(DAY0 + DAY)).unwrap();
        let medians: Vec<f64> = rows.iter().filter_map(|row| row.median).collect();
        assert_eq!(medians, vec![7.0, 6.0]);
        assert!(load_best(&connection, "m", "rank:5", at(DAY0), at(DAY0 + DAY)).unwrap().is_empty());
    }

    #[test]
    fn old_hours_fold_into_a_day_and_old_days_into_a_week() {
        let mut connection = memory_db();
        let hours: Vec<_> = (0..24).map(|hour| row("closed", DAY0 + hour * HOUR, 10.0 + hour as f64, 1.0)).collect();
        record(&connection, "i", "base", 1, &hours, ORIGIN_WSH, 1).unwrap();
        // Recent hours stay hourly.
        let now = at(DAY0 + (HOURLY_DAYS - 1) * DAY);
        assert_eq!(apply_retention(&mut connection, now).unwrap().hourly_rows_folded, 0);

        let now = at(DAY0 + (HOURLY_DAYS + 1) * DAY + HOUR);
        let outcome = apply_retention(&mut connection, now).unwrap();
        assert_eq!(outcome.hourly_rows_folded, 24);
        let rows = load_best(&connection, "i", "base", at(DAY0), at(DAY0 + DAY)).unwrap();
        assert_eq!(rows.len(), 1);
        let day = &rows[0];
        assert_eq!(day.bucket_at, at(DAY0));
        assert_eq!(day.volume, 24.0);
        assert_eq!(day.min_price, Some(9.0));
        assert_eq!(day.max_price, Some(34.0));
        assert_eq!(day.open_price, Some(10.0));
        assert_eq!(day.closed_price, Some(33.0));
        assert_eq!(day.median, Some(21.5));
        assert_eq!(day.moving_avg, None, "rolling indicators are not approximated");
        // Idempotent.
        assert_eq!(apply_retention(&mut connection, now).unwrap().hourly_rows_folded, 0);

        let much_later = at(DAY0 + (DAILY_DAYS + 15) * DAY);
        assert_eq!(apply_retention(&mut connection, much_later).unwrap().daily_rows_folded, 1);
        let rows = load_best(&connection, "i", "base", at(DAY0 - WEEK), at(DAY0 + WEEK)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].volume, 24.0, "nothing is lost, only coarsened");
        assert_eq!(rows[0].bucket_at.unix_timestamp() % WEEK, 0);
    }

    #[test]
    fn warframe_markets_own_daily_row_wins_over_folded_hours() {
        let mut connection = memory_db();
        record(&connection, "i", "base", 1, &[row("closed", DAY0 + HOUR, 10.0, 1.0)], ORIGIN_WFM, 1).unwrap();
        record(&connection, "i", "base", 24, &[row("closed", DAY0, 42.0, 30.0)], ORIGIN_WSH, 1).unwrap();
        let now = at(DAY0 + (HOURLY_DAYS + 2) * DAY);
        assert_eq!(apply_retention(&mut connection, now).unwrap().hourly_rows_folded, 1);
        let rows = load_best(&connection, "i", "base", at(DAY0), at(DAY0 + DAY)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].median, Some(42.0));
        assert_eq!(rows[0].moving_avg, Some(42.0), "the exact row is kept as Warframe.Market sent it");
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
