use anyhow::{anyhow, Context, Result};
use reqwest::blocking::Client;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};
use time::{Duration as TimeDuration, OffsetDateTime};

use crate::error_log::{log_feature_error_best_effort, log_feature_event_best_effort};
use crate::item_catalog_v2;
use crate::wfm_scheduler::{execute_coalesced_wfm_request, RequestPriority, WfmHttpResponse};

// The calculations and the types they work on live in `warstonks-core`, shared with the bot.
// Re-exported so the rest of the app keeps naming them `market_observatory::…`.
pub use warstonks_core::*;

const MARKET_OBSERVATORY_DATABASE_FILE: &str = "market_observatory.sqlite";
const WFM_API_BASE_URL_V1: &str = "https://api.warframe.market/v1";
const WFM_API_BASE_URL_V2: &str = "https://api.warframe.market/v2";
const WFM_LANGUAGE_HEADER: &str = "en";
const WFM_PLATFORM_HEADER: &str = "pc";
const WFM_CROSSPLAY_HEADER: &str = "true";
// Descriptive, identifying User-Agent required by Warframe.Market's API rules (name/version/
// website, never browser-disguised). Format: `ProjectName/version (+url)`.
const WFM_USER_AGENT: &str =
    concat!("WarStonks/", env!("CARGO_PKG_VERSION"), " (+https://pyth.co.za)");
const TRACKING_SNAPSHOT_INTERVAL_MINUTES: i64 = 4;
/// Snapshots are kept at full rate this long, then thinned (`thin_old_snapshots`), never deleted.
const SNAPSHOT_RETENTION_DAYS: i64 = 30;
const SNAPSHOT_THIN_DAILY_AFTER_DAYS: i64 = 180;
const SET_COMPOSITION_CACHE_RETENTION_DAYS: i64 = 30;
const SCANNER_STATS_FRESHNESS_HOURS: i64 = 12;

/// How recently WFM statistics must have been fetched for an interactive market build to reuse
/// them instead of fetching again.
///
/// The live path used to call `fetch_and_cache_statistics` **unconditionally** — one rate-limited
/// Instant request on every build, including every flip of the Charts tab's range or bucket, and
/// every time you returned to an item you had just looked at. The scanner path had checked
/// freshness for years (`SCANNER_STATS_FRESHNESS_HOURS`); the interactive path never did.
///
/// Five minutes is deliberately far tighter than the scanner's twelve hours: this is the number a
/// trader sees. It is still safe because these are **closed-trade aggregates bucketed by hour** —
/// WFM cannot produce a new value inside the window. The live *snapshot and orders* call, which
/// is what actually carries current prices, stays unconditional.
///
/// The Refresh button bypasses this entirely; see the `force` flag.
const MARKET_STATS_FRESHNESS_MINUTES: i64 = 5;
const SCANNER_WFM_STATS_TIMEOUT_SECONDS: u64 = 5;
const SCANNER_ITEM_MAX_ATTEMPTS: usize = 3;
const SCANNER_ITEM_TOTAL_DEADLINE_SECONDS: u64 = 25;
// Number of items to prefetch statistics for ahead of the current scan position.
// Keeps up to SCANNER_PREFETCH_LOOKAHEAD + 1 concurrent HTTP slots occupied at once,
// fully saturating the 3-req/s rate window instead of leaving it half-idle.
// Maximum number of items processed concurrently by the scanner.  Each active
// item holds one Low-priority WFM scheduler ticket, so this bounds how many
// scanner threads are waiting on the rate-limited queue at any time.
const SCANNER_WINDOW_SIZE: usize = 3;
const WFM_DEFAULT_REQUEST_TIMEOUT_SECONDS: u64 = 20;
const ARBITRAGE_SCANNER_STALE_MINUTES: i64 = 2;
const ARBITRAGE_SCANNER_HEARTBEAT_SECONDS: u64 = 3;

const ARBITRAGE_SCANNER_KEY: &str = "arbitrage";
const ARBITRAGE_SCANNER_PROGRESS_EVENT: &str = "arbitrage-scanner-progress";

fn build_support_error_message(summary: &str) -> String {
    format!("{summary} If it keeps happening, report it in Discord.")
}

fn log_market_error_and_build_message(
    app: &tauri::AppHandle,
    feature: &str,
    stage: &str,
    detail: &str,
    summary: &str,
    error: &anyhow::Error,
) -> String {
    log_feature_error_best_effort(app, feature, stage, detail, error);
    build_support_error_message(summary)
}

fn log_scanner_error_and_build_message(
    app: &tauri::AppHandle,
    stage: &str,
    detail: &str,
    summary: &str,
    error: &anyhow::Error,
) -> String {
    log_market_error_and_build_message(app, "scanner", stage, detail, summary, error)
}

fn scoped_wfm_coalesce_key(prefix: &str, priority: RequestPriority, slug: &str) -> String {
    let priority_scope = match priority {
        RequestPriority::Instant => "instant",
        RequestPriority::High => "high",
        RequestPriority::Medium => "medium",
        RequestPriority::Low => "low",
    };
    format!("{prefix}:{priority_scope}:{slug}")
}

fn scoped_wfm_orders_coalesce_key(
    priority: RequestPriority,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
) -> String {
    format!(
        "{}:{}:{}",
        scoped_wfm_coalesce_key("orders", priority, slug),
        variant_key,
        seller_mode
    )
}

