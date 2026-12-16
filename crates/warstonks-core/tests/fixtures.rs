//! The golden fixtures through `warstonks-core` alone: each case's raw WFM bodies go straight into
//! an `ItemInput`, with no database. The app runs the same cases through SQLite
//! (`src-tauri/src/market_observatory_fixtures.rs`); both must match `expected.json` exactly.
//!
//! What SQLite would do to the inputs is reproduced here and nowhere else: statistics as stored
//! (`stored_statistics_from_body`), the kept history's upserts, snapshots read back in
//! `captured_at` order without their depth levels.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use time::{Duration, OffsetDateTime};
use warstonks_core::*;

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn ts(value: &Value) -> OffsetDateTime {
    parse_timestamp(value.as_str().expect("timestamp string")).expect("RFC 3339 timestamp")
}

fn opt_f64(row: &Value, key: &str) -> Option<f64> {
    row.get(key).and_then(Value::as_f64)
}

fn body(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("body")
}

/// One `stats_history` row: (variant, source, bucket hours, bucket second) → (row, fetched second).
type HistoryTable = BTreeMap<(String, String, i64, i64), (InternalStatsRow, i64)>;

/// `stats_history::record`: insert, or replace a row fetched no later.
fn record(table: &mut HistoryTable, variant_key: &str, bucket_hours: i64, rows: &[InternalStatsRow], fetched_at: i64) {
    for row in rows {
        let key = (
            variant_key.to_string(),
            row.source_kind.clone(),
            bucket_hours,
            row.bucket_at.unix_timestamp(),
        );
        if table.get(&key).is_none_or(|(_, existing)| fetched_at >= *existing) {
            table.insert(key, (row.clone(), fetched_at));
        }
    }
}

/// `stats_history`'s readers: `base` also reads `rank:0`; whole seconds, as stored.
fn read_history(
    table: &HistoryTable,
    variant_key: &str,
    filter: impl Fn(&str, i64, i64) -> bool,
    from_ts: i64,
    to_ts: i64,
) -> Vec<InternalStatsRow> {
    let alternate = if variant_key == "base" { "rank:0" } else { variant_key };
    let stored = table
        .iter()
        .filter(|((variant, source, hours, at), _)| {
            (variant == variant_key || variant == alternate) && filter(source, *hours, *at)
        })
        .map(|((variant, _, hours, _), (row, _))| StoredRow {
            variant_key: variant.clone(),
            bucket_hours: *hours,
            row: InternalStatsRow {
                bucket_at: OffsetDateTime::from_unix_timestamp(row.bucket_at.unix_timestamp()).unwrap(),
                ..row.clone()
            },
        })
        .collect();
    pick_finest(stored, variant_key, from_ts, to_ts)
}

struct Case {
    input: Value,
    now: OffsetDateTime,
    item_key: String,
    slug: String,
    variant_key: String,
    seller_mode: String,
    statistics: StoredStatistics,
    history_table: HistoryTable,
    /// Every stored snapshot, oldest first, as read back (no depth levels).
    stored_snapshots: Vec<MarketSnapshot>,
    snapshot: MarketSnapshot,
    live_sell_orders: Vec<WfmDetailedOrder>,
}

