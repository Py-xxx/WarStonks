//! World events seen in worldstate, kept so Market › Charts can mark past events on a price chart.
//!
//! The worldstate cache (`worldstate_cache.rs`) keeps only the latest payload per key, so once Baro
//! leaves or a Prime Resurgence rotation ends, nothing remembered it. This table does: each
//! worldstate fetch that already happens (Varzia's vault trader, Baro's void trader) records the
//! event it saw, with the item slugs it touches. History starts on first run.
//!
//! No new requests: rows are written from fetches the app makes anyway. Prime Access has no
//! worldstate source, so it is not recorded here.

use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde::Serialize;
use time::{format_description::well_known::Rfc3339, Duration, OffsetDateTime};

/// How long an event is kept after it ends. The longest chart range is 90 days; twice that leaves
/// room for a range change without losing what was just seen.
pub(crate) const RETENTION_DAYS: i64 = 180;

pub(crate) const KIND_BARO: &str = "baro";
pub(crate) const KIND_PRIME_RESURGENCE: &str = "primeResurgence";

pub(crate) fn ensure_schema(connection: &Connection) -> Result<()> {
    connection
        .execute_batch(
            "
            CREATE TABLE IF NOT EXISTS worldstate_event_history (
              kind          TEXT NOT NULL,
              event_id      TEXT NOT NULL,
              started_at    TEXT NOT NULL,
              ended_at      TEXT,
              last_seen_at  TEXT NOT NULL,
              PRIMARY KEY (kind, event_id)
            );
            CREATE TABLE IF NOT EXISTS worldstate_event_items (
              kind      TEXT NOT NULL,
              event_id  TEXT NOT NULL,
              slug      TEXT NOT NULL,
              PRIMARY KEY (kind, event_id, slug)
            );
            CREATE INDEX IF NOT EXISTS idx_worldstate_event_items_slug
              ON worldstate_event_items (slug);
            ",
        )
        .context("failed to create the worldstate event history schema")
}

/// One event as a worldstate fetch saw it.
pub(crate) struct SeenEvent<'a> {
    pub kind: &'a str,
    /// Stable across fetches of the same event (Baro's visit id, Varzia's activation).
    pub event_id: &'a str,
    pub started_at: &'a str,
    pub ended_at: Option<&'a str>,
    pub slugs: &'a [String],
}

fn normalize_timestamp(value: &str) -> Option<String> {
    OffsetDateTime::parse(value, &Rfc3339).ok().and_then(|time| time.format(&Rfc3339).ok())
}

/// Upserts the event and its slugs. Nothing is pruned (see the end of the function).
/// A start that does not parse is skipped: a marker needs a date.
pub(crate) fn record(connection: &Connection, event: &SeenEvent<'_>, now: OffsetDateTime) -> Result<()> {
    let Some(started_at) = normalize_timestamp(event.started_at) else {
        return Ok(());
    };
    let ended_at = event.ended_at.and_then(normalize_timestamp);
    let now_text = now.format(&Rfc3339)?;
    connection.execute(
        "INSERT INTO worldstate_event_history (kind, event_id, started_at, ended_at, last_seen_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(kind, event_id) DO UPDATE SET
           started_at = excluded.started_at,
           ended_at = excluded.ended_at,
           last_seen_at = excluded.last_seen_at",
        params![event.kind, event.event_id, started_at, ended_at, now_text],
    )?;
    let mut statement = connection.prepare_cached(
        "INSERT OR IGNORE INTO worldstate_event_items (kind, event_id, slug) VALUES (?1, ?2, ?3)",
    )?;
    for slug in event.slugs {
        if !slug.is_empty() {
            statement.execute(params![event.kind, event.event_id, slug])?;
        }
    }
    // Never pruned since 3.1.1 (user decision 2026-12-16: history is kept, not deleted); a few
    // rows per event, so the table stays tiny. `prune` remains for an explicit cleanup.
    let _ = now;
    Ok(())
}