#[derive(Debug, Clone)]
struct RelicCatalogEntry {
    item_key: String,
    slug: String,
    name: String,
    image_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MarketTrackingSource {
    Search,
    Watchlist,
    Analytics,
    TradeHealth,
}

impl MarketTrackingSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Watchlist => "watchlist",
            Self::Analytics => "analytics",
            Self::TradeHealth => "trade-health",
        }
    }

    fn from_str(value: &str) -> Option<Self> {
        match value {
            "search" => Some(Self::Search),
            "watchlist" => Some(Self::Watchlist),
            "analytics" => Some(Self::Analytics),
            "trade-health" => Some(Self::TradeHealth),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketVariant {
    pub key: String,
    pub label: String,
    pub rank: Option<i64>,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedTradeHealthContext {
    pub trend_direction: String,
    pub trend_summary: String,
    pub liquidity_score: Option<f64>,
    pub liquidity_label: String,
    pub pressure_label: String,
    pub exit_zone_low: Option<f64>,
    /// Top of the fair-value exit zone — the ceiling Smart Manage prices toward.
    pub exit_zone_high: Option<f64>,
    /// Recent units sold per day, derived from tracked trade-volume history. Drives the
    /// estimated time-to-sell shown on listing health. None when there isn't enough volume
    /// history to be meaningful.
    pub daily_volume: Option<f64>,
    /// Multiplier for the current hour's activity vs the item's own average (1.0 = typical,
    /// >1 busier than usual right now, <1 quieter). Scales the "now" sell-time estimate.
    pub current_hour_volume_factor: Option<f64>,
    /// How fast the floor is being undercut right now (undercut steps per hour). High = a race
    /// to the bottom / price war.
    pub undercut_velocity: Option<f64>,
    /// Graded confidence in this context, 0=low … derived from source freshness + sample depth.
    pub confidence_level: String,
    pub confidence_label: String,
    pub is_degraded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRelicRefinementCounts {
    pub intact: u32,
    pub exceptional: u32,
    pub flawless: u32,
    pub radiant: u32,
    pub total: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRelicDropEntry {
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub rarity: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRelicEntry {
    pub relic_item_id: Option<String>,
    pub slug: Option<String>,
    pub name: String,
    pub tier: String,
    pub code: String,
    pub image_path: Option<String>,
    pub counts: OwnedRelicRefinementCounts,
    pub drops: Vec<OwnedRelicDropEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRelicInventoryCache {
    pub entries: Vec<OwnedRelicEntry>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArbitrageScannerResponse {
    pub computed_at: String,
    pub scan_started_at: String,
    pub scan_finished_at: String,
    pub scanned_set_count: usize,
    pub scanned_component_count: usize,
    pub opportunity_count: usize,
    pub refreshed_set_count: usize,
    pub refreshed_statistics_count: usize,
    pub skipped_entry_count: usize,
    #[serde(default)]
    pub skipped_entries: Vec<ScannerSkippedEntry>,
    #[serde(default)]
    pub skipped_summary_text: Option<String>,
    #[serde(default)]
    pub scanned_relic_count: usize,
    #[serde(default)]
    pub relic_opportunity_count: usize,
    pub results: Vec<ArbitrageScannerSetEntry>,
    #[serde(default)]
    pub relic_roi_results: Vec<RelicRoiEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArbitrageScannerProgress {
    pub scanner_key: String,
    pub status: String,
    pub progress_value: f64,
    pub stage_label: String,
    pub status_text: String,
    pub updated_at: String,
    pub started_at: Option<String>,
    pub last_completed_at: Option<String>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub current_set_name: Option<String>,
    #[serde(default)]
    pub current_component_name: Option<String>,
    #[serde(default)]
    pub completed_set_count: usize,
    #[serde(default)]
    pub total_set_count: usize,
    #[serde(default)]
    pub completed_component_count: usize,
    #[serde(default)]
    pub total_component_count: usize,
    #[serde(default)]
    pub skipped_entry_count: usize,
    #[serde(default)]
    pub retrying_item_name: Option<String>,
    #[serde(default)]
    pub retry_attempt: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArbitrageScannerState {
    pub latest_scan: Option<ArbitrageScannerResponse>,
    pub progress: ArbitrageScannerProgress,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCompletionOwnedItem {
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub quantity: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCompletionScreenshotImportRow {
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub quantity: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct OwnedSetComponentDelta {
    pub sync_key: String,
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub quantity_delta: i64,
}

#[derive(Debug, Clone, Default)]
struct ScannerRuntimeProgress {
    current_set_name: Option<String>,
    current_component_name: Option<String>,
    completed_set_count: usize,
    total_set_count: usize,
    completed_component_count: usize,
    total_component_count: usize,
    skipped_entry_count: usize,
    retrying_item_name: Option<String>,
    retry_attempt: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannerSkippedEntry {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy)]
enum ScannerWorkKind {
    Set,
    Component,
}

#[derive(Debug, Clone)]
struct ScannerWorkUnit {
    item_key: Option<String>,
    slug: String,
    display_name: String,
    stage_label: &'static str,
    current_set_name: Option<String>,
    current_component_name: Option<String>,
    completion_text: String,
    kind: ScannerWorkKind,
    attempt: usize,
}

/// Result sent back to the main scan loop when a sliding-window worker thread finishes.
struct ScannerItemResult {
    work_unit: ScannerWorkUnit,
    /// `None` = success; `Some(msg)` = error message.
    error: Option<String>,
    /// Number of cold-cache WFM fetches performed by this worker.
    refreshed_delta: usize,
}

struct ArbitrageScannerRunOutcome {
    response: ArbitrageScannerResponse,
    was_stopped: bool,
    skipped_entry_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WfmItemOrdersResponse {
    pub api_version: Option<String>,
    pub slug: String,
    pub variant_key: String,
    pub sell_orders: Vec<WfmDetailedOrder>,
    pub buy_orders: Vec<WfmDetailedOrder>,
    pub snapshot: MarketSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackingRefreshSummary {
    pub refreshed_items: usize,
    pub due_items: usize,
}

/// Statistics rows parsed from a WFM HTTP response, ready to be persisted by
/// the background writer thread.  Carrying rows as a value here means the
/// HTTP fetch thread can hand off the write work and continue immediately
/// without waiting for any disk I/O.
struct WriteTask {
    item_key: String,
    slug: String,
    variant_key: String,
    fetched_at: String,
    rows_by_domain: HashMap<String, Vec<InternalStatsRow>>,
}

#[derive(Debug)]
struct TrackingTarget {
    item_key: String,
    slug: String,
    variant_key: String,
    seller_mode: String,
}

fn now_utc() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

fn resolve_market_observatory_db_path(app: &tauri::AppHandle) -> Result<PathBuf> {
    let app_data_dir = app
        .path()
        .app_data_dir()
        .context("failed to resolve the app data directory")?;
    Ok(app_data_dir.join(MARKET_OBSERVATORY_DATABASE_FILE))
}

pub(crate) fn open_market_observatory_database(app: &tauri::AppHandle) -> Result<Connection> {
    let db_path = resolve_market_observatory_db_path(app)?;
    if let Some(parent_dir) = db_path.parent() {
        std::fs::create_dir_all(parent_dir).context("failed to create app data directory")?;
    }

    let mut connection =
        Connection::open(db_path).context("failed to open market observatory db")?;
    connection
        .busy_timeout(Duration::from_secs(30))
        .context("failed to configure market observatory busy timeout")?;
    run_item_key_migration_if_needed(app, &mut connection)?;
    initialize_market_observatory_schema(&connection)?;
    Ok(connection)
}

/// Runs the one-time `item_id` -> `item_key` migration (see `market_observatory_migration.rs`)
/// if, and only if, this database is still on the old schema. Called on every
/// `open_market_observatory_database`, which is why the check has to be cheap and the migration
/// itself idempotent — this is not a special startup-only path.
///
/// The v2-catalog-readiness guard matters more than it looks: `open_market_observatory_database`
/// gets called from background loops (`lib.rs`'s `setup()` starts some immediately) that can run
/// before the boot sequence's catalog v2 build finishes. If migration ran with an empty (not-yet
/// -built) v2 catalog, every preserved row would resolve to a null `item_key` — and because the
/// schema itself is what `needs_migration` checks, THAT would look like "already migrated" and
/// never get a second chance to resolve correctly. Deferring to a later call, once the v2
/// catalog genuinely exists, is what avoids permanently orphaning the watchlist and owned parts.
fn run_item_key_migration_if_needed(
    app: &tauri::AppHandle,
    connection: &mut Connection,
) -> Result<()> {
    if !crate::market_observatory_migration::needs_migration(connection)
        .context("failed to check whether market observatory needs the item_key migration")?
    {
        return Ok(());
    }
    let catalog_v2_path = crate::item_catalog_v2::catalog_v2_database_path(app)?;
    if !catalog_v2_path.exists() {
        // Not an error — just not our turn yet. The next call (there will be one; this function
        // runs on every database open) tries again.
        return Ok(());
    }

    let slug_to_item_key = crate::item_catalog_v2::load_slug_to_item_key_map(app)
        .context("failed to load the item catalog v2 slug map for migration")?;
    let summary = crate::market_observatory_migration::migrate(connection, &slug_to_item_key)
        .context("failed to migrate market observatory to item_key")?;
    log_feature_event_best_effort(
        app,
        "market-observatory",
        "item-key-migration",
        &format!(
            "Migrated market observatory to item_key: {} cache tables rebuilt empty, {} rows \
             preserved ({} with an item that no longer resolves in the current catalog — kept, \
             not dropped).",
            summary.tables_rebuilt_empty,
            summary.rows_preserved,
            summary.rows_with_unresolved_item_key
        ),
    );
    Ok(())
}

pub(crate) fn initialize_market_observatory_schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA foreign_keys = ON;
        ",
    )?;

    // The 16 item-keyed tables live in one place now (shared with the migration, which recreates
    // these same tables after dropping the old ones) — a fresh install and a just-migrated
    // install end up with byte-for-byte the same schema, which is the whole point of having only
    // one definition instead of this function slowly drifting from the migration's over time.
    crate::market_observatory_migration::create_new_schema(connection)?;

    // The 2 tables with no item identity column at all — untouched by the migration, defined
    // only here.
    connection.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS owned_relic_inventory_cache (
          relic_tier TEXT NOT NULL,
          relic_code TEXT NOT NULL,
          intact_count INTEGER NOT NULL DEFAULT 0,
          exceptional_count INTEGER NOT NULL DEFAULT 0,
          flawless_count INTEGER NOT NULL DEFAULT 0,
          radiant_count INTEGER NOT NULL DEFAULT 0,
          total_count INTEGER NOT NULL DEFAULT 0,
          updated_at TEXT NOT NULL,
          PRIMARY KEY (relic_tier, relic_code)
        );

        CREATE TABLE IF NOT EXISTS owned_relic_inventory_meta (
          cache_key TEXT PRIMARY KEY,
          updated_at TEXT NOT NULL
        );
        ",
    )?;

    // Derived from `statistics_cache` and rebuildable from it, so it owns its own schema rather
    // than joining the migration's item-keyed table lists — see `price_book.rs`.
    crate::price_book::ensure_price_book_schema(connection)?;
    // The price book now reads bulk daily history alongside live statistics, so its table has to
    // exist before any rebuild runs — including on a fresh install that has never ingested.
    crate::price_history::ensure_schema(connection)?;
    ensure_outcome_rule_version_column(connection)?;
    crate::hourly_trade_history::ensure_schema(connection)?;
    crate::stats_history::ensure_schema(connection)?;
    crate::hourly_history::ensure_schema(connection)?;
    crate::event_history::ensure_schema(connection)?;

    Ok(())
}

/// `rule_version` on `recommendation_outcomes` (see `ACTION_RULE_VERSION`). Added by ALTER so an
/// existing database upgrades in place; every row already in it was made by version 1.
fn ensure_outcome_rule_version_column(connection: &Connection) -> Result<()> {
    let has_column: i64 = connection.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('recommendation_outcomes') WHERE name = 'rule_version'",
        [],
        |row| row.get(0),
    )?;
    if has_column == 0 {
        connection.execute(
            "ALTER TABLE recommendation_outcomes ADD COLUMN rule_version INTEGER NOT NULL DEFAULT 1",
            [],
        )?;
    }
    Ok(())
}

fn shared_wfm_client() -> Result<Client> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    match CLIENT.get_or_init(|| {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("language", reqwest::header::HeaderValue::from_static("en"));
        headers.insert("platform", reqwest::header::HeaderValue::from_static("pc"));
        Client::builder()
            .timeout(Duration::from_secs(30))
            .default_headers(headers)
            .build()
            .map_err(|error| format!("failed to build WFM client: {error}"))
    }) {
        Ok(client) => Ok(client.clone()),
        Err(error) => Err(anyhow!(error.clone())),
    }
}

fn parse_retry_after_seconds(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

fn execute_wfm_bytes_request<C>(
    builder: reqwest::blocking::RequestBuilder,
    priority: RequestPriority,
    action_label: &str,
    coalesce_key: Option<String>,
    request_timeout: Option<Duration>,
    mut is_cancelled: C,
) -> Result<WfmHttpResponse>
where
    C: FnMut() -> bool,
{
    let action_label_owned = action_label.to_string();
    execute_coalesced_wfm_request(
        priority,
        action_label,
        coalesce_key,
        request_timeout,
        || is_cancelled(),
        move || {
            let response = builder
                .send()
                .with_context(|| format!("failed to {}", action_label_owned))?;
            let status = response.status();
            let retry_after = parse_retry_after_seconds(response.headers());
            let headers = response
                .headers()
                .iter()
                .filter_map(|(name, value)| {
                    value
                        .to_str()
                        .ok()
                        .map(|value| (name.as_str().to_ascii_lowercase(), value.to_string()))
                })
                .collect();
            let body = response
                .bytes()
                .with_context(|| format!("failed to read {} response body", action_label_owned))?
                .to_vec();
            Ok(WfmHttpResponse {
                status: status.as_u16(),
                body,
                retry_after,
                headers,
            })
        },
    )
}

fn extract_wfm_error_body(action_label: &str, response: &WfmHttpResponse) -> anyhow::Error {
    let body = String::from_utf8_lossy(&response.body);
    let trimmed = body.trim();
    anyhow!(if trimmed.is_empty() {
        format!("{action_label} failed with status {}", response.status)
    } else {
        format!(
            "{action_label} failed with status {}: {}",
            response.status, trimmed
        )
    })
}

fn read_tracking_sources(raw_json: &str) -> BTreeSet<MarketTrackingSource> {
    serde_json::from_str::<Vec<String>>(raw_json)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|value| MarketTrackingSource::from_str(&value))
        .collect()
}

fn write_tracking_sources(sources: &BTreeSet<MarketTrackingSource>) -> Result<String> {
    let values = sources
        .iter()
        .map(|source| source.as_str().to_string())
        .collect::<Vec<_>>();
    serde_json::to_string(&values).context("failed to serialize tracking sources")
}

fn insert_statistics_rows_for_domain(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    domain_key: &str,
    rows: &[InternalStatsRow],
    fetched_at: &str,
) -> Result<()> {
    connection.execute(
        "DELETE FROM statistics_cache
         WHERE item_key = ?1
           AND variant_key = ?2
           AND domain_key = ?3",
        params![item_key, variant_key, domain_key],
    )?;

    let mut deduped_rows = BTreeMap::<(String, String), InternalStatsRow>::new();
    for row in rows {
        let bucket_at = format_timestamp(row.bucket_at)?;
        deduped_rows.insert((bucket_at, row.source_kind.clone()), row.clone());
    }

    let mut statement = connection.prepare(
        "INSERT INTO statistics_cache (
           item_key,
           slug,
           variant_key,
           domain_key,
           bucket_origin,
           bucket_at,
           source_kind,
           volume,
           min_price,
           max_price,
           open_price,
           closed_price,
           avg_price,
           wa_price,
           median,
           moving_avg,
           donch_top,
           donch_bot,
           fetched_at
         ) VALUES (?1, ?2, ?3, ?4, 'native', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT(item_key, variant_key, domain_key, bucket_origin, bucket_at, source_kind)
         DO UPDATE SET
           slug = excluded.slug,
           volume = excluded.volume,
           min_price = excluded.min_price,
           max_price = excluded.max_price,
           open_price = excluded.open_price,
           closed_price = excluded.closed_price,
           avg_price = excluded.avg_price,
           wa_price = excluded.wa_price,
           median = excluded.median,
           moving_avg = excluded.moving_avg,
           donch_top = excluded.donch_top,
           donch_bot = excluded.donch_bot,
           fetched_at = excluded.fetched_at",
    )?;

    for ((bucket_at, _), row) in deduped_rows {
        statement.execute(params![
            item_key,
            slug,
            variant_key,
            domain_key,
            bucket_at,
            row.source_kind,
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
            fetched_at
        ])?;
    }

    // `statistics_cache` keeps only the latest fetch; `stats_history` keeps every bucket for good
    // (hourly from `48hours`, daily from `90days`) and compacts it as it ages. Best-effort for the
    // same reason as the price book below: the cache write is this function's actual job.
    let bucket_hours = match domain_key {
        "48hours" => Some(1),
        "90days" => Some(24),
        _ => None,
    };
    if let Some(bucket_hours) = bucket_hours {
        let fetched_ts = parse_timestamp(fetched_at)
            .map(|moment| moment.unix_timestamp())
            .unwrap_or_else(|| now_utc().unix_timestamp());
        let _ = crate::stats_history::record(
            connection,
            item_key,
            variant_key,
            bucket_hours,
            rows,
            crate::stats_history::ORIGIN_WFM,
            fetched_ts,
        );
    }

    // Keep the durable price book in step with the statistics it derives from, so an item the
    // user just looked at is valued from what we just learned rather than from the last full
    // rebuild. Deliberately best-effort: the statistics write is the caller's actual job, and a
    // price-book hiccup must not fail it — the next rebuild picks the item up regardless.
    let _ = crate::price_book::refresh_price_book_entry(connection, item_key, variant_key);

    Ok(())
}

fn fetch_and_cache_statistics_impl<C>(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    priority: RequestPriority,
    request_timeout: Option<Duration>,
    mut is_cancelled: C,
) -> Result<()>
where
    C: FnMut() -> bool,
{
    let client = shared_wfm_client()?;
    let mut builder = client
        .get(format!("{WFM_API_BASE_URL_V1}/items/{slug}/statistics"))
        .header("User-Agent", WFM_USER_AGENT)
        .header("Language", WFM_LANGUAGE_HEADER)
        .header("Platform", WFM_PLATFORM_HEADER)
        .header("Crossplay", WFM_CROSSPLAY_HEADER);
    if let Some(timeout) = request_timeout {
        builder = builder.timeout(timeout);
    }
    let response = execute_wfm_bytes_request(
        builder,
        priority,
        "request WFM statistics",
        Some(scoped_wfm_coalesce_key("statistics", priority, slug)),
        request_timeout,
        || is_cancelled(),
    )?;
    if response.status < 200 || response.status >= 300 {
        return Err(extract_wfm_error_body("WFM statistics request", &response));
    }
    let fetched_at = format_timestamp(now_utc())?;
    let rows_by_domain = statistics_rows_by_domain(&response.body, variant_key)?;

    // Wrap all domain-key writes in a single transaction so the entire cache
    // population for one item costs one WAL fsync instead of one per row.
    // Without this, 200+ autocommit INSERTs per fetch (three concurrent
    // threads × multiple domain keys) serialise on the WAL write lock and
    // each pay a full fsync, producing 1–3 s freezes where the scheduler
    // queue goes idle even though scanner work is available.
    connection.execute_batch("BEGIN")?;
    let write_result = (|| -> Result<()> {
        for (domain_key, rows) in rows_by_domain {
            insert_statistics_rows_for_domain(
                connection,
                item_key,
                slug,
                variant_key,
                &domain_key,
                &rows,
                &fetched_at,
            )?;
        }
        Ok(())
    })();
    if write_result.is_err() {
        let _ = connection.execute_batch("ROLLBACK");
        return write_result;
    }
    connection.execute_batch("COMMIT")?;
    Ok(())
}

fn fetch_and_cache_statistics(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    priority: RequestPriority,
) -> Result<()> {
    fetch_and_cache_statistics_impl(
        connection,
        item_key,
        slug,
        variant_key,
        priority,
        Some(Duration::from_secs(WFM_DEFAULT_REQUEST_TIMEOUT_SECONDS)),
        || false,
    )
}

fn statistics_cache_is_usable(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    domain_key: AnalyticsDomainKey,
) -> Result<bool> {
    let required_domains = match domain_key {
        AnalyticsDomainKey::FortyEightHours => vec![("48hours", 12_i64)],
        AnalyticsDomainKey::SevenDays => vec![("48hours", 12_i64), ("90days", 5_i64)],
        AnalyticsDomainKey::ThirtyDays | AnalyticsDomainKey::NinetyDays => {
            vec![("48hours", 12_i64), ("90days", 10_i64)]
        }
    };

    for (source_domain, expected_min_rows) in required_domains {
        let (closed_row_count, rich_anchor_count): (i64, i64) = connection.query_row(
            "SELECT
               COUNT(*),
               SUM(
                 CASE
                   WHEN min_price IS NOT NULL
                     OR max_price IS NOT NULL
                     OR open_price IS NOT NULL
                     OR closed_price IS NOT NULL
                     OR avg_price IS NOT NULL
                     OR wa_price IS NOT NULL
                     OR moving_avg IS NOT NULL
                     OR donch_top IS NOT NULL
                     OR donch_bot IS NOT NULL
                   THEN 1
                   ELSE 0
                 END
               )
             FROM statistics_cache
             WHERE item_key = ?1
               AND variant_key = ?2
               AND domain_key = ?3
               AND source_kind = 'closed'",
            params![item_key, variant_key, source_domain],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                ))
            },
        )?;

        if closed_row_count < expected_min_rows {
            return Ok(false);
        }

        if !(rich_anchor_count > 0 && rich_anchor_count * 2 >= closed_row_count) {
            return Ok(false);
        }
    }

    Ok(true)
}

/// One stored statistics domain (`48hours` or `90days`), as `warstonks-core` reads it: rows in
/// stored order (the bucket's text), split by source; the fetch stamp is the last row's.
fn load_statistics_domain(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    source_domain: &str,
) -> Result<StatisticsDomain> {
    let mut statement = connection.prepare_cached(
        "SELECT
           bucket_at,
           source_kind,
           volume,
           min_price,
           max_price,
           open_price,
           closed_price,
           avg_price,
           wa_price,
           median,
           moving_avg,
           donch_top,
           donch_bot,
           fetched_at
         FROM statistics_cache
         WHERE item_key = ?1
           AND variant_key = ?2
           AND domain_key = ?3
         ORDER BY bucket_at ASC",
    )?;
    let rows = statement.query_map(params![item_key, variant_key, source_domain], |row| {
        Ok((
            row.get::<_, String>(0)?,
            InternalStatsRow {
                bucket_at: OffsetDateTime::UNIX_EPOCH,
                source_kind: row.get(1)?,
                volume: row.get(2)?,
                min_price: row.get(3)?,
                max_price: row.get(4)?,
                open_price: row.get(5)?,
                closed_price: row.get(6)?,
                avg_price: row.get(7)?,
                wa_price: row.get(8)?,
                median: row.get(9)?,
                moving_avg: row.get(10)?,
                donch_top: row.get(11)?,
                donch_bot: row.get(12)?,
            },
            row.get::<_, String>(13)?,
        ))
    })?;

    let mut domain = StatisticsDomain::default();
    for row in rows {
        let (bucket_at_raw, mut normalized, fetched_at) = row?;
        domain.fetched_at = Some(fetched_at);
        let Some(bucket_at) = parse_timestamp(&bucket_at_raw) else {
            continue;
        };
        normalized.bucket_at = bucket_at;
        match normalized.source_kind.as_str() {
            "closed" => domain.closed.push(normalized),
            "live_buy" => domain.live_buy.push(normalized),
            "live_sell" => domain.live_sell.push(normalized),
            _ => {}
        }
    }
    Ok(domain)
}

/// An item variant's stored statistics, both domains.
fn load_stored_statistics(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
) -> Result<StoredStatistics> {
    Ok(StoredStatistics {
        hours_48: load_statistics_domain(connection, item_key, variant_key, "48hours")?,
        days_90: load_statistics_domain(connection, item_key, variant_key, "90days")?,
    })
}

/// The kept history a chart domain merges in (`chart_statistics_rows_with_history`) and its newest
/// fetch stamp. Best-effort: the chart falls back to the statistics alone. The 48h chart reads no
/// history, and an empty history needs no stamp.
fn load_chart_history(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    domain_key: AnalyticsDomainKey,
    now: OffsetDateTime,
) -> (Vec<InternalStatsRow>, Option<String>) {
    if matches!(domain_key, AnalyticsDomainKey::FortyEightHours) {
        return (Vec::new(), None);
    }
    let (from, to) = history_window(domain_key, now);
    let history =
        crate::stats_history::load_best(connection, item_key, variant_key, from, to).unwrap_or_default();
    if history.is_empty() {
        return (history, None);
    }
    let history_fetched_at = crate::stats_history::latest_fetched_at(connection, item_key, variant_key)
        .ok()
        .flatten()
        .and_then(|ts| OffsetDateTime::from_unix_timestamp(ts).ok())
        .and_then(|moment| format_timestamp(moment).ok());
    (history, history_fetched_at)
}

fn latest_statistics_fetch_timestamp(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
) -> Result<Option<OffsetDateTime>> {
    let fetched_at = connection
        .query_row(
            "SELECT MAX(fetched_at)
             FROM statistics_cache
             WHERE item_key = ?1
               AND variant_key = ?2",
            params![item_key, variant_key],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();

    Ok(fetched_at.and_then(|value| parse_timestamp(&value)))
}

#[allow(dead_code)]
fn ensure_statistics_cached_for_scan<C>(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    mut is_cancelled: C,
) -> Result<bool>
where
    C: FnMut() -> bool,
{
    let needs_refresh = !statistics_cache_is_usable(
        connection,
        item_key,
        variant_key,
        AnalyticsDomainKey::ThirtyDays,
    )? || latest_statistics_fetch_timestamp(connection, item_key, variant_key)?
        .map(|value| (now_utc() - value) >= TimeDuration::hours(SCANNER_STATS_FRESHNESS_HOURS))
        .unwrap_or(true);

    if !needs_refresh {
        return Ok(false);
    }

    if let Err(error) = fetch_and_cache_statistics_impl(
        connection,
        item_key,
        slug,
        variant_key,
        RequestPriority::Low,
        Some(Duration::from_secs(SCANNER_WFM_STATS_TIMEOUT_SECONDS)),
        || is_cancelled(),
    ) {
        if statistics_cache_is_usable(
            connection,
            item_key,
            variant_key,
            AnalyticsDomainKey::ThirtyDays,
        )? {
            return Ok(false);
        }

        return Err(error);
    }
    Ok(true)
}

// ---------------------------------------------------------------------------
// Scanner HTTP–SQLite pipeline helpers
// ---------------------------------------------------------------------------

/// Fetches WFM statistics for one item over the scheduler and returns the
/// parsed rows as a [`WriteTask`], without touching SQLite at all.
/// The caller is responsible for persisting the rows (via the writer thread).
fn fetch_statistics_for_pipeline<C>(
    item_key: &str,
    slug: &str,
    variant_key: &str,
    mut is_cancelled: C,
) -> Result<WriteTask>
where
    C: FnMut() -> bool,
{
    let client = shared_wfm_client()?;
    let builder = client
        .get(format!("{WFM_API_BASE_URL_V1}/items/{slug}/statistics"))
        .header("User-Agent", WFM_USER_AGENT)
        .header("Language", WFM_LANGUAGE_HEADER)
        .header("Platform", WFM_PLATFORM_HEADER)
        .header("Crossplay", WFM_CROSSPLAY_HEADER)
        .timeout(Duration::from_secs(SCANNER_WFM_STATS_TIMEOUT_SECONDS));

    let response = execute_wfm_bytes_request(
        builder,
        RequestPriority::Low,
        "request WFM statistics",
        Some(scoped_wfm_coalesce_key(
            "statistics",
            RequestPriority::Low,
            slug,
        )),
        Some(Duration::from_secs(SCANNER_WFM_STATS_TIMEOUT_SECONDS)),
        || is_cancelled(),
    )?;

    if response.status < 200 || response.status >= 300 {
        return Err(extract_wfm_error_body("WFM statistics request", &response));
    }

    let payload = serde_json::from_slice::<WfmStatisticsApiResponse>(&response.body)
        .context("failed to parse WFM statistics response")?;

    let fetched_at = format_timestamp(now_utc())?;
    let mut rows_by_domain = HashMap::<String, Vec<InternalStatsRow>>::new();

    for (domain_key, rows) in payload.payload.statistics_closed {
        let filtered = filter_variant_statistics_rows(rows, variant_key);
        rows_by_domain
            .entry(domain_key)
            .or_default()
            .extend(normalize_statistics_rows(filtered, "closed"));
    }

    for (domain_key, rows) in payload.payload.statistics_live {
        let filtered = filter_variant_statistics_rows(rows, variant_key);
        let grouped = filtered.into_iter().fold(
            HashMap::<String, Vec<WfmStatisticsRowApi>>::new(),
            |mut acc, row| {
                let kind = match row.order_type.as_deref() {
                    Some("buy") => "live_buy",
                    _ => "live_sell",
                };
                acc.entry(kind.to_string()).or_default().push(row);
                acc
            },
        );
        for (source_kind, source_rows) in grouped {
            rows_by_domain
                .entry(domain_key.clone())
                .or_default()
                .extend(normalize_statistics_rows(source_rows, &source_kind));
        }
    }

    Ok(WriteTask {
        item_key: item_key.to_string(),
        slug: slug.to_string(),
        variant_key: variant_key.to_string(),
        fetched_at,
        rows_by_domain,
    })
}

/// Parses a `price_history_daily` day string (`"YYYY-MM-DD"`) into midnight UTC, so a bulk
/// history row can stand in for a live statistics row's `bucket_at`.
fn parse_history_day(day: &str) -> Result<OffsetDateTime> {
    let format = time::format_description::parse("[year]-[month]-[day]")
        .context("failed to build the history-day format")?;
    let date = time::Date::parse(day, &format)
        .with_context(|| format!("failed to parse history day '{day}'"))?;
    Ok(date.midnight().assume_utc())
}

/// Reads one item's `closed` (actually-traded) rows out of `price_history_daily` — the
/// WSHistory/relics.run bulk backfill, see `price_history.rs` — shaped as [`InternalStatsRow`]s
/// so they can feed [`build_price_model_from_rows`] exactly like a live scan's rows would.
/// `variant_key` is `"base"` for every set and set component; nothing in a set has a rank,
/// subtype or star count.
fn load_closed_history_rows(connection: &Connection, item_key: &str) -> Result<Vec<InternalStatsRow>> {
    let mut statement = connection.prepare(
        "SELECT day, volume, min_price, max_price, open_price, closed_price, avg_price,
                wa_price, median, moving_avg, donch_top, donch_bot
         FROM price_history_daily
         WHERE item_key = ?1 AND variant_key = 'base' AND order_type = 'closed'
         ORDER BY day",
    )?;
    let rows = statement
        .query_map(params![item_key], |row| {
            let day: String = row.get(0)?;
            Ok((
                day,
                row.get::<_, f64>(1)?,
                row.get::<_, Option<f64>>(2)?,
                row.get::<_, Option<f64>>(3)?,
                row.get::<_, Option<f64>>(4)?,
                row.get::<_, Option<f64>>(5)?,
                row.get::<_, Option<f64>>(6)?,
                row.get::<_, Option<f64>>(7)?,
                row.get::<_, Option<f64>>(8)?,
                row.get::<_, Option<f64>>(9)?,
                row.get::<_, Option<f64>>(10)?,
                row.get::<_, Option<f64>>(11)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut internal_rows = Vec::with_capacity(rows.len());
    for (
        day,
        volume,
        min_price,
        max_price,
        open_price,
        closed_price,
        avg_price,
        wa_price,
        median,
        moving_avg,
        donch_top,
        donch_bot,
    ) in rows
    {
        internal_rows.push(InternalStatsRow {
            bucket_at: parse_history_day(&day)?,
            source_kind: "closed".to_string(),
            volume,
            min_price,
            max_price,
            open_price,
            closed_price,
            avg_price,
            wa_price,
            median,
            moving_avg,
            donch_top,
            donch_bot,
        });
    }
    Ok(internal_rows)
}

/// Builds a [`ScannerPriceModel`] for one item from the durable 30-day history backfill alone —
/// no live WFM fetch, no dependency on a completed arbitrage scan. Bucketed into the same
/// `"48hours"` / `"90days"` domains `build_price_model_from_rows` expects, so a fresh day's row
/// is not dropped by its double-counting guard against a `"48hours"` domain that, here, was
/// never actually fetched.
fn history_only_price_model(connection: &Connection, item_key: &str, now: OffsetDateTime) -> Result<Option<ScannerPriceModel>> {
    Ok(price_model_from_history_rows(load_closed_history_rows(connection, item_key)?, now))
}

/// Buy and sell prices for one item, from data already on disk — never a network call.
pub(crate) struct CachedItemPrices {
    /// What a patient buyer pays (the scanner's recommended entry).
    pub buy: Option<f64>,
    /// What a patient seller receives (the scanner's recommended exit).
    pub sell: Option<f64>,
    /// True when the numbers come from live WFM statistics fetched within the scanner's
    /// freshness window, false when they come from the relics.run daily backfill.
    pub live: bool,
}

/// Picks the same source the arbitrage scanner would without fetching: live WFM statistics when
/// a scan or Analysis fetched them recently, otherwise the 30-day relics.run history. Used by the
/// Ducats board, which has to price every prime part at once and so cannot afford a WFM call each.
pub(crate) fn cached_item_prices(
    connection: &Connection,
    item_key: &str,
) -> Result<Option<CachedItemPrices>> {
    let live_is_fresh =
        statistics_cache_is_usable(connection, item_key, "base", AnalyticsDomainKey::ThirtyDays)?
            && latest_statistics_fetch_timestamp(connection, item_key, "base")?
                .map(|ts| (now_utc() - ts) < TimeDuration::hours(SCANNER_STATS_FRESHNESS_HOURS))
                .unwrap_or(false);
    if live_is_fresh {
        if let Some(model) = build_statistics_price_model(connection, item_key, "base", now_utc())? {
            return Ok(Some(CachedItemPrices {
                buy: model.recommended_entry_price,
                sell: model.recommended_exit_price,
                live: true,
            }));
        }
    }
    Ok(history_only_price_model(connection, item_key, now_utc())?.map(|model| CachedItemPrices {
        buy: model.recommended_entry_price,
        sell: model.recommended_exit_price,
        live: false,
    }))
}

/// Populates the Set Completion Planner from the durable 30-day price-history backfill
/// (WSHistory/relics.run) rather than requiring a completed arbitrage scan first. The scan
/// exists to hunt for live opportunities and needs fresh orderbook data for that; the planner
/// only needs to know roughly what a set and its parts are worth, which the daily backfill
/// already answers from first launch — see `catalog_build_derivation` and `price_book.rs` for
/// the same "derive from what we already have" pattern applied to the catalog and inventory
/// valuation respectively.
pub(crate) fn build_set_completion_from_history(
    app: &tauri::AppHandle,
) -> Result<Vec<ArbitrageScannerSetEntry>> {
    let catalog_connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let observatory_connection = open_market_observatory_database(app)?;
    let scanned_sets = load_scanner_sets_from_map(app, &catalog_connection)?;

    let mut results = Vec::with_capacity(scanned_sets.len());
    for (set_root, components) in &scanned_sets {
        let set_model = history_only_price_model(&observatory_connection, &set_root.item_key, now_utc())?;
        let mut component_models = Vec::with_capacity(components.len());
        for component in components {
            let model = match &component.component_item_key {
                Some(item_key) => history_only_price_model(&observatory_connection, item_key, now_utc())?,
                None => None,
            };
            component_models.push(model);
        }
        results.push(build_arbitrage_set_entry(
            set_root,
            set_model.as_ref(),
            components,
            &component_models,
        ));
    }
    Ok(results)
}

#[tauri::command]
pub async fn get_set_completion_catalog(
    app: tauri::AppHandle,
) -> Result<Vec<ArbitrageScannerSetEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || build_set_completion_from_history(&app))
        .await
        .map_err(|error| format!("failed to join set-completion history worker: {error}"))?
        .map_err(|error| error.to_string())
}

/// Persists one [`WriteTask`] to SQLite inside a single transaction.
/// Called exclusively from the background writer thread.
fn write_statistics_task(connection: &Connection, task: &WriteTask) -> Result<()> {
    connection.execute_batch("BEGIN")?;
    let result = (|| -> Result<()> {
        for (domain_key, rows) in &task.rows_by_domain {
            insert_statistics_rows_for_domain(
                connection,
                &task.item_key,
                &task.slug,
                &task.variant_key,
                domain_key,
                rows,
                &task.fetched_at,
            )?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = connection.execute_batch("ROLLBACK");
        return result;
    }
    connection.execute_batch("COMMIT")?;
    Ok(())
}

/// Entry point for the background statistics writer thread.
/// Receives [`WriteTask`] items from the scan pipeline via `rx`, writing each
/// to SQLite in a single transaction.  Exits when the channel closes (all
/// senders have been dropped).
fn run_statistics_writer(db_path: PathBuf, rx: mpsc::Receiver<WriteTask>) {
    let connection = match Connection::open(&db_path) {
        Ok(conn) => conn,
        Err(error) => {
            eprintln!("[scanner-writer] failed to open observatory db: {error}");
            return;
        }
    };
    let _ = connection.busy_timeout(Duration::from_secs(30));
    for task in rx {
        if let Err(error) = write_statistics_task(&connection, &task) {
            eprintln!(
                "[scanner-writer] failed to write statistics for '{}': {error}",
                task.slug
            );
        }
    }
}

/// Zone-model recommended exit for an item variant, cache-only. Exposed for the trades module so
/// holding valuations (Portfolio unrealized P&L, sell/stale-hold detectors) can anchor on the
/// 30-day zone model instead of the single latest stats bucket.
pub(crate) fn zone_recommended_exit_price(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
) -> Option<f64> {
    build_statistics_price_model(connection, item_key, variant_key, now_utc())
        .ok()
        .flatten()
        .and_then(|model| model.recommended_exit_price)
}

fn build_statistics_price_model(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    now: OffsetDateTime,
) -> Result<Option<ScannerPriceModel>> {
    Ok(price_model(&load_stored_statistics(connection, item_key, variant_key)?, now))
}

/// The stored snapshots captured since `since`, oldest first (depth levels are not stored).
fn load_snapshots_since(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
    since: OffsetDateTime,
) -> Result<Vec<MarketSnapshot>> {
    let cutoff = format_timestamp(since)?;
    let mut statement = connection.prepare_cached(
        "SELECT
           captured_at,
           lowest_sell,
           median_sell,
           highest_buy,
           spread,
           spread_pct,
           sell_order_count,
           sell_quantity,
           buy_order_count,
           buy_quantity,
           near_floor_seller_count,
           near_floor_quantity,
           unique_sell_users,
           unique_buy_users,
           pressure_ratio,
           entry_depth,
           exit_depth
         FROM orderbook_snapshots
         WHERE item_key = ?1
           AND variant_key = ?2
           AND seller_mode = ?3
           AND captured_at >= ?4
         ORDER BY captured_at ASC",
    )?;
    let rows = statement.query_map(params![item_key, variant_key, seller_mode, cutoff], |row| {
        Ok(MarketSnapshot {
            captured_at: row.get(0)?,
            lowest_sell: row.get(1)?,
            median_sell: row.get(2)?,
            highest_buy: row.get(3)?,
            spread: row.get(4)?,
            spread_pct: row.get(5)?,
            sell_order_count: row.get(6)?,
            sell_quantity: row.get(7)?,
            buy_order_count: row.get(8)?,
            buy_quantity: row.get(9)?,
            near_floor_seller_count: row.get(10)?,
            near_floor_quantity: row.get(11)?,
            unique_sell_users: row.get(12)?,
            unique_buy_users: row.get(13)?,
            pressure_ratio: row.get(14)?,
            entry_depth: row.get(15)?,
            exit_depth: row.get(16)?,
            depth_levels: Vec::new(),
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
}

fn fetch_filtered_orders_with_cancel<C>(
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    priority: RequestPriority,
    request_label: &str,
    mut is_cancelled: C,
) -> Result<(
    Option<String>,
    Vec<WfmDetailedOrder>,
    Vec<WfmDetailedOrder>,
    MarketSnapshot,
)>
where
    C: FnMut() -> bool,
{
    let client = shared_wfm_client()?;
    let request_timeout = Some(Duration::from_secs(WFM_DEFAULT_REQUEST_TIMEOUT_SECONDS));
    let response = execute_wfm_bytes_request(
        client
            .get(format!("{WFM_API_BASE_URL_V2}/orders/item/{slug}"))
            .header("User-Agent", WFM_USER_AGENT)
            .header("Language", WFM_LANGUAGE_HEADER)
            .header("Platform", WFM_PLATFORM_HEADER)
            .header("Crossplay", WFM_CROSSPLAY_HEADER),
        priority,
        request_label,
        Some(scoped_wfm_orders_coalesce_key(
            priority,
            slug,
            variant_key,
            seller_mode,
        )),
        request_timeout,
        || is_cancelled(),
    )?;
    if response.status < 200 || response.status >= 300 {
        return Err(extract_wfm_error_body("WFM orders request", &response));
    }
    let captured_at = format_timestamp(now_utc())?;
    parse_filtered_orders(&response.body, variant_key, seller_mode, &captured_at)
}

fn fetch_filtered_orders(
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    priority: RequestPriority,
) -> Result<(
    Option<String>,
    Vec<WfmDetailedOrder>,
    Vec<WfmDetailedOrder>,
    MarketSnapshot,
)> {
    fetch_filtered_orders_with_cancel(
        slug,
        variant_key,
        seller_mode,
        priority,
        "request WFM orders",
        || false,
    )
}

fn fetch_filtered_orders_labeled(
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    priority: RequestPriority,
    request_label: &str,
) -> Result<(
    Option<String>,
    Vec<WfmDetailedOrder>,
    Vec<WfmDetailedOrder>,
    MarketSnapshot,
)> {
    fetch_filtered_orders_with_cancel(
        slug,
        variant_key,
        seller_mode,
        priority,
        request_label,
        || false,
    )
}

fn persist_snapshot(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    snapshot: &MarketSnapshot,
) -> Result<()> {
    connection.execute(
        "INSERT INTO orderbook_snapshots (
           item_key,
           slug,
           variant_key,
           seller_mode,
           captured_at,
           lowest_sell,
           median_sell,
           highest_buy,
           spread,
           spread_pct,
           sell_order_count,
           sell_quantity,
           buy_order_count,
           buy_quantity,
           near_floor_seller_count,
           near_floor_quantity,
           unique_sell_users,
           unique_buy_users,
           pressure_ratio,
           entry_depth,
           exit_depth
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
        params![
            item_key,
            slug,
            variant_key,
            seller_mode,
            snapshot.captured_at,
            snapshot.lowest_sell,
            snapshot.median_sell,
            snapshot.highest_buy,
            snapshot.spread,
            snapshot.spread_pct,
            snapshot.sell_order_count,
            snapshot.sell_quantity,
            snapshot.buy_order_count,
            snapshot.buy_quantity,
            snapshot.near_floor_seller_count,
            snapshot.near_floor_quantity,
            snapshot.unique_sell_users,
            snapshot.unique_buy_users,
            snapshot.pressure_ratio,
            snapshot.entry_depth,
            snapshot.exit_depth,
        ],
    )?;

    let snapshot_id = connection.last_insert_rowid();
    connection.execute(
        "DELETE FROM orderbook_snapshot_levels WHERE snapshot_id = ?1",
        params![snapshot_id],
    )?;

    let mut level_statement = connection.prepare(
        "INSERT INTO orderbook_snapshot_levels (
           snapshot_id,
           side,
           price,
           quantity,
           order_count,
           band_kind
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for level in &snapshot.depth_levels {
        level_statement.execute(params![
            snapshot_id,
            level.side,
            level.price,
            level.quantity,
            level.order_count,
            level.band_kind
        ])?;
    }

    Ok(())
}

/// Order-book snapshots are never deleted, only thinned as they age (user decision 2026-12-16):
///
/// | Age | Kept |
/// |---|---|
/// | up to 30 days | every snapshot (one per tracked item every few minutes) |
/// | 30 to 180 days | the first snapshot of each hour, per item, variant and seller mode |
/// | beyond 180 days | the first snapshot of each day, forever |
///
/// Nothing reads snapshots older than 30 days today (the recent-pattern signals take the last
/// 12, the time-of-day grid 30 days), so thinning changes no figure. A thinned snapshot keeps its
/// price levels. Runs from the daily history pass, not on every snapshot write.
pub(crate) fn thin_old_snapshots(connection: &mut Connection, now: OffsetDateTime) -> Result<usize> {
    let hourly_cutoff = format_timestamp(now - TimeDuration::days(SNAPSHOT_RETENTION_DAYS))?;
    let daily_cutoff = format_timestamp(now - TimeDuration::days(SNAPSHOT_THIN_DAILY_AFTER_DAYS))?;
    let transaction = connection.transaction()?;
    transaction.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS snapshot_thin_victims (snapshot_id INTEGER PRIMARY KEY);
         DELETE FROM snapshot_thin_victims;",
    )?;
    // `substr(captured_at, 1, N)` groups RFC 3339 stamps by hour (13) or day (10).
    for (newer_than, older_than, prefix) in [
        (Some(daily_cutoff.as_str()), hourly_cutoff.as_str(), 13),
        (None, daily_cutoff.as_str(), 10),
    ] {
        transaction.execute(
            &format!(
                "INSERT OR IGNORE INTO snapshot_thin_victims (snapshot_id)
                 SELECT snapshot_id FROM orderbook_snapshots
                 WHERE captured_at < ?1 AND (?2 IS NULL OR captured_at >= ?2)
                   AND snapshot_id NOT IN (
                     SELECT MIN(snapshot_id) FROM orderbook_snapshots
                     WHERE captured_at < ?1 AND (?2 IS NULL OR captured_at >= ?2)
                     GROUP BY item_key, variant_key, seller_mode, substr(captured_at, 1, {prefix}))"
            ),
            params![older_than, newer_than],
        )?;
    }
    transaction.execute(
        "DELETE FROM orderbook_snapshot_levels
         WHERE snapshot_id IN (SELECT snapshot_id FROM snapshot_thin_victims)",
        [],
    )?;
    let thinned = transaction.execute(
        "DELETE FROM orderbook_snapshots
         WHERE snapshot_id IN (SELECT snapshot_id FROM snapshot_thin_victims)",
        [],
    )?;
    transaction.execute("DELETE FROM snapshot_thin_victims", [])?;
    transaction.commit()?;
    Ok(thinned)
}

fn update_tracking_row(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    variant_label: &str,
    sources: &BTreeSet<MarketTrackingSource>,
    force_due_now: bool,
    last_snapshot_at: Option<&str>,
) -> Result<()> {
    let now = format_timestamp(now_utc())?;
    let next_snapshot_at = if sources.is_empty() {
        None
    } else if force_due_now {
        Some(now.clone())
    } else {
        Some(format_timestamp(
            now_utc() + TimeDuration::minutes(TRACKING_SNAPSHOT_INTERVAL_MINUTES),
        )?)
    };

    connection.execute(
        "INSERT INTO tracked_items (
           item_key,
           slug,
           variant_key,
           seller_mode,
           variant_label,
           tracking_sources,
           first_tracked_at,
           last_tracked_at,
           last_snapshot_at,
           next_snapshot_at,
           is_active
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9, ?10)
         ON CONFLICT(item_key, slug, variant_key) DO UPDATE SET
           seller_mode = excluded.seller_mode,
           variant_label = excluded.variant_label,
           tracking_sources = excluded.tracking_sources,
           last_tracked_at = excluded.last_tracked_at,
           last_snapshot_at = COALESCE(excluded.last_snapshot_at, tracked_items.last_snapshot_at),
           next_snapshot_at = excluded.next_snapshot_at,
           is_active = excluded.is_active",
        params![
            item_key,
            slug,
            variant_key,
            seller_mode,
            variant_label,
            write_tracking_sources(sources)?,
            now,
            last_snapshot_at,
            next_snapshot_at,
            if sources.is_empty() { 0 } else { 1 }
        ],
    )?;

    Ok(())
}

fn get_existing_sources(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
) -> Result<BTreeSet<MarketTrackingSource>> {
    let raw_sources = connection
        .query_row(
            "SELECT tracking_sources
             FROM tracked_items
             WHERE item_key = ?1
               AND slug = ?2
               AND variant_key = ?3",
            params![item_key, slug, variant_key],
            |row| row.get::<_, String>(0),
        )
        .optional()?;

    Ok(raw_sources
        .as_deref()
        .map(read_tracking_sources)
        .unwrap_or_default())
}

fn get_tracking_seller_mode(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
) -> Result<String> {
    Ok(connection
        .query_row(
            "SELECT seller_mode
             FROM tracked_items
             WHERE item_key = ?1
               AND slug = ?2
               AND variant_key = ?3",
            params![item_key, slug, variant_key],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .unwrap_or_else(|| "ingame".to_string()))
}

fn capture_tracking_snapshot_with_priority(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    priority: RequestPriority,
) -> Result<MarketSnapshot> {
    let (_, _, snapshot) = capture_tracking_snapshot_with_orders_priority(
        connection,
        item_key,
        slug,
        variant_key,
        seller_mode,
        priority,
    )?;
    Ok(snapshot)
}

fn capture_tracking_snapshot_with_orders_priority(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    priority: RequestPriority,
) -> Result<(Vec<WfmDetailedOrder>, Vec<WfmDetailedOrder>, MarketSnapshot)> {
    let (_, sell_orders, buy_orders, snapshot) =
        fetch_filtered_orders(slug, variant_key, seller_mode, priority)?;
    persist_tracking_snapshot(connection, item_key, slug, variant_key, seller_mode, &snapshot)?;
    Ok((sell_orders, buy_orders, snapshot))
}

/// Persists a snapshot, prunes old rows, and bumps the tracking row as a single transaction.
/// The network fetch stays outside it (don't hold a write lock across I/O); the DB writes are
/// grouped so a failure between them can't leave a snapshot without its depth levels, or a
/// tracking row whose next_snapshot_at disagrees with what was actually saved.
///
/// Split out of the capture so a caller that already holds the fetched orders — the live
/// analytics build starts that request early, to overlap the statistics request — can persist
/// without fetching again.
fn persist_tracking_snapshot(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
    snapshot: &MarketSnapshot,
) -> Result<()> {
    let tx = connection.unchecked_transaction()?;
    persist_snapshot(&tx, item_key, slug, variant_key, seller_mode, snapshot)?;
    update_tracking_row(
        &tx,
        item_key,
        slug,
        variant_key,
        seller_mode,
        &derive_variant_label(variant_key),
        &get_existing_sources(&tx, item_key, slug, variant_key)?,
        false,
        Some(snapshot.captured_at.as_str()),
    )?;
    tx.commit()?;
    Ok(())
}

fn capture_tracking_snapshot(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    seller_mode: &str,
) -> Result<MarketSnapshot> {
    capture_tracking_snapshot_with_priority(
        connection,
        item_key,
        slug,
        variant_key,
        seller_mode,
        RequestPriority::Medium,
    )
}

fn resolve_variants_from_catalog(
    app: &tauri::AppHandle,
    _item_key: &str,
    slug: &str,
) -> Result<Vec<MarketVariant>> {
    let connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let max_rank = connection
        .query_row(
            "SELECT max_rank
             FROM items
             WHERE slug = ?1
             LIMIT 1",
            params![slug],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten();

    if let Some(max_rank) = max_rank.filter(|value| *value > 0) {
        let mut variants = Vec::new();
        for rank in 0..=max_rank {
            variants.push(MarketVariant {
                key: format!("rank:{rank}"),
                label: format!("Rank {rank}"),
                rank: Some(rank),
                is_default: rank == 0,
            });
        }
        return Ok(variants);
    }

    Ok(vec![MarketVariant {
        key: "base".to_string(),
        label: "Base Market".to_string(),
        rank: None,
        is_default: true,
    }])
}

fn latest_snapshot_for_item(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
) -> Result<Option<MarketSnapshot>> {
    let snapshot_row = connection
        .query_row(
            "SELECT
               snapshot_id,
               captured_at,
               lowest_sell,
               median_sell,
               highest_buy,
               spread,
               spread_pct,
               sell_order_count,
               sell_quantity,
               buy_order_count,
               buy_quantity,
               near_floor_seller_count,
               near_floor_quantity,
               unique_sell_users,
               unique_buy_users,
               pressure_ratio,
               entry_depth,
               exit_depth
             FROM orderbook_snapshots
             WHERE item_key = ?1
               AND variant_key = ?2
               AND seller_mode = ?3
             ORDER BY captured_at DESC
             LIMIT 1",
            params![item_key, variant_key, seller_mode],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    MarketSnapshot {
                        captured_at: row.get(1)?,
                        lowest_sell: row.get(2)?,
                        median_sell: row.get(3)?,
                        highest_buy: row.get(4)?,
                        spread: row.get(5)?,
                        spread_pct: row.get(6)?,
                        sell_order_count: row.get(7)?,
                        sell_quantity: row.get(8)?,
                        buy_order_count: row.get(9)?,
                        buy_quantity: row.get(10)?,
                        near_floor_seller_count: row.get(11)?,
                        near_floor_quantity: row.get(12)?,
                        unique_sell_users: row.get(13)?,
                        unique_buy_users: row.get(14)?,
                        pressure_ratio: row.get(15)?,
                        entry_depth: row.get(16)?,
                        exit_depth: row.get(17)?,
                        depth_levels: Vec::new(),
                    },
                ))
            },
        )
        .optional()?;

    let Some((snapshot_id, mut snapshot)) = snapshot_row else {
        return Ok(None);
    };

    let mut statement = connection.prepare(
        "SELECT side, price, quantity, order_count, band_kind
         FROM orderbook_snapshot_levels
         WHERE snapshot_id = ?1
         ORDER BY
           CASE side WHEN 'sell' THEN 0 ELSE 1 END,
           CASE side WHEN 'sell' THEN price END ASC,
           CASE side WHEN 'buy' THEN price END DESC",
    )?;
    let rows = statement.query_map(params![snapshot_id], |row| {
        Ok(MarketDepthLevel {
            side: row.get(0)?,
            price: row.get(1)?,
            quantity: row.get(2)?,
            order_count: row.get(3)?,
            band_kind: row.get(4)?,
        })
    })?;
    snapshot.depth_levels = rows.collect::<std::result::Result<Vec<_>, _>>()?;

    Ok(Some(snapshot))
}

fn recent_snapshots(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
    limit: i64,
) -> Result<Vec<MarketSnapshot>> {
    let mut statement = connection.prepare(
        "SELECT
           captured_at,
           lowest_sell,
           median_sell,
           highest_buy,
           spread,
           spread_pct,
           sell_order_count,
           sell_quantity,
           buy_order_count,
           buy_quantity,
           near_floor_seller_count,
           near_floor_quantity,
           unique_sell_users,
           unique_buy_users,
           pressure_ratio,
           entry_depth,
           exit_depth
         FROM orderbook_snapshots
         WHERE item_key = ?1
           AND variant_key = ?2
           AND seller_mode = ?3
         ORDER BY captured_at DESC
         LIMIT ?4",
    )?;

    let rows = statement.query_map(params![item_key, variant_key, seller_mode, limit], |row| {
        Ok(MarketSnapshot {
            captured_at: row.get(0)?,
            lowest_sell: row.get(1)?,
            median_sell: row.get(2)?,
            highest_buy: row.get(3)?,
            spread: row.get(4)?,
            spread_pct: row.get(5)?,
            sell_order_count: row.get(6)?,
            sell_quantity: row.get(7)?,
            buy_order_count: row.get(8)?,
            buy_quantity: row.get(9)?,
            near_floor_seller_count: row.get(10)?,
            near_floor_quantity: row.get(11)?,
            unique_sell_users: row.get(12)?,
            unique_buy_users: row.get(13)?,
            pressure_ratio: row.get(14)?,
            entry_depth: row.get(15)?,
            exit_depth: row.get(16)?,
            depth_levels: Vec::new(),
        })
    })?;

    let mut snapshots = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    snapshots.reverse();
    Ok(snapshots)
}

fn build_time_of_day_liquidity(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
    now: OffsetDateTime,
) -> Result<TimeOfDayLiquiditySummary> {
    let snapshots = load_snapshots_since(
        connection,
        item_key,
        variant_key,
        seller_mode,
        now - TimeDuration::days(TIME_OF_DAY_DAYS),
    )?;
    let hourly_trades = crate::hourly_trade_history::load(connection, item_key, variant_key, now)?;
    time_of_day_liquidity(&snapshots, &hourly_trades, now)
}

fn compress_rank_stat_line(start: &str, end: &str) -> String {
    let start_chars = start.chars().collect::<Vec<_>>();
    let end_chars = end.chars().collect::<Vec<_>>();

    let mut prefix_len = 0usize;
    while prefix_len < start_chars.len()
        && prefix_len < end_chars.len()
        && start_chars[prefix_len] == end_chars[prefix_len]
    {
        prefix_len += 1;
    }

    let mut suffix_len = 0usize;
    while suffix_len < start_chars.len().saturating_sub(prefix_len)
        && suffix_len < end_chars.len().saturating_sub(prefix_len)
        && start_chars[start_chars.len() - 1 - suffix_len]
            == end_chars[end_chars.len() - 1 - suffix_len]
    {
        suffix_len += 1;
    }

    while suffix_len > 0
        && (prefix_len + suffix_len >= start_chars.len()
            || prefix_len + suffix_len >= end_chars.len())
    {
        suffix_len -= 1;
    }

    let prefix = start_chars[..prefix_len].iter().collect::<String>();
    let suffix = if suffix_len == 0 {
        String::new()
    } else {
        start_chars[start_chars.len() - suffix_len..]
            .iter()
            .collect::<String>()
    };
    let start_middle = start_chars[prefix_len..start_chars.len() - suffix_len]
        .iter()
        .collect::<String>()
        .trim()
        .to_string();
    let end_middle = end_chars[prefix_len..end_chars.len() - suffix_len]
        .iter()
        .collect::<String>()
        .trim()
        .to_string();

    if prefix.trim().is_empty() && suffix.trim().is_empty() {
        return format!("{} -> {}", start.trim(), end.trim());
    }

    format!("{prefix}{start_middle} -> {end_middle}{suffix}")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(" %", "%")
}

fn extract_rank_stat_highlights(raw_json: &str) -> Result<(Option<String>, Vec<String>)> {
    let payload = serde_json::from_str::<serde_json::Value>(raw_json)
        .context("failed to parse wfstat raw json for item details")?;
    let Some(level_stats) = payload.get("levelStats").and_then(|value| value.as_array()) else {
        return Ok((None, Vec::new()));
    };
    if level_stats.is_empty() {
        return Ok((None, Vec::new()));
    }

    let extract_lines = |value: &serde_json::Value| {
        value
            .get("stats")
            .and_then(|stats| stats.as_array())
            .map(|stats| {
                stats
                    .iter()
                    .filter_map(|entry| entry.as_str())
                    .map(|entry| entry.trim().to_string())
                    .filter(|entry| !entry.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };

    let first_lines = extract_lines(&level_stats[0]);
    let last_lines = extract_lines(level_stats.last().unwrap_or(&level_stats[0]));
    let max_line_count = first_lines.len().max(last_lines.len());
    let mut highlights = Vec::new();

    for index in 0..max_line_count {
        match (first_lines.get(index), last_lines.get(index)) {
            (Some(first), Some(last)) if first == last => highlights.push(first.clone()),
            (Some(first), Some(last)) => highlights.push(compress_rank_stat_line(first, last)),
            (Some(first), None) => highlights.push(first.clone()),
            (None, Some(last)) => highlights.push(last.clone()),
            (None, None) => {}
        }
    }

    highlights.dedup();

    Ok((
        Some(format!(
            "Rank 0 -> Rank {}",
            level_stats.len().saturating_sub(1)
        )),
        highlights,
    ))
}

/// Reads a WFStat raw-JSON string field by its wire key (camelCase, as WFStat sends it on the
/// wire — these are the same field names warframestat.us's own `/items/` API documents).
fn wfstat_str(value: &serde_json::Value, key: &str) -> Option<String> {
    value.get(key).and_then(|v| v.as_str()).map(str::to_string)
}
fn wfstat_i64(value: &serde_json::Value, key: &str) -> Option<i64> {
    value.get(key).and_then(|v| v.as_i64())
}
fn wfstat_f64(value: &serde_json::Value, key: &str) -> Option<f64> {
    value.get(key).and_then(|v| v.as_f64())
}
fn wfstat_bool(value: &serde_json::Value, key: &str) -> Option<bool> {
    value.get(key).and_then(|v| v.as_bool())
}
fn wfstat_string_array(value: &serde_json::Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}
fn wfstat_named_array(value: &serde_json::Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| wfstat_str(entry, "name"))
                .collect()
        })
        .unwrap_or_default()
}

/// Item-detail enrichment, migrated onto the v2 catalog. `items`/`item_i18n` cover identity and
/// localization the same as everywhere else in v2; the wide WFStat stat block (fire rate,
/// polarities, abilities, level-scaling text, etc.) is read out of `wfstat_matches.raw_json` —
/// the verbatim WFStat item this catalog matched, kept precisely so this enrichment doesn't need
/// its own copy of WFStat's ~85-column schema (see `build_wfstat_raw_json_map`). An item with no
/// WFStat match simply has no enrichment fields — `Option`/`Vec::new()`, not a guess.
fn load_item_detail_summary(
    app: &tauri::AppHandle,
    item_key: &str,
    slug: &str,
) -> Result<ItemDetailSummary> {
    let connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let (resolved_key, name, resolved_slug, item_family, max_rank, ducats, relic_tier, image_path): (
        String,
        String,
        String,
        String,
        Option<i64>,
        Option<i64>,
        Option<String>,
        Option<String>,
    ) = connection.query_row(
        "SELECT item_key, name_en, slug, item_family, max_rank, ducats, relic_tier, preferred_image
         FROM items WHERE item_key = ?1 OR slug = ?2 LIMIT 1",
        params![item_key, slug],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        },
    )?;

    let raw_json: Option<String> = connection
        .query_row(
            "SELECT raw_json FROM wfstat_matches WHERE item_key = ?1",
            params![resolved_key],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let raw_value: Option<serde_json::Value> = raw_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .context("failed to parse wfstat raw json for item details")?;

    let (
        wiki_link,
        description,
        category,
        item_type,
        rarity,
        compat_name,
        product_category,
        polarity,
        stance_polarity,
        mod_set,
        mastery_req,
        base_drain,
        fusion_limit,
        market_cost,
        build_price,
        build_quantity,
        build_time,
        skip_build_time_price,
        item_count,
        tradable,
        prime,
        vaulted,
        critical_chance,
        critical_multiplier,
        status_chance,
        fire_rate,
        reload_time,
        magazine_size,
        multishot,
        total_damage,
        disposition,
        range,
        follow_through,
        blocking_angle,
        combo_duration,
        heavy_attack_damage,
        slam_attack,
        heavy_slam_attack,
        wind_up,
        health,
        shield,
        armor,
        sprint_speed,
        power,
        stamina,
        noise,
        trigger,
        release_date,
        estimated_vault_date,
        vault_date,
        polarities,
        parent_names,
        ability_names,
        attack_names,
    ) = (
        raw_value.as_ref().and_then(|v| wfstat_str(v, "wikiaUrl")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "description")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "category")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "type")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "rarity")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "compatName")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "productCategory")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "polarity")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "stancePolarity")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "modSet")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "masteryReq")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "baseDrain")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "fusionLimit")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "marketCost")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "buildPrice")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "buildQuantity")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "buildTime")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "skipBuildTimePrice")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "itemCount")),
        raw_value.as_ref().and_then(|v| wfstat_bool(v, "tradable")),
        raw_value.as_ref().and_then(|v| wfstat_bool(v, "isPrime")),
        raw_value.as_ref().and_then(|v| wfstat_bool(v, "vaulted")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "criticalChance")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "criticalMultiplier")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "procChance")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "fireRate")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "reloadTime")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "magazineSize")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "multishot")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "totalDamage")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "disposition")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "range")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "followThrough")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "blockingAngle")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "comboDuration")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "heavyAttackDamage")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "slamAttack")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "heavySlamAttack")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "windUp")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "health")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "shield")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "armor")),
        raw_value.as_ref().and_then(|v| wfstat_f64(v, "sprintSpeed")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "power")),
        raw_value.as_ref().and_then(|v| wfstat_i64(v, "stamina")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "noise")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "trigger")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "releaseDate")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "estimatedVaultDate")),
        raw_value.as_ref().and_then(|v| wfstat_str(v, "vaultDate")),
        raw_value
            .as_ref()
            .map(|v| wfstat_string_array(v, "polarities"))
            .unwrap_or_default(),
        raw_value
            .as_ref()
            .map(|v| wfstat_string_array(v, "parents"))
            .unwrap_or_default(),
        raw_value
            .as_ref()
            .map(|v| wfstat_named_array(v, "abilities"))
            .unwrap_or_default(),
        raw_value
            .as_ref()
            .map(|v| wfstat_named_array(v, "attacks"))
            .unwrap_or_default(),
    );
    let image_path = raw_value
        .as_ref()
        .and_then(|value| wfstat_str(value, "wikiaThumbnail"))
        .or(image_path);

    // WFM's own per-item `tags` array isn't persisted anywhere in the v2 catalog (only the
    // single derived `item_family` is) — this is a known, deliberate gap versus the old
    // catalog's `wfm_item_tags` table, left empty rather than guessed at.
    let tags: Vec<String> = Vec::new();

    let (rank_scale_label, stat_highlights) = raw_json
        .as_deref()
        .map(extract_rank_stat_highlights)
        .transpose()?
        .unwrap_or((None, Vec::new()));

    Ok(ItemDetailSummary {
        item_key: resolved_key,
        name,
        slug: resolved_slug,
        image_path,
        wiki_link,
        description,
        item_family: Some(item_family),
        category,
        item_type,
        rarity,
        compat_name,
        product_category,
        polarity,
        stance_polarity,
        mod_set,
        mastery_req,
        max_rank,
        base_drain,
        fusion_limit,
        ducats,
        market_cost,
        build_price,
        build_quantity,
        build_time,
        skip_build_time_price,
        item_count,
        tradable,
        prime,
        vaulted,
        relic_tier,
        relic_code: None,
        critical_chance,
        critical_multiplier,
        status_chance,
        fire_rate,
        reload_time,
        magazine_size,
        multishot,
        total_damage,
        disposition,
        range,
        follow_through,
        blocking_angle,
        combo_duration,
        heavy_attack_damage,
        slam_attack,
        heavy_slam_attack,
        wind_up,
        health,
        shield,
        armor,
        sprint_speed,
        power,
        stamina,
        noise,
        trigger,
        release_date,
        estimated_vault_date,
        vault_date,
        tags,
        polarities,
        parent_names,
        ability_names,
        attack_names,
        rank_scale_label,
        stat_highlights,
    })
}

