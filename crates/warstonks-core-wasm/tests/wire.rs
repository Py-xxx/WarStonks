//! The JSON layer reproduces the app exactly: every golden case goes in through the exported
//! functions, in the wire format the bot sends, and must give the same text as the core called
//! directly with the app's inputs (which the core's own fixture tests compare with
//! `expected.json`). Runs natively; `bot-kit/test.mjs` repeats the market half through the real
//! WASM build.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use warstonks_core::*;
use warstonks_core_wasm::*;

#[allow(dead_code, unused_imports)]
#[path = "../../warstonks-core/tests/support/golden.rs"]
mod golden;

fn cases(folder: &str) -> Vec<(PathBuf, Value)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../warstonks-core/tests").join(folder);
    let mut cases: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("input.json").is_file())
        .collect();
    cases.sort();
    cases
        .into_iter()
        .map(|case| {
            let input = serde_json::from_str(&std::fs::read_to_string(case.join("input.json")).unwrap()).unwrap();
            (case, input)
        })
        .collect()
}

fn read_json(path: PathBuf) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn ok(result: Result<String, wasm_bindgen::JsError>) -> String {
    match result {
        Ok(text) => text,
        Err(_) => panic!("the export returned an error"),
    }
}

/// Compared as values: some response maps are `HashMap`s, so two serialisations of the same
/// response can order keys differently. `Value` sorts them, as the golden files do.
fn parsed(result: Result<String, wasm_bindgen::JsError>) -> Value {
    serde_json::from_str(&ok(result)).unwrap()
}

fn wire_row(row: &InternalStatsRow) -> Value {
    json!({
        "bucketAt": format_timestamp(row.bucket_at).unwrap(),
        "sourceKind": row.source_kind,
        "volume": row.volume,
        "minPrice": row.min_price,
        "maxPrice": row.max_price,
        "openPrice": row.open_price,
        "closedPrice": row.closed_price,
        "avgPrice": row.avg_price,
        "waPrice": row.wa_price,
        "median": row.median,
        "movingAvg": row.moving_avg,
        "donchTop": row.donch_top,
        "donchBot": row.donch_bot,
    })
}

/// The bot's request for `item`: what its store would read, statistics as the raw WFM body.
fn wire_request(raw: &Value, item: &ItemInput) -> Value {
    let supply = match &item.supply {
        SupplyInput::SetComponents(parts) => json!({
            "setParts": parts
                .iter()
                .map(|part| json!({
                    "componentItemKey": part.component.component_item_key,
                    "componentSlug": part.component.component_slug,
                    "componentName": part.component.component_name,
                    "componentImagePath": part.component.component_image_path,
                    "quantityInSet": part.component.quantity_in_set,
                    "model": part.price_model,
                }))
                .collect::<Vec<_>>(),
        }),
        SupplyInput::DropSources(sources) => json!({ "dropSources": sources }),
    };
    json!({
        "now": format_timestamp(item.now).unwrap(),
        "itemKey": item.item_key,
        "slug": item.slug,
        "variantKey": item.variant_key,
        "sellerMode": item.seller_mode,
        "statistics": { "body": raw["statistics"], "fetchedAt": raw["statsFetchedAt"] },
        "history": item.history.iter().map(wire_row).collect::<Vec<_>>(),
        "historyFetchedAt": item.history_fetched_at,
        "snapshot": item.snapshot,
        "liveSellOrders": item.live_sell_orders,
        "recentSnapshots": item.recent_snapshots,
        "snapshotHistory": item.snapshot_history,
        "hourlyTrades": item
            .hourly_trades
            .iter()
            .map(|trade| json!({
                "bucketAt": format_timestamp(trade.bucket_at).unwrap(),
                "volume": trade.volume,
                "median": trade.median,
            }))
            .collect::<Vec<_>>(),
        "itemDetails": item.item_details,
        "supply": supply,
    })
}