fn load_case(input: &Value) -> Case {
    let now = ts(&input["now"]);
    let variant_key = input["variantKey"].as_str().unwrap().to_string();
    let seller_mode = input["sellerMode"].as_str().unwrap().to_string();
    let stats_fetched_at = input["statsFetchedAt"].as_str().unwrap();
    let statistics_body = body(&input["statistics"]);
    let statistics =
        stored_statistics_from_body(&statistics_body, &variant_key, stats_fetched_at).expect("statistics");

    // The statistics write also records every bucket in the kept history.
    let mut history_table = HistoryTable::new();
    let fetched_ts = ts(&input["statsFetchedAt"]).unix_timestamp();
    for (domain, rows) in statistics_rows_by_domain(&statistics_body, &variant_key).expect("parse") {
        let bucket_hours = match domain.as_str() {
            "48hours" => 1,
            "90days" => 24,
            _ => continue,
        };
        record(&mut history_table, &variant_key, bucket_hours, &rows, fetched_ts);
    }
    let hourly: Vec<InternalStatsRow> = input["hourlyHistory"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| InternalStatsRow {
            bucket_at: ts(&row["bucketAt"]),
            source_kind: "closed".to_string(),
            volume: row["volume"].as_f64().unwrap(),
            min_price: opt_f64(row, "minPrice"),
            max_price: opt_f64(row, "maxPrice"),
            open_price: opt_f64(row, "openPrice"),
            closed_price: opt_f64(row, "closedPrice"),
            avg_price: opt_f64(row, "avgPrice"),
            wa_price: opt_f64(row, "waPrice"),
            median: opt_f64(row, "median"),
            moving_avg: None,
            donch_top: None,
            donch_bot: None,
        })
        .collect();
    record(&mut history_table, &variant_key, 1, &hourly, (now - Duration::hours(2)).unix_timestamp());

    let mut stored_snapshots: Vec<MarketSnapshot> = input["snapshotHistory"]
        .as_array()
        .unwrap()
        .iter()
        .map(|snapshot| serde_json::from_value(snapshot.clone()).expect("snapshot"))
        .collect();
    let (snapshot, live_sell_orders) = if input["orders"].is_null() {
        let mut latest = stored_snapshots
            .iter()
            .max_by(|left, right| left.captured_at.cmp(&right.captured_at))
            .expect("a cached case needs a stored snapshot")
            .clone();
        // `latest_snapshot_for_item` reads the levels back sells cheapest first, then buys dearest first.
        latest.depth_levels.sort_by(|left, right| {
            let rank = |level: &MarketDepthLevel| if level.side == "sell" { 0 } else { 1 };
            rank(left).cmp(&rank(right)).then_with(|| match left.side.as_str() {
                "sell" => left.price.total_cmp(&right.price),
                _ => right.price.total_cmp(&left.price),
            })
        });
        (latest, Vec::new())
    } else {
        let (_, sell_orders, _, snapshot) = parse_filtered_orders(
            &body(&input["orders"]),
            &variant_key,
            &seller_mode,
            input["capturedAt"].as_str().unwrap(),
        )
        .expect("parse orders");
        stored_snapshots.push(snapshot.clone());
        (snapshot, sell_orders)
    };
    for stored in &mut stored_snapshots {
        stored.depth_levels.clear();
    }
    stored_snapshots.sort_by(|left, right| left.captured_at.cmp(&right.captured_at));
    let mut captured: Vec<&str> = stored_snapshots.iter().map(|s| s.captured_at.as_str()).collect();
    captured.dedup();
    assert_eq!(captured.len(), stored_snapshots.len(), "snapshot times must be distinct");

    Case {
        input: input.clone(),
        now,
        item_key: input["itemKey"].as_str().unwrap().to_string(),
        slug: input["slug"].as_str().unwrap().to_string(),
        variant_key,
        seller_mode,
        statistics,
        history_table,
        stored_snapshots,
        snapshot,
        live_sell_orders,
    }
}

/// The `ItemInput` the app would load for `domain_key`.
fn item_input(case: &Case, domain_key: AnalyticsDomainKey) -> ItemInput {
    let now = case.now;
    let (history, history_fetched_at) = if matches!(domain_key, AnalyticsDomainKey::FortyEightHours) {
        (Vec::new(), None)
    } else {
        let (from, to) = history_window(domain_key, now);
        let (from_ts, to_ts) = (from.unix_timestamp(), to.unix_timestamp());
        let history = read_history(
            &case.history_table,
            &case.variant_key,
            |_, _, at| at >= from_ts - WEEK && at < to_ts,
            from_ts,
            to_ts,
        );
        let fetched_at = (!history.is_empty())
            .then(|| case.history_table.values().map(|(_, fetched)| *fetched).max())
            .flatten()
            .map(|fetched| format_timestamp(OffsetDateTime::from_unix_timestamp(fetched).unwrap()).unwrap());
        (history, fetched_at)
    };
    let from_ts = (now - Duration::days(HOURLY_TRADE_DAYS)).unix_timestamp();
    let to_ts = now.unix_timestamp();
    let hourly_trades = read_history(
        &case.history_table,
        &case.variant_key,
        |source, hours, at| source == "closed" && hours == 1 && at >= from_ts && at < to_ts,
        from_ts,
        to_ts,
    )
    .into_iter()
    .map(|row| HourlyTrade { bucket_at: row.bucket_at, volume: row.volume, median: row.median })
    .collect();
    let recent_start = case.stored_snapshots.len().saturating_sub(RECENT_SNAPSHOT_COUNT);

    ItemInput {
        now,
        item_key: case.item_key.clone(),
        slug: case.slug.clone(),
        variant_key: case.variant_key.clone(),
        seller_mode: case.seller_mode.clone(),
        statistics: case.statistics.clone(),
        history,
        history_fetched_at,
        snapshot: case.snapshot.clone(),
        live_sell_orders: case.live_sell_orders.clone(),
        recent_snapshots: case.stored_snapshots[recent_start..].to_vec(),
        snapshot_history: case.stored_snapshots.clone(),
        hourly_trades,
        item_details: None,
        supply: SupplyInput::default(),
    }
}