/// Set/component data straight from the v2 catalog's own `items`/`set_parts` tables — the
/// replacement for the old scanner-set-map snapshot file. That file was written once by a
/// scanner run and never existed at all on a fresh install (nothing ever populated it before the
/// first scan), silently no-opping this whole feature for every new install; reading the live
/// catalog instead means set-vs-parts arbitrage and inventory valuation work from first launch.
fn load_scanner_sets_from_map(
    app: &tauri::AppHandle,
    _catalog_connection: &Connection,
) -> Result<Vec<(SetRootCatalogRecord, Vec<CachedSetComponentRecord>)>> {
    let connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let generated_at = format_timestamp(now_utc())?;

    let mut set_stmt = connection.prepare(
        "SELECT item_key, slug, name_en, preferred_image FROM items WHERE set_root = 1",
    )?;
    let set_roots: Vec<(String, String, String, Option<String>)> = set_stmt
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut sets = Vec::with_capacity(set_roots.len());
    for (set_item_key, set_slug, set_name, set_image) in set_roots {
        let set_root = SetRootCatalogRecord {
            item_key: set_item_key.clone(),
            slug: set_slug.clone(),
            name: set_name.clone(),
            image_path: set_image.clone(),
        };

        let mut part_stmt = connection.prepare(
            "SELECT p.item_key, p.slug, p.name_en, p.preferred_image, sp.quantity_in_set
             FROM set_parts sp JOIN items p ON p.item_key = sp.part_key
             WHERE sp.set_key = ?1
             ORDER BY p.name_en",
        )?;
        let parts: Vec<(String, String, String, Option<String>, i64)> = part_stmt
            .query_map(params![set_item_key], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut components = Vec::with_capacity(parts.len());
        for (index, (part_key, part_slug, part_name, part_image, quantity_in_set)) in
            parts.into_iter().enumerate()
        {
            components.push(CachedSetComponentRecord {
                set_item_key: set_root.item_key.clone(),
                set_slug: set_root.slug.clone(),
                set_name: set_root.name.clone(),
                set_image_path: set_root.image_path.clone(),
                component_item_key: Some(part_key),
                component_slug: part_slug,
                component_name: part_name,
                component_image_path: part_image,
                quantity_in_set: quantity_in_set.max(1),
                sort_order: index as i64,
                fetched_at: generated_at.clone(),
            });
        }

        if !components.is_empty() {
            sets.push((set_root, components));
        }
    }

    Ok(sets)
}

fn list_relic_roots_from_catalog(connection: &Connection) -> Result<Vec<RelicRootCatalogRecord>> {
    let mut statement = connection.prepare(
        "SELECT
           i.item_key,
           i.slug,
           i.name_en,
           i.preferred_image,
           wm.raw_json
         FROM items i
         LEFT JOIN wfstat_matches wm ON wm.item_key = i.item_key
         WHERE i.item_family = 'relic'
           AND i.relic_tier IS NOT NULL
           AND LOWER(i.relic_tier) <> 'requiem'
         ORDER BY i.name_en ASC",
    )?;

    let rows = statement.query_map([], |row| {
        let raw_json: Option<String> = row.get(4)?;
        Ok(RelicRootCatalogRecord {
            item_key: row.get(0)?,
            slug: row.get(1)?,
            name: row.get(2)?,
            image_path: row.get(3)?,
            vaulted: raw_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                .and_then(|value| wfstat_bool(&value, "vaulted"))
                .unwrap_or(false),
        })
    })?;

    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn load_cached_set_components(
    connection: &Connection,
    set_slug: &str,
) -> Result<Vec<CachedSetComponentRecord>> {
    let mut statement = connection.prepare(
        "SELECT
           set_item_key,
           set_slug,
           set_name,
           set_image_path,
           component_item_key,
           component_slug,
           component_name,
           component_image_path,
           quantity_in_set,
           sort_order,
           fetched_at
         FROM set_component_cache
         WHERE set_slug = ?1
         ORDER BY sort_order ASC, component_name ASC",
    )?;

    let rows = statement.query_map(params![set_slug], |row| {
        Ok(CachedSetComponentRecord {
            set_item_key: row.get(0)?,
            set_slug: row.get(1)?,
            set_name: row.get(2)?,
            set_image_path: row.get(3)?,
            component_item_key: row.get(4)?,
            component_slug: row.get(5)?,
            component_name: row.get(6)?,
            component_image_path: row.get(7)?,
            quantity_in_set: row.get(8)?,
            sort_order: row.get(9)?,
            fetched_at: row.get(10)?,
        })
    })?;

    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn set_component_cache_is_fresh(entries: &[CachedSetComponentRecord]) -> bool {
    let Some(fetched_at) = entries
        .first()
        .and_then(|entry| parse_timestamp(&entry.fetched_at))
    else {
        return false;
    };

    (now_utc() - fetched_at) < TimeDuration::days(SET_COMPOSITION_CACHE_RETENTION_DAYS)
}

/// v2 replacement: `set_parts` already carries each component's real `quantity_in_set` (sourced
/// live from WFM's own `quantityInSet` at build time — see `item_catalog_v2::apply_set_details`),
/// so this is a direct join instead of the old catalog's WFStat-component detour.
fn load_catalog_set_components(
    _app: &tauri::AppHandle,
    catalog_connection: &Connection,
    set_root: &SetRootCatalogRecord,
    fetched_at: &str,
) -> Result<Vec<CachedSetComponentRecord>> {
    let mut statement = catalog_connection.prepare(
        "SELECT p.item_key, p.slug, p.name_en, p.preferred_image, sp.quantity_in_set
         FROM set_parts sp JOIN items p ON p.item_key = sp.part_key
         WHERE sp.set_key = ?1
         ORDER BY p.name_en",
    )?;
    let rows = statement.query_map(params![set_root.item_key], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;

    let mut components = Vec::new();
    for (index, row) in rows.enumerate() {
        let (component_item_key, component_slug, component_name, component_image_path, quantity_in_set) =
            row?;
        components.push(CachedSetComponentRecord {
            set_item_key: set_root.item_key.clone(),
            set_slug: set_root.slug.clone(),
            set_name: set_root.name.clone(),
            set_image_path: set_root.image_path.clone(),
            component_item_key: Some(component_item_key),
            component_slug,
            component_name,
            component_image_path,
            quantity_in_set: quantity_in_set.max(1),
            sort_order: index as i64,
            fetched_at: fetched_at.to_string(),
        });
    }

    Ok(components)
}

fn persist_set_component_cache(
    observatory_connection: &Connection,
    set_root: &SetRootCatalogRecord,
    components: &[CachedSetComponentRecord],
) -> Result<()> {
    observatory_connection.execute(
        "DELETE FROM set_component_cache
         WHERE set_slug = ?1",
        params![set_root.slug],
    )?;

    let mut statement = observatory_connection.prepare(
        "INSERT INTO set_component_cache (
           set_item_key,
           set_slug,
           set_name,
           set_image_path,
           component_item_key,
           component_slug,
           component_name,
           component_image_path,
           quantity_in_set,
           sort_order,
           fetched_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?;

    for component in components {
        statement.execute(params![
            component.set_item_key,
            component.set_slug,
            component.set_name,
            component.set_image_path,
            component.component_item_key,
            component.component_slug,
            component.component_name,
            component.component_image_path,
            component.quantity_in_set,
            component.sort_order,
            component.fetched_at
        ])?;
    }

    Ok(())
}

/// Re-points every cached row's images at the item catalog.
///
/// `set_component_cache` stores `set_image_path`/`component_image_path` alongside the rest of the
/// row, but those were written from whatever data a past scan happened to hold and are frequently
/// NULL — the direct cause of items rendering without an icon. The catalog knows the real answer
/// for every item, so the cached columns are treated as disposable and overwritten on read. A
/// component the catalog can't resolve keeps whatever it already had rather than losing an image
/// it did have.
fn refresh_component_images_from_catalog(
    catalog_connection: &Connection,
    components: &mut [CachedSetComponentRecord],
) {
    for component in components {
        if let Some(image) =
            crate::item_catalog_v2::image_for_item_key(catalog_connection, &component.set_item_key)
        {
            component.set_image_path = Some(image);
        }
        let component_image = component
            .component_item_key
            .as_deref()
            .and_then(|key| crate::item_catalog_v2::image_for_item_key(catalog_connection, key))
            .or_else(|| {
                crate::item_catalog_v2::image_for_slug(
                    catalog_connection,
                    &component.component_slug,
                )
            });
        if let Some(image) = component_image {
            component.component_image_path = Some(image);
        }
    }
}

fn ensure_set_components_cached(
    app: &tauri::AppHandle,
    catalog_connection: &Connection,
    observatory_connection: &Connection,
    set_root: &SetRootCatalogRecord,
) -> Result<(Vec<CachedSetComponentRecord>, bool)> {
    let mut cached = load_cached_set_components(observatory_connection, &set_root.slug)?;
    if !cached.is_empty() && set_component_cache_is_fresh(&cached) {
        refresh_component_images_from_catalog(catalog_connection, &mut cached);
        return Ok((cached, false));
    }

    let fetched_at = format_timestamp(now_utc())?;
    let components = load_catalog_set_components(app, catalog_connection, set_root, &fetched_at)?;

    persist_set_component_cache(observatory_connection, set_root, &components)?;
    Ok((components, true))
}

fn default_arbitrage_scanner_progress() -> Result<ArbitrageScannerProgress> {
    Ok(ArbitrageScannerProgress {
        scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
        status: "idle".to_string(),
        progress_value: 0.0,
        stage_label: "Ready".to_string(),
        status_text: "No saved arbitrage scan yet.".to_string(),
        updated_at: format_timestamp(now_utc())?,
        started_at: None,
        last_completed_at: None,
        last_error: None,
        current_set_name: None,
        current_component_name: None,
        completed_set_count: 0,
        total_set_count: 0,
        completed_component_count: 0,
        total_component_count: 0,
        skipped_entry_count: 0,
        retrying_item_name: None,
        retry_attempt: None,
    })
}

fn scanner_progress_with_runtime(
    base: &ArbitrageScannerProgress,
    runtime: &ScannerRuntimeProgress,
) -> ArbitrageScannerProgress {
    ArbitrageScannerProgress {
        scanner_key: base.scanner_key.clone(),
        status: base.status.clone(),
        progress_value: base.progress_value,
        stage_label: base.stage_label.clone(),
        status_text: base.status_text.clone(),
        updated_at: base.updated_at.clone(),
        started_at: base.started_at.clone(),
        last_completed_at: base.last_completed_at.clone(),
        last_error: base.last_error.clone(),
        current_set_name: runtime.current_set_name.clone(),
        current_component_name: runtime.current_component_name.clone(),
        completed_set_count: runtime.completed_set_count,
        total_set_count: runtime.total_set_count,
        completed_component_count: runtime.completed_component_count,
        total_component_count: runtime.total_component_count,
        skipped_entry_count: runtime.skipped_entry_count,
        retrying_item_name: runtime.retrying_item_name.clone(),
        retry_attempt: runtime.retry_attempt,
    }
}

fn total_component_count_from_response(response: &ArbitrageScannerResponse) -> usize {
    response
        .results
        .iter()
        .map(|entry| entry.components.len())
        .sum()
}

fn emit_running_scanner_progress(
    on_progress: &mut impl FnMut(ArbitrageScannerProgress),
    started_at: &str,
    completed_task_count: usize,
    total_task_count: usize,
    runtime: &ScannerRuntimeProgress,
    stage_label: &str,
    status_text: String,
) -> Result<()> {
    let progress_value = if total_task_count == 0 {
        100.0
    } else {
        ((completed_task_count as f64 / total_task_count as f64) * 100.0).clamp(0.0, 99.0)
    };
    let base = ArbitrageScannerProgress {
        scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
        status: "running".to_string(),
        progress_value,
        stage_label: stage_label.to_string(),
        status_text,
        updated_at: format_timestamp(now_utc())?,
        started_at: Some(started_at.to_string()),
        last_completed_at: None,
        last_error: None,
        current_set_name: None,
        current_component_name: None,
        completed_set_count: 0,
        total_set_count: 0,
        completed_component_count: 0,
        total_component_count: 0,
        skipped_entry_count: 0,
        retrying_item_name: None,
        retry_attempt: None,
    };
    on_progress(scanner_progress_with_runtime(&base, runtime));
    Ok(())
}

fn stale_arbitrage_scanner_progress(
    progress: &ArbitrageScannerProgress,
) -> Result<Option<ArbitrageScannerProgress>> {
    if progress.status != "running" {
        return Ok(None);
    }

    let Some(updated_at) = parse_timestamp(&progress.updated_at) else {
        return Ok(None);
    };

    if (now_utc() - updated_at) < TimeDuration::minutes(ARBITRAGE_SCANNER_STALE_MINUTES) {
        return Ok(None);
    }

    Ok(Some(ArbitrageScannerProgress {
        scanner_key: progress.scanner_key.clone(),
        status: "error".to_string(),
        progress_value: progress.progress_value,
        stage_label: "Interrupted".to_string(),
        status_text: "The previous arbitrage scan stopped updating and was reset.".to_string(),
        updated_at: format_timestamp(now_utc())?,
        started_at: progress.started_at.clone(),
        last_completed_at: progress.last_completed_at.clone(),
        last_error: Some("Previous background scan became stale.".to_string()),
        current_set_name: progress.current_set_name.clone(),
        current_component_name: progress.current_component_name.clone(),
        completed_set_count: progress.completed_set_count,
        total_set_count: progress.total_set_count,
        completed_component_count: progress.completed_component_count,
        total_component_count: progress.total_component_count,
        skipped_entry_count: progress.skipped_entry_count,
        retrying_item_name: None,
        retry_attempt: None,
    }))
}

fn persist_arbitrage_scanner_progress_with_stop_reset(
    connection: &Connection,
    progress: &ArbitrageScannerProgress,
    clear_stop_requested: bool,
) -> Result<()> {
    connection.execute(
        "INSERT INTO scanner_progress (
           scanner_key,
           status,
           progress_value,
           stage_label,
           status_text,
           updated_at,
           started_at,
           last_completed_at,
           last_error,
           current_set_name,
           current_component_name,
           completed_set_count,
           total_set_count,
           completed_component_count,
           total_component_count,
           skipped_entry_count,
           retrying_item_name,
           retry_attempt
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT(scanner_key) DO UPDATE SET
           status = excluded.status,
           progress_value = excluded.progress_value,
           stage_label = excluded.stage_label,
           status_text = excluded.status_text,
           updated_at = excluded.updated_at,
           started_at = excluded.started_at,
           last_completed_at = excluded.last_completed_at,
           last_error = excluded.last_error,
           current_set_name = excluded.current_set_name,
           current_component_name = excluded.current_component_name,
           completed_set_count = excluded.completed_set_count,
           total_set_count = excluded.total_set_count,
           completed_component_count = excluded.completed_component_count,
           total_component_count = excluded.total_component_count,
           skipped_entry_count = excluded.skipped_entry_count,
           retrying_item_name = excluded.retrying_item_name,
           retry_attempt = excluded.retry_attempt,
           stop_requested = CASE
             WHEN ?19 = 1 THEN 0
             ELSE scanner_progress.stop_requested
           END",
        params![
            progress.scanner_key,
            progress.status,
            progress.progress_value,
            progress.stage_label,
            progress.status_text,
            progress.updated_at,
            progress.started_at,
            progress.last_completed_at,
            progress.last_error,
            progress.current_set_name,
            progress.current_component_name,
            progress.completed_set_count,
            progress.total_set_count,
            progress.completed_component_count,
            progress.total_component_count,
            progress.skipped_entry_count,
            progress.retrying_item_name,
            progress.retry_attempt,
            if clear_stop_requested { 1 } else { 0 },
        ],
    )?;

    Ok(())
}

/// Atomically claims the scanner's "running" slot. This is a single conditional upsert that
/// only transitions the row to `running` when it isn't already running (and resets
/// `stop_requested`), so two concurrent `start_arbitrage_scanner` calls — e.g. a double-click,
/// or a manual start racing a programmatic one — can't both spawn a worker against the same
/// DB row. Returns `true` only for the caller that won the claim. Replaces the previous
/// read-status-then-write sequence, which had a TOCTOU window between the two steps.
fn try_claim_arbitrage_scanner_running(
    connection: &Connection,
    progress: &ArbitrageScannerProgress,
) -> Result<bool> {
    let changed = connection.execute(
        "INSERT INTO scanner_progress (
           scanner_key,
           status,
           progress_value,
           stage_label,
           status_text,
           updated_at,
           started_at,
           last_completed_at,
           last_error,
           current_set_name,
           current_component_name,
           completed_set_count,
           total_set_count,
           completed_component_count,
           total_component_count,
           skipped_entry_count,
           retrying_item_name,
           retry_attempt,
           stop_requested
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, 0)
         ON CONFLICT(scanner_key) DO UPDATE SET
           status = excluded.status,
           progress_value = excluded.progress_value,
           stage_label = excluded.stage_label,
           status_text = excluded.status_text,
           updated_at = excluded.updated_at,
           started_at = excluded.started_at,
           last_completed_at = excluded.last_completed_at,
           last_error = excluded.last_error,
           current_set_name = excluded.current_set_name,
           current_component_name = excluded.current_component_name,
           completed_set_count = excluded.completed_set_count,
           total_set_count = excluded.total_set_count,
           completed_component_count = excluded.completed_component_count,
           total_component_count = excluded.total_component_count,
           skipped_entry_count = excluded.skipped_entry_count,
           retrying_item_name = excluded.retrying_item_name,
           retry_attempt = excluded.retry_attempt,
           stop_requested = 0
         WHERE scanner_progress.status <> 'running'",
        params![
            progress.scanner_key,
            progress.status,
            progress.progress_value,
            progress.stage_label,
            progress.status_text,
            progress.updated_at,
            progress.started_at,
            progress.last_completed_at,
            progress.last_error,
            progress.current_set_name,
            progress.current_component_name,
            progress.completed_set_count,
            progress.total_set_count,
            progress.completed_component_count,
            progress.total_component_count,
            progress.skipped_entry_count,
            progress.retrying_item_name,
            progress.retry_attempt,
        ],
    )?;

    Ok(changed > 0)
}

fn persist_arbitrage_scanner_progress(
    connection: &Connection,
    progress: &ArbitrageScannerProgress,
) -> Result<()> {
    persist_arbitrage_scanner_progress_with_stop_reset(connection, progress, false)
}

fn arbitrage_scanner_stop_requested(connection: &Connection) -> Result<bool> {
    Ok(connection
        .query_row(
            "SELECT stop_requested
             FROM scanner_progress
             WHERE scanner_key = ?1
             LIMIT 1",
            params![ARBITRAGE_SCANNER_KEY],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
        .unwrap_or(0)
        != 0)
}

fn request_arbitrage_scanner_stop(connection: &Connection) -> Result<bool> {
    let updated_at = format_timestamp(now_utc())?;
    let changed = connection.execute(
        "UPDATE scanner_progress
         SET stop_requested = 1,
             status = CASE WHEN status = 'running' THEN 'running' ELSE status END,
             stage_label = CASE WHEN status = 'running' THEN 'Stopping' ELSE stage_label END,
             status_text = CASE WHEN status = 'running' THEN 'Stopping arbitrage scan…' ELSE status_text END,
             updated_at = ?2
         WHERE scanner_key = ?1
           AND status = 'running'",
        params![ARBITRAGE_SCANNER_KEY, updated_at],
    )?;

    Ok(changed > 0)
}

fn load_arbitrage_scanner_progress(connection: &Connection) -> Result<ArbitrageScannerProgress> {
    let progress = connection
        .query_row(
            "SELECT
               scanner_key,
               status,
               progress_value,
               stage_label,
               status_text,
               updated_at,
               started_at,
               last_completed_at,
               last_error,
               current_set_name,
               current_component_name,
               completed_set_count,
               total_set_count,
               completed_component_count,
               total_component_count,
               skipped_entry_count,
               retrying_item_name,
               retry_attempt
             FROM scanner_progress
             WHERE scanner_key = ?1
             LIMIT 1",
            params![ARBITRAGE_SCANNER_KEY],
            |row| {
                Ok(ArbitrageScannerProgress {
                    scanner_key: row.get(0)?,
                    status: row.get(1)?,
                    progress_value: row.get(2)?,
                    stage_label: row.get(3)?,
                    status_text: row.get(4)?,
                    updated_at: row.get(5)?,
                    started_at: row.get(6)?,
                    last_completed_at: row.get(7)?,
                    last_error: row.get(8)?,
                    current_set_name: row.get(9)?,
                    current_component_name: row.get(10)?,
                    completed_set_count: row.get::<_, i64>(11)?.max(0) as usize,
                    total_set_count: row.get::<_, i64>(12)?.max(0) as usize,
                    completed_component_count: row.get::<_, i64>(13)?.max(0) as usize,
                    total_component_count: row.get::<_, i64>(14)?.max(0) as usize,
                    skipped_entry_count: row.get::<_, i64>(15)?.max(0) as usize,
                    retrying_item_name: row.get(16)?,
                    retry_attempt: row
                        .get::<_, Option<i64>>(17)?
                        .map(|value| value.max(0) as usize),
                })
            },
        )
        .optional()?;

    match progress {
        Some(progress) => {
            if let Some(stale_progress) = stale_arbitrage_scanner_progress(&progress)? {
                persist_arbitrage_scanner_progress_with_stop_reset(
                    connection,
                    &stale_progress,
                    true,
                )?;
                Ok(stale_progress)
            } else {
                Ok(progress)
            }
        }
        None => {
            let progress = default_arbitrage_scanner_progress()?;
            persist_arbitrage_scanner_progress_with_stop_reset(connection, &progress, true)?;
            Ok(progress)
        }
    }
}

fn persist_arbitrage_scanner_cache(
    connection: &Connection,
    response: &ArbitrageScannerResponse,
) -> Result<()> {
    connection.execute(
        "INSERT INTO scanner_cache (
           scanner_key,
           computed_at,
           payload_json
         ) VALUES (?1, ?2, ?3)
         ON CONFLICT(scanner_key) DO UPDATE SET
           computed_at = excluded.computed_at,
           payload_json = excluded.payload_json",
        params![
            ARBITRAGE_SCANNER_KEY,
            response.computed_at,
            serde_json::to_string(response)?,
        ],
    )?;

    Ok(())
}

fn load_set_completion_owned_items(connection: &Connection) -> Result<Vec<SetCompletionOwnedItem>> {
    let mut statement = connection.prepare(
        "SELECT component_item_key,
                component_slug,
                component_name,
                component_image_path,
                quantity,
                updated_at
         FROM owned_set_components
         WHERE quantity > 0
         ORDER BY component_name COLLATE NOCASE ASC, component_slug ASC",
    )?;

    let rows = statement.query_map([], |row| {
        let item_key: Option<String> = row.get(0)?;
        let slug: String = row.get(1)?;
        let cached_image: Option<String> = row.get(3)?;
        Ok(SetCompletionOwnedItem {
            // The catalog is authoritative for the icon; the stored `component_image_path` is
            // only a fallback for anything the catalog can't resolve.
            image_path: crate::item_catalog_v2::item_image_or(
                &[item_key.as_deref(), Some(slug.as_str())],
                cached_image,
            ),
            item_key,
            slug,
            name: row.get(2)?,
            quantity: row.get(4)?,
            updated_at: row.get(5)?,
        })
    })?;

    rows.collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to load owned set components")
}

/// Valuation of the user's Set Completion Planner inventory (owned prime parts).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCompletionInventoryValue {
    pub total_value: i64,
    /// Distinct owned line items that had a recommended exit price.
    pub priced_count: i64,
    /// Distinct owned line items with no cached price yet (value understated).
    pub unpriced_count: i64,
    pub last_scan_at: Option<String>,
}

/// Per-owned-item recommended exit price (cache-only, no network). Used by the
/// Inventory panel to show each part's value and to sort by price.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCompletionOwnedItemValue {
    pub slug: String,
    pub item_key: Option<String>,
    pub recommended_exit_price: Option<i64>,
}

/// Cache-only recommended *exit* (realistic sell) prices for a set of catalog item ids. Used by
/// the opportunities engine's reprice detector to judge whether an active listing is overpriced.
pub(crate) fn recommended_exit_prices_for_items(
    app: &tauri::AppHandle,
    item_keys: &[String],
) -> Result<HashMap<String, i64>> {
    let observatory = open_market_observatory_database(app)?;
    let mut memo: HashMap<String, Option<f64>> = HashMap::new();
    let mut out = HashMap::new();
    for item_key in item_keys {
        if let Some(price) = cached_recommended_exit_price(&observatory, &mut memo, item_key) {
            out.insert(item_key.clone(), price.round() as i64);
        }
    }
    Ok(out)
}

pub fn compute_set_completion_owned_item_prices(
    app: &tauri::AppHandle,
) -> Result<Vec<SetCompletionOwnedItemValue>> {
    let observatory = open_market_observatory_database(app)?;
    let owned = load_set_completion_owned_items(&observatory)?;
    let mut exit_cache: HashMap<String, Option<f64>> = HashMap::new();
    let mut values = Vec::with_capacity(owned.len());
    for item in &owned {
        let price = item
            .item_key
            .as_deref()
            .and_then(|key| cached_recommended_exit_price(&observatory, &mut exit_cache, key))
            .map(|price| price.round() as i64);
        values.push(SetCompletionOwnedItemValue {
            slug: item.slug.clone(),
            item_key: item.item_key.clone(),
            recommended_exit_price: price,
        });
    }
    Ok(values)
}

/// One-shot price scan: for each (item_id, slug) that lacks fresh cached statistics, fetches
/// them over the rate-limited WFM scheduler, then returns the recommended exit price per item.
/// Used by the Void Trader (Baro) inventory scan — runs once per visit. Best-effort per item:
/// a fetch/pricing failure for one item yields `None` and never aborts the whole scan.
pub fn scan_recommended_exit_prices(
    app: &tauri::AppHandle,
    items: &[(String, String)],
) -> Result<Vec<Option<i64>>> {
    let observatory = open_market_observatory_database(app)?;
    let mut prices = Vec::with_capacity(items.len());
    for (item_key, slug) in items {
        let _ =
            ensure_statistics_cached_for_scan(&observatory, item_key, slug, "base", || false);
        let price = build_statistics_price_model(&observatory, item_key, "base", now_utc())
            .ok()
            .flatten()
            .and_then(|model| model.recommended_exit_price)
            .map(|value| value.round() as i64);
        prices.push(price);
    }
    Ok(prices)
}

/// Cache-only recommended exit price for an item (no network), memoized per call.
fn cached_recommended_exit_price(
    observatory: &Connection,
    cache: &mut HashMap<String, Option<f64>>,
    item_key: &str,
) -> Option<f64> {
    if let Some(value) = cache.get(item_key) {
        return *value;
    }
    let value = build_statistics_price_model(observatory, item_key, "base", now_utc())
        .ok()
        .flatten()
        .and_then(|model| model.recommended_exit_price);
    cache.insert(item_key.to_string(), value);
    value
}

/// Values the owned prime-part inventory (from the most recent Set Completion scan) at
/// recommended exit prices, using cached statistics only. When a complete set is owned it is
/// valued at the higher of the full-set exit price vs. the sum of its parts (the arbitrage
/// comparison); leftover loose parts are valued individually. Items with no cached price are
/// skipped from the total and reported via `unpriced_count`.
pub fn compute_set_completion_inventory_value(
    app: &tauri::AppHandle,
) -> Result<SetCompletionInventoryValue> {
    let observatory = open_market_observatory_database(app)?;
    let owned = load_set_completion_owned_items(&observatory)?;
    if owned.is_empty() {
        return Ok(SetCompletionInventoryValue {
            total_value: 0,
            priced_count: 0,
            unpriced_count: 0,
            last_scan_at: None,
        });
    }

    let last_scan_at = owned.iter().map(|item| item.updated_at.clone()).max();

    let mut exit_cache: HashMap<String, Option<f64>> = HashMap::new();

    // Distinct-item priced/unpriced counts (honesty note for the UI).
    let mut priced_count = 0_i64;
    let mut unpriced_count = 0_i64;
    for item in &owned {
        let priced = item
            .item_key
            .as_deref()
            .map(|key| {
                cached_recommended_exit_price(&observatory, &mut exit_cache, key).is_some()
            })
            .unwrap_or(false);
        if priced {
            priced_count += 1;
        } else {
            unpriced_count += 1;
        }
    }

    // Remaining owned quantity per item key (consumed as complete sets are valued).
    let mut remaining: HashMap<String, i64> = HashMap::new();
    for item in &owned {
        if let Some(key) = &item.item_key {
            *remaining.entry(key.clone()).or_insert(0) += item.quantity.max(0);
        }
    }

    let mut total = 0.0_f64;

    // Set-vs-parts for every complete set the user fully owns. Set/component identity now comes
    // straight from item_catalog_v2's own `items`/`set_parts` tables — `load_scanner_sets_from_map`
    // already returns v2 `item_key`s directly, so no slug indirection is needed here anymore.
    if let Ok(catalog) = item_catalog_v2::open_catalog_v2_readonly(app) {
        if let Ok(sets) = load_scanner_sets_from_map(app, &catalog) {
            for (set_root, components) in &sets {
                let set_item_key = set_root.item_key.as_str();
                let comp: Vec<(&str, i64)> = components
                    .iter()
                    .filter_map(|c| {
                        c.component_item_key
                            .as_deref()
                            .map(|key| (key, c.quantity_in_set.max(1)))
                    })
                    .collect();
                // Only evaluate sets we can fully resolve.
                if comp.is_empty() || comp.len() != components.len() {
                    continue;
                }
                let complete_sets = comp
                    .iter()
                    .map(|(key, req)| remaining.get(*key).copied().unwrap_or(0) / req)
                    .min()
                    .unwrap_or(0);
                if complete_sets <= 0 {
                    continue;
                }

                let set_exit =
                    cached_recommended_exit_price(&observatory, &mut exit_cache, set_item_key);
                let parts_exit: Option<f64> = comp
                    .iter()
                    .map(|(key, req)| {
                        cached_recommended_exit_price(&observatory, &mut exit_cache, key)
                            .map(|price| price * *req as f64)
                    })
                    .sum();
                let per_set = match (set_exit, parts_exit) {
                    (Some(set), Some(parts)) => Some(set.max(parts)),
                    (Some(set), None) => Some(set),
                    (None, Some(parts)) => Some(parts),
                    (None, None) => None,
                };
                if let Some(per_set) = per_set {
                    total += per_set * complete_sets as f64;
                }

                for (key, req) in &comp {
                    if let Some(qty) = remaining.get_mut(*key) {
                        *qty = (*qty - req * complete_sets).max(0);
                    }
                }
            }
        }
    }

    // Leftover loose parts (not absorbed into a complete set), valued individually.
    for (item_key, qty) in &remaining {
        if *qty <= 0 {
            continue;
        }
        if let Some(price) = cached_recommended_exit_price(&observatory, &mut exit_cache, item_key)
        {
            total += price * *qty as f64;
        }
    }

    Ok(SetCompletionInventoryValue {
        total_value: total.round() as i64,
        priced_count,
        unpriced_count,
        last_scan_at,
    })
}

fn upsert_set_completion_owned_item(
    connection: &Connection,
    item_key: Option<String>,
    slug: &str,
    name: &str,
    image_path: Option<&str>,
    quantity: i64,
) -> Result<Vec<SetCompletionOwnedItem>> {
    if slug.trim().is_empty() {
        return Err(anyhow!("component slug is required"));
    }
    if name.trim().is_empty() {
        return Err(anyhow!("component name is required"));
    }
    if quantity < 0 {
        return Err(anyhow!("owned quantity cannot be negative"));
    }

    if quantity == 0 {
        connection.execute(
            "DELETE FROM owned_set_components
             WHERE component_slug = ?1",
            params![slug],
        )?;
        // Also remove from the protected baseline so a future trade-delta rebuild
        // doesn't re-add the item from an old baseline entry.
        connection.execute(
            "DELETE FROM set_completion_screenshot_baseline
             WHERE component_slug = ?1",
            params![slug],
        )?;
        return load_set_completion_owned_items(connection);
    }

    let updated_at = format_timestamp(now_utc())?;
    connection.execute(
        "INSERT INTO owned_set_components (
           component_slug,
           component_item_key,
           component_name,
           component_image_path,
           quantity,
           updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(component_slug) DO UPDATE SET
           component_item_key = excluded.component_item_key,
           component_name = excluded.component_name,
           component_image_path = excluded.component_image_path,
           quantity = excluded.quantity,
           updated_at = excluded.updated_at",
        params![slug, item_key, name, image_path, quantity, updated_at],
    )?;

    // Persist the manually-set quantity into the baseline so it survives
    // subsequent trade-delta rebuilds (e.g. from keep-item toggles).
    connection.execute(
        "INSERT INTO set_completion_screenshot_baseline (
           component_slug,
           component_item_key,
           component_name,
           component_image_path,
           quantity,
           imported_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(component_slug) DO UPDATE SET
           component_item_key = excluded.component_item_key,
           component_name = excluded.component_name,
           component_image_path = excluded.component_image_path,
           quantity = excluded.quantity,
           imported_at = excluded.imported_at",
        params![slug, item_key, name, image_path, quantity, updated_at],
    )?;

    load_set_completion_owned_items(connection)
}

/// Replaces the protected owned baseline.
///
/// `as_of` is the instant the data describes, and becomes the cutoff that later trade deltas
/// are filtered against. A screenshot import passes `None` (it describes *now*, because the
/// user just took it); an AlecaFrame snapshot must pass its own `last_inventory_sync`, which
/// can be far older than now — stamping that one with `now()` would silently discard every
/// trade made between the snapshot and the moment we read it.
fn replace_set_completion_owned_items(
    connection: &mut Connection,
    rows: &[SetCompletionScreenshotImportRow],
    as_of: Option<OffsetDateTime>,
) -> Result<Vec<SetCompletionOwnedItem>> {
    if rows.is_empty() {
        return load_set_completion_owned_items(connection);
    }

    let imported_at = format_timestamp(as_of.unwrap_or_else(now_utc))?;
    let mut seen_slugs = HashSet::new();
    for row in rows {
        if row.slug.trim().is_empty() {
            return Err(anyhow!("component slug is required"));
        }
        if row.name.trim().is_empty() {
            return Err(anyhow!("component name is required"));
        }
        if row.quantity <= 0 {
            return Err(anyhow!(
                "screenshot import quantity must be greater than zero"
            ));
        }
        if !seen_slugs.insert(row.slug.clone()) {
            return Err(anyhow!("duplicate screenshot import row for {}", row.slug));
        }
    }

    let transaction = connection
        .transaction()
        .context("failed to start screenshot import transaction")?;

    // Save the screenshot import timestamp so post-import trade filtering works.
    transaction.execute(
        "INSERT INTO set_completion_import_meta (meta_key, value_text)
         VALUES ('screenshot_import_at', ?1)
         ON CONFLICT(meta_key) DO UPDATE SET value_text = excluded.value_text",
        params![imported_at],
    )?;

    // Replace the screenshot baseline — this is the protected source of truth.
    transaction.execute("DELETE FROM set_completion_screenshot_baseline", [])?;

    for row in rows {
        transaction.execute(
            "INSERT INTO set_completion_screenshot_baseline (
               component_slug,
               component_item_key,
               component_name,
               component_image_path,
               quantity,
               imported_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                row.slug,
                row.item_key,
                row.name,
                row.image_path,
                row.quantity,
                imported_at,
            ],
        )?;
    }

    // Pre-import trade sync entries are now baked into the screenshot quantities —
    // wipe the sync log so future rebuilds don't double-count them.
    transaction.execute("DELETE FROM owned_set_component_trade_sync", [])?;

    // Replace owned components from the screenshot data.
    transaction.execute("DELETE FROM owned_set_components", [])?;

    for row in rows {
        transaction.execute(
            "INSERT INTO owned_set_components (
               component_slug,
               component_item_key,
               component_name,
               component_image_path,
               quantity,
               updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                row.slug,
                row.item_key,
                row.name,
                row.image_path,
                row.quantity,
                imported_at,
            ],
        )?;
    }

    transaction
        .commit()
        .context("failed to commit screenshot import transaction")?;
    load_set_completion_owned_items(connection)
}

