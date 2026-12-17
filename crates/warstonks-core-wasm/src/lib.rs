//! `warstonks-core` for the Pulse bot, compiled to WebAssembly (plan-v2 §3.4).
//!
//! Every function takes JSON strings and returns a JSON string; an error is thrown as a JS
//! `Error`. The kit's `index.cjs` wraps them into object in, object out. Timestamps are RFC 3339
//! strings. Field names are camelCase, as the app's frontend reads them.
//!
//! Nothing here calculates: it converts the wire types below into the core's types and calls the
//! core. Where the core already has a serde type (snapshots, orders, catalog facts, price models,
//! responses) it is used as is.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use wasm_bindgen::prelude::*;
use warstonks_core::opportunities::{
    apply_new_item_penalty, evaluate_set_flip, rank_and_diversify, EvalConfig, FlipInput, Opportunity,
};
use warstonks_core::*;

#[cfg(feature = "golden")]
#[allow(dead_code, unused_imports)]
#[path = "../../warstonks-core/tests/support/golden.rs"]
mod golden;

type JsResult = Result<String, JsError>;

fn parse<'a, T: Deserialize<'a>>(what: &str, json: &'a str) -> Result<T, JsError> {
    serde_json::from_str(json).map_err(|error| JsError::new(&format!("{what}: {error}")))
}

fn to_json<T: Serialize>(value: &T) -> JsResult {
    serde_json::to_string(value).map_err(|error| JsError::new(&error.to_string()))
}

fn moment(what: &str, value: &str) -> Result<OffsetDateTime, JsError> {
    parse_timestamp(value).ok_or_else(|| JsError::new(&format!("{what}: not an RFC 3339 time: {value}")))
}

fn fail(error: impl std::fmt::Display) -> JsError {
    JsError::new(&error.to_string())
}

// ── wire types for the core types that have no serde form ──────────────────────────────────

/// A statistics or history row (`InternalStatsRow`). `sourceKind`: closed, live_buy or live_sell.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireRow {
    bucket_at: String,
    source_kind: String,
    volume: f64,
    #[serde(default)]
    min_price: Option<f64>,
    #[serde(default)]
    max_price: Option<f64>,
    #[serde(default)]
    open_price: Option<f64>,
    #[serde(default)]
    closed_price: Option<f64>,
    #[serde(default)]
    avg_price: Option<f64>,
    #[serde(default)]
    wa_price: Option<f64>,
    #[serde(default)]
    median: Option<f64>,
    #[serde(default)]
    moving_avg: Option<f64>,
    #[serde(default)]
    donch_top: Option<f64>,
    #[serde(default)]
    donch_bot: Option<f64>,
}

impl WireRow {
    fn into_row(self) -> Result<InternalStatsRow, JsError> {
        Ok(InternalStatsRow {
            bucket_at: moment("bucketAt", &self.bucket_at)?,
            source_kind: self.source_kind,
            volume: self.volume,
            min_price: self.min_price,
            max_price: self.max_price,
            open_price: self.open_price,
            closed_price: self.closed_price,
            avg_price: self.avg_price,
            wa_price: self.wa_price,
            median: self.median,
            moving_avg: self.moving_avg,
            donch_top: self.donch_top,
            donch_bot: self.donch_bot,
        })
    }

    fn from_row(row: &InternalStatsRow) -> Result<WireRow, JsError> {
        Ok(WireRow {
            bucket_at: format_timestamp(row.bucket_at).map_err(fail)?,
            source_kind: row.source_kind.clone(),
            volume: row.volume,
            min_price: row.min_price,
            max_price: row.max_price,
            open_price: row.open_price,
            closed_price: row.closed_price,
            avg_price: row.avg_price,
            wa_price: row.wa_price,
            median: row.median,
            moving_avg: row.moving_avg,
            donch_top: row.donch_top,
            donch_bot: row.donch_bot,
        })
    }
}

fn rows(wire: Vec<WireRow>) -> Result<Vec<InternalStatsRow>, JsError> {
    wire.into_iter().map(WireRow::into_row).collect()
}

/// A raw Warframe.Market statistics body and when it was fetched.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireStatistics {
    body: Value,
    fetched_at: String,
}

