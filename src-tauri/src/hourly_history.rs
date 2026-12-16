//! Backfills `stats_history` from WSHistory's hourly dataset: Warframe.Market's own hourly
//! statistics for every item, archived nightly by the Pi because Warframe.Market only ever serves
//! the last 48 hours (WSHistory `docs/FORMAT.md`, "Hourly dataset").
//!
//! A new install, or one that was closed for days, pulls the missing days of the last month,
//! newest first, so the time-of-day grid and the charts' hourly detail beyond 48 hours have data
//! for every item, not only the ones this machine happened to fetch.
//!
//! Only the `_closed` files (completed trades, ~0.6 MB a day for the whole game). The `_live`
//! files (order book each hour) are ~4× larger and would cost ~650 MB locally for a month; live
//! history still builds up for the items the user opens (user decision 2026-12-16).
//!
//! GitHub only, never Warframe.Market, so the WFM scheduler is not involved. Every fetch is
//! conditional and every day file is immutable, so a day is downloaded once, ever.

use std::io::Read;

use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use time::OffsetDateTime;

use crate::market_observatory::InternalStatsRow;
use crate::stats_history;

const MANIFEST_URL: &str =
    "https://github.com/Py-xxx/WSHistory/releases/download/manifest/hourly-manifest.json";
const MANIFEST_URL_ENV: &str = "WARSTONKS_WSHISTORY_HOURLY_MANIFEST";
/// The hourly dataset's own schema; it versions independently of the daily dataset's.
const SUPPORTED_SCHEMA: i64 = 1;
/// A day file larger than this is refused rather than buffered (a closed day is ~0.6 MB).
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const META_ETAG: &str = "wsh_hourly_manifest_etag";

pub(crate) fn ensure_schema(connection: &Connection) -> Result<()> {
    connection
        .execute_batch(
            "
            CREATE TABLE IF NOT EXISTS stats_history_days (
              day         TEXT NOT NULL,
              kind        TEXT NOT NULL,
              rows        INTEGER NOT NULL,
              ingested_at TEXT NOT NULL,
              PRIMARY KEY (day, kind)
            );
            ",
        )
        .context("failed to create the hourly history ledger")
}

// ── published format ────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ManifestFile {
    pub url: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub rows: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ManifestDay {
    pub day: String,
    #[serde(default)]
    pub files: BTreeMap<String, ManifestFile>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Manifest {
    pub schema: i64,
    #[serde(default)]
    pub days: Vec<ManifestDay>,
}

#[derive(Debug, Deserialize)]
struct DayFile {
    schema: i64,
    day: String,
    #[serde(default)]
    generated_at: Option<String>,
    columns: Vec<String>,
    rows: Vec<Vec<serde_json::Value>>,
}

/// Rows grouped for `stats_history::record`: (item, variant, bucket hours) → rows.
pub(crate) type GroupedRows = BTreeMap<(String, String, i64), Vec<InternalStatsRow>>;

/// Parses one decompressed day file. Column order comes from the file's `columns`; unknown
/// columns are ignored; rows that cannot be placed (no id, no parsable time, an unknown domain
/// or order type) are skipped rather than failing the day.
pub(crate) fn parse_day(json: &str, expected_day: &str) -> Result<(GroupedRows, i64, usize)> {
    let file: DayFile = serde_json::from_str(json).context("hourly day file is not valid JSON")?;
    if file.schema != SUPPORTED_SCHEMA {
        return Err(anyhow!(
            "hourly day file declares schema {} but this build understands {SUPPORTED_SCHEMA}",
            file.schema
        ));
    }
    if file.day != expected_day {
        return Err(anyhow!("manifest promised {expected_day} but the file contains {}", file.day));
    }
    let index = |name: &str| file.columns.iter().position(|column| column == name);
    let item = index("item_id").ok_or_else(|| anyhow!("hourly day file has no item_id column"))?;
    let datetime = index("datetime").ok_or_else(|| anyhow!("hourly day file has no datetime column"))?;
    let domain = index("domain");
    let order_type = index("order_type");
    let mod_rank = index("mod_rank");
    let number = |row: &[serde_json::Value], column: Option<usize>| -> Option<f64> {
        column.and_then(|at| row.get(at)).and_then(serde_json::Value::as_f64)
    };
    let text = |row: &[serde_json::Value], column: Option<usize>| -> Option<String> {
        column.and_then(|at| row.get(at)).and_then(|value| value.as_str().map(str::to_string))
    };
    let [volume, min_price, max_price, open_price, closed_price, avg_price, wa_price, median, moving_avg, donch_top, donch_bot] =
        ["volume", "min_price", "max_price", "open_price", "closed_price", "avg_price", "wa_price",
         "median", "moving_avg", "donch_top", "donch_bot"]
        .map(index);

    let generated_at = file
        .generated_at
        .as_deref()
        .and_then(|value| OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339).ok())
        .map(|moment| moment.unix_timestamp())
        .unwrap_or_else(|| OffsetDateTime::now_utc().unix_timestamp());

    let mut grouped = GroupedRows::new();
    let mut parsed = 0usize;
    for row in &file.rows {
        let Some(item_key) = text(row, Some(item)).filter(|value| !value.is_empty()) else { continue };
        let Some(bucket_at) = text(row, Some(datetime)).and_then(|value| {
            OffsetDateTime::parse(&value, &time::format_description::well_known::Rfc3339).ok()
        }) else {
            continue;
        };
        let bucket_hours = match text(row, domain).as_deref() {
            Some("48hours") | None => 1,
            Some("90days") => 24,
            Some(_) => continue,
        };
        let source_kind = match text(row, order_type).as_deref() {
            Some("closed") | None => "closed",
            Some("buy") => "live_buy",
            Some("sell") => "live_sell",
            Some(_) => continue,
        };
        let rank = number(row, mod_rank).map(|value| value as i64);
        grouped
            .entry((item_key, stats_history::variant_for_rank(rank), bucket_hours))
            .or_default()
            .push(InternalStatsRow {
                bucket_at,
                source_kind: source_kind.to_string(),
                volume: number(row, volume).unwrap_or(0.0),
                min_price: number(row, min_price),
                max_price: number(row, max_price),
                open_price: number(row, open_price),
                closed_price: number(row, closed_price),
                avg_price: number(row, avg_price),
                wa_price: number(row, wa_price),
                median: number(row, median),
                moving_avg: number(row, moving_avg),
                donch_top: number(row, donch_top),
                donch_bot: number(row, donch_bot),
            });
        parsed += 1;
    }
    Ok((grouped, generated_at, parsed))
}