fn apply_owned_set_component_deltas_inner(
    connection: &mut Connection,
    deltas: &[OwnedSetComponentDelta],
) -> Result<()> {
    if deltas.is_empty() {
        return Ok(());
    }

    let transaction = connection
        .transaction()
        .context("failed to start owned set component sync transaction")?;
    let applied_at = format_timestamp(now_utc())?;

    for delta in deltas {
        if delta.sync_key.trim().is_empty()
            || delta.slug.trim().is_empty()
            || delta.name.trim().is_empty()
            || delta.quantity_delta == 0
        {
            continue;
        }

        let already_applied = transaction
            .query_row(
                "SELECT 1
                 FROM owned_set_component_trade_sync
                 WHERE sync_key = ?1
                 LIMIT 1",
                params![delta.sync_key.as_str()],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .is_some();
        if already_applied {
            continue;
        }

        let current_quantity = transaction
            .query_row(
                "SELECT quantity
                 FROM owned_set_components
                 WHERE component_slug = ?1
                 LIMIT 1",
                params![delta.slug.as_str()],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0);
        let next_quantity = (current_quantity + delta.quantity_delta).max(0);

        if next_quantity == 0 {
            transaction.execute(
                "DELETE FROM owned_set_components
                 WHERE component_slug = ?1",
                params![delta.slug.as_str()],
            )?;
        } else {
            transaction.execute(
                "INSERT INTO owned_set_components (
                   component_slug,
                   component_item_key,
                   component_name,
                   component_image_path,
                   quantity,
                   updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(component_slug) DO UPDATE SET
                   component_item_key = excluded.component_item_key,
                   component_name = excluded.component_name,
                   component_image_path = excluded.component_image_path,
                   quantity = excluded.quantity,
                   updated_at = excluded.updated_at",
                params![
                    delta.slug.as_str(),
                    delta.item_key,
                    delta.name.as_str(),
                    delta.image_path.as_deref(),
                    next_quantity,
                    applied_at.as_str(),
                ],
            )?;
        }

        transaction.execute(
            "INSERT INTO owned_set_component_trade_sync (
               sync_key,
               component_slug,
               applied_at
             ) VALUES (?1, ?2, ?3)",
            params![
                delta.sync_key.as_str(),
                delta.slug.as_str(),
                applied_at.as_str()
            ],
        )?;
    }

    transaction
        .commit()
        .context("failed to commit owned set component sync transaction")
}

fn load_screenshot_import_cutoff(connection: &Connection) -> Result<Option<String>> {
    connection
        .query_row(
            "SELECT value_text
             FROM set_completion_import_meta
             WHERE meta_key = 'screenshot_import_at'
             LIMIT 1",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .context("failed to load screenshot import cutoff")
}

pub(crate) fn load_set_completion_screenshot_import_cutoff(
    app: &tauri::AppHandle,
) -> Result<Option<String>> {
    let connection = open_market_observatory_database(app)?;
    load_screenshot_import_cutoff(&connection)
}

fn replace_owned_set_component_deltas_inner(
    connection: &mut Connection,
    deltas: &[OwnedSetComponentDelta],
) -> Result<()> {
    let transaction = connection
        .transaction()
        .context("failed to start owned set component rebuild transaction")?;
    let rebuilt_at = format_timestamp(now_utc())?;

    // Load the protected baseline (screenshot imports + manual edits). Trade
    // deltas are layered on top — they never erase this baseline.
    struct BaselineRow {
        item_key: Option<String>,
        name: String,
        image_path: Option<String>,
        quantity: i64,
    }
    let baseline: BTreeMap<String, BaselineRow> = {
        let mut stmt = transaction.prepare(
            "SELECT component_slug, component_item_key, component_name,
                    component_image_path, quantity
             FROM set_completion_screenshot_baseline",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                BaselineRow {
                    item_key: row.get(1)?,
                    name: row.get(2)?,
                    image_path: row.get(3)?,
                    quantity: row.get(4)?,
                },
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load screenshot baseline")?
            .into_iter()
            .collect()
    };

    transaction.execute("DELETE FROM owned_set_component_trade_sync", [])?;
    transaction.execute("DELETE FROM owned_set_components", [])?;

    // Aggregate trade deltas per slug.
    let mut aggregated = BTreeMap::<String, OwnedSetComponentDelta>::new();
    for delta in deltas {
        if delta.sync_key.trim().is_empty()
            || delta.slug.trim().is_empty()
            || delta.name.trim().is_empty()
            || delta.quantity_delta == 0
        {
            continue;
        }

        let entry =
            aggregated
                .entry(delta.slug.clone())
                .or_insert_with(|| OwnedSetComponentDelta {
                    sync_key: String::new(),
                    item_key: delta.item_key.clone(),
                    slug: delta.slug.clone(),
                    name: delta.name.clone(),
                    image_path: delta.image_path.clone(),
                    quantity_delta: 0,
                });

        entry.quantity_delta += delta.quantity_delta;
        if entry.item_key.is_none() {
            entry.item_key = delta.item_key.clone();
        }
        if entry.name.trim().is_empty() {
            entry.name = delta.name.clone();
        }
        if entry.image_path.is_none() {
            entry.image_path = delta.image_path.clone();
        }
    }

    // Rebuild owned_set_components as: max(0, baseline_qty + trade_delta).
    // Visit every slug that appears in either the baseline or the trade deltas.
    let all_slugs: BTreeSet<&str> = baseline
        .keys()
        .map(String::as_str)
        .chain(aggregated.keys().map(String::as_str))
        .collect();

    for slug in all_slugs {
        let base_qty = baseline.get(slug).map(|b| b.quantity).unwrap_or(0);
        let trade_delta = aggregated.get(slug).map(|d| d.quantity_delta).unwrap_or(0);
        let next_quantity = (base_qty + trade_delta).max(0);

        if next_quantity <= 0 {
            continue;
        }

        // Prefer catalog-resolved metadata from the delta; fall back to baseline.
        let (item_key, name, image_path) = if let Some(d) = aggregated.get(slug) {
            (d.item_key.as_deref(), d.name.as_str(), d.image_path.as_deref())
        } else if let Some(b) = baseline.get(slug) {
            (b.item_key.as_deref(), b.name.as_str(), b.image_path.as_deref())
        } else {
            continue;
        };

        transaction.execute(
            "INSERT INTO owned_set_components (
               component_slug,
               component_item_key,
               component_name,
               component_image_path,
               quantity,
               updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![slug, item_key, name, image_path, next_quantity, rebuilt_at.as_str()],
        )?;
    }

    for delta in deltas {
        if delta.sync_key.trim().is_empty() || delta.slug.trim().is_empty() {
            continue;
        }

        transaction.execute(
            "INSERT INTO owned_set_component_trade_sync (
               sync_key,
               component_slug,
               applied_at
             ) VALUES (?1, ?2, ?3)
             ON CONFLICT(sync_key) DO UPDATE SET
               component_slug = excluded.component_slug,
               applied_at = excluded.applied_at",
            params![
                delta.sync_key.as_str(),
                delta.slug.as_str(),
                rebuilt_at.as_str()
            ],
        )?;
    }

    transaction
        .commit()
        .context("failed to commit owned set component rebuild transaction")
}

pub(crate) fn apply_owned_set_component_deltas(
    app: &tauri::AppHandle,
    deltas: &[OwnedSetComponentDelta],
) -> Result<()> {
    if deltas.is_empty() {
        return Ok(());
    }

    let mut connection = open_market_observatory_database(app)?;
    apply_owned_set_component_deltas_inner(&mut connection, deltas)
}

pub(crate) fn replace_owned_set_component_deltas(
    app: &tauri::AppHandle,
    deltas: &[OwnedSetComponentDelta],
) -> Result<()> {
    let mut connection = open_market_observatory_database(app)?;
    replace_owned_set_component_deltas_inner(&mut connection, deltas)
}

fn load_arbitrage_scanner_cache(
    connection: &Connection,
) -> Result<Option<ArbitrageScannerResponse>> {
    let payload = connection
        .query_row(
            "SELECT payload_json
             FROM scanner_cache
             WHERE scanner_key = ?1
             LIMIT 1",
            params![ARBITRAGE_SCANNER_KEY],
            |row| row.get::<_, String>(0),
        )
        .optional()?;

    payload
        .map(|json| {
            serde_json::from_str::<ArbitrageScannerResponse>(&json)
                .context("failed to parse arbitrage cache")
        })
        .transpose()
}

/// Latest cached arbitrage scan (no network). Used by the opportunities engine as its price book:
/// per-set exit prices and per-component entry prices + liquidity all come from here.
pub(crate) fn load_latest_arbitrage_scanner(
    app: &tauri::AppHandle,
) -> Result<Option<ArbitrageScannerResponse>> {
    let connection = open_market_observatory_database(app)?;
    load_arbitrage_scanner_cache(&connection)
}

/// The user's owned prime-part inventory (quantities), from the Set Completion Planner store.
pub(crate) fn load_owned_set_components(
    app: &tauri::AppHandle,
) -> Result<Vec<SetCompletionOwnedItem>> {
    let connection = open_market_observatory_database(app)?;
    load_set_completion_owned_items(&connection)
}

/// The user's cached owned-relic inventory (with each relic's drop list). Cache-only, no network.
/// Used by the opportunities engine to mark missing set parts as farmable.
pub(crate) fn load_owned_relics(app: &tauri::AppHandle) -> Result<OwnedRelicInventoryCache> {
    let connection = open_market_observatory_database(app)?;
    load_owned_relic_inventory_cache(app, &connection)
}

const OPPORTUNITY_BOARD_CACHE_KEY: &str = "opportunity_board";

/// Persists the computed opportunity board JSON so the tab can paint instantly on next open
/// (stale-while-revalidate), and so the cache stays warm even when the tab is closed.
pub(crate) fn persist_opportunity_board(app: &tauri::AppHandle, payload_json: &str) -> Result<()> {
    let connection = open_market_observatory_database(app)?;
    let computed_at = format_timestamp(now_utc())?;
    connection
        .execute(
            "INSERT OR REPLACE INTO opportunity_board_cache (cache_key, payload_json, computed_at)
             VALUES (?1, ?2, ?3)",
            params![OPPORTUNITY_BOARD_CACHE_KEY, payload_json, computed_at],
        )
        .context("failed to persist opportunity board cache")?;
    Ok(())
}

/// The last persisted opportunity board JSON, if any.
pub(crate) fn load_opportunity_board_json(app: &tauri::AppHandle) -> Result<Option<String>> {
    let connection = open_market_observatory_database(app)?;
    connection
        .query_row(
            "SELECT payload_json FROM opportunity_board_cache WHERE cache_key = ?1",
            params![OPPORTUNITY_BOARD_CACHE_KEY],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .context("failed to load opportunity board cache")
}

const TRADE_SELL_ORDER_CACHE_KEY: &str = "trade_sell_orders";

/// Persists a slim snapshot of the user's active sell orders (with market_low/recommended price)
/// so the opportunity engine can flag mispriced listings without a live WFM fetch.
pub(crate) fn persist_trade_sell_orders(app: &tauri::AppHandle, payload_json: &str) -> Result<()> {
    let connection = open_market_observatory_database(app)?;
    let computed_at = format_timestamp(now_utc())?;
    connection
        .execute(
            "INSERT OR REPLACE INTO trade_sell_order_cache (cache_key, payload_json, computed_at)
             VALUES (?1, ?2, ?3)",
            params![TRADE_SELL_ORDER_CACHE_KEY, payload_json, computed_at],
        )
        .context("failed to persist trade sell order cache")?;
    Ok(())
}

/// Persist a batch of stream-derived order-flow samples, then prune anything older than 14 days
/// so the table can't grow without bound. Best-effort per row.
/// Formats a flow sample's collection instant (unix epoch seconds) for storage. Returns `None`
/// for a non-finite or nonsensical epoch so the caller can fall back to write-time rather than
/// persisting a garbage timestamp.
fn format_flow_sample_timestamp(epoch_seconds: f64) -> Option<String> {
    if !epoch_seconds.is_finite() || epoch_seconds <= 0.0 {
        return None;
    }
    let nanos = (epoch_seconds * 1_000_000_000.0) as i128;
    OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .ok()
        .and_then(|moment| format_timestamp(moment).ok())
}

pub(crate) fn persist_order_flow_samples(
    app: &tauri::AppHandle,
    samples: &[crate::order_flow::FlowSample],
) -> Result<()> {
    if samples.is_empty() {
        return Ok(());
    }
    let connection = open_market_observatory_database(app)?;
    // Each sample carries the instant it was actually collected. This used to stamp write-time
    // for the whole batch instead, which is indistinguishable while the flush is immediate but
    // silently collapses every sample onto one timestamp whenever persistence is delayed —
    // distorting the very history these samples exist to build.
    let write_time = format_timestamp(now_utc())?;
    for sample in samples {
        let captured_at = format_flow_sample_timestamp(sample.captured_at_epoch)
            .unwrap_or_else(|| write_time.clone());
        let _ = connection.execute(
            "INSERT INTO order_flow_sample
               (wfm_item_id, variant_key, captured_at, sell_arrivals_per_hour,
                buy_arrivals_per_hour, undercut_per_hour, observed_floor, sample_seconds)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                sample.wfm_item_id,
                sample.variant_key,
                captured_at,
                sample.sell_arrivals_per_hour,
                sample.buy_arrivals_per_hour,
                sample.undercut_per_hour,
                sample.observed_floor,
                sample.sample_seconds,
            ],
        );
    }
    let cutoff = format_timestamp(now_utc() - TimeDuration::days(14))?;
    let _ = connection.execute(
        "DELETE FROM order_flow_sample WHERE captured_at < ?1",
        params![cutoff],
    );
    Ok(())
}