fn supply(case: &Case, item_details: &ItemDetailSummary) -> SupplyInput {
    let input = &case.input;
    if !item_looks_like_set(item_details) {
        return SupplyInput::DropSources(
            serde_json::from_value(input["dropSources"].clone()).expect("drop sources"),
        );
    }
    let components = input["setComponents"].as_array().cloned().unwrap_or_default();
    SupplyInput::SetComponents(
        components
            .iter()
            .enumerate()
            .map(|(index, component)| {
                let component_item_key = component["componentItemKey"].as_str().map(str::to_string);
                let price_model = match (&component_item_key, component["statistics"].is_null()) {
                    (Some(_), false) => price_model(
                        &stored_statistics_from_body(
                            &body(&component["statistics"]),
                            "base",
                            component["statsFetchedAt"].as_str().unwrap(),
                        )
                        .expect("component statistics"),
                        case.now,
                    ),
                    _ => None,
                };
                SetComponentInput {
                    component: CachedSetComponentRecord {
                        set_item_key: case.item_key.clone(),
                        set_slug: case.slug.clone(),
                        set_name: item_details.name.clone(),
                        set_image_path: None,
                        component_item_key,
                        component_slug: component["componentSlug"].as_str().unwrap().to_string(),
                        component_name: component["componentName"].as_str().unwrap().to_string(),
                        component_image_path: None,
                        quantity_in_set: component["quantityInSet"].as_i64().unwrap(),
                        sort_order: index as i64,
                        fetched_at: input["now"].as_str().unwrap().to_string(),
                    },
                    price_model,
                }
            })
            .collect(),
    )
}

fn run_case(input: &Value) -> Value {
    let case = load_case(input);
    let mut charts = serde_json::Map::new();
    for (domain, bucket) in [("48h", "1h"), ("7d", "3h"), ("30d", "24h"), ("90d", "24h")] {
        let domain_key = AnalyticsDomainKey::try_from(domain).unwrap();
        let response = item_analytics(
            &item_input(&case, domain_key),
            domain_key,
            AnalyticsBucketSizeKey::try_from(bucket).unwrap(),
            ChartDetail::Full,
        )
        .expect("analytics");
        charts.insert(format!("{domain}/{bucket}"), serde_json::to_value(response).unwrap());
    }

    let item_details: ItemDetailSummary =
        serde_json::from_value(input["itemDetails"].clone()).expect("item details");
    let mut item = item_input(&case, AnalyticsDomainKey::FortyEightHours);
    item.supply = supply(&case, &item_details);
    item.item_details = Some(item_details);
    let output = analyze_item(&item).expect("analysis");

    json!({
        "analysis": output.analysis,
        "analytics": Value::Object(charts),
        "priceModel": price_model(&case.statistics, case.now),
    })
}

#[test]
fn golden_fixtures_match_without_a_database() {
    let mut cases: Vec<PathBuf> = std::fs::read_dir(fixtures_dir())
        .expect("fixtures folder")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("input.json").is_file())
        .collect();
    cases.sort();
    assert!(cases.len() >= 10, "expected the golden cases, found {}", cases.len());
    let mut failures = Vec::new();
    for case in cases {
        let input: Value =
            serde_json::from_str(&std::fs::read_to_string(case.join("input.json")).unwrap()).unwrap();
        let actual = serde_json::to_string_pretty(&run_case(&input)).unwrap() + "\n";
        let expected = std::fs::read_to_string(case.join("expected.json")).unwrap();
        if actual != expected {
            let out = std::env::temp_dir().join(format!(
                "warstonks-core-fixture-{}.actual.json",
                case.file_name().unwrap().to_string_lossy()
            ));
            std::fs::write(&out, &actual).unwrap();
            failures.push(format!("{} (actual written to {})", case.display(), out.display()));
        }
    }
    assert!(failures.is_empty(), "fixtures differ:\n{}", failures.join("\n"));
}