fn stored_statistics(statistics: Option<WireStatistics>, variant_key: &str) -> Result<StoredStatistics, JsError> {
    match statistics {
        None => Ok(StoredStatistics::default()),
        Some(statistics) => {
            let body = serde_json::to_vec(&statistics.body).map_err(fail)?;
            stored_statistics_from_body(&body, variant_key, &statistics.fetched_at).map_err(fail)
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireHourlyTrade {
    bucket_at: String,
    volume: f64,
    #[serde(default)]
    median: Option<f64>,
}

/// A set part (`CachedSetComponentRecord` without the set's own fields).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSetPart {
    #[serde(default)]
    component_item_key: Option<String>,
    component_slug: String,
    component_name: String,
    #[serde(default)]
    component_image_path: Option<String>,
    quantity_in_set: i64,
    /// The part's 30-day price model (`priceModel`), or null without statistics.
    #[serde(default, alias = "priceModel")]
    model: Option<ScannerPriceModel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSetRoot {
    item_key: String,
    slug: String,
    name: String,
    #[serde(default)]
    image_path: Option<String>,
}

fn component_records(root: &WireSetRoot, parts: &[WireSetPart]) -> Vec<CachedSetComponentRecord> {
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| CachedSetComponentRecord {
            set_item_key: root.item_key.clone(),
            set_slug: root.slug.clone(),
            set_name: root.name.clone(),
            set_image_path: root.image_path.clone(),
            component_item_key: part.component_item_key.clone(),
            component_slug: part.component_slug.clone(),
            component_name: part.component_name.clone(),
            component_image_path: part.component_image_path.clone(),
            quantity_in_set: part.quantity_in_set,
            sort_order: index as i64,
            fetched_at: String::new(),
        })
        .collect()
}

/// Where the item's supply comes from: a set's parts with their price models, or drop sources.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct WireSupply {
    #[serde(default)]
    set_parts: Option<Vec<WireSetPart>>,
    #[serde(default)]
    drop_sources: Vec<DropSourceEntry>,
}

/// Everything one item's analysis reads (`ItemInput`). See `ItemInput` for each field.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnalyzeRequest {
    now: String,
    item_key: String,
    slug: String,
    variant_key: String,
    seller_mode: String,
    #[serde(default)]
    statistics: Option<WireStatistics>,
    #[serde(default)]
    history: Vec<WireRow>,
    #[serde(default)]
    history_fetched_at: Option<String>,
    snapshot: MarketSnapshot,
    #[serde(default)]
    live_sell_orders: Vec<WfmDetailedOrder>,
    #[serde(default)]
    recent_snapshots: Vec<MarketSnapshot>,
    #[serde(default)]
    snapshot_history: Vec<MarketSnapshot>,
    #[serde(default)]
    hourly_trades: Vec<WireHourlyTrade>,
    #[serde(default)]
    item_details: Option<ItemDetailSummary>,
    #[serde(default)]
    supply: WireSupply,
    /// `itemAnalytics` only: `48h`, `7d`, `30d` or `90d` (default 48h).
    #[serde(default)]
    domain: Option<String>,
    /// `itemAnalytics` only: `1h`, `3h`, `24h`… (default 1h).
    #[serde(default)]
    bucket: Option<String>,
    /// `itemAnalytics` only: `full` (with the plotted series) or `signals` (default).
    #[serde(default)]
    detail: Option<String>,
}