/// The last persisted sell-order snapshot JSON, if any.
pub(crate) fn load_trade_sell_orders_json(app: &tauri::AppHandle) -> Result<Option<String>> {
    let connection = open_market_observatory_database(app)?;
    connection
        .query_row(
            "SELECT payload_json FROM trade_sell_order_cache WHERE cache_key = ?1",
            params![TRADE_SELL_ORDER_CACHE_KEY],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .context("failed to load trade sell order cache")
}

fn load_arbitrage_scanner_state(connection: &Connection) -> Result<ArbitrageScannerState> {
    Ok(ArbitrageScannerState {
        latest_scan: load_arbitrage_scanner_cache(connection)?,
        progress: load_arbitrage_scanner_progress(connection)?,
    })
}

/// Resolves a WFM slug to its WFM item id (the hex string the realtime firehose carries) — in
/// the v2 catalog `item_key` IS that id (WFM's own identifier), so this is a direct column read.
fn resolve_wfm_item_id(connection: &Connection, slug: &str) -> Option<String> {
    connection
        .query_row(
            "SELECT item_key FROM items WHERE slug = ?1 LIMIT 1",
            params![slug],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
}

/// Feeds a scan's component recommended-entry prices into the recommended-price store so the
/// realtime firehose can flag underpriced listings. Best-effort: a catalog/DB hiccup just skips
/// the update. Wakes the WS manager afterwards so the radar holds the firehose open.
pub(crate) fn update_recommended_prices_from_scan(
    app: &tauri::AppHandle,
    response: &ArbitrageScannerResponse,
) {
    let Ok(connection) = item_catalog_v2::open_catalog_v2_readonly(app) else {
        return;
    };

    // The scan touches many components, so load slug → item_key (WFM's own id) once.
    let mut slug_to_wfm: HashMap<String, String> = HashMap::new();
    if let Ok(mut statement) = connection.prepare("SELECT slug, item_key FROM items") {
        if let Ok(rows) = statement
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
        {
            for (slug, wfm_id) in rows.flatten() {
                slug_to_wfm.insert(slug, wfm_id);
            }
        }
    }
    if slug_to_wfm.is_empty() {
        return;
    }

    for set in &response.results {
        for component in &set.components {
            let Some(price) = component.recommended_entry_price else {
                continue;
            };
            if let Some(wfm_id) = slug_to_wfm.get(&component.slug) {
                crate::recommended_prices::set_recommended_price(
                    wfm_id,
                    "base",
                    crate::recommended_prices::RecommendedPriceEntry {
                        price,
                        slug: component.slug.clone(),
                        name: component.name.clone(),
                    },
                );
            }
        }
    }

    crate::trades::send_ws_command(crate::trades::WsCommand::RefreshSubscription);
}

/// Captures recommended entry prices from an item-analysis result (the analyzed item + its set
/// components), widening radar coverage to items the user opens in Analysis.
pub(crate) fn update_recommended_prices_from_analysis(
    app: &tauri::AppHandle,
    analysis: &ItemAnalysisResponse,
) {
    let Ok(connection) = item_catalog_v2::open_catalog_v2_readonly(app) else {
        return;
    };

    let mut updated = false;

    if let Some(price) = analysis.headline.entry_price {
        if let Some(wfm_id) = resolve_wfm_item_id(&connection, &analysis.slug) {
            crate::recommended_prices::set_recommended_price(
                &wfm_id,
                &analysis.variant_key,
                crate::recommended_prices::RecommendedPriceEntry {
                    price,
                    slug: analysis.slug.clone(),
                    name: analysis.item_details.name.clone(),
                },
            );
            updated = true;
        }
    }

    for component in &analysis.supply_context.components {
        let Some(price) = component.recommended_entry_price else {
            continue;
        };
        if let Some(wfm_id) = resolve_wfm_item_id(&connection, &component.slug) {
            crate::recommended_prices::set_recommended_price(
                &wfm_id,
                &component.variant_key,
                crate::recommended_prices::RecommendedPriceEntry {
                    price,
                    slug: component.slug.clone(),
                    name: component.name.clone(),
                },
            );
            updated = true;
        }
    }

    if updated {
        crate::trades::send_ws_command(crate::trades::WsCommand::RefreshSubscription);
    }
}

/// Primes the recommended-price store from the last cached scan at startup so the radar has
/// coverage immediately, without waiting for a fresh scan.
pub(crate) fn prime_recommended_prices_on_startup(app: &tauri::AppHandle) {
    let Ok(connection) = open_market_observatory_database(app) else {
        return;
    };
    if let Ok(Some(response)) = load_arbitrage_scanner_cache(&connection) {
        update_recommended_prices_from_scan(app, &response);
    }

    // Rebuild the durable price book from the statistics already on disk. Unlike the radar prime
    // above, this covers every item the app has ever fetched statistics for, not just the ones
    // the last scan touched — which is the point of it being durable.
    match crate::price_book::rebuild_price_book(&connection) {
        Ok(count) => log_feature_event_best_effort(
            app,
            "price-book",
            "rebuild",
            &format!("Rebuilt the price book at startup: {count} priced items."),
        ),
        Err(error) => log_feature_event_best_effort(
            app,
            "price-book",
            "rebuild-failed",
            &format!("Price book rebuild failed: {error}"),
        ),
    }
}

/// Pulls any newly published daily history and, if anything landed, rebuilds the price book.
///
/// Runs on a background timer rather than during startup: the loading screen already waits on
/// the catalogue build, and this is a network fetch whose absence degrades prices rather than
/// breaking the app. A user who opens the app and closes it inside a minute simply keeps
/// yesterday's book.
///
/// Cheap to call often. The manifest is an ETag'd conditional request, so the common outcome is
/// a zero-byte 304 and an immediate return without touching the database.
pub(crate) fn refresh_price_history_and_book(app: &tauri::AppHandle) {
    let Ok(mut connection) = open_market_observatory_database(app) else {
        return;
    };

    // WSHistory's hourly archive first: a new install's month of hourly history, or the days an
    // install missed while closed. Its own failure must not hold up the daily ingest below.
    match crate::hourly_history::ingest(&mut connection) {
        Ok(hourly) => {
            for failure in &hourly.failures {
                log_feature_event_best_effort(app, "hourly-history", "day-failed", failure);
            }
            if hourly.days_added > 0 {
                log_feature_event_best_effort(
                    app,
                    "hourly-history",
                    "ingested",
                    &format!(
                        "Hourly history: {} day(s), {} row(s) from WSHistory (newest {}).",
                        hourly.days_added,
                        hourly.rows_added,
                        hourly.newest_day.as_deref().unwrap_or("-")
                    ),
                );
            }
        }
        Err(error) => log_feature_event_best_effort(
            app,
            "hourly-history",
            "ingest-failed",
            &format!("Hourly history ingest failed: {error}"),
        ),
    }

    let outcome = match crate::price_history::ingest(&mut connection) {
        Ok(outcome) => outcome,
        Err(error) => {
            // Logged rather than swallowed: the symptom of a silent failure here is "prices stop
            // getting fresher", which is invisible in the UI and nearly impossible to diagnose
            // after the fact.
            log_feature_event_best_effort(
                app,
                "price-history",
                "ingest-failed",
                &format!("Price history ingest failed: {error}"),
            );
            return;
        }
    };

    for failure in &outcome.failures {
        log_feature_event_best_effort(app, "price-history", "day-failed", failure);
    }

    // Retention runs on every pass, not only when a day landed: the window moves with the
    // calendar, so yesterday's newest row becomes today's compaction candidate whether or not
    // anything new arrived. It is a no-op once caught up.
    let today = now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();
    let retention_changed =
        match crate::price_history::apply_retention(&mut connection, &today[..10.min(today.len())]) {
            Ok(retention) if retention.rows_deleted > 0 || retention.rows_compacted > 0 => {
                log_feature_event_best_effort(
                    app,
                    "price-history",
                    "retention",
                    &format!(
                        "Retention: {} row(s) folded into {} week(s) ({} deleted).",
                        retention.rows_compacted, retention.weeks_compacted, retention.rows_deleted
                    ),
                );
                true
            }
            Ok(_) => false,
            Err(error) => {
                log_feature_event_best_effort(
                    app,
                    "price-history",
                    "retention-failed",
                    &format!("Price history retention failed: {error}"),
                );
                false
            }
        };

    // The other kept histories age on the same pass: statistics buckets fold hourly → daily →
    // weekly, old snapshots thin to one an hour, then one a day. Nothing is deleted outright, and
    // neither changes a price the book reads, so neither forces a rebuild.
    match crate::stats_history::apply_retention(&mut connection, now_utc()) {
        Ok(outcome) if outcome.hourly_rows_folded > 0 || outcome.daily_rows_folded > 0 => {
            log_feature_event_best_effort(
                app,
                "stats-history",
                "retention",
                &format!(
                    "Statistics history: {} hourly row(s) folded into days, {} daily row(s) into weeks.",
                    outcome.hourly_rows_folded, outcome.daily_rows_folded
                ),
            );
        }
        Ok(_) => {}
        Err(error) => log_feature_event_best_effort(
            app,
            "stats-history",
            "retention-failed",
            &format!("Statistics history retention failed: {error}"),
        ),
    }
    match thin_old_snapshots(&mut connection, now_utc()) {
        Ok(thinned) if thinned > 0 => log_feature_event_best_effort(
            app,
            "snapshots",
            "thinned",
            &format!("Order-book snapshots: {thinned} older snapshot(s) thinned."),
        ),
        Ok(_) => {}
        Err(error) => log_feature_event_best_effort(
            app,
            "snapshots",
            "thin-failed",
            &format!("Snapshot thinning failed: {error}"),
        ),
    }

    // Nothing new means nothing to rebuild — the book already reflects what is stored.
    //
    // Retention counts as a change for the long tail: an item whose only data is older than the
    // full-resolution window has its row rewritten by compaction (a weighted median under a new
    // day label), and one older than a year loses its row entirely. Both would otherwise leave a
    // price on screen that nothing in the database still supports.
    if outcome.days_added == 0 && !retention_changed {
        return;
    }

    log_feature_event_best_effort(
        app,
        "price-history",
        "ingested",
        &format!(
            "Ingested {} day(s), {} rows from {} (newest {}).",
            outcome.days_added,
            outcome.rows_added,
            if outcome.source.is_empty() { "WSHistory" } else { &outcome.source },
            outcome.newest_day.as_deref().unwrap_or("unknown"),
        ),
    );

    match crate::price_book::rebuild_price_book(&connection) {
        Ok(count) => log_feature_event_best_effort(
            app,
            "price-book",
            "rebuild",
            &format!("Rebuilt the price book after ingest: {count} priced items."),
        ),
        Err(error) => log_feature_event_best_effort(
            app,
            "price-book",
            "rebuild-failed",
            &format!("Price book rebuild failed after ingest: {error}"),
        ),
    }
}

/// What bulk price history the app currently holds.
#[tauri::command]
pub async fn get_price_history_status(
    app: tauri::AppHandle,
) -> Result<crate::price_history::PriceHistoryStatus, String> {
    let connection = open_market_observatory_database(&app).map_err(|error| error.to_string())?;
    crate::price_history::status(&connection).map_err(|error| error.to_string())
}

/// Pulls history now instead of waiting for the six-hourly timer. Exposed so a user who has just
/// been offline can refresh without restarting, and so the background path is testable by hand.
#[tauri::command]
pub async fn refresh_price_history(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || refresh_price_history_and_book(&app))
        .await
        .map_err(|error| error.to_string())
}

/// The whole price book in one call. It is ~1k rows on a well-used install, and every consumer
/// so far (the inventory grid) values a full screen of items at once — a per-item command would
/// be one IPC round trip per tile.
#[tauri::command]
pub async fn get_price_book(app: tauri::AppHandle) -> Result<Vec<crate::price_book::PriceBookEntry>, String> {
    let connection = open_market_observatory_database(&app).map_err(|error| error.to_string())?;
    crate::price_book::load_price_book(&connection).map_err(|error| error.to_string())
}

fn emit_arbitrage_scanner_progress(app: &tauri::AppHandle, progress: &ArbitrageScannerProgress) {
    let _ = app.emit(ARBITRAGE_SCANNER_PROGRESS_EVENT, progress.clone());
}

/// Reads one item's `drops` array (where the item itself drops from) plus its WFStat
/// `components[].drops` (drop tables for named sub-parts, e.g. a Zaw strike's own drop
/// locations) — both live inside the single raw WFStat JSON blob `wfstat_matches.raw_json`
/// already carries, so no separate drop tables are needed the way the old catalog needed them.
fn drop_entries_from_wfstat_value(value: &serde_json::Value) -> Vec<DropSourceEntry> {
    let mut sources = Vec::new();
    let extract = |drops: &serde_json::Value, out: &mut Vec<DropSourceEntry>| {
        let Some(drops) = drops.as_array() else { return };
        for drop in drops {
            out.push(DropSourceEntry {
                location: wfstat_str(drop, "place")
                    .or_else(|| wfstat_str(drop, "location"))
                    .unwrap_or_default(),
                chance: wfstat_f64(drop, "chance"),
                rarity: wfstat_str(drop, "rarity"),
                source_type: wfstat_str(drop, "item"),
            });
        }
    };
    if let Some(drops) = value.get("drops") {
        extract(drops, &mut sources);
    }
    if let Some(components) = value.get("components").and_then(|v| v.as_array()) {
        for component in components {
            if let Some(drops) = component.get("drops") {
                extract(drops, &mut sources);
            }
        }
    }
    sources
}

fn load_drop_sources(app: &tauri::AppHandle, slug: &str) -> Result<Vec<DropSourceEntry>> {
    let connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let item_key: Option<String> = connection
        .query_row(
            "SELECT item_key FROM items WHERE slug = ?1",
            params![slug],
            |row| row.get(0),
        )
        .optional()?;

    let mut sources = Vec::new();
    if let Some(item_key) = item_key {
        let raw_json: Option<String> = connection
            .query_row(
                "SELECT raw_json FROM wfstat_matches WHERE item_key = ?1",
                params![item_key],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        if let Some(raw_json) = raw_json {
            let value: serde_json::Value = serde_json::from_str(&raw_json)
                .context("failed to parse wfstat raw json for drop sources")?;
            sources.extend(drop_entries_from_wfstat_value(&value));
        }
    }

    let mut deduped = BTreeMap::<(String, Option<String>, Option<String>), DropSourceEntry>::new();
    for source in sources {
        let key = (
            source.location.clone(),
            source.rarity.clone(),
            source.source_type.clone(),
        );
        deduped
            .entry(key)
            .and_modify(|entry| {
                if entry.chance.unwrap_or(0.0) < source.chance.unwrap_or(0.0) {
                    entry.chance = source.chance;
                }
            })
            .or_insert(source);
    }

    let mut deduped_sources = deduped.into_values().collect::<Vec<_>>();
    deduped_sources.sort_by(|left, right| {
        let left_chance = left.chance.unwrap_or(-1.0);
        let right_chance = right.chance.unwrap_or(-1.0);

        right_chance
            .partial_cmp(&left_chance)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.location.cmp(&right.location))
            .then_with(|| left.rarity.cmp(&right.rarity))
            .then_with(|| left.source_type.cmp(&right.source_type))
    });

    Ok(deduped_sources.into_iter().take(12).collect())
}

/// Where the item's supply comes from, for `supply_context`: a set's parts with their price
/// models, or the item's drop sources.
fn load_supply_input(
    app: &tauri::AppHandle,
    item_key: &str,
    slug: &str,
    item_details: &ItemDetailSummary,
    now: OffsetDateTime,
) -> Result<SupplyInput> {
    if item_looks_like_set(item_details) {
        let catalog_connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
        let observatory_connection = open_market_observatory_database(app)?;
        let set_root = SetRootCatalogRecord {
            item_key: item_key.to_string(),
            slug: slug.to_string(),
            name: item_details.name.clone(),
            image_path: item_details.image_path.clone(),
        };
        let (cached_components, _) = ensure_set_components_cached(
            app,
            &catalog_connection,
            &observatory_connection,
            &set_root,
        )?;
        return set_component_inputs(&observatory_connection, cached_components, now)
            .map(SupplyInput::SetComponents);
    }

    Ok(SupplyInput::DropSources(load_drop_sources(app, slug)?))
}

/// Each set part with its stored 30-day price model (`base` variant).
fn set_component_inputs(
    observatory_connection: &Connection,
    cached_components: Vec<CachedSetComponentRecord>,
    now: OffsetDateTime,
) -> Result<Vec<SetComponentInput>> {
    cached_components
        .into_iter()
        .map(|component| {
            let price_model = component
                .component_item_key
                .as_deref()
                .map(|component_item_key| {
                    build_statistics_price_model(observatory_connection, component_item_key, "base", now)
                })
                .transpose()?
                .flatten();
            Ok(SetComponentInput { component, price_model })
        })
        .collect()
}

fn get_or_build_scanner_price_model<C>(
    observatory_connection: &Connection,
    shared_model_cache: &Arc<Mutex<HashMap<String, Option<ScannerPriceModel>>>>,
    write_tx: &mpsc::Sender<WriteTask>,
    item_key: &str,
    slug: &str,
    refreshed_statistics_count: &mut usize,
    mut is_cancelled: C,
) -> Result<Option<ScannerPriceModel>>
where
    C: FnMut() -> bool,
{
    // Fast path: already computed in a prior iteration.
    {
        let cache = shared_model_cache
            .lock()
            .expect("shared_model_cache lock poisoned");
        if let Some(existing) = cache.get(item_key) {
            return Ok(existing.clone());
        }
    }

    let model = if statistics_cache_is_usable(
        observatory_connection,
        item_key,
        "base",
        AnalyticsDomainKey::ThirtyDays,
    )? && latest_statistics_fetch_timestamp(observatory_connection, item_key, "base")?
        .map(|ts| (now_utc() - ts) < TimeDuration::hours(SCANNER_STATS_FRESHNESS_HOURS))
        .unwrap_or(false)
    {
        // Warm cache: build model from existing SQLite rows — no network call.
        build_statistics_price_model(observatory_connection, item_key, "base", now_utc())?
    } else {
        // Cold cache: fetch from WFM, compute model from the in-memory rows
        // immediately, then hand the write task to the background writer so the
        // HTTP fetch thread is never blocked waiting for SQLite I/O.
        let task = fetch_statistics_for_pipeline(item_key, slug, "base", || is_cancelled())?;
        let model = build_price_model_from_rows(&task.rows_by_domain, now_utc());
        // Best-effort: if the writer thread has already exited (e.g. during
        // cancellation) we still return the model rather than failing the scan.
        let _ = write_tx.send(task);
        *refreshed_statistics_count += 1;
        model
    };

    shared_model_cache
        .lock()
        .expect("shared_model_cache lock poisoned")
        .insert(item_key.to_string(), model.clone());
    Ok(model)
}

fn load_relic_reward_profiles(
    catalog_connection: &Connection,
    relic_item_key: &str,
    slug_to_item_key: &HashMap<String, String>,
) -> Result<Vec<RelicRoiDropEntry>> {
    let variants = item_catalog_v2::load_relic_variant_raw_json(catalog_connection, relic_item_key)?;
    relic_reward_profiles(&variants, slug_to_item_key, |reward_slug| {
        catalog_connection
            .query_row(
                "SELECT preferred_image FROM items WHERE slug = ?1",
                params![reward_slug],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .ok()
            .flatten()
            .flatten()
    })
}

/// v2 has no separate `relic_code` column (the old catalog's own derived field) — a relic's code
/// is only ever present as part of its `name_en` ("Lith K1 Relic"), so this matches on
/// `relic_tier` + the same "{tier} {code} Relic" name pattern the old catalog's own fallback
/// path already used.
fn resolve_relic_catalog_entry(
    catalog_connection: &Connection,
    relic_tier: &str,
    relic_code: &str,
) -> Result<Option<RelicCatalogEntry>> {
    let tier = relic_tier.trim();
    let code = relic_code.trim();
    let expected_name = format!("{tier} {code} Relic");

    let lookup = catalog_connection
        .query_row(
            "SELECT item_key, slug, name_en, preferred_image
             FROM items
             WHERE relic_tier = ?1 COLLATE NOCASE
               AND name_en = ?2 COLLATE NOCASE
             LIMIT 1",
            params![tier, expected_name],
            |row| {
                Ok(RelicCatalogEntry {
                    item_key: row.get(0)?,
                    slug: row.get(1)?,
                    name: row.get(2)?,
                    image_path: row.get::<_, Option<String>>(3)?,
                })
            },
        )
        .optional();

    match lookup {
        Ok(entry) => Ok(entry),
        Err(error) => {
            eprintln!("Relic catalog lookup failed for {} {}: {}", tier, code, error);
            Ok(None)
        }
    }
}

fn build_relic_roi_entry<F>(
    catalog_connection: &Connection,
    relic_root: &RelicRootCatalogRecord,
    slug_to_item_key: &HashMap<String, String>,
    fetch_price_model: F,
) -> Result<Option<RelicRoiEntry>>
where
    F: FnMut(&str, &str, &str) -> Result<Option<ScannerPriceModel>>,
{
    let drops =
        load_relic_reward_profiles(catalog_connection, &relic_root.item_key, slug_to_item_key)?;
    relic_roi_entry(relic_root, drops, fetch_price_model)
}

fn build_arbitrage_scanner_inner(
    app: tauri::AppHandle,
    mut on_progress: impl FnMut(ArbitrageScannerProgress),
) -> Result<ArbitrageScannerRunOutcome> {
    let catalog_connection = item_catalog_v2::open_catalog_v2_readonly(&app)?;
    let observatory_connection = open_market_observatory_database(&app)?;
    let slug_to_item_key = crate::item_catalog_v2::load_slug_to_item_key_map(&app)
        .context("failed to load the item catalog v2 slug map for the arbitrage scanner")?;

    // Resolve the DB path once so prefetch threads can open their own connections
    // without needing the AppHandle (avoids cloning a non-trivial handle per thread).
    let observatory_db_path = resolve_market_observatory_db_path(&app)?;

    // Shared stop signal — set true to ask all active worker threads to cancel
    // their in-flight WFM request as soon as the scheduler checks cancellation.
    let scanner_stop = Arc::new(AtomicBool::new(false));

    // Channel for handing SQLite write tasks from worker threads to the single
    // background writer.
    let (write_tx, write_rx) = mpsc::channel::<WriteTask>();

    // Unbounded channel: worker threads send their result back to the main loop.
    let (result_tx, result_rx) = mpsc::channel::<ScannerItemResult>();

    // Shared price model cache populated by worker threads and read by the
    // results-building phase after the scan completes.
    // Using Arc<Mutex<_>> so multiple worker threads can write concurrently.
    let shared_price_model_cache =
        Arc::new(Mutex::new(HashMap::<String, Option<ScannerPriceModel>>::new()));

    let scanned_sets = load_scanner_sets_from_map(&app, &catalog_connection)?;
    let relic_roots = list_relic_roots_from_catalog(&catalog_connection)?;
    let started_at = format_timestamp(now_utc())?;
    let total_set_count = scanned_sets.len();
    let total_component_count = scanned_sets
        .iter()
        .map(|(_, components)| components.len())
        .sum::<usize>();
    let scanned_component_count = scanned_sets
        .iter()
        .map(|(_, components)| {
            components
                .iter()
                .map(|entry| entry.quantity_in_set.max(1) as usize)
                .sum::<usize>()
        })
        .sum::<usize>();
    let total_task_count = total_set_count + total_component_count + relic_roots.len();

    // Spawn the background writer thread that persists WriteTask items to SQLite.
    // Using a dedicated thread with its own connection means all SQLite writes are
    // serialised on a single connection, eliminating WAL write-lock contention between
    // the main thread and any prefetch threads.
    let writer_db_path = observatory_db_path.clone();
    let writer_thread = std::thread::spawn(move || run_statistics_writer(writer_db_path, write_rx));

    let mut refreshed_set_count = 0;
    let mut refreshed_statistics_count = 0;
    let mut was_stopped = false;
    let mut skipped_entry_count = 0usize;
    let mut skipped_entries = Vec::<ScannerSkippedEntry>::new();
    let mut runtime = ScannerRuntimeProgress {
        total_set_count,
        total_component_count,
        ..Default::default()
    };
    let mut completed_task_count = 0usize;

    emit_running_scanner_progress(
        &mut on_progress,
        &started_at,
        completed_task_count,
        total_task_count,
        &runtime,
        "Preparing",
        format!(
            "Loaded {} sets, {} components, and {} relics for scanner analysis.",
            total_set_count,
            total_component_count,
            relic_roots.len()
        ),
    )?;

    let mut work_queue = VecDeque::<ScannerWorkUnit>::new();
    for (set_root, components) in &scanned_sets {
        work_queue.push_back(ScannerWorkUnit {
            item_key: Some(set_root.item_key.clone()),
            slug: set_root.slug.clone(),
            display_name: set_root.name.clone(),
            stage_label: "Scanning Sets",
            current_set_name: Some(set_root.name.clone()),
            current_component_name: None,
            completion_text: format!("Completed set {}", set_root.name),
            kind: ScannerWorkKind::Set,
            attempt: 0,
        });
        for component in components {
            work_queue.push_back(ScannerWorkUnit {
                item_key: component.component_item_key.clone(),
                slug: component.component_slug.clone(),
                display_name: component.component_name.clone(),
                stage_label: "Scanning Sets",
                current_set_name: Some(set_root.name.clone()),
                current_component_name: Some(component.component_name.clone()),
                completion_text: format!(
                    "Completed component {} for {}",
                    component.component_name, set_root.name
                ),
                kind: ScannerWorkKind::Component,
                attempt: 0,
            });
        }
    }

    // Sliding-window scan: at most SCANNER_WINDOW_SIZE items are in-flight at once.
    // Each worker thread holds one Low-priority WFM scheduler ticket; when it
    // finishes (success or error) it sends its result back and the main loop
    // immediately dispatches the next queued item.  This keeps the scheduler queue
    // shallow so Instant/High-priority requests from other features never have to
    // wait behind a wall of scanner tickets.
    {
        // Closure that spawns one worker thread per item.  Borrows shared state
        // by reference (non-move) and clones the necessary handles for the thread.
        let spawn_item = |work_unit: ScannerWorkUnit| {
            let db_path = observatory_db_path.clone();
            let cache = Arc::clone(&shared_price_model_cache);
            let tx = write_tx.clone();
            let stop = Arc::clone(&scanner_stop);
            let rtx = result_tx.clone();
            std::thread::spawn(move || {
                let item_started = Instant::now();
                let (error, refreshed_delta) = match work_unit.item_key.clone() {
                    Some(item_key) => {
                        let mut refreshed = 0_usize;
                        let result = Connection::open(&db_path)
                            .map_err(|e| anyhow::anyhow!("{e}"))
                            .and_then(|conn| {
                                get_or_build_scanner_price_model(
                                    &conn,
                                    &cache,
                                    &tx,
                                    &item_key,
                                    &work_unit.slug,
                                    &mut refreshed,
                                    || {
                                        item_started.elapsed().as_secs()
                                            >= SCANNER_ITEM_TOTAL_DEADLINE_SECONDS
                                            || stop.load(AtomicOrdering::Relaxed)
                                    },
                                )
                            });
                        (result.err().map(|e| e.to_string()), refreshed)
                    }
                    None => (None, 0),
                };
                let _ = rtx.send(ScannerItemResult {
                    work_unit,
                    error,
                    refreshed_delta,
                });
            });
        };

        // Seed the window.
        let mut in_flight: usize = 0;
        while in_flight < SCANNER_WINDOW_SIZE {
            if let Some(work_unit) = work_queue.pop_front() {
                spawn_item(work_unit);
                in_flight += 1;
            } else {
                break;
            }
        }

        // Process results as they arrive and feed the next queued item.
        while in_flight > 0 {
            let result = match result_rx.recv() {
                Ok(r) => r,
                Err(_) => break,
            };
            in_flight -= 1;
            refreshed_statistics_count += result.refreshed_delta;

            // Check for a stop request after each result.
            if scanner_stop.load(AtomicOrdering::Relaxed)
                || arbitrage_scanner_stop_requested(&observatory_connection)?
            {
                scanner_stop.store(true, AtomicOrdering::Relaxed);
                was_stopped = true;
                break;
            }

            match result.error {
                None => {
                    if matches!(result.work_unit.kind, ScannerWorkKind::Set) {
                        refreshed_set_count += 1;
                        runtime.completed_set_count += 1;
                        runtime.current_component_name = None;
                    } else {
                        runtime.completed_component_count += 1;
                    }
                    completed_task_count += 1;
                    runtime.retrying_item_name = None;
                    runtime.retry_attempt = None;
                    runtime.current_set_name = result.work_unit.current_set_name.clone();
                    runtime.current_component_name =
                        result.work_unit.current_component_name.clone();
                    emit_running_scanner_progress(
                        &mut on_progress,
                        &started_at,
                        completed_task_count,
                        total_task_count,
                        &runtime,
                        result.work_unit.stage_label,
                        format!(
                            "{}. {} item(s) skipped so far.",
                            result.work_unit.completion_text, runtime.skipped_entry_count
                        ),
                    )?;
                }
                Some(ref error_msg) => {
                    let next_attempt = result.work_unit.attempt + 1;
                    if next_attempt < SCANNER_ITEM_MAX_ATTEMPTS {
                        eprintln!(
                            "[scanner] deferring '{}' (item_key={:?}) attempt {}/{} after error: {}",
                            result.work_unit.slug,
                            result.work_unit.item_key,
                            next_attempt,
                            SCANNER_ITEM_MAX_ATTEMPTS,
                            error_msg,
                        );
                        runtime.retrying_item_name =
                            Some(result.work_unit.display_name.clone());
                        runtime.retry_attempt = Some(next_attempt);
                        emit_running_scanner_progress(
                            &mut on_progress,
                            &started_at,
                            completed_task_count,
                            total_task_count,
                            &runtime,
                            result.work_unit.stage_label,
                            format!(
                                "Deferred {} after a temporary failure. It will be retried later ({}/{}).",
                                result.work_unit.display_name,
                                next_attempt,
                                SCANNER_ITEM_MAX_ATTEMPTS,
                            ),
                        )?;
                        let mut retry = result.work_unit;
                        retry.attempt = next_attempt;
                        work_queue.push_back(retry);
                    } else {
                        skipped_entry_count += 1;
                        runtime.skipped_entry_count = skipped_entry_count;
                        skipped_entries.push(ScannerSkippedEntry {
                            name: result.work_unit.display_name.clone(),
                            reason: error_msg.clone(),
                        });
                        if matches!(result.work_unit.kind, ScannerWorkKind::Set) {
                            runtime.completed_set_count += 1;
                            runtime.current_component_name = None;
                        } else {
                            runtime.completed_component_count += 1;
                        }
                        completed_task_count += 1;
                        runtime.retrying_item_name = None;
                        runtime.retry_attempt = None;
                        eprintln!(
                            "[scanner] skipped '{}' (item_key={:?}) after {} attempts: {}",
                            result.work_unit.slug,
                            result.work_unit.item_key,
                            SCANNER_ITEM_MAX_ATTEMPTS,
                            error_msg,
                        );
                        emit_running_scanner_progress(
                            &mut on_progress,
                            &started_at,
                            completed_task_count,
                            total_task_count,
                            &runtime,
                            result.work_unit.stage_label,
                            format!(
                                "Skipped {} after {} attempts. {} item(s) skipped so far.",
                                result.work_unit.display_name,
                                SCANNER_ITEM_MAX_ATTEMPTS,
                                runtime.skipped_entry_count,
                            ),
                        )?;
                    }
                }
            }

            // Dispatch next item into the now-free window slot.
            if let Some(work_unit) = work_queue.pop_front() {
                spawn_item(work_unit);
                in_flight += 1;
            }
        }
    } // spawn_item (and its borrows) dropped here

    // Drop main's sender so the writer thread sees EOF and exits cleanly once
    // it has drained all queued tasks.
    drop(write_tx);
    let _ = writer_thread.join();

    // Take a snapshot of the completed price model cache for the results-building phase.
    let price_model_snapshot = shared_price_model_cache
        .lock()
        .expect("shared_model_cache lock poisoned")
        .clone();

    let mut results = Vec::new();
    for (set_root, components) in &scanned_sets {
        let set_model = price_model_snapshot
            .get(&set_root.item_key)
            .cloned()
            .flatten();
        let component_models = components
            .iter()
            .map(|component| {
                component
                    .component_item_key
                    .as_ref()
                    .and_then(|item_key| price_model_snapshot.get(item_key).cloned().flatten())
            })
            .collect::<Vec<_>>();
        results.push(build_arbitrage_set_entry(
            set_root,
            set_model.as_ref(),
            components,
            &component_models,
        ));
    }

    let relic_roi_results = if was_stopped {
        Vec::new()
    } else {
        let mut relic_entries = Vec::new();
        for (index, relic_root) in relic_roots.iter().enumerate() {
            if arbitrage_scanner_stop_requested(&observatory_connection)? {
                was_stopped = true;
                break;
            }

            runtime.current_set_name = Some(relic_root.name.clone());
            runtime.current_component_name = None;
            runtime.retrying_item_name = None;
            runtime.retry_attempt = None;
            emit_running_scanner_progress(
                &mut on_progress,
                &started_at,
                completed_task_count,
                total_task_count,
                &runtime,
                "Scanning Relics",
                format!(
                    "Scanning relic {} ({}/{})",
                    relic_root.name,
                    index + 1,
                    relic_roots.len()
                ),
            )?;
            match build_relic_roi_entry(
                &catalog_connection,
                relic_root,
                &slug_to_item_key,
                |item_key, slug, name| {
                    let _ = slug;
                    let _ = name;
                    Ok(price_model_snapshot.get(item_key).cloned().flatten())
                },
            ) {
                Ok(Some(entry)) => relic_entries.push(entry),
                Ok(None) => {}
                Err(error) => {
                    skipped_entry_count += 1;
                    runtime.skipped_entry_count = skipped_entry_count;
                    skipped_entries.push(ScannerSkippedEntry {
                        name: relic_root.name.clone(),
                        reason: error.to_string(),
                    });
                    eprintln!(
                        "[scanner] failed to process relic '{}' (item_key={}): {}",
                        relic_root.slug, relic_root.item_key, error
                    );
                }
            }
            completed_task_count += 1;
            emit_running_scanner_progress(
                &mut on_progress,
                &started_at,
                completed_task_count,
                total_task_count,
                &runtime,
                "Scanning Relics",
                format!(
                    "Completed relic {} ({}/{}). {} item(s) skipped so far.",
                    relic_root.name,
                    index + 1,
                    relic_roots.len(),
                    runtime.skipped_entry_count
                ),
            )?;
        }

        if was_stopped {
            Vec::new()
        } else {
            // A relic without a reward table is passed over silently, so a catalog with none at
            // all would otherwise finish as a successful scan of zero relics.
            if relic_entries.is_empty() && !relic_roots.is_empty() {
                skipped_entry_count += 1;
                runtime.skipped_entry_count = skipped_entry_count;
                skipped_entries.push(ScannerSkippedEntry {
                    name: "Relic ROI".to_string(),
                    reason: "The item catalog has no relic reward tables. Restart WarStonks to rebuild it, then scan again.".to_string(),
                });
            }
            relic_entries.sort_by(|left, right| {
                let right_score = right
                    .refinements
                    .iter()
                    .find(|entry| entry.refinement_key == RELIC_REFINEMENT_INTACT)
                    .map(|entry| entry.relic_roi_score)
                    .unwrap_or_default();
                let left_score = left
                    .refinements
                    .iter()
                    .find(|entry| entry.refinement_key == RELIC_REFINEMENT_INTACT)
                    .map(|entry| entry.relic_roi_score)
                    .unwrap_or_default();
                right_score
                    .total_cmp(&left_score)
                    .then_with(|| left.name.cmp(&right.name))
            });
            relic_entries
        }
    };

    results.sort_by(|left, right| {
        right
            .arbitrage_score
            .total_cmp(&left.arbitrage_score)
            .then_with(|| {
                right
                    .gross_margin
                    .unwrap_or_default()
                    .total_cmp(&left.gross_margin.unwrap_or_default())
            })
            .then_with(|| left.name.cmp(&right.name))
    });

    let opportunity_count = results
        .iter()
        .filter(|entry| entry.gross_margin.unwrap_or_default() > 0.0)
        .count();
    let relic_opportunity_count = relic_roi_results
        .iter()
        .filter(|entry| {
            entry
                .refinements
                .iter()
                .find(|summary| summary.refinement_key == RELIC_REFINEMENT_INTACT)
                .and_then(|summary| summary.run_value)
                .unwrap_or_default()
                > 0.0
        })
        .count();

    let computed_at = format_timestamp(now_utc())?;
    let skipped_summary_text = if skipped_entries.is_empty() {
        None
    } else {
        Some(format!(
            "{} scanner entr{} skipped.",
            skipped_entries.len(),
            if skipped_entries.len() == 1 {
                "y was"
            } else {
                "ies were"
            }
        ))
    };

    Ok(ArbitrageScannerRunOutcome {
        response: ArbitrageScannerResponse {
            computed_at: computed_at.clone(),
            scan_started_at: started_at.clone(),
            scan_finished_at: computed_at.clone(),
            scanned_set_count: scanned_sets.len(),
            scanned_component_count,
            opportunity_count,
            refreshed_set_count,
            refreshed_statistics_count,
            skipped_entry_count,
            skipped_entries,
            skipped_summary_text,
            scanned_relic_count: relic_roi_results.len(),
            relic_opportunity_count,
            results,
            relic_roi_results,
        },
        was_stopped,
        skipped_entry_count,
    })
}

fn build_item_analysis_inner(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    source: AnalysisSource,
    force_statistics: bool,
) -> Result<ItemAnalysisResponse> {
    let variant_key = normalize_variant_key(variant_key.as_deref());
    let seller_mode = normalize_seller_mode(seller_mode.as_deref());
    let now = now_utc();
    let perf = crate::perf_log::PerfSpan::start(
        "analysis",
        format!("{item_key}/{variant_key}/{}", if source.is_live() { "live" } else { "cached" }),
    );
    // Everything the analysis needs from the network — the order book, and the snapshot built
    // from it — arrives from the analytics build. This used to fetch the same order book again
    // right after the build had returned it (a full extra round trip on every live analysis, and
    // one the build had already paid for). A cached build makes no request, so `sell_orders` is
    // empty there and `current_snapshot` is the last one captured, exactly as before.
    //
    // Also the connection and the 30-day closed rows, rather than a second handle and a third
    // read of the same rows.
    let AnalyticsBuild { response: analytics, connection, input } = build_item_analytics_with_context(
        app.clone(),
        item_key.clone(),
        slug.clone(),
        Some(variant_key.clone()),
        Some(seller_mode.clone()),
        Some("48h".to_string()),
        Some("1h".to_string()),
        source,
        // The Overview panels read the derived signals, never the plotted series. Asking for the
        // series here is what kept them showing `cached` until the graph had finished building.
        ChartDetail::SignalsOnly,
        force_statistics,
        now,
    )?;
    perf.mark("analytics-build");
    let item_details = load_item_detail_summary(&app, &item_key, &slug)?;
    let supply = load_supply_input(&app, &item_key, &slug, &item_details, now)?;
    build_item_analysis_from_build(connection, input, analytics, item_details, supply, perf)
}

/// The analysis from a finished analytics build plus the catalog facts: no request, no catalog
/// read. Loads the stored snapshots and hourly trades from `connection` and hands the calculation
/// to `warstonks-core`.
fn build_item_analysis_from_build(
    connection: Connection,
    mut input: ItemInput,
    analytics: ItemAnalyticsResponse,
    item_details: ItemDetailSummary,
    supply: SupplyInput,
    perf: crate::perf_log::PerfSpan,
) -> Result<ItemAnalysisResponse> {
    let now = input.now;
    input.recent_snapshots = recent_snapshots(
        &connection,
        &input.item_key,
        &input.variant_key,
        &input.seller_mode,
        RECENT_SNAPSHOT_COUNT as i64,
    )?;
    input.snapshot_history = load_snapshots_since(
        &connection,
        &input.item_key,
        &input.variant_key,
        &input.seller_mode,
        now - TimeDuration::days(TIME_OF_DAY_DAYS),
    )?;
    input.hourly_trades =
        crate::hourly_trade_history::load(&connection, &input.item_key, &input.variant_key, now)?;
    perf.mark("load-snapshots");
    input.item_details = Some(item_details);
    input.supply = supply;
    let analysis = item_analysis(&input, &analytics)?;
    perf.finish("total");
    Ok(analysis)
}

/// The slugs among `slugs` that are new items, by the same `build_market_age` rule as Market's
/// New item badge (one definition; the Opportunities board penalises these). Reads the catalog's
/// release date and the stored 90-day statistics: no WFM call. Best-effort per slug: an unknown
/// item or a failed read counts as not new. Statistics are read at the `base` variant, which is
/// every set and part; a ranked item still gets caught by its release date.
pub(crate) fn new_item_slugs(app: &tauri::AppHandle, slugs: &[String]) -> Result<HashSet<String>> {
    let observatory = open_market_observatory_database(app)?;
    let now = now_utc();
    let mut out = HashSet::new();
    for slug in slugs {
        let Ok(details) = load_item_detail_summary(app, "", slug) else {
            continue;
        };
        let Ok(days_90) = load_statistics_domain(&observatory, &details.item_key, "base", "90days")
        else {
            continue;
        };
        if build_market_age(&days_90.closed, details.release_date.as_deref(), now).is_new {
            out.insert(slug.clone());
        }
    }
    Ok(out)
}

fn load_cached_analytics(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
    domain_key: AnalyticsDomainKey,
    bucket_size_key: AnalyticsBucketSizeKey,
    source_snapshot_at: Option<&str>,
    source_stats_fetched_at: Option<&str>,
) -> Result<Option<ItemAnalyticsResponse>> {
    let cached_row = connection
        .query_row(
            "SELECT payload_json, source_snapshot_at, source_stats_fetched_at, cache_version
             FROM analytics_cache
             WHERE item_key = ?1
               AND variant_key = ?2
               AND seller_mode = ?3
               AND domain_key = ?4
               AND bucket_size_key = ?5",
            params![
                item_key,
                variant_key,
                seller_mode,
                domain_key.as_str(),
                bucket_size_key.as_str()
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?;

    let Some((payload_json, cached_snapshot_at, cached_stats_at, cache_version)) = cached_row
    else {
        return Ok(None);
    };

    if cached_snapshot_at.as_deref() != source_snapshot_at
        || cached_stats_at.as_deref() != source_stats_fetched_at
        || cache_version != ANALYTICS_CACHE_VERSION
    {
        return Ok(None);
    }

    let parsed = serde_json::from_str::<ItemAnalyticsResponse>(&payload_json)
        .context("failed to parse analytics cache payload")?;

    Ok(Some(parsed))
}

fn load_latest_trade_health_analytics(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
) -> Result<Option<ItemAnalyticsResponse>> {
    // Only trust a cache row computed by the current pricing version, for the matching
    // seller_mode — otherwise trade health would surface stale/old-formula zones.
    let payload_json = connection
        .query_row(
            "SELECT payload_json
             FROM analytics_cache
             WHERE item_key = ?1
               AND variant_key = ?2
               AND seller_mode = ?3
               AND domain_key = '48h'
               AND bucket_size_key = '1h'
               AND cache_version = ?4
             ORDER BY computed_at DESC
             LIMIT 1",
            params![item_key, variant_key, seller_mode, ANALYTICS_CACHE_VERSION],
            |row| row.get::<_, String>(0),
        )
        .optional()?;

    let Some(payload_json) = payload_json else {
        return Ok(None);
    };

    let parsed = serde_json::from_str::<ItemAnalyticsResponse>(&payload_json)
        .context("failed to parse trade health analytics cache payload")?;
    Ok(Some(parsed))
}

fn snapshot_age_minutes(snapshot_at: Option<&str>) -> Option<i64> {
    snapshot_at
        .and_then(parse_timestamp)
        .map(|timestamp| (now_utc() - timestamp).whole_minutes())
}

fn build_fallback_trade_health_context(recent_snapshots: &[MarketSnapshot]) -> Option<CachedTradeHealthContext> {
    let latest = recent_snapshots.last()?;
    let latest_floor = latest.lowest_sell?;
    let first_floor = recent_snapshots
        .first()
        .and_then(|entry| entry.lowest_sell)
        .unwrap_or(latest_floor);
    let change_pct = if first_floor > 0.0 {
        ((latest_floor - first_floor) / first_floor) * 100.0
    } else {
        0.0
    };
    let trend_direction = if change_pct >= 2.5 {
        "Rising"
    } else if change_pct <= -2.5 {
        "Falling"
    } else {
        "Flat"
    };
    let trend_summary = match trend_direction {
        "Rising" => "Recent tracked floors are drifting upward, which supports patient exits into strength.".to_string(),
        "Falling" => "Recent tracked floors are still slipping, so forcing a reprice into weakness is often premature.".to_string(),
        _ => "Recent tracked floors are broadly stable, so queue position matters more than directional momentum right now.".to_string(),
    };
    let liquidity_score = liquidity_score_percent(latest);
    let latest_age_minutes = snapshot_age_minutes(Some(&latest.captured_at)).unwrap_or(999);
    let is_degraded = recent_snapshots.len() < 4 || latest_age_minutes > 360;

    Some(CachedTradeHealthContext {
        trend_direction: trend_direction.to_string(),
        trend_summary,
        liquidity_score: Some(liquidity_score),
        liquidity_label: liquidity_label(liquidity_score),
        pressure_label: pressure_label(latest.pressure_ratio, latest.buy_order_count),
        exit_zone_low: None,
        exit_zone_high: None,
        // The snapshot-only fallback has no trade-volume history to estimate velocity from.
        daily_volume: None,
        current_hour_volume_factor: None,
        undercut_velocity: undercut_velocity_per_hour(recent_snapshots),
        // Snapshot-only fallback is inherently the low-confidence path.
        confidence_level: "low".to_string(),
        confidence_label: "Low confidence".to_string(),
        is_degraded,
    })
}

/// Fold several section confidence summaries into one graded health confidence. Levels are
/// "high" / "medium" / "low"; the result is the weakest input, dropped one notch further when
/// the underlying data is stale (older than 6h).
fn derive_trade_health_confidence(
    summaries: &[&MarketConfidenceSummary],
    latest_age_minutes: i64,
) -> (String, String) {
    let rank = |level: &str| match level.to_ascii_lowercase().as_str() {
        "high" => 2,
        "medium" => 1,
        _ => 0,
    };
    let mut worst = 2;
    for summary in summaries {
        worst = worst.min(rank(&summary.level));
    }
    if latest_age_minutes > 360 {
        worst = 0;
    }
    match worst {
        2 => ("high".to_string(), "High confidence".to_string()),
        1 => ("medium".to_string(), "Medium confidence".to_string()),
        _ => ("low".to_string(), "Low confidence".to_string()),
    }
}

pub(crate) fn load_cached_trade_health_context(
    connection: &Connection,
    item_key: &str,
    variant_key: &str,
    seller_mode: &str,
) -> Result<Option<CachedTradeHealthContext>> {
    if let Some(analytics) =
        load_latest_trade_health_analytics(connection, item_key, variant_key, seller_mode)?
    {
        let trend = build_trend_summary(&analytics.trend_quality_breakdown);
        let latest_snapshot = analytics.current_snapshot.as_ref();
        let liquidity_score = latest_snapshot.map(liquidity_score_percent);
        let latest_age_minutes = snapshot_age_minutes(
            analytics
                .source_snapshot_at
                .as_deref()
                .or(Some(analytics.computed_at.as_str())),
        )
        .unwrap_or(999);
        let is_degraded = latest_age_minutes > 360
            || analytics.entry_exit_zone_overview.confidence_summary.is_degraded
            || analytics.orderbook_pressure.confidence_summary.is_degraded
            || trend.confidence_summary.is_degraded;

        // Undercut velocity + time-of-day factor both need recent snapshot history.
        let recent = recent_snapshots(connection, item_key, variant_key, seller_mode, 24)?;
        let undercut_velocity = undercut_velocity_per_hour(&recent);
        let current_hour_volume_factor =
            build_time_of_day_liquidity(connection, item_key, variant_key, seller_mode, now_utc())
                .ok()
                .and_then(|summary| current_hour_volume_factor(&summary, now_utc()));
        // Graded confidence: take the weakest of the section confidences (a chain is only as
        // trustworthy as its shakiest link), then downgrade further if data is stale.
        let (confidence_level, confidence_label) = derive_trade_health_confidence(
            &[
                &analytics.entry_exit_zone_overview.confidence_summary,
                &analytics.orderbook_pressure.confidence_summary,
                &trend.confidence_summary,
            ],
            latest_age_minutes,
        );

        return Ok(Some(CachedTradeHealthContext {
            trend_direction: trend.direction,
            trend_summary: trend.summary,
            liquidity_score,
            liquidity_label: liquidity_score
                .map(liquidity_label)
                .unwrap_or_else(|| "Thin".to_string()),
            pressure_label: analytics.orderbook_pressure.pressure_label,
            exit_zone_low: analytics.entry_exit_zone_overview.exit_zone_low,
            exit_zone_high: analytics.entry_exit_zone_overview.exit_zone_high,
            daily_volume: estimate_daily_volume(&analytics.chart_points, now_utc()),
            current_hour_volume_factor,
            undercut_velocity,
            confidence_level,
            confidence_label,
            is_degraded,
        }));
    }

    let recent = recent_snapshots(connection, item_key, variant_key, seller_mode, 12)?;
    Ok(build_fallback_trade_health_context(&recent))
}

fn persist_analytics_cache(
    connection: &Connection,
    response: &ItemAnalyticsResponse,
    seller_mode: &str,
    domain_key: AnalyticsDomainKey,
    bucket_size_key: AnalyticsBucketSizeKey,
) -> Result<()> {
    connection.execute(
        "INSERT INTO analytics_cache (
           item_key,
           slug,
           variant_key,
           seller_mode,
           domain_key,
           bucket_size_key,
           cache_version,
           computed_at,
           payload_json,
           source_snapshot_at,
           source_stats_fetched_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(item_key, variant_key, seller_mode, domain_key, bucket_size_key) DO UPDATE SET
           slug = excluded.slug,
           seller_mode = excluded.seller_mode,
           cache_version = excluded.cache_version,
           computed_at = excluded.computed_at,
           payload_json = excluded.payload_json,
           source_snapshot_at = excluded.source_snapshot_at,
           source_stats_fetched_at = excluded.source_stats_fetched_at",
        params![
            response.item_key,
            response.slug,
            response.variant_key,
            seller_mode,
            domain_key.as_str(),
            bucket_size_key.as_str(),
            ANALYTICS_CACHE_VERSION,
            response.computed_at,
            serde_json::to_string(response).context("failed to serialize analytics payload")?,
            response.source_snapshot_at,
            response.source_stats_fetched_at
        ],
    )?;

    Ok(())
}

/// Where an analysis/analytics build is allowed to get its numbers.
///
/// Selecting an item used to cost THREE `RequestPriority::Instant` WFM calls
/// (`fetch_and_cache_statistics`, `capture_tracking_snapshot_with_orders_priority`,
/// `fetch_filtered_orders`) before a single panel could render — through a scheduler capped at
/// 3 req/sec. That is why the page felt like one long load: everything waited on the slowest.
///
/// `Cached` skips all three and reads only what SQLite already holds, so the UI can paint almost
/// immediately; `Live` is the original behaviour and upgrades the result once the network answers.
/// This is safe to do because every consumer already tolerates missing live data — `current_snapshot`
/// falls back to the cached snapshot and `sell_orders` defaults to empty.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AnalysisSource {
    Cached,
    Live,
}

impl AnalysisSource {
    fn is_live(self) -> bool {
        self == AnalysisSource::Live
    }
}

/// What `build_item_analysis_inner` would otherwise recompute from scratch.
///
/// The analysis builder runs the analytics builder and then needs two things it has already
/// produced: an open database handle, and the inputs it loaded (statistics, snapshot, order book).
/// It used to open a second connection and re-read those rows. Handing them over is the whole
/// point of this struct.
///
/// It also hands over the order book it fetched. The analysis builder used to download the same
/// `/orders/item/{slug}` a second time, straight after this one had returned it — a full extra
/// round trip (~0.6s) on the critical path of every live analysis. `live_sell_orders` is empty on
/// a cached build, which makes no request.
struct AnalyticsBuild {
    response: ItemAnalyticsResponse,
    connection: Connection,
    /// The inputs the analytics read; the analysis adds what only it needs.
    input: ItemInput,
}

fn build_item_analytics_inner(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    domain_key: Option<String>,
    bucket_size_key: Option<String>,
    source: AnalysisSource,
    force_statistics: bool,
) -> Result<ItemAnalyticsResponse> {
    Ok(build_item_analytics_with_context(
        app,
        item_key,
        slug,
        variant_key,
        seller_mode,
        domain_key,
        bucket_size_key,
        source,
        ChartDetail::Full,
        force_statistics,
        now_utc(),
    )?
    .response)
}

fn build_item_analytics_with_context(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    domain_key: Option<String>,
    bucket_size_key: Option<String>,
    source: AnalysisSource,
    chart_detail: ChartDetail,
    force_statistics: bool,
    now: OffsetDateTime,
) -> Result<AnalyticsBuild> {
    let analytics_domain_key = domain_key
        .as_deref()
        .map(AnalyticsDomainKey::try_from)
        .transpose()?
        .unwrap_or(AnalyticsDomainKey::FortyEightHours);
    let analytics_bucket_size_key = bucket_size_key
        .as_deref()
        .map(AnalyticsBucketSizeKey::try_from)
        .transpose()?
        .unwrap_or(AnalyticsBucketSizeKey::OneHour);
    let variant_key = normalize_variant_key(variant_key.as_deref());
    let seller_mode = normalize_seller_mode(seller_mode.as_deref());
    // Cumulative marks against one start, so each `stage=` line reads as "time since the command
    // began" — which is what tells you where the wall clock actually goes.
    let perf = crate::perf_log::PerfSpan::start(
        "analytics",
        format!("{item_key}/{variant_key}/{}", if source.is_live() { "live" } else { "cached" }),
    );
    let connection = open_market_observatory_database(&app)?;
    perf.mark("db-open");

    // `fetch_and_cache_statistics` caches every domain for this item+variant at once, so the
    // most recent fetch stamp for the pair is exactly the right freshness signal.
    let statistics_are_fresh = !force_statistics
        && latest_statistics_fetch_timestamp(&connection, &item_key, &variant_key)?
            .map(|fetched_at| {
                (now - fetched_at)
                    < TimeDuration::minutes(MARKET_STATS_FRESHNESS_MINUTES)
            })
            .unwrap_or(false);
    if statistics_are_fresh {
        perf.mark("statistics-fresh-skip");
    }

    // The statistics and order-book requests are independent, so the order book starts now and
    // runs alongside the statistics request instead of queueing behind it. Only the network fetch
    // moves to the thread; every SQLite write stays on this one, since the connection is not
    // shared. On a cold item this was two sequential round trips; it is now the slower of the two.
    let pending_orders = source.is_live().then(|| {
        let (slug, variant_key, seller_mode) =
            (slug.clone(), variant_key.clone(), seller_mode.clone());
        std::thread::spawn(move || {
            fetch_filtered_orders(&slug, &variant_key, &seller_mode, RequestPriority::Instant)
        })
    });

    if source.is_live() && !statistics_are_fresh {
        if let Err(error) = fetch_and_cache_statistics(
            &connection,
            &item_key,
            &slug,
            &variant_key,
            RequestPriority::Instant,
        ) {
            if !statistics_cache_is_usable(
                &connection,
                &item_key,
                &variant_key,
                AnalyticsDomainKey::FortyEightHours,
            )? {
                return Err(error);
            }
        }
    }

    let (live_sell_orders, snapshot) = if let Some(pending_orders) = pending_orders {
        let (_, sell_orders, _, snapshot) = pending_orders
            .join()
            .map_err(|_| anyhow!("the order book request thread panicked"))??;
        persist_tracking_snapshot(&connection, &item_key, &slug, &variant_key, &seller_mode, &snapshot)?;
        (sell_orders, snapshot)
    } else {
        // Cached build: whatever the last capture stored. No snapshot yet means this item has
        // never been looked at, so there is genuinely nothing to paint early — the caller falls
        // back to the live build and the UI stays in its loading state until that answers.
        let snapshot = latest_snapshot_for_item(&connection, &item_key, &variant_key, &seller_mode)?
            .ok_or_else(|| anyhow!("no cached market snapshot for item"))?;
        (Vec::new(), snapshot)
    };
    perf.mark("snapshot");
    build_item_analytics_from_snapshot(
        connection,
        item_key,
        slug,
        variant_key,
        seller_mode,
        analytics_domain_key,
        analytics_bucket_size_key,
        chart_detail,
        snapshot,
        live_sell_orders,
        now,
        perf,
    )
}

/// The analytics build from the moment the snapshot is in hand: everything after the network.
/// Loads the stored statistics, snapshots and history from `connection` into an `ItemInput` and
/// hands the calculation to `warstonks-core`; makes no request.
#[allow(clippy::too_many_arguments)]
fn build_item_analytics_from_snapshot(
    connection: Connection,
    item_key: String,
    slug: String,
    variant_key: String,
    seller_mode: String,
    analytics_domain_key: AnalyticsDomainKey,
    analytics_bucket_size_key: AnalyticsBucketSizeKey,
    chart_detail: ChartDetail,
    snapshot: MarketSnapshot,
    live_sell_orders: Vec<WfmDetailedOrder>,
    now: OffsetDateTime,
    perf: crate::perf_log::PerfSpan,
) -> Result<AnalyticsBuild> {
    let statistics = load_stored_statistics(&connection, &item_key, &variant_key)?;
    perf.mark("load-statistics");
    let (history, history_fetched_at) =
        load_chart_history(&connection, &item_key, &variant_key, analytics_domain_key, now);
    perf.mark("load-history");
    let mut input = ItemInput {
        now,
        item_key,
        slug,
        variant_key,
        seller_mode,
        statistics,
        history,
        history_fetched_at,
        snapshot,
        live_sell_orders,
        recent_snapshots: Vec::new(),
        snapshot_history: Vec::new(),
        hourly_trades: Vec::new(),
        item_details: None,
        supply: SupplyInput::default(),
    };

    // The cache check comes before the rest is loaded: a hit needs no snapshot history and no
    // chart assembly. The cache key is the snapshot and the statistics fetch stamps, both in hand.
    let latest_stats_fetched_at = analytics_stats_fetched_at(&input, analytics_domain_key);
    if let Some(cached) = load_cached_analytics(
        &connection,
        &input.item_key,
        &input.variant_key,
        &input.seller_mode,
        analytics_domain_key,
        analytics_bucket_size_key,
        Some(input.snapshot.captured_at.as_str()),
        latest_stats_fetched_at.as_deref(),
    )? {
        // Carries the connection and inputs, so the analysis builder does not reopen or reload.
        perf.finish("total-analytics-cache-hit");
        return Ok(AnalyticsBuild { response: cached, connection, input });
    }
    perf.mark("analytics-cache-miss");

    input.recent_snapshots = recent_snapshots(
        &connection,
        &input.item_key,
        &input.variant_key,
        &input.seller_mode,
        RECENT_SNAPSHOT_COUNT as i64,
    )?;
    if chart_detail == ChartDetail::Full {
        input.snapshot_history = load_snapshots_since(
            &connection,
            &input.item_key,
            &input.variant_key,
            &input.seller_mode,
            now - analytics_domain_key.lookback(),
        )?;
    }
    perf.mark("load-snapshots");
    let response =
        item_analytics(&input, analytics_domain_key, analytics_bucket_size_key, chart_detail)?;
    perf.mark("assemble");

    // Only a complete response may be cached. A `SignalsOnly` build has no chart points, and
    // caching it would serve an empty graph to the Charts tab.
    if chart_detail == ChartDetail::Full {
        persist_analytics_cache(
            &connection,
            &response,
            &input.seller_mode,
            analytics_domain_key,
            analytics_bucket_size_key,
        )?;
        perf.mark("persist-cache");
    }
    // Best-effort: errors here must never fail the analytics response.
    let _ = maybe_emit_recommendation_outcome(&connection, &response, &input.seller_mode);
    // The chart points are the bulk of what crosses the Tauri bridge as JSON, and no stage timer
    // can see serialization — so the size is recorded alongside the timings.
    crate::perf_log::log_payload_size(
        "analytics",
        &format!("{}/chartPoints", input.item_key),
        response.chart_points.len(),
    );
    perf.finish("total");
    Ok(AnalyticsBuild { response, connection, input })
}

// ─── Backtest / recommendation outcome tracking ───────────────────────────────

const OUTCOME_EMIT_INTERVAL_HOURS: i64 = 6;
const OUTCOME_ENTRY_WINDOW_HOURS: i64 = 48;
const OUTCOME_HOLDING_WINDOW_DAYS: i64 = 7;

/// Emit one outcome row per item per seller_mode per 6 hours if no open (ungraded)
/// row already exists for this item. Errors are suppressed — the caller must not fail.
///
/// Every recommendation the analytics engine produces is a buy/enter decision at a
/// confidence level ("Buy" / "Hold" / "Caution" / "Wait"); the engine has no "Sell"
/// action, so every recorded row is a buy_trade. Tracking the weaker actions too lets
/// the calibration answer "if I had entered despite a Wait signal, how did it go?".
fn maybe_emit_recommendation_outcome(
    connection: &Connection,
    response: &ItemAnalyticsResponse,
    seller_mode: &str,
) -> Result<()> {
    let snapshot = match response.current_snapshot.as_ref() {
        Some(s) => s,
        None => return Ok(()),
    };

    let zone = &response.entry_exit_zone_overview;
    // A gradeable buy thesis needs both an entry trigger (entry_zone_high) and an
    // exit target (exit_zone_low). Without both, the row could never be scored.
    let (Some(entry_zone_high), Some(exit_zone_low)) = (zone.entry_zone_high, zone.exit_zone_low)
    else {
        return Ok(());
    };

    let now = now_utc();
    let emit_cutoff = format_timestamp(now - TimeDuration::hours(OUTCOME_EMIT_INTERVAL_HOURS))?;

    // Guard 1: skip if we emitted a row for this item recently.
    let recent_exists: bool = connection.query_row(
        "SELECT COUNT(*) > 0 FROM recommendation_outcomes
         WHERE item_key = ?1 AND variant_key = ?2 AND seller_mode = ?3
           AND recommended_at > ?4
           AND rule_version = ?5",
        params![response.item_key, response.variant_key, seller_mode, emit_cutoff, ACTION_RULE_VERSION],
        |row| row.get(0),
    )?;
    if recent_exists {
        return Ok(());
    }

    // Guard 2: skip if there's an open (ungraded, entry not yet triggered) trade —
    // enforces non-overlapping trades so autocorrelated snapshots aren't double-counted.
    let open_trade_exists: bool = connection.query_row(
        "SELECT COUNT(*) > 0 FROM recommendation_outcomes
         WHERE item_key = ?1 AND variant_key = ?2 AND seller_mode = ?3
           AND outcome_graded_at IS NULL
           AND (entry_triggered IS NULL OR entry_triggered = 0)
           AND rule_version = ?4",
        params![response.item_key, response.variant_key, seller_mode, ACTION_RULE_VERSION],
        |row| row.get(0),
    )?;
    if open_trade_exists {
        return Ok(());
    }

    let action = response.action_card.suggested_action.as_str();
    let liquidity_score = liquidity_score_percent(snapshot);
    let recommended_at = format_timestamp(now)?;

    connection.execute(
        "INSERT INTO recommendation_outcomes (
           item_key, slug, variant_key, seller_mode, outcome_type,
           recommended_at,
           liquidity_score, liquidity_label,
           pressure_label, suggested_action, action_tone,
           entry_zone_low, entry_zone_high, exit_zone_low, exit_zone_high,
           floor_at_rec,
           entry_window_hours, holding_window_days,
           rule_version
         ) VALUES (
           ?1, ?2, ?3, ?4, 'buy_trade',
           ?5,
           ?6, ?7,
           ?8, ?9, ?10,
           ?11, ?12, ?13, ?14,
           ?15,
           ?16, ?17,
           ?18
         )",
        params![
            response.item_key,
            response.slug,
            response.variant_key,
            seller_mode,
            recommended_at,
            liquidity_score,
            liquidity_label(liquidity_score),
            response.action_card.pressure_label,
            action,
            response.action_card.tone,
            zone.entry_zone_low,
            entry_zone_high,
            exit_zone_low,
            zone.exit_zone_high,
            snapshot.lowest_sell,
            OUTCOME_ENTRY_WINDOW_HOURS,
            OUTCOME_HOLDING_WINDOW_DAYS,
            ACTION_RULE_VERSION,
        ],
    )?;
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacktestBucketStats {
    pub label: String,
    pub trade_count: i64,
    pub hit_rate: Option<f64>,
    pub median_return_pct: Option<f64>,
    pub median_days_held: Option<f64>,
    pub p25_return_pct: Option<f64>,
    pub p75_return_pct: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacktestSummary {
    pub total_graded: i64,
    pub total_pending: i64,
    pub total_open: i64,
    pub buy_trade_stats: Vec<BacktestBucketStats>,
    pub rolling_30d_hit_rate: Option<f64>,
    pub rolling_30d_trade_count: i64,
    pub generated_at: String,
}

fn grade_pending_outcomes_inner(connection: &Connection) -> Result<i64> {
    let now = now_utc();
    let window_cutoff =
        format_timestamp(now - TimeDuration::days(OUTCOME_HOLDING_WINDOW_DAYS))?;

    // Load outcomes that are past their holding window and have not been graded.
    let mut stmt = connection.prepare(
        "SELECT outcome_id, item_key, variant_key, seller_mode,
                recommended_at, entry_zone_high, exit_zone_low,
                entry_window_hours, holding_window_days
         FROM recommendation_outcomes
         WHERE outcome_graded_at IS NULL
           AND recommended_at <= ?1",
    )?;

    struct PendingOutcome {
        outcome_id: i64,
        item_key: String,
        variant_key: String,
        seller_mode: String,
        recommended_at: String,
        entry_zone_high: Option<f64>,
        exit_zone_low: Option<f64>,
        entry_window_hours: i64,
        holding_window_days: i64,
    }

    let pending: Vec<PendingOutcome> = stmt
        .query_map(params![window_cutoff], |row| {
            Ok(PendingOutcome {
                outcome_id: row.get(0)?,
                item_key: row.get(1)?,
                variant_key: row.get(2)?,
                seller_mode: row.get(3)?,
                recommended_at: row.get(4)?,
                entry_zone_high: row.get(5)?,
                exit_zone_low: row.get(6)?,
                entry_window_hours: row.get(7)?,
                holding_window_days: row.get(8)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();

    let graded_at = format_timestamp(now)?;
    let mut graded_count = 0i64;

    for outcome in pending {
        let Some(rec_time) = parse_timestamp(&outcome.recommended_at) else {
            continue;
        };
        let entry_deadline = rec_time + TimeDuration::hours(outcome.entry_window_hours);
        let holding_deadline_dt = rec_time + TimeDuration::days(outcome.holding_window_days);

        // Fetch the snapshots in the holding window. RFC3339 fractional seconds are
        // variable-length, so raw string comparison isn't reliably ordered near a boundary —
        // we widen the SQL bounds by a full day on each side (a guaranteed superset, since a
        // day of margin dwarfs any sub-second ambiguity) and then apply the exact
        // chronological bounds on the parsed timestamps below.
        let coarse_lower = format_timestamp(rec_time - TimeDuration::days(1))?;
        let coarse_upper = format_timestamp(holding_deadline_dt + TimeDuration::days(1))?;
        let mut snap_stmt = connection.prepare(
            "SELECT captured_at, lowest_sell
             FROM orderbook_snapshots
             WHERE item_key = ?1 AND variant_key = ?2 AND seller_mode = ?3
               AND captured_at >= ?4 AND captured_at <= ?5
             ORDER BY captured_at ASC",
        )?;
        let snapshots: Vec<(OffsetDateTime, Option<f64>)> = snap_stmt
            .query_map(
                params![
                    &outcome.item_key,
                    outcome.variant_key,
                    outcome.seller_mode,
                    coarse_lower,
                    coarse_upper
                ],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<f64>>(1)?)),
            )?
            .filter_map(|r| r.ok())
            .filter_map(|(ts, floor)| parse_timestamp(&ts).map(|dt| (dt, floor)))
            // The SQL bounds above are only a coarse superset; enforce the exact holding
            // window on the parsed datetimes.
            .filter(|(dt, _)| *dt >= rec_time && *dt <= holding_deadline_dt)
            .collect();

        // No usable snapshots in a fully-elapsed window (item untracked or snapshots
        // pruned). Mark it graded-as-abandoned so it stops blocking new emissions and
        // doesn't accumulate as permanent pending state. realized_return stays NULL so
        // it never pollutes the calibration buckets.
        if snapshots.is_empty() {
            connection.execute(
                "UPDATE recommendation_outcomes SET
                   entry_triggered = 0, exit_triggered = 0, outcome_graded_at = ?1
                 WHERE outcome_id = ?2",
                params![graded_at, outcome.outcome_id],
            )?;
            graded_count += 1;
            continue;
        }

        let entry_hit = snapshots.iter().find(|(ts, floor)| {
            *ts <= entry_deadline
                && floor
                    .zip(outcome.entry_zone_high)
                    .map(|(f, z)| f <= z)
                    .unwrap_or(false)
        });
        let (entry_triggered, entry_price, entry_time): (i64, Option<f64>, Option<OffsetDateTime>) =
            match entry_hit {
                Some((ts, floor)) => (1, *floor, Some(*ts)),
                None => (0, None, None),
            };

        let last_floor = snapshots.last().and_then(|(_, f)| *f);
        let (exit_triggered, exit_price, exit_time): (i64, Option<f64>, Option<OffsetDateTime>) =
            if entry_triggered == 1 && entry_price.is_some() {
                let entry_ts = entry_time.unwrap_or(rec_time);
                match snapshots.iter().find(|(ts, floor)| {
                    *ts >= entry_ts
                        && floor
                            .zip(outcome.exit_zone_low)
                            .map(|(f, z)| f >= z)
                            .unwrap_or(false)
                }) {
                    Some((ts, floor)) => (1, *floor, Some(*ts)),
                    None => (0, None, None),
                }
            } else {
                (0, None, None)
            };

        // Mark to market at the last observed floor when no exit fired (only relevant
        // for entered trades — capital that got stuck still counts against the score).
        let mark_to_market = if entry_triggered == 1 { last_floor } else { None };
        let effective_exit = exit_price.or(mark_to_market);
        let realized_return = entry_price.zip(effective_exit).and_then(|(entry, exit)| {
            if entry > 0.0 {
                Some((exit - entry) / entry)
            } else {
                None
            }
        });

        let days_held = entry_time.map(|start| {
            let end = exit_time.unwrap_or(holding_deadline_dt);
            (end - start).whole_seconds().max(0) as f64 / 86400.0
        });

        let return_per_day = realized_return.zip(days_held).and_then(|(ret, days)| {
            if days > 0.0 { Some(ret / days) } else { None }
        });

        let entry_triggered_at = entry_time.map(format_timestamp).transpose()?;
        let exit_triggered_at = exit_time.map(format_timestamp).transpose()?;

        connection.execute(
            "UPDATE recommendation_outcomes SET
               entry_triggered = ?1, entry_price = ?2, entry_triggered_at = ?3,
               exit_triggered = ?4, exit_price = ?5, exit_triggered_at = ?6,
               mark_to_market_price = ?7,
               realized_return = ?8, return_per_day = ?9, days_held = ?10,
               outcome_graded_at = ?11
             WHERE outcome_id = ?12",
            params![
                entry_triggered,
                entry_price,
                entry_triggered_at,
                exit_triggered,
                exit_price,
                exit_triggered_at,
                mark_to_market,
                realized_return,
                return_per_day,
                days_held,
                graded_at,
                outcome.outcome_id,
            ],
        )?;
        graded_count += 1;
    }

    Ok(graded_count)
}

fn percentile_from_sorted(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let idx = ((p / 100.0) * (sorted.len() - 1) as f64).round() as usize;
    Some(sorted[idx.min(sorted.len() - 1)])
}

fn build_bucket_stats(label: &str, returns: &mut Vec<f64>, hit_count: i64) -> BacktestBucketStats {
    returns.sort_by(|a, b| a.total_cmp(b));
    let trade_count = returns.len() as i64;
    let hit_rate = if trade_count > 0 {
        Some(hit_count as f64 / trade_count as f64)
    } else {
        None
    };
    BacktestBucketStats {
        label: label.to_string(),
        trade_count,
        hit_rate,
        median_return_pct: percentile_from_sorted(returns, 50.0).map(|r| r * 100.0),
        median_days_held: None, // filled separately when needed
        p25_return_pct: percentile_from_sorted(returns, 25.0).map(|r| r * 100.0),
        p75_return_pct: percentile_from_sorted(returns, 75.0).map(|r| r * 100.0),
    }
}

fn build_backtest_summary_inner(connection: &Connection) -> Result<BacktestSummary> {
    let now = now_utc();
    let generated_at = format_timestamp(now)?;

    let total_graded: i64 = connection.query_row(
        "SELECT COUNT(*) FROM recommendation_outcomes
         WHERE outcome_graded_at IS NOT NULL AND rule_version = ?1",
        params![ACTION_RULE_VERSION],
        |row| row.get(0),
    )?;
    let total_pending: i64 = connection.query_row(
        "SELECT COUNT(*) FROM recommendation_outcomes
         WHERE outcome_graded_at IS NULL AND rule_version = ?1",
        params![ACTION_RULE_VERSION],
        |row| row.get(0),
    )?;
    let total_open: i64 = connection.query_row(
        "SELECT COUNT(*) FROM recommendation_outcomes
         WHERE outcome_graded_at IS NULL AND (entry_triggered IS NULL OR entry_triggered = 0)
           AND rule_version = ?1",
        params![ACTION_RULE_VERSION],
        |row| row.get(0),
    )?;

    // Rolling 30d hit rate over entered buy trades (fraction that reached exit).
    // Filter to entry_triggered = 1 so trades that never opened — and abandoned rows
    // with no snapshot data — don't drag the denominator down.
    let rolling_cutoff = format_timestamp(now - TimeDuration::days(30))?;
    let (rolling_hit_count, rolling_total): (i64, i64) = connection.query_row(
        "SELECT
           SUM(CASE WHEN exit_triggered = 1 THEN 1 ELSE 0 END),
           COUNT(*)
         FROM recommendation_outcomes
         WHERE outcome_type = 'buy_trade'
           AND outcome_graded_at IS NOT NULL
           AND entry_triggered = 1
           AND recommended_at >= ?1
           AND rule_version = ?2",
        params![rolling_cutoff, ACTION_RULE_VERSION],
        |row| Ok((row.get::<_, i64>(0).unwrap_or(0), row.get::<_, i64>(1).unwrap_or(0))),
    )?;
    let rolling_30d_hit_rate = if rolling_total > 0 {
        Some(rolling_hit_count as f64 / rolling_total as f64)
    } else {
        None
    };

    // Per-action-label bucket stats for buy trades
    let mut stmt = connection.prepare(
        "SELECT suggested_action, realized_return, exit_triggered
         FROM recommendation_outcomes
         WHERE outcome_type = 'buy_trade' AND outcome_graded_at IS NOT NULL
           AND entry_triggered = 1 AND realized_return IS NOT NULL
           AND rule_version = ?1",
    )?;

    struct GradedRow {
        action: String,
        realized_return: f64,
        exit_triggered: i64,
    }
    let graded_rows: Vec<GradedRow> = stmt
        .query_map(params![ACTION_RULE_VERSION], |row| {
            Ok(GradedRow {
                action: row.get(0)?,
                realized_return: row.get(1)?,
                exit_triggered: row.get::<_, i64>(2).unwrap_or(0),
            })
        })?
        .filter_map(|r| r.ok())
        .collect();

    let actions = ["Buy", "Hold", "Caution", "Wait"];
    let mut buy_trade_stats: Vec<BacktestBucketStats> = actions
        .iter()
        .map(|label| {
            let mut returns: Vec<f64> = graded_rows
                .iter()
                .filter(|r| r.action == *label)
                .map(|r| r.realized_return)
                .collect();
            let hits = graded_rows
                .iter()
                .filter(|r| r.action == *label && r.exit_triggered == 1)
                .count() as i64;
            build_bucket_stats(label, &mut returns, hits)
        })
        .collect();

    // Fill in median_days_held per bucket
    let mut days_stmt = connection.prepare(
        "SELECT suggested_action, days_held
         FROM recommendation_outcomes
         WHERE outcome_type = 'buy_trade' AND outcome_graded_at IS NOT NULL
           AND entry_triggered = 1 AND days_held IS NOT NULL
           AND rule_version = ?1
         ORDER BY days_held ASC",
    )?;
    let days_rows: Vec<(String, f64)> = days_stmt
        .query_map(params![ACTION_RULE_VERSION], |row| Ok((row.get(0)?, row.get(1)?)))?
        .filter_map(|r| r.ok())
        .collect();

    for stat in &mut buy_trade_stats {
        let mut days: Vec<f64> = days_rows
            .iter()
            .filter(|(a, _)| a == &stat.label)
            .map(|(_, d)| *d)
            .collect();
        days.sort_by(|a, b| a.total_cmp(b));
        stat.median_days_held = percentile_from_sorted(&days, 50.0);
    }

    Ok(BacktestSummary {
        total_graded,
        total_pending,
        total_open,
        buy_trade_stats,
        rolling_30d_hit_rate,
        rolling_30d_trade_count: rolling_total,
        generated_at,
    })
}

#[tauri::command]
pub async fn grade_recommendation_outcomes(
    app: tauri::AppHandle,
) -> Result<i64, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app)
            .map_err(|e| e.to_string())?;
        grade_pending_outcomes_inner(&connection).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_backtest_summary(
    app: tauri::AppHandle,
) -> Result<BacktestSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app)
            .map_err(|e| e.to_string())?;
        // Grade any newly-eligible outcomes first so the summary is current.
        let _ = grade_pending_outcomes_inner(&connection);
        build_backtest_summary_inner(&connection).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_item_variants_for_market(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
) -> Result<Vec<MarketVariant>, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || resolve_variants_from_catalog(&app_for_work, &item_key, &slug))
        .await
        .map_err(|error| {
            let error = anyhow!("failed to join market variant worker: {error}");
            log_market_error_and_build_message(
                &app,
                "market-analysis",
                "load-market-variants-join",
                "Failed to join the market variant load worker.",
                "Couldn’t load market variants right now. Please try again.",
                &error,
            )
        })?
        .map_err(|error| {
            log_market_error_and_build_message(
                &app,
                "market-analysis",
                "load-market-variants",
                "Failed to resolve market variants for the selected item.",
                "Couldn’t load market variants right now. Please try again.",
                &error,
            )
        })
}

#[tauri::command]
pub async fn get_wfm_item_orders(
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    request_priority: Option<String>,
    request_source: Option<String>,
) -> Result<WfmItemOrdersResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let variant_key = normalize_variant_key(variant_key.as_deref());
        let seller_mode = normalize_seller_mode(seller_mode.as_deref());
        let request_priority =
            RequestPriority::from_wire(request_priority.as_deref(), RequestPriority::Instant);
        let request_label = match request_source
            .as_deref()
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("watchlist") => "request WFM watchlist orders",
            Some("quick-view") => "request WFM quick view orders",
            Some("trades") => "request WFM trade orders",
            _ => "request WFM orders",
        };
        let (api_version, sell_orders, buy_orders, snapshot) = fetch_filtered_orders_labeled(
            &slug,
            &variant_key,
            &seller_mode,
            request_priority,
            request_label,
        )?;
        Ok::<_, anyhow::Error>(WfmItemOrdersResponse {
            api_version,
            slug,
            variant_key,
            sell_orders: sell_orders.into_iter().take(50).collect(),
            buy_orders: buy_orders.into_iter().take(50).collect(),
            snapshot,
        })
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn ensure_market_tracking(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    source: MarketTrackingSource,
) -> Result<MarketSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let variant_key = normalize_variant_key(variant_key.as_deref());
        let seller_mode = normalize_seller_mode(seller_mode.as_deref());
        let variant_label = derive_variant_label(&variant_key);
        let connection = open_market_observatory_database(&app)?;
        let mut sources = get_existing_sources(&connection, &item_key, &slug, &variant_key)?;
        sources.insert(source);
        update_tracking_row(
            &connection,
            &item_key,
            &slug,
            &variant_key,
            &seller_mode,
            &variant_label,
            &sources,
            true,
            None,
        )?;
        let snapshot = capture_tracking_snapshot_with_priority(
            &connection,
            &item_key,
            &slug,
            &variant_key,
            &seller_mode,
            RequestPriority::Instant,
        )?;
        Ok::<_, anyhow::Error>(snapshot)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn stop_market_tracking(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    source: MarketTrackingSource,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let variant_key = normalize_variant_key(variant_key.as_deref());
        let variant_label = derive_variant_label(&variant_key);
        let connection = open_market_observatory_database(&app)?;
        let seller_mode = get_tracking_seller_mode(&connection, &item_key, &slug, &variant_key)?;
        let mut sources = get_existing_sources(&connection, &item_key, &slug, &variant_key)?;
        if sources.is_empty() {
            return Ok::<_, anyhow::Error>(());
        }
        sources.remove(&source);
        if !sources.is_empty()
            || latest_snapshot_for_item(&connection, &item_key, &variant_key, &seller_mode)?.is_some()
        {
            let _ =
                capture_tracking_snapshot(&connection, &item_key, &slug, &variant_key, &seller_mode);
        }
        update_tracking_row(
            &connection,
            &item_key,
            &slug,
            &variant_key,
            &seller_mode,
            &variant_label,
            &sources,
            false,
            latest_snapshot_for_item(&connection, &item_key, &variant_key, &seller_mode)?
                .as_ref()
                .map(|entry| entry.captured_at.as_str()),
        )?;
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn refresh_market_tracking(
    app: tauri::AppHandle,
    seller_mode: Option<String>,
) -> Result<TrackingRefreshSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app)?;
        let seller_mode = normalize_seller_mode(seller_mode.as_deref());
        connection.execute(
            "UPDATE tracked_items
             SET seller_mode = ?1
             WHERE is_active = 1
               AND seller_mode <> ?1",
            params![seller_mode],
        )?;
        let mut statement = connection.prepare(
            "SELECT item_key, slug, variant_key, seller_mode
             FROM tracked_items
             WHERE is_active = 1
               AND next_snapshot_at IS NOT NULL
               AND next_snapshot_at <= ?1
             ORDER BY next_snapshot_at ASC
             LIMIT 8",
        )?;
        let now = format_timestamp(now_utc())?;
        let rows = statement.query_map(params![now], |row| {
            let stored_seller_mode = row.get::<_, String>(3)?;
            Ok(TrackingTarget {
                item_key: row.get(0)?,
                slug: row.get(1)?,
                variant_key: row.get(2)?,
                seller_mode: normalize_seller_mode(Some(stored_seller_mode.as_str())),
            })
        })?;
        let targets = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        let due_items = targets.len();
        let mut refreshed_items = 0;

        for target in targets {
            if capture_tracking_snapshot(
                &connection,
                &target.item_key,
                &target.slug,
                &target.variant_key,
                &target.seller_mode,
            )
            .is_ok()
            {
                refreshed_items += 1;
            }
        }

        // Grade outcomes whose holding window has elapsed. Best-effort: errors
        // here must not block the snapshot refresh result.
        let _ = grade_pending_outcomes_inner(&connection);

        Ok::<_, anyhow::Error>(TrackingRefreshSummary {
            refreshed_items,
            due_items,
        })
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Analytics from **SQLite only** — no WFM calls, so it answers in milliseconds.
///
/// The mirror of `get_item_analysis_cached`, and the reason the Charts tab was slow: analysis had
/// a cached wave to paint from while the network answered, and analytics had none. Every open of
/// the tab and every range or bucket change therefore waited on two sequential rate-limited
/// requests with nothing on screen.
///
/// A cache miss **rejects**, exactly as the analysis version does — normal for an item never
/// opened, and deliberately not routed through `log_market_error_and_build_message` or the error
/// log fills with non-events.
#[tauri::command]
pub async fn get_item_analytics_cached(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    domain_key: Option<String>,
    bucket_size_key: Option<String>,
) -> Result<ItemAnalyticsResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        build_item_analytics_inner(
            app,
            item_key,
            slug,
            variant_key,
            seller_mode,
            domain_key,
            bucket_size_key,
            AnalysisSource::Cached,
            // A cached build makes no requests, so there is nothing to force.
            false,
        )
    })
    .await
    .map_err(|error| format!("failed to join market analytics worker: {error}"))?
    .map_err(|error| error.to_string())
}