#[test]
fn item_requests_match_the_core() {
    let cases = cases("fixtures");
    assert!(cases.len() >= 10);
    for (path, raw) in cases {
        let (chart_inputs, item) = golden::item::case_inputs(&raw);
        for ((domain, bucket), chart_input) in golden::item::CHARTS.iter().zip(&chart_inputs) {
            let mut request = wire_request(&raw, chart_input);
            request["domain"] = json!(domain);
            request["bucket"] = json!(bucket);
            request["detail"] = json!("full");
            let direct = item_analytics(
                chart_input,
                AnalyticsDomainKey::try_from(*domain).unwrap(),
                AnalyticsBucketSizeKey::try_from(*bucket).unwrap(),
                ChartDetail::Full,
            )
            .unwrap();
            assert_eq!(
                parsed(item_analytics_json(&request.to_string())),
                serde_json::to_value(&direct).unwrap(),
                "{} {domain}/{bucket}",
                path.display()
            );
        }
        let direct = analyze_item(&item).unwrap();
        assert_eq!(
            parsed(analyze_item_json(&wire_request(&raw, &item).to_string())),
            serde_json::to_value(&direct).unwrap(),
            "{} analysis",
            path.display()
        );
        let model = ok(price_model_json(
            &json!({
                "now": raw["now"],
                "variantKey": raw["variantKey"],
                "statistics": { "body": raw["statistics"], "fetchedAt": raw["statsFetchedAt"] },
            })
            .to_string(),
        ));
        let expected = read_json(path.join("expected.json"));
        assert_eq!(serde_json::from_str::<Value>(&model).unwrap(), expected["priceModel"], "{}", path.display());
    }
}

/// The market case through the exports: models, set entries, relic entries, the board.
#[test]
fn market_requests_match_the_expected_output() {
    let (path, raw) = cases("market-fixtures").into_iter().next().unwrap();
    let expected = read_json(path.join("expected.json"));

    let mut models = serde_json::Map::new();
    for (key, source) in raw["models"].as_object().unwrap() {
        let request = match source.as_str().unwrap() {
            "statistics" => json!({ "now": raw["now"], "statistics": raw["statistics"][key] }),
            _ => json!({
                "now": raw["now"],
                "history": raw["history"][key]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| json!({
                        "bucketAt": format!("{}T00:00:00Z", row[0].as_str().unwrap()),
                        "sourceKind": "closed",
                        "volume": row[1], "minPrice": row[2], "maxPrice": row[3], "openPrice": row[4],
                        "closedPrice": row[5], "avgPrice": row[6], "waPrice": row[7], "median": row[8],
                        "movingAvg": row[9], "donchTop": row[10], "donchBot": row[11],
                    }))
                    .collect::<Vec<_>>(),
            }),
        };
        let model: Value = serde_json::from_str(&ok(price_model_json(&request.to_string()))).unwrap();
        models.insert(key.clone(), model);
    }
    assert_eq!(Value::Object(models.clone()), expected["models"]);
    let model_of = |key: &Value| key.as_str().and_then(|key| models.get(key)).cloned().unwrap_or(Value::Null);

    let sets: Vec<Value> = raw["sets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|set| {
            let parts: Vec<Value> = set["components"]
                .as_array()
                .unwrap()
                .iter()
                .map(|part| {
                    let mut part = part.clone();
                    part["model"] = model_of(&part["componentItemKey"]);
                    part
                })
                .collect();
            let request = json!({ "root": set["root"], "setModel": model_of(&set["root"]["itemKey"]), "parts": parts });
            serde_json::from_str(&ok(set_entry_json(&request.to_string()))).unwrap()
        })
        .collect();
    assert_eq!(Value::Array(sets.clone()), expected["setEntries"]);

    let relics: Vec<Value> = raw["relics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|relic| {
            let request = json!({
                "root": relic["root"],
                "variants": relic["variants"],
                "slugToItemKey": raw["catalog"]["slugToItemKey"],
                "images": raw["catalog"]["images"],
                "models": models,
            });
            serde_json::from_str(&ok(relic_entry_json(&request.to_string()))).unwrap()
        })
        .collect();
    assert_eq!(Value::Array(relics), expected["relicEntries"]);

    let board = ok(opportunities_board_json(
        &json!({ "sets": sets, "extra": raw["extraOpportunities"], "newSlugs": raw["newSlugs"] }).to_string(),
    ));
    assert_eq!(serde_json::from_str::<Value>(&board).unwrap(), expected["board"]);
}

#[test]
fn versions_name_the_app_rules() {
    let versions: Value = serde_json::from_str(&ok(versions())).unwrap();
    assert_eq!(versions["analyticsCacheVersion"], json!(ANALYTICS_CACHE_VERSION));
    assert_eq!(versions["actionRuleVersion"], json!(ACTION_RULE_VERSION));
}
