//! Hourly closed-trade volume per item, kept for four weeks. **Superseded by `stats_history`
//! (3.1.1)**: no longer written or pruned, only read until its rows age out of the window.
//!
//! Warframe.Market's statistics give hourly closed trades for the **last 48 hours only**, and
//! `statistics_cache` replaces that domain on every fetch. So the time-of-day grid ("Best times to
//! trade") could only ever see two weekdays of volume. This table keeps every hourly row we are
//! given, so the grid fills in as statistics are refetched: Scanners refresh every set item's
//! statistics every 12 hours, which covers a scanned item's whole week in about seven days.
//!
//! No new requests: rows are copied from statistics fetches that already happen. Timestamps are
//! the RFC 3339 strings `statistics_cache` uses, so the primary key de-duplicates the overlap
//! between consecutive 48-hour windows.

use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use time::{format_description::well_known::Rfc3339, Duration, OffsetDateTime};

/// How long an hourly row is kept. Four weeks gives each hour-of-week up to four samples.
pub(crate) const RETENTION_DAYS: i64 = 28;

pub(crate) fn ensure_schema(connection: &Connection) -> Result<()> {
    connection
        .execute_batch(
            "
            CREATE TABLE IF NOT EXISTS hourly_trade_history (
              item_key    TEXT NOT NULL,
              variant_key TEXT NOT NULL,
              bucket_at   TEXT NOT NULL,
              volume      REAL NOT NULL,
              median      REAL,
              PRIMARY KEY (item_key, variant_key, bucket_at)
            );
            ",
        )
        .context("failed to create the hourly trade history schema")
}

/// One hour of closed trades, as Warframe.Market reports it.
pub(crate) struct HourlyTrade {
    pub bucket_at: OffsetDateTime,
    pub volume: f64,
    pub median: Option<f64>,
}

