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

use std::collections::HashSet;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::market_observatory::InternalStatsRow;

// The tiering and the resolution picking are calculations, shared with the bot.
#[cfg(test)]
pub(crate) use warstonks_core::{HOUR, ORIGIN_AGG};
pub(crate) use warstonks_core::{
    pick_finest, tier_history_rows, StoredRow, TierRow, DAILY_DAYS, DAY, HOURLY_DAYS, ORIGIN_WFM,
    ORIGIN_WSH, WEEK,
};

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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionOutcome {
    /// Net hourly rows removed: folded into, or superseded by, daily rows.
    pub hourly_rows_folded: usize,
    /// Net daily rows removed by folding into weekly rows.
    pub daily_rows_folded: usize,
}

// ── tiering: `tier_history_rows` lives in `warstonks-core`; storage around it below ──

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



}