/// `force` is set by the Refresh button. It bypasses the statistics freshness window so an
/// explicit refresh always goes to WFM — otherwise pressing Refresh twice inside the window would
/// be a no-op, which is exactly the moment a user wants it to mean something.
#[tauri::command]
pub async fn get_item_analytics(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    domain_key: Option<String>,
    bucket_size_key: Option<String>,
    force: Option<bool>,
) -> Result<ItemAnalyticsResponse, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        build_item_analytics_inner(
            app_for_work,
            item_key,
            slug,
            variant_key,
            seller_mode,
            domain_key,
            bucket_size_key,
            AnalysisSource::Live,
            force.unwrap_or(false),
        )
    })
    .await
    .map_err(|error| {
        let error = anyhow!("failed to join market analytics worker: {error}");
        log_market_error_and_build_message(
            &app,
            "market-analytics",
            "load-market-analytics-join",
            "Failed to join the market analytics worker.",
            "Couldn’t load market analytics right now. Please try again.",
            &error,
        )
    })?
    .map_err(|error| {
        log_market_error_and_build_message(
            &app,
            "market-analytics",
            "load-market-analytics",
            "Failed to build market analytics for the selected item.",
            "Couldn’t load market analytics right now. Please try again.",
            &error,
        )
    })
}

#[tauri::command]
pub async fn get_item_detail_summary(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
) -> Result<ItemDetailSummary, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || load_item_detail_summary(&app_for_work, &item_key, &slug))
        .await
        .map_err(|error| {
            let error = anyhow!("failed to join item detail worker: {error}");
            log_market_error_and_build_message(
                &app,
                "market-analysis",
                "load-item-details-join",
                "Failed to join the item detail summary worker.",
                "Couldn’t load item details right now.",
                &error,
            )
        })?
        .map_err(|error| {
            log_market_error_and_build_message(
                &app,
                "market-analysis",
                "load-item-details",
                "Failed to load item detail summary for the selected item.",
                "Couldn’t load item details right now.",
                &error,
            )
        })
}