impl AnalyzeRequest {
    fn into_input(self) -> Result<(ItemInput, Option<String>, Option<String>, Option<String>), JsError> {
        let supply = match self.supply.set_parts {
            Some(parts) => {
                let root = WireSetRoot {
                    item_key: self.item_key.clone(),
                    slug: self.slug.clone(),
                    name: self.item_details.as_ref().map(|item| item.name.clone()).unwrap_or_default(),
                    image_path: None,
                };
                let records = component_records(&root, &parts);
                SupplyInput::SetComponents(
                    records
                        .into_iter()
                        .zip(parts)
                        .map(|(component, part)| SetComponentInput { component, price_model: part.model })
                        .collect(),
                )
            }
            None => SupplyInput::DropSources(self.supply.drop_sources),
        };
        let hourly_trades = self
            .hourly_trades
            .into_iter()
            .map(|trade| {
                Ok(HourlyTrade {
                    bucket_at: moment("hourlyTrades.bucketAt", &trade.bucket_at)?,
                    volume: trade.volume,
                    median: trade.median,
                })
            })
            .collect::<Result<Vec<_>, JsError>>()?;
        let input = ItemInput {
            now: moment("now", &self.now)?,
            statistics: stored_statistics(self.statistics, &self.variant_key)?,
            item_key: self.item_key,
            slug: self.slug,
            variant_key: self.variant_key,
            seller_mode: self.seller_mode,
            history: rows(self.history)?,
            history_fetched_at: self.history_fetched_at,
            snapshot: self.snapshot,
            live_sell_orders: self.live_sell_orders,
            recent_snapshots: self.recent_snapshots,
            snapshot_history: self.snapshot_history,
            hourly_trades,
            item_details: self.item_details,
            supply,
        };
        Ok((input, self.domain, self.bucket, self.detail))
    }
}

// ── exports ─────────────────────────────────────────────────────────────────────────────────

/// The crate's version and the app's cache and verdict-rule versions this build carries.
#[wasm_bindgen(js_name = versions)]
pub fn versions() -> JsResult {
    to_json(&serde_json::json!({
        "core": env!("CARGO_PKG_VERSION"),
        "analyticsCacheVersion": ANALYTICS_CACHE_VERSION,
        "actionRuleVersion": ACTION_RULE_VERSION,
    }))
}

/// A WFM `/v2/orders/item/{slug}` body → `{ snapshot, sellOrders, buyOrders }` for one variant
/// and seller mode, as the app captures it. Store the snapshot; pass it and `sellOrders` to
/// `analyzeItem`.
#[wasm_bindgen(js_name = parseOrders)]
pub fn parse_orders(body: &str, variant_key: &str, seller_mode: &str, captured_at: &str) -> JsResult {
    let (_, sell_orders, buy_orders, snapshot) =
        parse_filtered_orders(body.as_bytes(), variant_key, seller_mode, captured_at).map_err(fail)?;
    to_json(&serde_json::json!({
        "snapshot": snapshot,
        "sellOrders": sell_orders,
        "buyOrders": buy_orders,
    }))
}

/// A WFM `/v1/items/{slug}/statistics` body → the rows for `variant_key` per source domain,
/// `{ "48hours": [row], "90days": [row] }` (a domain the body lacks is absent). These are the rows
/// the app records into its kept history on every statistics fetch (`stats_history::record`:
/// `48hours` as 1-hour buckets, `90days` as 24-hour buckets, origin `wfm`). Unsorted and not
/// deduplicated, exactly as the app hands them over; the store's upsert settles duplicates.
#[wasm_bindgen(js_name = statisticsRows)]
pub fn statistics_rows_json(body: &str, variant_key: &str) -> JsResult {
    let by_domain = statistics_rows_by_domain(body.as_bytes(), variant_key).map_err(fail)?;
    let mut out = serde_json::Map::new();
    for domain in ["48hours", "90days"] {
        if let Some(domain_rows) = by_domain.get(domain) {
            let wire = domain_rows.iter().map(WireRow::from_row).collect::<Result<Vec<_>, JsError>>()?;
            out.insert(domain.to_string(), serde_json::to_value(wire).map_err(fail)?);
        }
    }
    to_json(&out)
}

/// The Overview: `{ analytics, analysis }`, as the app's Market › Overview shows them.
#[wasm_bindgen(js_name = analyzeItem)]
pub fn analyze_item_json(request: &str) -> JsResult {
    let (input, _, _, _) = parse::<AnalyzeRequest>("analyzeItem", request)?.into_input()?;
    to_json(&analyze_item(&input).map_err(fail)?)
}