/// Writes one parsed day in a single transaction and records it in the ledger.
pub(crate) fn store_day(
    connection: &mut Connection,
    day: &str,
    kind: &str,
    grouped: &GroupedRows,
    generated_at: i64,
    row_count: usize,
) -> Result<usize> {
    let transaction = connection.transaction()?;
    let mut written = 0;
    for ((item_key, variant_key, bucket_hours), rows) in grouped {
        written += stats_history::record(
            &transaction,
            item_key,
            variant_key,
            *bucket_hours,
            rows,
            stats_history::ORIGIN_WSH,
            generated_at,
        )?;
    }
    transaction.execute(
        "INSERT OR REPLACE INTO stats_history_days (day, kind, rows, ingested_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            day,
            kind,
            row_count as i64,
            OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default()
        ],
    )?;
    transaction.commit()?;
    Ok(written)
}

fn ingested_days(connection: &Connection, kind: &str) -> Result<HashSet<String>> {
    let mut statement = connection.prepare("SELECT day FROM stats_history_days WHERE kind = ?1")?;
    let days = statement
        .query_map(params![kind], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    Ok(days)
}

/// The days to fetch: in the manifest, within the hourly window, not yet ingested. Newest first.
pub(crate) fn wanted_days<'a>(
    manifest: &'a Manifest,
    have: &HashSet<String>,
    today: time::Date,
    kind: &str,
) -> Vec<&'a ManifestDay> {
    let oldest = today - time::Duration::days(stats_history::HOURLY_DAYS);
    let format = time::macros::format_description!("[year]-[month]-[day]");
    let mut wanted: Vec<&ManifestDay> = manifest
        .days
        .iter()
        .filter(|entry| entry.files.contains_key(kind) && !have.contains(&entry.day))
        .filter(|entry| time::Date::parse(&entry.day, &format).is_ok_and(|day| day >= oldest))
        .collect();
    wanted.sort_by(|left, right| right.day.cmp(&left.day));
    wanted
}

// ── network ─────────────────────────────────────────────────────────────────────────────────

fn manifest_url() -> String {
    std::env::var(MANIFEST_URL_ENV).unwrap_or_else(|_| MANIFEST_URL.to_string())
}

fn fetch_manifest(
    client: &reqwest::blocking::Client,
    etag: Option<&str>,
) -> Result<Option<(Manifest, Option<String>)>> {
    let mut request = client.get(manifest_url());
    if let Some(etag) = etag {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    let response = request.send().context("failed to reach the WSHistory hourly manifest")?;
    if response.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(None);
    }
    // Before the collector's first publish the asset does not exist yet: nothing to do.
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Some((Manifest { schema: SUPPORTED_SCHEMA, days: Vec::new() }, None)));
    }
    if !response.status().is_success() {
        return Err(anyhow!("WSHistory hourly manifest returned HTTP {}", response.status()));
    }
    let next_etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let manifest: Manifest = response.json().context("WSHistory hourly manifest is not valid JSON")?;
    if manifest.schema != SUPPORTED_SCHEMA {
        return Err(anyhow!(
            "WSHistory hourly manifest declares schema {} but this build understands {SUPPORTED_SCHEMA}",
            manifest.schema
        ));
    }
    Ok(Some((manifest, next_etag)))
}