/// `force` bypasses the statistics freshness window; see `get_item_analytics`.
#[tauri::command]
pub async fn get_item_analysis(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
    force: Option<bool>,
) -> Result<ItemAnalysisResponse, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        build_item_analysis_inner(
            app_for_work,
            item_key,
            slug,
            variant_key,
            seller_mode,
            AnalysisSource::Live,
            force.unwrap_or(false),
        )
    })
    .await
    .map_err(|error| {
        let error = anyhow!("failed to join market analysis worker: {error}");
        log_market_error_and_build_message(
            &app,
            "market-analysis",
            "load-market-analysis-join",
            "Failed to join the market analysis worker.",
            "Couldn’t build the market analysis right now. Please try again.",
            &error,
        )
    })?
    .map_err(|error| {
        log_market_error_and_build_message(
            &app,
            "market-analysis",
            "load-market-analysis",
            "Failed to build market analysis for the selected item.",
            "Couldn’t build the market analysis right now. Please try again.",
            &error,
        )
    })
    // On success, capture the recommended prices for the underpriced-listings radar.
    .inspect(|analysis| update_recommended_prices_from_analysis(&app, analysis))
}

/// The fast half of the Market page: everything SQLite already knows, with no WFM calls at all.
///
/// Returns the same `ItemAnalysisResponse` as `get_item_analysis`, so the frontend binds one shape
/// and simply replaces it when the live build answers. Errors when the item has never been
/// captured before — there is no cached snapshot to build from — which the caller treats as
/// "stay in the loading state until live arrives" rather than as a failure worth surfacing.
#[tauri::command]
pub async fn get_item_analysis_cached(
    app: tauri::AppHandle,
    item_key: String,
    slug: String,
    variant_key: Option<String>,
    seller_mode: Option<String>,
) -> Result<ItemAnalysisResponse, String> {
    tauri::async_runtime::spawn_blocking(move || {
        build_item_analysis_inner(
            app,
            item_key,
            slug,
            variant_key,
            seller_mode,
            AnalysisSource::Cached,
            // A cached build makes no requests, so there is nothing to force.
            false,
        )
    })
    .await
    .map_err(|error| format!("failed to join cached market analysis worker: {error}"))?
    // Deliberately NOT routed through `log_market_error_and_build_message`: a cache miss is the
    // normal state for an item you have never opened, and logging it as a market error would fill
    // the error log with non-events.
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_arbitrage_scanner(
    app: tauri::AppHandle,
) -> Result<ArbitrageScannerResponse, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        build_arbitrage_scanner_inner(app_for_work, |_| {}).map(|outcome| outcome.response)
    })
    .await
    .map_err(|error| {
        let error = anyhow!("failed to join scanner snapshot worker: {error}");
        log_scanner_error_and_build_message(
            &app,
            "load-snapshot-join",
            "Failed to join the scanner snapshot worker.",
            "Couldn’t load the latest scanner snapshot right now. Please try again.",
            &error,
        )
    })?
    .map_err(|error| {
        log_scanner_error_and_build_message(
            &app,
            "load-snapshot",
            "Failed to build the latest scanner snapshot.",
            "Couldn’t load the latest scanner snapshot right now. Please try again.",
            &error,
        )
    })
}

#[tauri::command]
pub async fn get_arbitrage_scanner_state(
    app: tauri::AppHandle,
) -> Result<ArbitrageScannerState, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app_for_work)?;
        load_arbitrage_scanner_state(&connection)
    })
    .await
    .map_err(|error| {
        let error = anyhow!("failed to join scanner state worker: {error}");
        log_scanner_error_and_build_message(
            &app,
            "load-state-join",
            "Failed to join the scanner state worker.",
            "Couldn’t load scanner data right now. Please try again.",
            &error,
        )
    })?
    .map_err(|error| {
        log_scanner_error_and_build_message(
            &app,
            "load-state",
            "Failed to load the current scanner state.",
            "Couldn’t load scanner data right now. Please try again.",
            &error,
        )
    })
}

#[tauri::command]
pub async fn get_set_completion_owned_items(
    app: tauri::AppHandle,
) -> Result<Vec<SetCompletionOwnedItem>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app)?;
        load_set_completion_owned_items(&connection)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn set_set_completion_owned_item_quantity(
    app: tauri::AppHandle,
    item_key: Option<String>,
    slug: String,
    name: String,
    image_path: Option<String>,
    quantity: i64,
) -> Result<Vec<SetCompletionOwnedItem>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app)?;
        let result = upsert_set_completion_owned_item(
            &connection,
            item_key,
            &slug,
            &name,
            image_path.as_deref(),
            quantity,
        )?;
        crate::opportunities::signal_stale(&app); // Owned parts changed → board is stale.
        Ok::<_, anyhow::Error>(result)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// The `last_inventory_sync` stamp of the snapshot we last wrote to `owned_set_components`.
///
/// AlecaFrame only writes at session boundaries, so the overwhelming majority of background
/// passes see the same snapshot they saw a minute ago. Remembering the stamp keeps those
/// passes from rewriting identical rows and needlessly invalidating the opportunity board.
static LAST_SYNCED_INVENTORY_STAMP: OnceLock<Mutex<Option<i64>>> = OnceLock::new();

fn last_synced_inventory_stamp() -> &'static Mutex<Option<i64>> {
    LAST_SYNCED_INVENTORY_STAMP.get_or_init(|| Mutex::new(None))
}

/// Rebuilds owned set components from AlecaFrame, skipping the write when nothing has changed.
///
/// This runs on the background cadence rather than only when the Set Completion planner is
/// opened. The planner and the opportunity board both read `owned_set_components`, and the
/// board recomputes on a timer whether or not anyone is looking at the planner — so gating the
/// refresh on a tab being open meant the board could run indefinitely against a stale manual
/// import. Being the same snapshot-replace as the tab path, running it more often is safe.
///
/// `None` means AlecaFrame is off or unavailable — distinct from `Some(false)`, which means
/// it is on and its snapshot simply hasn't advanced. Callers must not confuse the two: the
/// first has to leave the manual baseline alone, the second can read what is already stored.
pub(crate) fn sync_owned_items_from_alecaframe_if_changed(
    app: &tauri::AppHandle,
) -> Result<Option<bool>> {
    let Some(inventory) = crate::alecaframe::load_inventory_for_internal_use(app)? else {
        return Ok(None);
    };

    // `None` means AlecaFrame gave us no stamp; treat that as "always sync" rather than
    // caching against an unknown, so a missing stamp degrades to the old behaviour.
    if let Some(stamp) = inventory.last_inventory_sync {
        let last = last_synced_inventory_stamp()
            .lock()
            .map_err(|_| anyhow!("owned-items sync stamp lock was poisoned"))?;
        if *last == Some(stamp) {
            return Ok(Some(false));
        }
    }

    let rows = owned_set_component_rows_from_inventory(&inventory);
    if rows.is_empty() {
        return Ok(Some(false));
    }

    let as_of = inventory
        .last_inventory_sync
        .and_then(|seconds| OffsetDateTime::from_unix_timestamp(seconds).ok());

    let mut connection = open_market_observatory_database(app)?;
    replace_set_completion_owned_items(&mut connection, &rows, as_of)?;
    drop(connection);

    // The snapshot is authoritative only up to its own stamp. Trades detected after it are
    // still pending and have to be layered back on — see §5.1.
    crate::trades::rebuild_owned_set_components_from_trade_log(app)?;

    // Recorded only once the write has actually landed. Marking it up front would make a
    // failed write permanent — the next pass would see a matching stamp and skip forever.
    if let Some(stamp) = inventory.last_inventory_sync {
        if let Ok(mut last) = last_synced_inventory_stamp().lock() {
            *last = Some(stamp);
        }
    }

    crate::opportunities::signal_stale(app);
    Ok(Some(true))
}

/// Prime parts only. Mods, arcanes and relics are tradable but are not set components, and
/// adding them here would corrupt set-completion maths.
///
/// **Aggregates by slug**, which is not optional. AlecaFrame's inventory is a list of stacks,
/// not of items: the same slug legitimately appears more than once — the same part held in two
/// buckets, or two `uniqueName`s that resolve to one Warframe.Market entry. Passing those
/// through raw made `replace_set_completion_owned_items` reject the whole batch with
/// "duplicate screenshot import row", and every caller swallowed the error, so the planner
/// silently kept serving the old manual import. Zero and negative counts are dropped for the
/// same reason: that function rejects them outright, failing the entire sync over one bad row.
fn owned_set_component_rows_from_inventory(
    inventory: &crate::alecaframe::AlecaframeInventory,
) -> Vec<SetCompletionScreenshotImportRow> {
    let mut by_slug: BTreeMap<String, SetCompletionScreenshotImportRow> = BTreeMap::new();

    for item in &inventory.items {
        if item.category != crate::alecaframe::ItemCategory::Blueprint {
            continue;
        }
        let slug = item.slug.trim();
        if slug.is_empty() || item.name.trim().is_empty() || item.count <= 0 {
            continue;
        }

        by_slug
            .entry(slug.to_string())
            .and_modify(|row| row.quantity = row.quantity.saturating_add(item.count))
            .or_insert_with(|| SetCompletionScreenshotImportRow {
                item_key: Some(item.item_key.clone()),
                slug: slug.to_string(),
                name: item.name.clone(),
                image_path: None,
                quantity: item.count,
            });
    }

    by_slug.into_values().collect()
}

/// A hash of what the set planner shows from this PC: owned parts and quantities, and which
/// arbitrage scan is saved. The planner reloads only when it changes.
fn set_planner_stamp(connection: &Connection) -> Result<String> {
    let owned: String = connection.query_row(
        "SELECT COALESCE(group_concat(component_slug || ':' || quantity, ','), '')
         FROM (SELECT component_slug, quantity FROM owned_set_components ORDER BY component_slug)",
        [],
        |row| row.get(0),
    )?;
    let scan: Option<String> = connection
        .query_row(
            "SELECT computed_at FROM scanner_cache WHERE scanner_key = ?1",
            params![ARBITRAGE_SCANNER_KEY],
            |row| row.get(0),
        )
        .optional()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&(owned, scan), &mut hasher);
    Ok(format!("{:016x}", std::hash::Hasher::finish(&hasher)))
}

