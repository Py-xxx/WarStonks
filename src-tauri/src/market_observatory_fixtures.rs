//! Golden fixtures for the per-item analysis, through the app's own path: each case's raw WFM
//! bodies go into an in-memory observatory database by the same writes a live build makes, then
//! the builders' database halves run with the case's fixed `now`.
//!
//! The cases and their expected outputs live in `crates/warstonks-core/tests/fixtures/`, where the
//! core crate runs the same cases with no database. Both must match the files exactly.
//! `WARSTONKS_RECORD_FIXTURES=1 cargo test fixtures` rewrites the expected files; only do that
//! when a calculation is meant to change, and say so (`ANALYTICS_CACHE_VERSION`).

use super::*;
use serde_json::{json, Value};

fn fixtures_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/warstonks-core/tests/fixtures")
}

fn ts(value: &Value) -> OffsetDateTime {
    parse_timestamp(value.as_str().expect("timestamp string")).expect("RFC 3339 timestamp")
}

fn opt_f64(row: &Value, key: &str) -> Option<f64> {
    row.get(key).and_then(Value::as_f64)
}

fn memory_db() -> Connection {
    let connection = Connection::open_in_memory().expect("in-memory db");
    initialize_market_observatory_schema(&connection).expect("schema");
    connection
}

/// The cache write `fetch_and_cache_statistics_impl` makes, minus the request.
fn store_statistics(
    connection: &Connection,
    item_key: &str,
    slug: &str,
    variant_key: &str,
    body: &Value,
    fetched_at: &str,
) {
    let bytes = serde_json::to_vec(body).expect("statistics body");
    let rows_by_domain = statistics_rows_by_domain(&bytes, variant_key).expect("parse statistics");
    for (domain_key, rows) in rows_by_domain {
        insert_statistics_rows_for_domain(
            connection, item_key, slug, variant_key, &domain_key, &rows, fetched_at,
        )
        .expect("insert statistics");
    }
}

struct LoadedCase {
    connection: Connection,
    input: Value,
    now: OffsetDateTime,
    item_key: String,
    slug: String,
    variant_key: String,
    seller_mode: String,
    snapshot: MarketSnapshot,
    live_sell_orders: Vec<WfmDetailedOrder>,
}