/// Downloads, verifies (size, sha256) and decompresses one day file.
fn fetch_file(client: &reqwest::blocking::Client, day: &str, file: &ManifestFile) -> Result<String> {
    if file.bytes > MAX_FILE_BYTES {
        return Err(anyhow!("{day}: {} bytes is larger than this build accepts", file.bytes));
    }
    let response = client.get(&file.url).send().with_context(|| format!("failed to download {day}"))?;
    if !response.status().is_success() {
        return Err(anyhow!("{day} returned HTTP {}", response.status()));
    }
    let bytes = response.bytes().with_context(|| format!("failed to read {day}"))?;
    if file.bytes != 0 && bytes.len() as u64 != file.bytes {
        return Err(anyhow!("{day}: expected {} bytes, got {}", file.bytes, bytes.len()));
    }
    if !file.sha256.is_empty() {
        let digest = format!("{:x}", Sha256::digest(&bytes));
        if !digest.eq_ignore_ascii_case(&file.sha256) {
            return Err(anyhow!("{day}: checksum mismatch, refusing to ingest"));
        }
    }
    let mut json = String::new();
    flate2::read::GzDecoder::new(&bytes[..])
        .read_to_string(&mut json)
        .with_context(|| format!("failed to decompress {day}"))?;
    Ok(json)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HourlyIngestOutcome {
    pub up_to_date: bool,
    pub days_added: usize,
    pub rows_added: usize,
    pub newest_day: Option<String>,
    pub failures: Vec<String>,
}

/// Pulls every missing closed-trades day of the last month, newest first.
pub(crate) fn ingest(connection: &mut Connection) -> Result<HourlyIngestOutcome> {
    stats_history::ensure_schema(connection)?;
    crate::price_history::ensure_schema(connection)?;
    ensure_schema(connection)?;
    const KIND: &str = "closed";

    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .user_agent(concat!("WarStonks/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("failed to build the WSHistory client")?;

    let have = ingested_days(connection, KIND)?;
    // The ETag shortcut only applies when nothing is outstanding locally. A 304 says "the index
    // did not change", not "you hold every day in it".
    let etag = crate::price_history::read_meta(connection, META_ETAG);
    let Some((manifest, next_etag)) = fetch_manifest(&client, etag.as_deref())? else {
        return Ok(HourlyIngestOutcome { up_to_date: true, ..Default::default() });
    };
    let today = OffsetDateTime::now_utc().date();
    let wanted = wanted_days(&manifest, &have, today, KIND);
    let mut outcome = HourlyIngestOutcome {
        newest_day: manifest.days.iter().map(|entry| entry.day.clone()).max(),
        up_to_date: wanted.is_empty(),
        ..Default::default()
    };

    for entry in wanted {
        let Some(file) = entry.files.get(KIND) else { continue };
        let result = fetch_file(&client, &entry.day, file).and_then(|json| parse_day(&json, &entry.day));
        match result {
            Ok((grouped, generated_at, parsed)) => {
                if file.rows > 0 && file.rows as usize != parsed {
                    // Rows the parser skipped are not a corruption signal on their own; a large
                    // gap is. Logged either way, and the day is kept.
                    outcome.failures.push(format!(
                        "{}: manifest lists {} rows, {} were usable",
                        entry.day, file.rows, parsed
                    ));
                }
                match store_day(connection, &entry.day, KIND, &grouped, generated_at, parsed) {
                    Ok(written) => {
                        outcome.days_added += 1;
                        outcome.rows_added += written;
                    }
                    Err(error) => outcome.failures.push(format!("{}: {error}", entry.day)),
                }
            }
            Err(error) => outcome.failures.push(format!("{}: {error}", entry.day)),
        }
    }

    // Only once nothing is outstanding, so a failed day is retried next pass instead of hiding
    // behind a 304.
    let still_missing = !wanted_days(&manifest, &ingested_days(connection, KIND)?, today, KIND).is_empty();
    if !still_missing {
        if let Some(next_etag) = next_etag {
            crate::price_history::write_meta(connection, META_ETAG, &next_etag)?;
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        stats_history::ensure_schema(&connection).unwrap();
        ensure_schema(&connection).unwrap();
        connection
    }

    const DAY_FILE: &str = r#"{"schema":1,"day":"2026-12-15","kind":"closed","source":"warframe.market",
        "generated_at":"2026-12-17T03:01:40Z","coverage_hours":24,"items":2,"items_missing":[],
        "columns":["item_id","domain","order_type","mod_rank","subtype","amber_stars","cyan_stars",
                   "datetime","volume","min_price","max_price","open_price","closed_price",
                   "avg_price","wa_price","median","moving_avg","donch_top","donch_bot","future_field"],
        "rows":[
          ["arcane","48hours","closed",0,null,null,null,"2026-12-15T01:00:00.000+00:00",2,10.0,12.0,10.0,12.0,11.0,11.2,11.0,null,15.0,8.0,7],
          ["arcane","48hours","closed",5,null,null,null,"2026-12-15T01:00:00.000+00:00",1,90.0,90.0,90.0,90.0,90.0,90.0,90.0,null,95.0,80.0,7],
          ["part","48hours","closed",null,null,null,null,"2026-12-15T02:00:00.000+00:00",4,5.0,6.0,5.0,6.0,5.5,5.5,5.0,null,7.0,4.0,7],
          ["part","90days","closed",null,null,null,null,"2026-12-15T00:00:00.000+00:00",40,4.0,7.0,5.0,6.0,5.4,5.4,5.0,5.1,8.0,3.0,7],
          ["part","48hours","closed",null,null,null,null,"not a time",4,5.0,6.0,5.0,6.0,5.5,5.5,5.0,null,7.0,4.0,7],
          ["part","weird","closed",null,null,null,null,"2026-12-15T03:00:00.000+00:00",4,5.0,6.0,5.0,6.0,5.5,5.5,5.0,null,7.0,4.0,7]
        ]}"#;

    #[test]
    fn parses_rows_into_variants_and_resolutions_and_skips_the_unplaceable() {
        let (grouped, generated_at, parsed) = parse_day(DAY_FILE, "2026-12-15").unwrap();
        assert_eq!(parsed, 4);
        assert_eq!(generated_at, 1_797_476_500);
        let keys: Vec<_> = grouped.keys().cloned().collect();
        assert_eq!(
            keys,
            vec![
                ("arcane".to_string(), "rank:0".to_string(), 1),
                ("arcane".to_string(), "rank:5".to_string(), 1),
                ("part".to_string(), "base".to_string(), 1),
                ("part".to_string(), "base".to_string(), 24),
            ]
        );
        let daily = &grouped[&("part".to_string(), "base".to_string(), 24)][0];
        assert_eq!(daily.moving_avg, Some(5.1));
        assert_eq!(daily.volume, 40.0);
    }

    #[test]
    fn refuses_an_unknown_schema_and_a_mislabelled_day() {
        assert!(parse_day(&DAY_FILE.replace(r#""schema":1"#, r#""schema":2"#), "2026-12-15").is_err());
        assert!(parse_day(DAY_FILE, "2026-12-14").is_err());
    }

    #[test]
    fn a_stored_day_lands_in_history_and_the_ledger_and_is_not_wanted_again() {
        let mut connection = memory_db();
        let (grouped, generated_at, parsed) = parse_day(DAY_FILE, "2026-12-15").unwrap();
        store_day(&mut connection, "2026-12-15", "closed", &grouped, generated_at, parsed).unwrap();
        let from = OffsetDateTime::from_unix_timestamp(1_797_292_800).unwrap(); // 2026-12-15
        let to = from + time::Duration::days(1);
        let rows = stats_history::load_best(&connection, "part", "base", from, to).unwrap();
        assert_eq!(rows.len(), 1, "the hour wins over the daily row for the same day");
        // The time-of-day grid reads `base` for an unranked view of a ranked item via rank:0.
        let arcane = stats_history::load_hourly(&connection, "arcane", "base", "closed", from, to).unwrap();
        assert_eq!(arcane.len(), 1);
        assert_eq!(arcane[0].median, Some(11.0));

        let manifest: Manifest = serde_json::from_str(
            r#"{"schema":1,"days":[
                {"day":"2026-12-15","files":{"closed":{"url":"u1","bytes":1,"sha256":"","rows":4}}},
                {"day":"2026-12-14","files":{"closed":{"url":"u2"},"live":{"url":"u3"}}},
                {"day":"2026-10-01","files":{"closed":{"url":"u4"}}},
                {"day":"2026-12-13","files":{"live":{"url":"u5"}}}
            ]}"#,
        )
        .unwrap();
        let have = ingested_days(&connection, "closed").unwrap();
        let today = time::macros::date!(2026 - 12 - 16);
        let wanted: Vec<_> = wanted_days(&manifest, &have, today, "closed").iter().map(|entry| entry.day.clone()).collect();
        assert_eq!(wanted, vec!["2026-12-14"], "held, too old and closed-less days are skipped");
    }
}