#[tauri::command]
pub async fn get_set_planner_stamp(app: tauri::AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_planner_stamp(&open_market_observatory_database(&app)?)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// Rebuilds owned set components from AlecaFrame's inventory.
///
/// Reuses the screenshot-import path deliberately: that is already the "replace the owned
/// baseline wholesale" operation, and AlecaFrame is the same kind of source — a full snapshot,
/// never a delta. Going through it means set completion, the planner and Opportunities all
/// pick the data up without changes.
///
/// Only prime parts are written. Mods, arcanes and relics are tradable but are not set
/// components, and adding them here would corrupt set-completion maths.
#[tauri::command]
pub async fn sync_owned_items_from_alecaframe(
    app: tauri::AppHandle,
) -> Result<Option<Vec<SetCompletionOwnedItem>>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        // Delegates so the tab-open refresh and the background pass cannot drift apart. A
        // `None` result means AlecaFrame is off or unavailable, and the caller must then leave
        // the manual baseline exactly as the user entered it.
        let Some(_wrote) = sync_owned_items_from_alecaframe_if_changed(&app)? else {
            return Ok::<_, anyhow::Error>(None);
        };

        let connection = open_market_observatory_database(&app)?;
        load_set_completion_owned_items(&connection).map(Some)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn apply_set_completion_screenshot_import_rows(
    app: tauri::AppHandle,
    rows: Vec<SetCompletionScreenshotImportRow>,
) -> Result<Vec<SetCompletionOwnedItem>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut connection = open_market_observatory_database(&app)?;
        // A screenshot describes the inventory as of right now, so `None` (= now) is correct.
        let result = replace_set_completion_owned_items(&mut connection, &rows, None)?;
        crate::opportunities::signal_stale(&app); // Owned parts changed → board is stale.
        Ok::<_, anyhow::Error>(result)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[derive(Debug, Clone)]
struct OwnedRelicCacheRow {
    tier: String,
    code: String,
    counts: OwnedRelicRefinementCounts,
}

fn fetch_owned_relic_inventory_rows(app: &tauri::AppHandle) -> Result<Vec<OwnedRelicCacheRow>> {
    // Sourced from AlecaFrame's local app data rather than its API: same numbers, no network
    // request, and it carries every refinement rather than the API's narrower view.
    // With detected trades applied: relics bought or sold this session count straight away.
    let inventory = crate::alecaframe::load_live_inventory(app)?.ok_or_else(|| {
        anyhow!("No AlecaFrame inventory to read yet. Check that app data is on in Settings and open Warframe.")
    })?;

    let mut aggregates = BTreeMap::<(String, String), OwnedRelicRefinementCounts>::new();
    for (tier, code, refinement, count) in crate::alecaframe::owned_relic_counts(&inventory) {
        // The cache counts are u32; a negative or absurd count would be corrupt data.
        let count = count.clamp(0, u32::MAX as i64) as u32;
        let counts = aggregates
            .entry((tier, code))
            .or_insert_with(|| OwnedRelicRefinementCounts {
                intact: 0,
                exceptional: 0,
                flawless: 0,
                radiant: 0,
                total: 0,
            });
        match refinement {
            crate::alecaframe::RelicRefinement::Intact => counts.intact += count,
            crate::alecaframe::RelicRefinement::Exceptional => counts.exceptional += count,
            crate::alecaframe::RelicRefinement::Flawless => counts.flawless += count,
            crate::alecaframe::RelicRefinement::Radiant => counts.radiant += count,
        }
        counts.total += count;
    }

    Ok(aggregates
        .into_iter()
        .map(|((tier, code), counts)| OwnedRelicCacheRow { tier, code, counts })
        .collect())
}

fn load_owned_relic_inventory_cache(
    app: &tauri::AppHandle,
    connection: &Connection,
) -> Result<OwnedRelicInventoryCache> {
    let updated_at = connection
        .query_row(
            "SELECT updated_at
             FROM owned_relic_inventory_meta
             WHERE cache_key = 'owned_relic_inventory'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .context("failed to load owned relic inventory cache timestamp")?;

    let mut statement = connection.prepare(
        "SELECT relic_tier,
                relic_code,
                intact_count,
                exceptional_count,
                flawless_count,
                radiant_count,
                total_count
         FROM owned_relic_inventory_cache
         ORDER BY relic_tier ASC, relic_code ASC",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok(OwnedRelicCacheRow {
                tier: row.get(0)?,
                code: row.get(1)?,
                counts: OwnedRelicRefinementCounts {
                    intact: row.get::<_, i64>(2)?.max(0) as u32,
                    exceptional: row.get::<_, i64>(3)?.max(0) as u32,
                    flawless: row.get::<_, i64>(4)?.max(0) as u32,
                    radiant: row.get::<_, i64>(5)?.max(0) as u32,
                    total: row.get::<_, i64>(6)?.max(0) as u32,
                },
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to read owned relic inventory cache")?;

    let catalog_connection = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let mut entries = Vec::new();
    for row in rows {
        let catalog_entry = resolve_relic_catalog_entry(&catalog_connection, &row.tier, &row.code)?;
        let (relic_item_id, slug, name, image_path) = match catalog_entry {
            Some(entry) => (
                Some(entry.item_key),
                Some(entry.slug),
                entry.name,
                entry.image_path,
            ),
            None => (None, None, format!("{} {} Relic", row.tier, row.code), None),
        };

        let drops = if let Some(item_key) = &relic_item_id {
            let slug_to_item_key = crate::item_catalog_v2::load_slug_to_item_key_map(app)
                .context("failed to load the item catalog v2 slug map for owned relics")?;
            load_relic_reward_profiles(&catalog_connection, item_key, &slug_to_item_key)?
                .into_iter()
                .map(|drop| OwnedRelicDropEntry {
                    item_key: drop.item_key,
                    slug: drop.slug,
                    name: drop.name,
                    image_path: drop.image_path,
                    rarity: drop.rarity,
                })
                .collect()
        } else {
            Vec::new()
        };

        entries.push(OwnedRelicEntry {
            relic_item_id,
            slug,
            name,
            tier: row.tier,
            code: row.code,
            image_path,
            counts: row.counts,
            drops,
        });
    }

    Ok(OwnedRelicInventoryCache {
        entries,
        updated_at,
    })
}

fn save_owned_relic_inventory_cache(
    connection: &mut Connection,
    rows: &[OwnedRelicCacheRow],
    updated_at: &str,
) -> Result<()> {
    let transaction = connection
        .transaction()
        .context("failed to start owned relic cache transaction")?;
    transaction
        .execute("DELETE FROM owned_relic_inventory_cache", [])
        .context("failed to clear owned relic cache")?;
    {
        let mut insert = transaction.prepare(
            "INSERT INTO owned_relic_inventory_cache (
              relic_tier,
              relic_code,
              intact_count,
              exceptional_count,
              flawless_count,
              radiant_count,
              total_count,
              updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for row in rows {
            insert.execute(params![
                row.tier,
                row.code,
                row.counts.intact as i64,
                row.counts.exceptional as i64,
                row.counts.flawless as i64,
                row.counts.radiant as i64,
                row.counts.total as i64,
                updated_at,
            ])?;
        }
    }
    transaction.execute(
        "INSERT INTO owned_relic_inventory_meta (cache_key, updated_at)
         VALUES ('owned_relic_inventory', ?1)
         ON CONFLICT(cache_key) DO UPDATE SET updated_at = excluded.updated_at",
        params![updated_at],
    )?;
    transaction
        .commit()
        .context("failed to save owned relic cache")?;
    Ok(())
}

pub(crate) fn refresh_owned_relic_inventory_cache_inner(
    app: &tauri::AppHandle,
) -> Result<OwnedRelicInventoryCache> {
    let mut connection = open_market_observatory_database(app)?;
    let rows = fetch_owned_relic_inventory_rows(app)?;
    let updated_at = format_timestamp(now_utc())?;
    save_owned_relic_inventory_cache(&mut connection, &rows, &updated_at)?;
    load_owned_relic_inventory_cache(app, &connection)
}

#[tauri::command]
pub async fn get_owned_relic_inventory_cache(
    app: tauri::AppHandle,
) -> Result<OwnedRelicInventoryCache, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app)?;
        load_owned_relic_inventory_cache(&app, &connection)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn refresh_owned_relic_inventory(
    app: tauri::AppHandle,
) -> Result<OwnedRelicInventoryCache, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let result = refresh_owned_relic_inventory_cache_inner(&app)?;
        crate::opportunities::signal_stale(&app); // Owned relics changed → farmable parts changed.
        Ok::<_, anyhow::Error>(result)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn start_arbitrage_scanner(app: tauri::AppHandle) -> Result<bool, String> {
    let state_connection = open_market_observatory_database(&app).map_err(|error| {
        log_scanner_error_and_build_message(
            &app,
            "start-open-database",
            "Failed to open the market observatory database before starting the scanner.",
            "Couldn’t start the scanner right now. Please try again.",
            &error,
        )
    })?;
    let current_state = load_arbitrage_scanner_state(&state_connection).map_err(|error| {
        log_scanner_error_and_build_message(
            &app,
            "start-load-state",
            "Failed to load the existing scanner state before starting a new run.",
            "Couldn’t start the scanner right now. Please try again.",
            &error,
        )
    })?;
    // The "already running" guard is enforced atomically by try_claim_arbitrage_scanner_running
    // below (a single conditional upsert), not by this read — so two concurrent starts can't
    // both pass. We still load the existing state to carry forward last_completed_at.

    let started_at = format_timestamp(now_utc()).map_err(|error| {
        log_scanner_error_and_build_message(
            &app,
            "start-build-timestamp",
            "Failed to build the scanner start timestamp.",
            "Couldn’t start the scanner right now. Please try again.",
            &error,
        )
    })?;
    let initial_progress = ArbitrageScannerProgress {
        scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
        status: "running".to_string(),
        progress_value: 0.0,
        stage_label: "Queued".to_string(),
        status_text: "Arbitrage scan queued.".to_string(),
        updated_at: started_at.clone(),
        started_at: Some(started_at.clone()),
        last_completed_at: current_state.progress.last_completed_at.clone(),
        last_error: None,
        current_set_name: None,
        current_component_name: None,
        completed_set_count: 0,
        total_set_count: 0,
        completed_component_count: 0,
        total_component_count: 0,
        skipped_entry_count: 0,
        retrying_item_name: None,
        retry_attempt: None,
    };
    let claimed = try_claim_arbitrage_scanner_running(&state_connection, &initial_progress)
        .map_err(|error| {
            log_scanner_error_and_build_message(
                &app,
                "start-persist-initial-progress",
                "Failed to persist the initial scanner progress state.",
                "Couldn’t start the scanner right now. Please try again.",
                &error,
            )
        })?;
    if !claimed {
        // Another start already won the running slot — don't spawn a second worker.
        return Ok(false);
    }
    emit_arbitrage_scanner_progress(&app, &initial_progress);

    let worker_app = app.clone();
    let started_at_for_worker = started_at.clone();
    let current_progress_for_worker = current_state.progress.clone();
    std::thread::Builder::new()
        .name("warstonks-arbitrage-scanner".to_string())
        .spawn(move || {
        let progress_connection = match open_market_observatory_database(&worker_app) {
            Ok(connection) => connection,
            Err(error) => {
                log_feature_error_best_effort(
                    &worker_app,
                    "scanner",
                    "worker-open-database",
                    "Failed to open the market observatory database inside the scanner worker.",
                    &error,
                );
                let updated_at =
                    format_timestamp(now_utc()).unwrap_or_else(|_| started_at_for_worker.clone());
                let progress = ArbitrageScannerProgress {
                    scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
                    status: "error".to_string(),
                    progress_value: 0.0,
                    stage_label: "Failed".to_string(),
                    status_text: "Arbitrage scan failed to start.".to_string(),
                    updated_at,
                    started_at: Some(started_at_for_worker.clone()),
                    last_completed_at: current_progress_for_worker.last_completed_at.clone(),
                    last_error: Some(build_support_error_message(
                        "Couldn’t start the scanner right now. Please try again.",
                    )),
                    current_set_name: None,
                    current_component_name: None,
                    completed_set_count: 0,
                    total_set_count: 0,
                    completed_component_count: 0,
                    total_component_count: 0,
                    skipped_entry_count: 0,
                    retrying_item_name: None,
                    retry_attempt: None,
                };
                emit_arbitrage_scanner_progress(&worker_app, &progress);
                return;
            }
        };
        let live_progress = Arc::new(Mutex::new(initial_progress.clone()));
        let heartbeat_stop = Arc::new(AtomicBool::new(false));
        let heartbeat_progress = Arc::clone(&live_progress);
        let heartbeat_stop_flag = Arc::clone(&heartbeat_stop);
        let heartbeat_app = worker_app.clone();
        let heartbeat_handle = std::thread::Builder::new()
            .name("warstonks-arbitrage-scanner-heartbeat".to_string())
            .spawn(move || {
                let heartbeat_connection = match open_market_observatory_database(&heartbeat_app) {
                    Ok(connection) => connection,
                    Err(error) => {
                        log_feature_error_best_effort(
                            &heartbeat_app,
                            "scanner",
                            "heartbeat-open-database",
                            "Failed to open the market observatory database for scanner heartbeat updates.",
                            &error,
                        );
                        return;
                    }
                };
                while !heartbeat_stop_flag.load(AtomicOrdering::Relaxed) {
                    std::thread::sleep(Duration::from_secs(ARBITRAGE_SCANNER_HEARTBEAT_SECONDS));
                    if heartbeat_stop_flag.load(AtomicOrdering::Relaxed) {
                        break;
                    }

                    // Hold the lock across the status re-check AND the persist so a terminal
                    // status the worker writes (also under this lock) can't be overwritten by a
                    // stale "running" heartbeat — which would leave the UI stuck on "running".
                    let Ok(mut guard) = heartbeat_progress.lock() else {
                        break;
                    };
                    if guard.status != "running" {
                        continue;
                    }
                    guard.updated_at = format_timestamp(now_utc())
                        .unwrap_or_else(|_| guard.updated_at.clone());
                    let _ = persist_arbitrage_scanner_progress(&heartbeat_connection, &guard);
                    emit_arbitrage_scanner_progress(&heartbeat_app, &guard);
                }
            })
            .ok();
        let emit_progress = |progress: ArbitrageScannerProgress,
                             connection: &Connection,
                             app: &tauri::AppHandle| {
            if let Ok(mut guard) = live_progress.lock() {
                *guard = progress.clone();
            }
            let _ = persist_arbitrage_scanner_progress(connection, &progress);
            emit_arbitrage_scanner_progress(app, &progress);
        };

        let run_result = build_arbitrage_scanner_inner(worker_app.clone(), |progress| {
            emit_progress(progress, &progress_connection, &worker_app);
        });

        match run_result {
            Ok(outcome) => {
                if outcome.was_stopped {
                    let progress = ArbitrageScannerProgress {
                        scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
                        status: "idle".to_string(),
                        progress_value: 0.0,
                        stage_label: "Stopped".to_string(),
                        status_text: "Arbitrage scan stopped.".to_string(),
                        updated_at: outcome.response.computed_at.clone(),
                        started_at: Some(started_at_for_worker.clone()),
                        last_completed_at: current_progress_for_worker.last_completed_at.clone(),
                        last_error: None,
                        current_set_name: None,
                        current_component_name: None,
                        completed_set_count: outcome.response.scanned_set_count.min(
                            outcome.response.results.len(),
                        ),
                        total_set_count: outcome.response.scanned_set_count,
                        completed_component_count: 0,
                        total_component_count: outcome.response.scanned_component_count,
                        skipped_entry_count: outcome.skipped_entry_count,
                        retrying_item_name: None,
                        retry_attempt: None,
                    };
                    if let Ok(mut guard) = live_progress.lock() {
                        *guard = progress.clone();
                        // Persist under the lock so a concurrent heartbeat tick can't overwrite
                        // this terminal status with a stale "running" snapshot.
                        let _ = persist_arbitrage_scanner_progress_with_stop_reset(
                            &progress_connection,
                            &progress,
                            true,
                        );
                    }
                    emit_arbitrage_scanner_progress(&worker_app, &progress);
                    heartbeat_stop.store(true, AtomicOrdering::Relaxed);
                    if let Some(handle) = heartbeat_handle {
                        let _ = handle.join();
                    }
                    return;
                }

                let response = outcome.response;
                let skipped_entry_count = outcome.skipped_entry_count;
                let _ = persist_arbitrage_scanner_cache(&progress_connection, &response);
                // Feed the fresh recommended prices into the underpriced-listings radar.
                update_recommended_prices_from_scan(&worker_app, &response);
                // Fresh prices → the opportunity board's price book moved; recompute it.
                crate::opportunities::signal_stale(&worker_app);
                let progress = ArbitrageScannerProgress {
                    scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
                    status: "success".to_string(),
                    progress_value: 100.0,
                    stage_label: "Complete".to_string(),
                    status_text: format!(
                        "Scanned {} sets and {} relics. {} set opportunities and {} positive relic ROI entries{}.",
                        response.scanned_set_count,
                        response.scanned_relic_count,
                        response.opportunity_count,
                        response.relic_opportunity_count,
                        if skipped_entry_count > 0 {
                            format!(" ({skipped_entry_count} entries skipped)")
                        } else {
                            String::new()
                        }
                    ),
                    updated_at: response.computed_at.clone(),
                    started_at: Some(started_at_for_worker.clone()),
                    last_completed_at: Some(response.computed_at.clone()),
                    last_error: None,
                    current_set_name: None,
                    current_component_name: None,
                    completed_set_count: response.scanned_set_count,
                    total_set_count: response.scanned_set_count,
                    completed_component_count: total_component_count_from_response(&response),
                    total_component_count: total_component_count_from_response(&response),
                    skipped_entry_count,
                    retrying_item_name: None,
                    retry_attempt: None,
                };
                if let Ok(mut guard) = live_progress.lock() {
                    *guard = progress.clone();
                    // Persist under the lock so a concurrent heartbeat tick can't overwrite this
                    // terminal status with a stale "running" snapshot.
                    let _ = persist_arbitrage_scanner_progress_with_stop_reset(
                        &progress_connection,
                        &progress,
                        true,
                    );
                }
                emit_arbitrage_scanner_progress(&worker_app, &progress);
            }
            Err(error) => {
                let friendly_error = log_scanner_error_and_build_message(
                    &worker_app,
                    "run-scan",
                    "Failed to build a fresh arbitrage scanner snapshot.",
                    "Couldn’t complete the scanner right now. Please try again.",
                    &error,
                );
                let updated_at =
                    format_timestamp(now_utc()).unwrap_or_else(|_| started_at_for_worker.clone());
                let progress = ArbitrageScannerProgress {
                    scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
                    status: "error".to_string(),
                    progress_value: current_progress_for_worker.progress_value,
                    stage_label: "Failed".to_string(),
                    status_text: "Arbitrage scan failed.".to_string(),
                    updated_at,
                    started_at: Some(started_at_for_worker.clone()),
                    last_completed_at: current_progress_for_worker.last_completed_at.clone(),
                    last_error: Some(friendly_error),
                    current_set_name: None,
                    current_component_name: None,
                    completed_set_count: current_progress_for_worker.completed_set_count,
                    total_set_count: current_progress_for_worker.total_set_count,
                    completed_component_count: current_progress_for_worker.completed_component_count,
                    total_component_count: current_progress_for_worker.total_component_count,
                    skipped_entry_count: current_progress_for_worker.skipped_entry_count,
                    retrying_item_name: None,
                    retry_attempt: None,
                };
                if let Ok(mut guard) = live_progress.lock() {
                    *guard = progress.clone();
                    // Persist under the lock so a concurrent heartbeat tick can't overwrite this
                    // terminal status with a stale "running" snapshot.
                    let _ = persist_arbitrage_scanner_progress_with_stop_reset(
                        &progress_connection,
                        &progress,
                        true,
                    );
                }
                emit_arbitrage_scanner_progress(&worker_app, &progress);
            }
        }
        heartbeat_stop.store(true, AtomicOrdering::Relaxed);
        if let Some(handle) = heartbeat_handle {
            let _ = handle.join();
        }
    })
    .map_err(|error| {
        let error = anyhow!("failed to spawn arbitrage scanner worker: {error}");
        let friendly_message = log_scanner_error_and_build_message(
            &app,
            "start-spawn-worker",
            "Failed to spawn the arbitrage scanner worker thread.",
            "Couldn’t start the scanner right now. Please try again.",
            &error,
        );
        let updated_at = format_timestamp(now_utc()).unwrap_or_else(|_| started_at.clone());
        let failed_progress = ArbitrageScannerProgress {
            scanner_key: ARBITRAGE_SCANNER_KEY.to_string(),
            status: "error".to_string(),
            progress_value: 0.0,
            stage_label: "Failed".to_string(),
            status_text: "Arbitrage scan failed to start.".to_string(),
            updated_at,
            started_at: Some(started_at.clone()),
            last_completed_at: current_state.progress.last_completed_at.clone(),
            last_error: Some(friendly_message.clone()),
            current_set_name: None,
            current_component_name: None,
            completed_set_count: 0,
            total_set_count: 0,
            completed_component_count: 0,
            total_component_count: 0,
            skipped_entry_count: 0,
            retrying_item_name: None,
            retry_attempt: None,
        };
        let _ = persist_arbitrage_scanner_progress_with_stop_reset(
            &state_connection,
            &failed_progress,
            true,
        );
        emit_arbitrage_scanner_progress(&app, &failed_progress);
        friendly_message
    })?;

    Ok(true)
}

#[tauri::command]
pub async fn stop_arbitrage_scanner(app: tauri::AppHandle) -> Result<bool, String> {
    let app_for_work = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let connection = open_market_observatory_database(&app_for_work)?;
        let stopped = request_arbitrage_scanner_stop(&connection)?;
        if stopped {
            let progress = load_arbitrage_scanner_progress(&connection)?;
            emit_arbitrage_scanner_progress(&app_for_work, &progress);
        }
        Ok::<_, anyhow::Error>(stopped)
    })
    .await
    .map_err(|error| {
        let error = anyhow!("failed to join scanner stop worker: {error}");
        log_scanner_error_and_build_message(
            &app,
            "stop-join",
            "Failed to join the scanner stop worker.",
            "Couldn’t stop the scanner right now. Please try again.",
            &error,
        )
    })?
    .map_err(|error| {
        log_scanner_error_and_build_message(
            &app,
            "stop",
            "Failed to stop the active scanner run.",
            "Couldn’t stop the scanner right now. Please try again.",
            &error,
        )
    })
}

#[cfg(test)]
#[path = "market_observatory_fixtures.rs"]
mod fixtures;

#[cfg(test)]
mod tests {
    use super::{
        build_time_of_day_liquidity, extract_rank_stat_highlights,
        initialize_market_observatory_schema, insert_statistics_rows_for_domain, persist_snapshot,
        scoped_wfm_coalesce_key, scoped_wfm_orders_coalesce_key, stale_arbitrage_scanner_progress,
        AnalyticsBucketSizeKey, AnalyticsDomainKey, ArbitrageScannerProgress, InternalStatsRow,
        MarketSnapshot, now_utc,
    };
    use crate::wfm_scheduler::RequestPriority;
    use rusqlite::Connection;

    #[test]
    fn marks_stale_arbitrage_scan_as_error() {
        let stale_progress = ArbitrageScannerProgress {
            scanner_key: "arbitrage".to_string(),
            status: "running".to_string(),
            progress_value: 42.0,
            stage_label: "Scanning".to_string(),
            status_text: "Scanning stalled".to_string(),
            updated_at: super::format_timestamp(super::now_utc() - super::TimeDuration::minutes(3))
                .unwrap(),
            started_at: None,
            last_completed_at: None,
            last_error: None,
            current_set_name: Some("Example Set".to_string()),
            current_component_name: Some("Example Component".to_string()),
            completed_set_count: 1,
            total_set_count: 10,
            completed_component_count: 2,
            total_component_count: 40,
            skipped_entry_count: 0,
            retrying_item_name: Some("Example Component".to_string()),
            retry_attempt: Some(1),
        };

        let normalized = stale_arbitrage_scanner_progress(&stale_progress)
            .expect("stale progress check should succeed")
            .expect("stale running scan should be reset");

        assert_eq!(normalized.status, "error");
        assert_eq!(normalized.stage_label, "Interrupted");
        assert_eq!(
            normalized.last_error.as_deref(),
            Some("Previous background scan became stale.")
        );
        assert_eq!(normalized.current_set_name.as_deref(), Some("Example Set"));
        assert_eq!(
            normalized.current_component_name.as_deref(),
            Some("Example Component")
        );
        assert_eq!(normalized.retrying_item_name, None);
        assert_eq!(normalized.retry_attempt, None);
    }

    #[test]
    fn preserves_scanner_stop_request_during_running_progress_updates() {
        let connection = Connection::open_in_memory().expect("in-memory connection");
        initialize_market_observatory_schema(&connection).expect("schema");

        let running_progress = ArbitrageScannerProgress {
            scanner_key: "arbitrage".to_string(),
            status: "running".to_string(),
            progress_value: 12.0,
            stage_label: "Scanning".to_string(),
            status_text: "Scanning components".to_string(),
            updated_at: super::format_timestamp(super::now_utc()).unwrap(),
            started_at: None,
            last_completed_at: None,
            last_error: None,
            current_set_name: Some("Akgmagnus Prime Set".to_string()),
            current_component_name: Some("Akmagnus Prime Barrel".to_string()),
            completed_set_count: 0,
            total_set_count: 10,
            completed_component_count: 1,
            total_component_count: 40,
            skipped_entry_count: 0,
            retrying_item_name: None,
            retry_attempt: None,
        };

        super::persist_arbitrage_scanner_progress_with_stop_reset(
            &connection,
            &running_progress,
            true,
        )
        .expect("initial progress");
        super::request_arbitrage_scanner_stop(&connection).expect("request stop");

        let updated_progress = ArbitrageScannerProgress {
            progress_value: 18.0,
            status_text: "Scanning next component".to_string(),
            updated_at: super::format_timestamp(super::now_utc()).unwrap(),
            completed_component_count: 2,
            ..running_progress
        };
        super::persist_arbitrage_scanner_progress(&connection, &updated_progress)
            .expect("heartbeat progress");

        assert!(super::arbitrage_scanner_stop_requested(&connection).expect("stop requested"));
    }

    #[test]
    fn scanner_running_claim_admits_a_single_winner() {
        let connection = Connection::open_in_memory().expect("in-memory connection");
        initialize_market_observatory_schema(&connection).expect("schema");

        let progress = ArbitrageScannerProgress {
            scanner_key: super::ARBITRAGE_SCANNER_KEY.to_string(),
            status: "running".to_string(),
            progress_value: 0.0,
            stage_label: "Queued".to_string(),
            status_text: "Arbitrage scan queued.".to_string(),
            updated_at: super::format_timestamp(super::now_utc()).unwrap(),
            started_at: None,
            last_completed_at: None,
            last_error: None,
            current_set_name: None,
            current_component_name: None,
            completed_set_count: 0,
            total_set_count: 0,
            completed_component_count: 0,
            total_component_count: 0,
            skipped_entry_count: 0,
            retrying_item_name: None,
            retry_attempt: None,
        };

        // First start wins the running slot (no row yet).
        assert!(super::try_claim_arbitrage_scanner_running(&connection, &progress).unwrap());
        // A concurrent second start must lose while the scanner is already running.
        assert!(!super::try_claim_arbitrage_scanner_running(&connection, &progress).unwrap());

        // Once the run reaches a terminal status, a fresh start can claim again.
        let finished = ArbitrageScannerProgress {
            status: "success".to_string(),
            ..progress.clone()
        };
        super::persist_arbitrage_scanner_progress(&connection, &finished).unwrap();
        assert!(super::try_claim_arbitrage_scanner_running(&connection, &progress).unwrap());
    }

    fn sample_snapshot(captured_at: &str) -> MarketSnapshot {
        MarketSnapshot {
            captured_at: captured_at.to_string(),
            lowest_sell: Some(58.0),
            median_sell: Some(63.0),
            highest_buy: Some(56.0),
            spread: Some(2.0),
            spread_pct: Some(3.4),
            sell_order_count: 8,
            sell_quantity: 24,
            buy_order_count: 5,
            buy_quantity: 18,
            near_floor_seller_count: 3,
            near_floor_quantity: 8,
            unique_sell_users: 6,
            unique_buy_users: 4,
            pressure_ratio: Some(1.08),
            entry_depth: 18.0,
            exit_depth: 12.0,
            depth_levels: vec![],
        }
    }


    #[test]
    fn scopes_coalesce_keys_by_priority() {
        assert_eq!(
            scoped_wfm_coalesce_key("orders", RequestPriority::Instant, "wisp_prime_set"),
            "orders:instant:wisp_prime_set"
        );
        assert_eq!(
            scoped_wfm_coalesce_key("statistics", RequestPriority::Low, "wisp_prime_set"),
            "statistics:low:wisp_prime_set"
        );
        assert_eq!(
            scoped_wfm_orders_coalesce_key(
                RequestPriority::Instant,
                "barrel_diffusion",
                "rank:5",
                "ingame-online",
            ),
            "orders:instant:barrel_diffusion:rank:5:ingame-online"
        );
    }









    #[test]
    fn backtest_counts_only_the_current_rule_version() {
        let connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");
        let now = super::format_timestamp(super::now_utc()).expect("timestamp");
        for version in [1_i64, super::ACTION_RULE_VERSION] {
            connection
                .execute(
                    "INSERT INTO recommendation_outcomes (
                       item_key, slug, variant_key, seller_mode, recommended_at, suggested_action,
                       entry_triggered, exit_triggered, realized_return, days_held,
                       outcome_graded_at, rule_version
                     ) VALUES ('k', 's', 'base', 'ingame', ?1, 'Buy', 1, 1, 0.1, 2.0, ?1, ?2)",
                    rusqlite::params![now, version],
                )
                .expect("insert outcome");
        }
        let summary = super::build_backtest_summary_inner(&connection).expect("summary");
        assert_eq!(summary.total_graded, 1, "old-rule rows must not count");
        let buy = summary
            .buy_trade_stats
            .iter()
            .find(|stats| stats.label == "Buy")
            .expect("buy bucket");
        assert_eq!(buy.trade_count, 1);
    }

















    #[test]
    fn time_of_day_liquidity_builds_weekday_grid_with_normalized_heat_scores() {
        let connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");
        // Two days ago: inside both the 30-day snapshot window and the 28-day hourly history.
        let day = (super::now_utc() - super::TimeDuration::days(2)).date();
        let at = |time: &str| format!("{day}T{time}Z");

        let item_key = "42";
        let variant_key = "base";
        let seller_mode = "ingame";
        let slug = "test_item";
        let first_snapshot = sample_snapshot(&at("00:15:00"));
        let second_snapshot = sample_snapshot(&at("12:30:00"));

        persist_snapshot(
            &connection,
            item_key,
            slug,
            variant_key,
            seller_mode,
            &first_snapshot,
        )
        .expect("persist first snapshot");
        persist_snapshot(
            &connection,
            item_key,
            slug,
            variant_key,
            seller_mode,
            &second_snapshot,
        )
        .expect("persist second snapshot");

        let stat_rows = vec![
            InternalStatsRow {
                bucket_at: super::parse_timestamp(&at("00:00:00")).expect("timestamp"),
                source_kind: "closed".to_string(),
                volume: 18.0,
                min_price: Some(10.0),
                max_price: Some(12.0),
                open_price: Some(10.0),
                closed_price: Some(11.0),
                avg_price: Some(11.0),
                wa_price: Some(11.0),
                median: Some(11.0),
                moving_avg: Some(11.0),
                donch_top: Some(12.0),
                donch_bot: Some(10.0),
            },
            InternalStatsRow {
                bucket_at: super::parse_timestamp(&at("12:00:00")).expect("timestamp"),
                source_kind: "closed".to_string(),
                volume: 36.0,
                min_price: Some(10.0),
                max_price: Some(12.0),
                open_price: Some(10.0),
                closed_price: Some(11.0),
                avg_price: Some(11.0),
                wa_price: Some(11.0),
                median: Some(11.0),
                moving_avg: Some(11.0),
                donch_top: Some(12.0),
                donch_bot: Some(10.0),
            },
        ];

        insert_statistics_rows_for_domain(
            &connection,
            item_key,
            slug,
            variant_key,
            "48hours",
            &stat_rows,
            &at("13:00:00"),
        )
        .expect("insert 48h stats");

        let summary = build_time_of_day_liquidity(&connection, item_key, variant_key, seller_mode, now_utc())
            .expect("time of day summary");

        // 7 weekdays × 12 two-hour blocks.
        assert_eq!(summary.buckets.len(), 84);
        assert!(summary
            .buckets
            .iter()
            .all(|bucket| (0.0..=1.0).contains(&bucket.heat_score)));

        // Both snapshots are on the same weekday: 00:15 → block 0, 12:30 → block 6.
        let weekday = super::parse_timestamp(&at("00:15:00"))
            .expect("timestamp")
            .weekday()
            .number_days_from_monday() as i64;
        let early = summary
            .buckets
            .iter()
            .find(|bucket| bucket.weekday == weekday && bucket.bucket_index == 0)
            .expect("early block");
        let midday = summary
            .buckets
            .iter()
            .find(|bucket| bucket.weekday == weekday && bucket.bucket_index == 6)
            .expect("midday block");
        assert_eq!(early.sample_count, 1);
        assert_eq!(midday.sample_count, 1);
        assert!(midday.avg_hourly_volume > early.avg_hourly_volume);
        assert!(midday.heat_score >= early.heat_score);

        // The per-hour cells carry the same evidence, unscored, for local-time display.
        assert_eq!(summary.hour_of_week.len(), 168);
        let noon = summary
            .hour_of_week
            .iter()
            .find(|cell| cell.weekday == weekday && cell.hour == 12)
            .expect("noon cell");
        assert_eq!(noon.volume_samples, 1);
        assert_eq!(noon.avg_hourly_volume, 36.0);
        assert_eq!(noon.liquidity_samples, 1);
    }




    #[test]
    fn extracts_rank_stat_highlights_from_raw_json() {
        let raw_json = r#"{
          "levelStats": [
            { "stats": ["Increase Critical Chance by 5%."] },
            { "stats": ["Increase Critical Chance by 75%."] }
          ]
        }"#;

        let (label, highlights) = extract_rank_stat_highlights(raw_json).expect("highlights");

        assert_eq!(label.as_deref(), Some("Rank 0 -> Rank 1"));
        assert_eq!(highlights, vec!["Increase Critical Chance by 5 -> 75%."]);
    }

    #[test]
    fn dedupes_duplicate_statistics_rows_within_domain_insert() {
        let connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");
        let bucket_at = super::floor_timestamp(
            super::now_utc() - time::Duration::hours(1),
            AnalyticsBucketSizeKey::OneHour,
        );
        let duplicate_rows = vec![
            InternalStatsRow {
                bucket_at,
                source_kind: "closed".to_string(),
                volume: 5.0,
                min_price: Some(10.0),
                max_price: Some(14.0),
                open_price: Some(10.0),
                closed_price: Some(12.0),
                avg_price: Some(11.0),
                wa_price: Some(11.1),
                median: Some(11.5),
                moving_avg: Some(11.2),
                donch_top: Some(14.0),
                donch_bot: Some(9.0),
            },
            InternalStatsRow {
                bucket_at,
                source_kind: "closed".to_string(),
                volume: 7.0,
                min_price: Some(11.0),
                max_price: Some(15.0),
                open_price: Some(11.0),
                closed_price: Some(13.0),
                avg_price: Some(12.0),
                wa_price: Some(12.1),
                median: Some(12.5),
                moving_avg: Some(12.2),
                donch_top: Some(15.0),
                donch_bot: Some(9.0),
            },
        ];

        insert_statistics_rows_for_domain(
            &connection,
            "1",
            "test_item",
            "base",
            "48hours",
            &duplicate_rows,
            "2026-03-11T00:00:00Z",
        )
        .expect("insert deduped rows");

        let row_count: i64 = connection
            .query_row(
                "SELECT COUNT(*)
                 FROM statistics_cache
                 WHERE item_key = '1'
                   AND variant_key = 'base'
                   AND domain_key = '48hours'",
                [],
                |row| row.get(0),
            )
            .expect("count row");

        assert_eq!(row_count, 1);
    }

    fn alecaframe_item(
        slug: &str,
        count: i64,
        category: crate::alecaframe::ItemCategory,
    ) -> crate::alecaframe::AlecaframeItem {
        crate::alecaframe::AlecaframeItem {
            unique_name: format!("/Lotus/Types/Recipes/{slug}"),
            name: slug.replace('_', " "),
            slug: slug.to_string(),
            item_key: format!("key-{slug}"),
            count,
            rank: None,
            max_rank: None,
            refinement: None,
            image_path: None,
            bucket: "MiscItems".to_string(),
            category,
        }
    }

    fn inventory_of(items: Vec<crate::alecaframe::AlecaframeItem>) -> crate::alecaframe::AlecaframeInventory {
        crate::alecaframe::AlecaframeInventory {
            account: crate::alecaframe::AlecaframeAccount {
                platinum: 0,
                credits: 0,
                fusion_points: 0,
                prime_tokens: 0,
                mastery_rank: 0,
                trades_remaining: 0,
            },
            last_inventory_sync: None,
            items,
            untradable_count: 0,
            pending_trade_count: 0,
            revision: String::new(),
        }
    }

    /// AlecaFrame reports stacks, not items — one slug can appear twice (two buckets, or two
    /// `uniqueName`s resolving to one WFM entry). `replace_set_completion_owned_items` rejects
    /// a batch containing a duplicate slug, so passing these through raw failed the *entire*
    /// sync, and every caller swallowed the error. That is why the planner kept showing the
    /// old manual import while the Inventory tab looked correct.
    #[test]
    fn duplicate_slugs_are_summed_rather_than_failing_the_whole_sync() {
        let inventory = inventory_of(vec![
            alecaframe_item("grendel_prime_systems", 2, crate::alecaframe::ItemCategory::Blueprint),
            alecaframe_item("grendel_prime_systems", 3, crate::alecaframe::ItemCategory::Blueprint),
        ]);

        let rows = super::owned_set_component_rows_from_inventory(&inventory);

        assert_eq!(rows.len(), 1, "one slug must produce one row");
        assert_eq!(rows[0].quantity, 5, "owned quantity is the sum of every stack");

        // The real proof: the replace now accepts it instead of erroring.
        let mut connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");
        let owned = super::replace_set_completion_owned_items(&mut connection, &rows, None)
            .expect("replace must not reject AlecaFrame's own inventory");
        assert_eq!(owned.len(), 1);
        assert_eq!(owned[0].quantity, 5);
    }

    /// A single zero-count stack used to reject the whole batch, taking every other part with
    /// it. Only prime parts belong here at all.
    #[test]
    fn empty_stacks_and_non_components_are_dropped_not_fatal() {
        let inventory = inventory_of(vec![
            alecaframe_item("grendel_prime_systems", 0, crate::alecaframe::ItemCategory::Blueprint),
            alecaframe_item("wisp_prime_chassis", 4, crate::alecaframe::ItemCategory::Blueprint),
            alecaframe_item("primed_flow", 1, crate::alecaframe::ItemCategory::Mod),
            alecaframe_item("lith_c11", 9, crate::alecaframe::ItemCategory::Relic),
        ]);

        let rows = super::owned_set_component_rows_from_inventory(&inventory);

        assert_eq!(rows.len(), 1, "only the positive-count prime part survives");
        assert_eq!(rows[0].slug, "wisp_prime_chassis");
        assert_eq!(rows[0].quantity, 4);
    }

    /// The cutoff a baseline replace stores decides which trades are considered already
    /// baked into it. AlecaFrame snapshots describe an instant that can be far in the past
    /// (it only writes at session boundaries), so stamping one with `now()` would mark trades
    /// made *after* the snapshot as already-counted and silently drop them.
    #[test]
    fn alecaframe_baseline_is_stamped_as_of_the_snapshot_not_now() {
        let mut connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");

        let snapshot_taken_at = super::now_utc() - super::TimeDuration::minutes(45);
        let rows = vec![super::SetCompletionScreenshotImportRow {
            item_key: Some("42".to_string()),
            slug: "wisp_prime_chassis".to_string(),
            name: "Wisp Prime Chassis".to_string(),
            image_path: None,
            quantity: 2,
        }];

        super::replace_set_completion_owned_items(&mut connection, &rows, Some(snapshot_taken_at))
            .expect("replace owned items");

        let cutoff = super::load_screenshot_import_cutoff(&connection)
            .expect("cutoff")
            .and_then(|value| crate::trades::parse_timestamp(&value))
            .expect("cutoff parses");

        // Within a second of the snapshot, and unambiguously not "now".
        assert!((cutoff - snapshot_taken_at).whole_seconds().abs() <= 1);
        assert!((super::now_utc() - cutoff).whole_minutes() >= 44);
    }

    /// A screenshot describes the inventory the user is looking at, so its cutoff is now.
    #[test]
    fn screenshot_baseline_is_stamped_now() {
        let mut connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");

        let rows = vec![super::SetCompletionScreenshotImportRow {
            item_key: Some("42".to_string()),
            slug: "wisp_prime_chassis".to_string(),
            name: "Wisp Prime Chassis".to_string(),
            image_path: None,
            quantity: 2,
        }];

        super::replace_set_completion_owned_items(&mut connection, &rows, None)
            .expect("replace owned items");

        let cutoff = super::load_screenshot_import_cutoff(&connection)
            .expect("cutoff")
            .and_then(|value| crate::trades::parse_timestamp(&value))
            .expect("cutoff parses");

        assert!((super::now_utc() - cutoff).whole_seconds().abs() <= 5);
    }

    #[test]
    fn owned_set_components_upsert_and_remove_cleanly() {
        let connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");

        let items = super::upsert_set_completion_owned_item(
            &connection,
            Some("42".to_string()),
            "wisp_prime_chassis",
            "Wisp Prime Chassis",
            Some("items/images/en/thumbs/wisp_prime_chassis.png"),
            2,
        )
        .expect("upsert owned item");

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].slug, "wisp_prime_chassis");
        assert_eq!(items[0].quantity, 2);

        let items = super::upsert_set_completion_owned_item(
            &connection,
            Some("42".to_string()),
            "wisp_prime_chassis",
            "Wisp Prime Chassis",
            Some("items/images/en/thumbs/wisp_prime_chassis.png"),
            0,
        )
        .expect("remove owned item");

        assert!(items.is_empty());
    }

    #[test]
    fn owned_set_component_trade_sync_applies_once() {
        let mut connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");

        let delta = super::OwnedSetComponentDelta {
            sync_key: "trade-owned:wfm:abc:wisp_prime_chassis".to_string(),
            item_key: Some("42".to_string()),
            slug: "wisp_prime_chassis".to_string(),
            name: "Wisp Prime Chassis".to_string(),
            image_path: Some("items/images/en/thumbs/wisp_prime_chassis.png".to_string()),
            quantity_delta: 2,
        };

        super::apply_owned_set_component_deltas_inner(&mut connection, &[delta.clone()])
            .expect("apply initial delta");
        super::apply_owned_set_component_deltas_inner(&mut connection, &[delta])
            .expect("ignore duplicate sync delta");

        let items = super::load_set_completion_owned_items(&connection).expect("load items");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].quantity, 2);

        let sync_count: i64 = connection
            .query_row(
                "SELECT COUNT(*)
                 FROM owned_set_component_trade_sync
                 WHERE component_slug = 'wisp_prime_chassis'",
                [],
                |row| row.get(0),
            )
            .expect("count sync rows");
        assert_eq!(sync_count, 1);
    }

    #[test]
    fn replacing_owned_set_component_deltas_rebuilds_inventory() {
        let mut connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");

        super::apply_owned_set_component_deltas_inner(
            &mut connection,
            &[super::OwnedSetComponentDelta {
                sync_key: "trade-owned:wfm:old:wisp_prime_chassis".to_string(),
                item_key: Some("42".to_string()),
                slug: "wisp_prime_chassis".to_string(),
                name: "Wisp Prime Chassis".to_string(),
                image_path: None,
                quantity_delta: 2,
            }],
        )
        .expect("apply initial delta");

        super::replace_owned_set_component_deltas_inner(
            &mut connection,
            &[super::OwnedSetComponentDelta {
                sync_key: "trade-owned:wfm:new:wisp_prime_systems".to_string(),
                item_key: Some("84".to_string()),
                slug: "wisp_prime_systems".to_string(),
                name: "Wisp Prime Systems".to_string(),
                image_path: None,
                quantity_delta: 1,
            }],
        )
        .expect("replace inventory");

        let items = super::load_set_completion_owned_items(&connection).expect("load items");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].slug, "wisp_prime_systems");
        assert_eq!(items[0].quantity, 1);
    }

    #[test]
    fn flags_sparse_closed_cache_as_unusable() {
        let connection = Connection::open_in_memory().expect("in-memory sqlite");
        initialize_market_observatory_schema(&connection).expect("schema");
        let base_time = super::floor_timestamp(
            super::now_utc() - time::Duration::days(20),
            AnalyticsBucketSizeKey::TwentyFourHours,
        );

        let sparse_rows = (0..12)
            .map(|index| InternalStatsRow {
                bucket_at: base_time + time::Duration::days(index),
                source_kind: "closed".to_string(),
                volume: 10.0,
                min_price: None,
                max_price: None,
                open_price: None,
                closed_price: None,
                avg_price: None,
                wa_price: None,
                median: Some(69.0),
                moving_avg: None,
                donch_top: None,
                donch_bot: None,
            })
            .collect::<Vec<_>>();

        insert_statistics_rows_for_domain(
            &connection,
            "5",
            "wisp_prime_set",
            "base",
            "90days",
            &sparse_rows,
            "2026-03-11T00:00:00Z",
        )
        .expect("insert sparse rows");

        assert!(!super::statistics_cache_is_usable(
            &connection,
            "5",
            "base",
            AnalyticsDomainKey::ThirtyDays
        )
        .expect("cache usability"),);
    }





    #[test]
    fn scanner_price_model_cache_reuses_existing_prime_item_model() {
        let connection = Connection::open_in_memory().expect("in-memory connection");
        let cached_model = Some(super::ScannerPriceModel {
            entry_low: Some(12.0),
            entry_high: Some(14.0),
            recommended_entry_price: Some(13.0),
            exit_low: Some(18.0),
            exit_high: Some(20.0),
            recommended_exit_price: Some(19.0),
            current_stats_price: Some(12.0),
            liquidity_score: 61.0,
            sale_state: "Healthy".to_string(),
            confidence_summary: super::build_confidence_summary("high", Vec::new()),
        });
        let mut shared_price_model_cache = std::collections::HashMap::new();
        shared_price_model_cache.insert("42".to_string(), cached_model.clone());
        let shared_price_model_cache =
            std::sync::Arc::new(std::sync::Mutex::new(shared_price_model_cache));
        let (write_tx, _write_rx) = std::sync::mpsc::channel();
        let mut refreshed_statistics_count = 0usize;

        let reused = super::get_or_build_scanner_price_model(
            &connection,
            &shared_price_model_cache,
            &write_tx,
            "42",
            "example_prime_part",
            &mut refreshed_statistics_count,
            || false,
        )
        .expect("cached model should resolve");

        assert_eq!(
            reused
                .as_ref()
                .and_then(|entry| entry.recommended_exit_price),
            cached_model
                .as_ref()
                .and_then(|entry| entry.recommended_exit_price)
        );
        assert_eq!(refreshed_statistics_count, 0);
    }











    // ── Calculation audit tests ─────────────────────────────────────────────







    fn history_row(ts: &str, median: f64) -> super::InternalStatsRow {
        super::InternalStatsRow {
            bucket_at: super::parse_timestamp(ts).expect("timestamp"),
            source_kind: "closed".to_string(),
            volume: 2.0,
            min_price: Some(median),
            max_price: Some(median),
            open_price: Some(median),
            closed_price: Some(median),
            avg_price: Some(median),
            wa_price: Some(median),
            median: Some(median),
            moving_avg: None,
            donch_top: None,
            donch_bot: None,
        }
    }

    /// The reason `stats_history` exists: a refetch replaces `statistics_cache`'s 48 hours, but
    /// the hours it no longer covers stay in the history.
    #[test]
    fn a_refetch_replaces_the_cache_but_the_history_keeps_every_hour() {
        let connection = rusqlite::Connection::open_in_memory().expect("db");
        super::initialize_market_observatory_schema(&connection).expect("schema");
        let first = [history_row("2026-12-10T05:00:00Z", 10.0), history_row("2026-12-10T06:00:00Z", 11.0)];
        super::insert_statistics_rows_for_domain(
            &connection, "item", "slug", "base", "48hours", &first, "2026-12-10T07:00:00Z",
        )
        .expect("first fetch");
        let second = [history_row("2026-12-12T05:00:00Z", 12.0)];
        super::insert_statistics_rows_for_domain(
            &connection, "item", "slug", "base", "48hours", &second, "2026-12-12T07:00:00Z",
        )
        .expect("second fetch");

        let cached: i64 = connection
            .query_row("SELECT COUNT(*) FROM statistics_cache WHERE item_key = 'item'", [], |row| row.get(0))
            .expect("count");
        assert_eq!(cached, 1, "the cache still holds only the latest fetch");
        let kept = crate::stats_history::load_hourly(
            &connection,
            "item",
            "base",
            "closed",
            super::parse_timestamp("2026-12-01T00:00:00Z").unwrap(),
            super::parse_timestamp("2026-12-13T00:00:00Z").unwrap(),
        )
        .expect("history");
        let medians: Vec<f64> = kept.iter().filter_map(|row| row.median).collect();
        assert_eq!(medians, vec![10.0, 11.0, 12.0]);
    }

    #[test]
    fn old_snapshots_thin_to_one_an_hour_then_one_a_day_and_keep_their_levels() {
        let mut connection = rusqlite::Connection::open_in_memory().expect("db");
        super::initialize_market_observatory_schema(&connection).expect("schema");
        let now = super::parse_timestamp("2026-12-16T12:00:00Z").unwrap();
        let stamps = [
            // Recent: all kept.
            "2026-12-15T10:00:00Z", "2026-12-15T10:04:00Z",
            // 40 days old: one per hour.
            "2026-11-06T10:00:00Z", "2026-11-06T10:04:00Z", "2026-11-06T11:00:00Z",
            // 200 days old: one per day.
            "2026-05-30T10:00:00Z", "2026-05-30T15:00:00Z", "2026-05-31T10:00:00Z",
        ];
        for stamp in stamps {
            connection
                .execute(
                    "INSERT INTO orderbook_snapshots (item_key, slug, variant_key, seller_mode, captured_at,
                       sell_order_count, sell_quantity, buy_order_count, buy_quantity,
                       near_floor_seller_count, near_floor_quantity, unique_sell_users,
                       unique_buy_users, entry_depth, exit_depth)
                     VALUES ('i', 's', 'base', 'ingame', ?1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0)",
                    rusqlite::params![stamp],
                )
                .expect("snapshot");
            let id = connection.last_insert_rowid();
            connection
                .execute(
                    "INSERT INTO orderbook_snapshot_levels (snapshot_id, side, price, quantity, order_count, band_kind)
                     VALUES (?1, 'sell', 10, 1, 1, 'near')",
                    rusqlite::params![id],
                )
                .expect("level");
        }
        assert_eq!(super::thin_old_snapshots(&mut connection, now).expect("thin"), 2);
        let kept: Vec<String> = connection
            .prepare("SELECT captured_at FROM orderbook_snapshots ORDER BY captured_at")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(
            kept,
            vec![
                "2026-05-30T10:00:00Z", "2026-05-31T10:00:00Z",
                "2026-11-06T10:00:00Z", "2026-11-06T11:00:00Z",
                "2026-12-15T10:00:00Z", "2026-12-15T10:04:00Z",
            ]
        );
        let orphans: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM orderbook_snapshot_levels
                 WHERE snapshot_id NOT IN (SELECT snapshot_id FROM orderbook_snapshots)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0);
        let levels: i64 = connection
            .query_row("SELECT COUNT(*) FROM orderbook_snapshot_levels", [], |row| row.get(0))
            .unwrap();
        assert_eq!(levels, 6, "a kept snapshot keeps its levels");
        assert_eq!(super::thin_old_snapshots(&mut connection, now).expect("again"), 0, "idempotent");
    }
}