fn load_case(input: &Value) -> LoadedCase {
    let connection = memory_db();
    let now = ts(&input["now"]);
    let item_key = input["itemKey"].as_str().unwrap().to_string();
    let slug = input["slug"].as_str().unwrap().to_string();
    let variant_key = input["variantKey"].as_str().unwrap().to_string();
    let seller_mode = input["sellerMode"].as_str().unwrap().to_string();

    store_statistics(
        &connection,
        &item_key,
        &slug,
        &variant_key,
        &input["statistics"],
        input["statsFetchedAt"].as_str().unwrap(),
    );
    if let Some(components) = input["setComponents"].as_array() {
        for component in components {
            if let (Some(component_key), false) =
                (component["componentItemKey"].as_str(), component["statistics"].is_null())
            {
                store_statistics(
                    &connection,
                    component_key,
                    component["componentSlug"].as_str().unwrap(),
                    "base",
                    &component["statistics"],
                    component["statsFetchedAt"].as_str().unwrap(),
                );
            }
        }
    }
    for snapshot in input["snapshotHistory"].as_array().unwrap() {
        let snapshot: MarketSnapshot = serde_json::from_value(snapshot.clone()).expect("snapshot");
        persist_snapshot(&connection, &item_key, &slug, &variant_key, &seller_mode, &snapshot)
            .expect("persist snapshot");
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
    if !hourly.is_empty() {
        crate::stats_history::record(
            &connection,
            &item_key,
            &variant_key,
            1,
            &hourly,
            crate::stats_history::ORIGIN_WSH,
            (now - TimeDuration::hours(2)).unix_timestamp(),
        )
        .expect("record hourly history");
    }

    // The live build: parse the order book, persist its snapshot. A case without orders is a
    // cached build, which reads the last stored snapshot and has no live sell orders.
    let (snapshot, live_sell_orders) = if input["orders"].is_null() {
        let snapshot = latest_snapshot_for_item(&connection, &item_key, &variant_key, &seller_mode)
            .expect("latest snapshot")
            .expect("a cached case needs a stored snapshot");
        (snapshot, Vec::new())
    } else {
        let bytes = serde_json::to_vec(&input["orders"]).unwrap();
        let (_, sell_orders, _, snapshot) = parse_filtered_orders(
            &bytes,
            &variant_key,
            &seller_mode,
            input["capturedAt"].as_str().unwrap(),
        )
        .expect("parse orders");
        persist_tracking_snapshot(&connection, &item_key, &slug, &variant_key, &seller_mode, &snapshot)
            .expect("persist live snapshot");
        (snapshot, sell_orders)
    };

    LoadedCase {
        connection,
        input: input.clone(),
        now,
        item_key,
        slug,
        variant_key,
        seller_mode,
        snapshot,
        live_sell_orders,
    }
}

fn analytics_build(
    case: LoadedCase,
    domain: AnalyticsDomainKey,
    bucket: AnalyticsBucketSizeKey,
    detail: ChartDetail,
) -> (AnalyticsBuild, Value, String, String, String, String, OffsetDateTime) {
    let LoadedCase {
        connection,
        input,
        now,
        item_key,
        slug,
        variant_key,
        seller_mode,
        snapshot,
        live_sell_orders,
    } = case;
    let build = build_item_analytics_from_snapshot(
        connection,
        item_key.clone(),
        slug.clone(),
        variant_key.clone(),
        seller_mode.clone(),
        domain,
        bucket,
        detail,
        snapshot,
        live_sell_orders,
        now,
        crate::perf_log::PerfSpan::start("fixture", "analytics"),
    )
    .expect("analytics build");
    (build, input, item_key, slug, variant_key, seller_mode, now)
}

/// What `build_item_analysis_inner` does after its request and catalog reads.
fn run_analysis(input: &Value) -> Value {
    let (build, input, item_key, slug, _variant_key, _seller_mode, now) = analytics_build(
        load_case(input),
        AnalyticsDomainKey::FortyEightHours,
        AnalyticsBucketSizeKey::OneHour,
        ChartDetail::SignalsOnly,
    );
    let item_details: ItemDetailSummary =
        serde_json::from_value(input["itemDetails"].clone()).expect("item details");
    let supply = if item_looks_like_set(&item_details) {
        let components = input["setComponents"]
            .as_array()
            .map(|components| {
                components
                    .iter()
                    .enumerate()
                    .map(|(index, component)| CachedSetComponentRecord {
                        set_item_key: item_key.clone(),
                        set_slug: slug.clone(),
                        set_name: item_details.name.clone(),
                        set_image_path: None,
                        component_item_key: component["componentItemKey"].as_str().map(str::to_string),
                        component_slug: component["componentSlug"].as_str().unwrap().to_string(),
                        component_name: component["componentName"].as_str().unwrap().to_string(),
                        component_image_path: None,
                        quantity_in_set: component["quantityInSet"].as_i64().unwrap(),
                        sort_order: index as i64,
                        fetched_at: input["now"].as_str().unwrap().to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        SupplyInput::SetComponents(set_component_inputs(&build.connection, components, now).expect("supply"))
    } else {
        let drop_sources: Vec<DropSourceEntry> =
            serde_json::from_value(input["dropSources"].clone()).expect("drop sources");
        SupplyInput::DropSources(drop_sources)
    };
    let AnalyticsBuild { response, connection, input: item_input } = build;
    let analysis = build_item_analysis_from_build(
        connection,
        item_input,
        response,
        item_details,
        supply,
        crate::perf_log::PerfSpan::start("fixture", "analysis"),
    )
    .expect("analysis");
    serde_json::to_value(analysis).unwrap()
}

/// The chart domains the Charts tab offers, each as a full build (chart points included).
const CHART_BUILDS: [(&str, &str); 4] = [("48h", "1h"), ("7d", "3h"), ("30d", "24h"), ("90d", "24h")];

fn run_case(input: &Value) -> Value {
    let mut charts = serde_json::Map::new();
    for (domain, bucket) in CHART_BUILDS {
        let (build, ..) = analytics_build(
            load_case(input),
            AnalyticsDomainKey::try_from(domain).unwrap(),
            AnalyticsBucketSizeKey::try_from(bucket).unwrap(),
            ChartDetail::Full,
        );
        charts.insert(format!("{domain}/{bucket}"), serde_json::to_value(build.response).unwrap());
    }
    let loaded = load_case(input);
    let price_model =
        build_statistics_price_model(&loaded.connection, &loaded.item_key, &loaded.variant_key, loaded.now)
            .expect("price model");
    json!({
        "analysis": run_analysis(input),
        "analytics": Value::Object(charts),
        "priceModel": price_model,
    })
}

/// Every case under `dir`, compared with its `expected.json` as text.
pub(super) fn check_all(dir: std::path::PathBuf, min_cases: usize, run: impl Fn(&Value) -> Value) {
    let record = std::env::var("WARSTONKS_RECORD_FIXTURES").is_ok_and(|value| value == "1");
    let mut cases: Vec<_> = std::fs::read_dir(dir)
        .expect("fixtures folder")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("input.json").is_file())
        .collect();
    cases.sort();
    assert!(cases.len() >= min_cases, "expected the golden cases, found {}", cases.len());
    let mut failures = Vec::new();
    for case in cases {
        let input: Value =
            serde_json::from_str(&std::fs::read_to_string(case.join("input.json")).unwrap()).unwrap();
        let actual = serde_json::to_string_pretty(&run(&input)).unwrap() + "\n";
        let expected_path = case.join("expected.json");
        if record {
            std::fs::write(&expected_path, &actual).unwrap();
            continue;
        }
        let expected = std::fs::read_to_string(&expected_path).unwrap_or_default();
        if actual != expected {
            let out = std::env::temp_dir().join(format!(
                "warstonks-fixture-{}.actual.json",
                case.file_name().unwrap().to_string_lossy()
            ));
            std::fs::write(&out, &actual).unwrap();
            failures.push(format!("{} (actual written to {})", case.display(), out.display()));
        }
    }
    assert!(failures.is_empty(), "fixtures differ:\n{}", failures.join("\n"));
}

#[test]
fn golden_fixtures_match_through_the_app() {
    check_all(fixtures_dir(), 10, run_case);
}

// ── §2.2: set flips, relic ROI, the opportunities board ─────────────────────────────────────

fn str_of(value: &Value) -> String {
    value.as_str().expect("string").to_string()
}

fn opt_str(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

/// The item catalog tables the relic path reads, in memory.
fn memory_catalog(input: &Value) -> Connection {
    let catalog = Connection::open_in_memory().expect("in-memory catalog");
    catalog
        .execute_batch(
            "CREATE TABLE items (item_key TEXT PRIMARY KEY, slug TEXT NOT NULL UNIQUE, preferred_image TEXT);
             CREATE TABLE wfstat_relic_variants (
               item_key TEXT NOT NULL, refinement TEXT NOT NULL, raw_json TEXT NOT NULL,
               PRIMARY KEY (item_key, refinement));",
        )
        .expect("catalog schema");
    let slug_to_item_key = input["catalog"]["slugToItemKey"].as_object().unwrap();
    for (slug, image) in input["catalog"]["images"].as_object().unwrap() {
        catalog
            .execute(
                "INSERT INTO items (item_key, slug, preferred_image) VALUES (?1, ?2, ?3)",
                params![slug_to_item_key[slug].as_str().unwrap(), slug, image.as_str()],
            )
            .expect("catalog item");
    }
    for relic in input["relics"].as_array().unwrap() {
        for variant in relic["variants"].as_array().unwrap() {
            catalog
                .execute(
                    "INSERT INTO wfstat_relic_variants (item_key, refinement, raw_json) VALUES (?1, ?2, ?3)",
                    params![relic["root"]["itemKey"].as_str().unwrap(), variant[0].as_str().unwrap(), variant[1].as_str().unwrap()],
                )
                .expect("relic variant");
        }
    }
    catalog
}

fn run_market_case(input: &Value) -> Value {
    let connection = memory_db();
    let now = ts(&input["now"]);
    for (key, entry) in input["statistics"].as_object().unwrap() {
        store_statistics(
            &connection,
            key,
            entry["slug"].as_str().unwrap(),
            "base",
            &entry["body"],
            entry["fetchedAt"].as_str().unwrap(),
        );
    }
    for (key, rows) in input["history"].as_object().unwrap() {
        for row in rows.as_array().unwrap() {
            connection
                .execute(
                    "INSERT INTO price_history_daily (item_key, variant_key, order_type, day, volume,
                       min_price, max_price, open_price, closed_price, avg_price, wa_price, median,
                       moving_avg, donch_top, donch_bot)
                     VALUES (?1, 'base', 'closed', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![
                        key,
                        row[0].as_str(),
                        row[1].as_f64(),
                        row[2].as_f64(),
                        row[3].as_f64(),
                        row[4].as_f64(),
                        row[5].as_f64(),
                        row[6].as_f64(),
                        row[7].as_f64(),
                        row[8].as_f64(),
                        row[9].as_f64(),
                        row[10].as_f64(),
                        row[11].as_f64(),
                    ],
                )
                .expect("history row");
        }
    }

    // What `get_or_build_scanner_price_model` (statistics) and `cached_item_prices` (history only)
    // build from what is on disk.
    let mut models = HashMap::<String, Option<ScannerPriceModel>>::new();
    for (key, source) in input["models"].as_object().unwrap() {
        let model = match source.as_str().unwrap() {
            "statistics" => build_statistics_price_model(&connection, key, "base", now),
            _ => history_only_price_model(&connection, key, now),
        }
        .expect("price model");
        models.insert(key.clone(), model);
    }
    let model_of = |key: &str| models.get(key).cloned().flatten();

    let set_entries: Vec<ArbitrageScannerSetEntry> = input["sets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|set| {
            let root = &set["root"];
            let root = SetRootCatalogRecord {
                item_key: str_of(&root["itemKey"]),
                slug: str_of(&root["slug"]),
                name: str_of(&root["name"]),
                image_path: opt_str(&root["imagePath"]),
            };
            let records: Vec<CachedSetComponentRecord> = set["components"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(index, component)| CachedSetComponentRecord {
                    set_item_key: root.item_key.clone(),
                    set_slug: root.slug.clone(),
                    set_name: root.name.clone(),
                    set_image_path: root.image_path.clone(),
                    component_item_key: opt_str(&component["componentItemKey"]),
                    component_slug: str_of(&component["componentSlug"]),
                    component_name: str_of(&component["componentName"]),
                    component_image_path: opt_str(&component["componentImagePath"]),
                    quantity_in_set: component["quantityInSet"].as_i64().unwrap(),
                    sort_order: index as i64,
                    fetched_at: format_timestamp(now).unwrap(),
                })
                .collect();
            let component_models: Vec<Option<ScannerPriceModel>> = records
                .iter()
                .map(|record| record.component_item_key.as_deref().and_then(model_of))
                .collect();
            build_arbitrage_set_entry(&root, model_of(&root.item_key).as_ref(), &records, &component_models)
        })
        .collect();

    let catalog = memory_catalog(input);
    let slug_to_item_key: HashMap<String, String> =
        serde_json::from_value(input["catalog"]["slugToItemKey"].clone()).unwrap();
    let relic_entries: Vec<Option<RelicRoiEntry>> = input["relics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|relic| {
            let root = &relic["root"];
            let root = RelicRootCatalogRecord {
                item_key: str_of(&root["itemKey"]),
                slug: str_of(&root["slug"]),
                name: str_of(&root["name"]),
                image_path: opt_str(&root["imagePath"]),
                vaulted: root["vaulted"].as_bool().unwrap(),
            };
            build_relic_roi_entry(&catalog, &root, &slug_to_item_key, |key, _, _| Ok(model_of(key)))
                .expect("relic entry")
        })
        .collect();

    // The market half of `compute_opportunities`.
    use crate::opportunities::{
        apply_new_item_penalty, evaluate_set_flip, rank_and_diversify, EvalConfig, FlipInput, Opportunity,
    };
    let config = EvalConfig::default();
    let mut opportunities: Vec<Opportunity> = set_entries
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
    opportunities.extend(
        serde_json::from_value::<Vec<Opportunity>>(input["extraOpportunities"].clone()).unwrap(),
    );
    let new_slugs: HashSet<String> = serde_json::from_value(input["newSlugs"].clone()).unwrap();
    apply_new_item_penalty(&mut opportunities, &new_slugs);
    let board = rank_and_diversify(opportunities, &config);

    json!({
        "board": board,
        "models": models,
        "relicEntries": relic_entries,
        "setEntries": set_entries,
    })
}

#[test]
fn market_fixtures_match_through_the_app() {
    check_all(fixtures_dir().join("../market-fixtures"), 1, run_market_case);
}