#[cfg_attr(not(test), allow(dead_code))]
/// Upserts `rows` for one item and drops that item's rows older than the retention window.
pub(crate) fn record(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    rows: &[HourlyTrade],
    now: OffsetDateTime,
) -> Result<()> {
    let mut statement = connection.prepare_cached(
        "INSERT INTO hourly_trade_history (item_key, variant_key, bucket_at, volume, median)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(item_key, variant_key, bucket_at) DO UPDATE SET
           volume = excluded.volume,
           median = excluded.median",
    )?;
    for row in rows {
        let bucket_at = row.bucket_at.format(&Rfc3339)?;
        statement.execute(params![item_key, variant_key, bucket_at, row.volume.max(0.0), row.median])?;
    }

    let cutoff = (now - Duration::days(RETENTION_DAYS)).format(&Rfc3339)?;
    connection.execute(
        "DELETE FROM hourly_trade_history
         WHERE item_key = ?1 AND variant_key = ?2 AND bucket_at < ?3",
        params![item_key, variant_key, cutoff],
    )?;
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
/// Drops every item's rows older than the retention window. `record` prunes one item at a time,
/// so an item that is never refetched would otherwise keep its rows for ever; the observatory's
/// periodic `prune_old_rows` calls this.
pub(crate) fn prune_all(connection: &Connection, now: OffsetDateTime) -> Result<()> {
    let cutoff = (now - Duration::days(RETENTION_DAYS)).format(&Rfc3339)?;
    connection.execute("DELETE FROM hourly_trade_history WHERE bucket_at < ?1", params![cutoff])?;
    Ok(())
}

/// Every kept hour for one item, oldest first: `stats_history`'s closed hours (which WSHistory
/// backfills for every item), plus this table's older rows for any hour `stats_history` lacks.
///
/// Since 3.1.1 this table is no longer written or pruned; `stats_history` supersedes it. It is
/// read until its last rows age out of the window, so an upgrade does not blank the grid.
pub(crate) fn load(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    now: OffsetDateTime,
) -> Result<Vec<HourlyTrade>> {
    let mut by_hour = std::collections::BTreeMap::<i64, HourlyTrade>::new();
    for row in load_legacy(connection, item_key, variant_key, now)? {
        by_hour.insert(row.bucket_at.unix_timestamp(), row);
    }
    let from = now - Duration::days(RETENTION_DAYS);
    for row in crate::stats_history::load_hourly(connection, item_key, variant_key, "closed", from, now)? {
        by_hour.insert(
            row.bucket_at.unix_timestamp(),
            HourlyTrade { bucket_at: row.bucket_at, volume: row.volume, median: row.median },
        );
    }
    Ok(by_hour.into_values().collect())
}

fn load_legacy(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    now: OffsetDateTime,
) -> Result<Vec<HourlyTrade>> {
    let cutoff = (now - Duration::days(RETENTION_DAYS)).format(&Rfc3339)?;
    let mut statement = connection.prepare_cached(
        "SELECT bucket_at, volume, median FROM hourly_trade_history
         WHERE item_key = ?1 AND variant_key = ?2 AND bucket_at >= ?3
         ORDER BY bucket_at ASC",
    )?;
    let rows = statement.query_map(params![item_key, variant_key, cutoff], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, f64>(1)?,
            row.get::<_, Option<f64>>(2)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (bucket_at, volume, median) = row?;
        if let Ok(bucket_at) = OffsetDateTime::parse(&bucket_at, &Rfc3339) {
            out.push(HourlyTrade { bucket_at, volume, median });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        ensure_schema(&connection).unwrap();
        crate::stats_history::ensure_schema(&connection).unwrap();
        connection
    }

    fn at(value: &str) -> OffsetDateTime {
        OffsetDateTime::parse(value, &Rfc3339).unwrap()
    }

    fn hour(value: &str, volume: f64) -> HourlyTrade {
        HourlyTrade { bucket_at: at(value), volume, median: Some(10.0) }
    }

    #[test]
    fn overlapping_windows_keep_one_row_per_hour() {
        let connection = memory_db();
        let now = at("2026-12-12T12:00:00Z");
        record(&connection, "a", "base", &[hour("2026-12-11T10:00:00Z", 3.0), hour("2026-12-11T11:00:00Z", 4.0)], now).unwrap();
        // The next 48h window repeats 11:00 with a corrected count and adds 12:00.
        record(&connection, "a", "base", &[hour("2026-12-11T11:00:00Z", 5.0), hour("2026-12-11T12:00:00Z", 1.0)], now).unwrap();

        let rows = load(&connection, "a", "base", now).unwrap();
        let volumes: Vec<f64> = rows.iter().map(|row| row.volume).collect();
        assert_eq!(volumes, vec![3.0, 5.0, 1.0]);
    }

    #[test]
    fn rows_past_retention_are_dropped_and_other_items_are_untouched() {
        let connection = memory_db();
        let now = at("2026-12-12T12:00:00Z");
        record(&connection, "a", "base", &[hour("2026-11-01T10:00:00Z", 2.0)], at("2026-11-01T12:00:00Z")).unwrap();
        record(&connection, "b", "base", &[hour("2026-11-01T10:00:00Z", 2.0)], at("2026-11-01T12:00:00Z")).unwrap();
        record(&connection, "a", "base", &[hour("2026-12-12T10:00:00Z", 6.0)], now).unwrap();

        assert_eq!(load(&connection, "a", "base", now).unwrap().len(), 1);
        let count_b: i64 = connection
            .query_row("SELECT COUNT(*) FROM hourly_trade_history WHERE item_key = 'b'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count_b, 1, "pruning one item must not touch another");

        // The periodic sweep catches the item that was never refetched.
        prune_all(&connection, now).unwrap();
        let count_b: i64 = connection
            .query_row("SELECT COUNT(*) FROM hourly_trade_history WHERE item_key = 'b'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count_b, 0);
        assert_eq!(load(&connection, "a", "base", now).unwrap().len(), 1, "recent rows survive the sweep");
    }
}