/// One analytics response (the chart range in `domain` / `bucket`, `detail` full or signals).
#[wasm_bindgen(js_name = itemAnalytics)]
pub fn item_analytics_json(request: &str) -> JsResult {
    let (input, domain, bucket, detail) = parse::<AnalyzeRequest>("itemAnalytics", request)?.into_input()?;
    let domain = AnalyticsDomainKey::try_from(domain.as_deref().unwrap_or("48h")).map_err(fail)?;
    let bucket = AnalyticsBucketSizeKey::try_from(bucket.as_deref().unwrap_or("1h")).map_err(fail)?;
    let detail = match detail.as_deref() {
        Some("full") => ChartDetail::Full,
        _ => ChartDetail::SignalsOnly,
    };
    to_json(&item_analytics(&input, domain, bucket, detail).map_err(fail)?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PriceModelRequest {
    now: String,
    #[serde(default = "base_variant")]
    variant_key: String,
    #[serde(default)]
    statistics: Option<WireStatistics>,
    /// Instead of `statistics`: kept daily closed rows (the WSHistory fallback).
    #[serde(default)]
    history: Option<Vec<WireRow>>,
}

fn base_variant() -> String {
    "base".to_string()
}

/// The 30-day price model (zones, recommended entry and exit), or null: from a statistics body,
/// or from kept closed history alone when `history` is given instead.
#[wasm_bindgen(js_name = priceModel)]
pub fn price_model_json(request: &str) -> JsResult {
    let request = parse::<PriceModelRequest>("priceModel", request)?;
    let now = moment("now", &request.now)?;
    let model = match request.history {
        Some(history) => price_model_from_history_rows(rows(history)?, now),
        None => price_model(&stored_statistics(request.statistics, &request.variant_key)?, now),
    };
    to_json(&model)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetEntryRequest {
    root: WireSetRoot,
    #[serde(default)]
    set_model: Option<ScannerPriceModel>,
    parts: Vec<WireSetPart>,
}

/// A set flip (`/set`): basket cost of the parts against the set's exit, margin, score, note.
#[wasm_bindgen(js_name = setEntry)]
pub fn set_entry_json(request: &str) -> JsResult {
    let request = parse::<SetEntryRequest>("setEntry", request)?;
    let records = component_records(&request.root, &request.parts);
    let models: Vec<Option<ScannerPriceModel>> = request.parts.into_iter().map(|part| part.model).collect();
    let root = SetRootCatalogRecord {
        item_key: request.root.item_key,
        slug: request.root.slug,
        name: request.root.name,
        image_path: request.root.image_path,
    };
    to_json(&build_arbitrage_set_entry(&root, request.set_model.as_ref(), &records, &models))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelicRoot {
    item_key: String,
    slug: String,
    name: String,
    #[serde(default)]
    image_path: Option<String>,
    vaulted: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelicEntryRequest {
    root: RelicRoot,
    /// `[refinement, warframestat.us relic JSON]` per refinement, as the catalog stores them.
    variants: Vec<(String, String)>,
    slug_to_item_key: HashMap<String, String>,
    #[serde(default)]
    images: HashMap<String, Option<String>>,
    /// Each reward's price model by item key; a missing or null entry is unpriced.
    #[serde(default)]
    models: HashMap<String, Option<ScannerPriceModel>>,
}

/// A relic's ROI at every refinement, or null when it has no rewards.
#[wasm_bindgen(js_name = relicEntry)]
pub fn relic_entry_json(request: &str) -> JsResult {
    let request = parse::<RelicEntryRequest>("relicEntry", request)?;
    let drops = relic_reward_profiles(&request.variants, &request.slug_to_item_key, |slug| {
        request.images.get(slug).cloned().flatten()
    })
    .map_err(fail)?;
    let root = RelicRootCatalogRecord {
        item_key: request.root.item_key,
        slug: request.root.slug,
        name: request.root.name,
        image_path: request.root.image_path,
        vaulted: request.root.vaulted,
    };
    let entry = relic_roi_entry(&root, drops, |key, _, _| Ok(request.models.get(key).cloned().flatten()))
        .map_err(fail)?;
    to_json(&entry)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BoardRequest {
    /// Set entries (`setEntry`); each becomes a speculative flip if it clears the gates.
    sets: Vec<ArbitrageScannerSetEntry>,
    /// Other cards to rank alongside, already built.
    #[serde(default)]
    extra: Vec<Opportunity>,
    /// Slugs of new items (`marketAge.isNew`): their plays lose half their confidence and score.
    #[serde(default)]
    new_slugs: Vec<String>,
}

/// The market-wide opportunities board (`/opportunities`), with the app's default settings.
#[wasm_bindgen(js_name = opportunitiesBoard)]
pub fn opportunities_board_json(request: &str) -> JsResult {
    let request = parse::<BoardRequest>("opportunitiesBoard", request)?;
    let config = EvalConfig::default();
    let mut board: Vec<Opportunity> = request
        .sets
        .iter()
        .filter_map(|set| {
            evaluate_set_flip(
                &FlipInput {
                    set_slug: set.slug.clone(),
                    set_name: set.name.clone(),
                    image_path: set.image_path.clone(),
                    component_count: set.component_count as i64,
                    basket_entry_cost: set.basket_entry_cost,
                    set_sell_price: set.recommended_set_exit_price,
                    liquidity: set.liquidity_score,
                },
                &config,
            )
        })
        .collect();
    board.extend(request.extra);
    apply_new_item_penalty(&mut board, &request.new_slugs.into_iter().collect());
    to_json(&rank_and_diversify(board, &config))
}

/// A kept history row with its identity (`TierRow`).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireTierRow {
    item_key: String,
    variant_key: String,
    /// 1, 24 or 168.
    bucket_hours: i64,
    /// `wfm`, `wsh` or `agg`.
    origin: String,
    /// Unix seconds.
    fetched_at: i64,
    row: WireRow,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TierRequest {
    now: String,
    rows: Vec<WireTierRow>,
}

/// The history tiers (hourly 30 days → daily 180 days → weekly), exactly as the app compacts its
/// own: the rows to keep. Pure and idempotent.
#[wasm_bindgen(js_name = tierHistoryRows)]
pub fn tier_history_rows_json(request: &str) -> JsResult {
    let request = parse::<TierRequest>("tierHistoryRows", request)?;
    let rows = request
        .rows
        .into_iter()
        .map(|row| {
            Ok(TierRow {
                item_key: row.item_key,
                variant_key: row.variant_key,
                bucket_hours: row.bucket_hours,
                origin: row.origin,
                fetched_at: row.fetched_at,
                row: row.row.into_row()?,
            })
        })
        .collect::<Result<Vec<_>, JsError>>()?;
    let kept = tier_history_rows(rows, moment("now", &request.now)?)
        .iter()
        .map(|row| {
            Ok(WireTierRow {
                item_key: row.item_key.clone(),
                variant_key: row.variant_key.clone(),
                bucket_hours: row.bucket_hours,
                origin: row.origin.clone(),
                fetched_at: row.fetched_at,
                row: WireRow::from_row(&row.row)?,
            })
        })
        .collect::<Result<Vec<_>, JsError>>()?;
    to_json(&kept)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PickRequest {
    variant_key: String,
    from: String,
    to: String,
    rows: Vec<WireTierRow>,
}

/// The kept rows to read for `[from, to)`: one per bucket, and per UTC day the finest resolution
/// kept, as the app's charts read their history (`chartHistory` in `analyzeItem`).
#[wasm_bindgen(js_name = pickFinest)]
pub fn pick_finest_json(request: &str) -> JsResult {
    let request = parse::<PickRequest>("pickFinest", request)?;
    let stored = request
        .rows
        .into_iter()
        .map(|row| {
            Ok(StoredRow { variant_key: row.variant_key, bucket_hours: row.bucket_hours, row: row.row.into_row()? })
        })
        .collect::<Result<Vec<_>, JsError>>()?;
    let from = moment("from", &request.from)?.unix_timestamp();
    let to = moment("to", &request.to)?.unix_timestamp();
    let picked = pick_finest(stored, &request.variant_key, from, to)
        .iter()
        .map(WireRow::from_row)
        .collect::<Result<Vec<_>, JsError>>()?;
    to_json(&picked)
}

/// Golden cases (kit build only): the same runner as the crate's native tests, so the kit
/// proves the WASM output matches the app byte for byte.
#[cfg(feature = "golden")]
#[wasm_bindgen(js_name = runGoldenCase)]
pub fn run_golden_case(kind: &str, input: &str) -> JsResult {
    let input: Value = parse("golden input", input)?;
    let output = match kind {
        "item" => golden::item::run_case(&input),
        "market" => golden::market::run_case(&input),
        _ => return Err(JsError::new("kind must be item or market")),
    };
    serde_json::to_string_pretty(&output).map(|text| text + "\n").map_err(fail)
}