#[allow(dead_code)]
/// Drops events that ended (or, with no end, were last seen) before the retention window.
pub(crate) fn prune(connection: &Connection, now: OffsetDateTime) -> Result<()> {
    let cutoff = (now - Duration::days(RETENTION_DAYS)).format(&Rfc3339)?;
    connection.execute(
        "DELETE FROM worldstate_event_items WHERE (kind, event_id) IN (
           SELECT kind, event_id FROM worldstate_event_history
           WHERE COALESCE(ended_at, last_seen_at) < ?1)",
        params![cutoff],
    )?;
    connection.execute(
        "DELETE FROM worldstate_event_history WHERE COALESCE(ended_at, last_seen_at) < ?1",
        params![cutoff],
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemEventRecord {
    pub kind: String,
    pub started_at: String,
    pub ended_at: Option<String>,
}

/// Every kept event that touches `slug`, oldest first.
pub(crate) fn load_for_slug(connection: &Connection, slug: &str) -> Result<Vec<ItemEventRecord>> {
    let mut statement = connection.prepare_cached(
        "SELECT history.kind, history.started_at, history.ended_at
         FROM worldstate_event_history AS history
         JOIN worldstate_event_items AS items
           ON items.kind = history.kind AND items.event_id = history.event_id
         WHERE items.slug = ?1
         ORDER BY history.started_at ASC",
    )?;
    let rows = statement.query_map(params![slug], |row| {
        Ok(ItemEventRecord {
            kind: row.get(0)?,
            started_at: row.get(1)?,
            ended_at: row.get(2)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
}

/// Records an event from a worldstate fetch. Best-effort: the fetch it rides on must not fail
/// because the history could not be written, so errors are logged and dropped.
pub(crate) fn record_seen_event(app: &tauri::AppHandle, event: &SeenEvent<'_>) {
    let result = crate::market_observatory::open_market_observatory_database(app)
        .and_then(|connection| record(&connection, event, OffsetDateTime::now_utc()));
    if let Err(error) = result {
        eprintln!("[event-history] could not record {} {}: {error:#}", event.kind, event.event_id);
    }
}

/// Market › Charts: the past and current events that touched this item. Local read, no request.
#[tauri::command]
pub async fn get_item_event_history(app: tauri::AppHandle, slug: String) -> Result<Vec<ItemEventRecord>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = crate::market_observatory::open_market_observatory_database(&app)?;
        load_for_slug(&connection, &slug)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        ensure_schema(&connection).unwrap();
        connection
    }

    fn at(value: &str) -> OffsetDateTime {
        OffsetDateTime::parse(value, &Rfc3339).unwrap()
    }

    fn slugs(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn each_fetch_of_one_event_keeps_one_row_and_gathers_its_items() {
        let connection = memory_db();
        let first = slugs(&["wisp_prime_set", "wisp_prime_chassis_blueprint"]);
        let second = slugs(&["wisp_prime_set", "fulmin_prime_set"]);
        for items in [&first, &second] {
            record(
                &connection,
                &SeenEvent {
                    kind: KIND_PRIME_RESURGENCE,
                    event_id: "2026-12-04T14:00:00.000Z",
                    started_at: "2026-12-04T14:00:00.000Z",
                    ended_at: Some("2026-12-18T14:00:00.000Z"),
                    slugs: items,
                },
                at("2026-12-12T12:00:00Z"),
            )
            .unwrap();
        }

        let wisp = load_for_slug(&connection, "wisp_prime_set").unwrap();
        assert_eq!(
            wisp,
            vec![ItemEventRecord {
                kind: KIND_PRIME_RESURGENCE.to_string(),
                started_at: "2026-12-04T14:00:00Z".to_string(),
                ended_at: Some("2026-12-18T14:00:00Z".to_string()),
            }]
        );
        assert_eq!(load_for_slug(&connection, "fulmin_prime_set").unwrap().len(), 1);
        assert!(load_for_slug(&connection, "saryn_prime_set").unwrap().is_empty());
    }

    #[test]
    fn old_events_are_kept_and_an_unreadable_start_is_skipped() {
        let connection = memory_db();
        let items = slugs(&["primed_flow"]);
        record(
            &connection,
            &SeenEvent {
                kind: KIND_BARO,
                event_id: "visit-1",
                started_at: "2026-01-02T13:00:00Z",
                ended_at: Some("2026-01-04T13:00:00Z"),
                slugs: &items,
            },
            at("2026-01-03T00:00:00Z"),
        )
        .unwrap();
        record(
            &connection,
            &SeenEvent { kind: KIND_BARO, event_id: "visit-x", started_at: "soon", ended_at: None, slugs: &items },
            at("2026-01-03T00:00:00Z"),
        )
        .unwrap();
        assert_eq!(load_for_slug(&connection, "primed_flow").unwrap().len(), 1);

        record(
            &connection,
            &SeenEvent {
                kind: KIND_BARO,
                event_id: "visit-2",
                started_at: "2026-12-11T13:00:00Z",
                ended_at: Some("2026-12-13T13:00:00Z"),
                slugs: &items,
            },
            at("2026-12-12T00:00:00Z"),
        )
        .unwrap();
        // Since 3.1.1 nothing is pruned on record: the January visit stays.
        let kept = load_for_slug(&connection, "primed_flow").unwrap();
        assert_eq!(kept.len(), 2, "history is kept, not deleted");
        assert!(kept.iter().any(|event| event.started_at == "2026-12-11T13:00:00Z"));
        prune(&connection, at("2026-12-12T00:00:00Z")).unwrap();
        let kept = load_for_slug(&connection, "primed_flow").unwrap();
        assert_eq!(kept.len(), 1, "an explicit prune still drops past-window events");
        assert_eq!(kept[0].started_at, "2026-12-11T13:00:00Z");
        let orphans: i64 = connection
            .query_row("SELECT COUNT(*) FROM worldstate_event_items WHERE event_id = 'visit-1'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(orphans, 0, "an event's items go with it");
    }
}
