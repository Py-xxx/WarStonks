//! The §2.2 golden fixtures (`/set`, `/opportunities`, relic ROI) through `warstonks-core` alone.
//! The app runs the same cases through SQLite and its catalog
//! (`src-tauri/src/market_observatory_fixtures.rs`); both must match `expected.json` exactly.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use time::OffsetDateTime;
use warstonks_core::opportunities::{
    apply_new_item_penalty, evaluate_set_flip, rank_and_diversify, EvalConfig, FlipInput, Opportunity,
};
use warstonks_core::*;

fn str_of(value: &Value) -> String {
    value.as_str().expect("string").to_string()
}

fn opt_str(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

/// A `price_history_daily` row (`[day, volume, min, max, open, close, avg, wa, median, moving
/// average, donchian top, donchian bottom]`) as `load_closed_history_rows` reads it.
fn history_row(row: &Value) -> InternalStatsRow {
    let day = row[0].as_str().unwrap();
    let format = time::format_description::parse("[year]-[month]-[day]").unwrap();
    let date = time::Date::parse(day, &format).unwrap();
    let f = |index: usize| row[index].as_f64();
    InternalStatsRow {
        bucket_at: date.midnight().assume_utc(),
        source_kind: "closed".to_string(),
        volume: row[1].as_f64().unwrap(),
        min_price: f(2),
        max_price: f(3),
        open_price: f(4),
        closed_price: f(5),
        avg_price: f(6),
        wa_price: f(7),
        median: f(8),
        moving_avg: f(9),
        donch_top: f(10),
        donch_bot: f(11),
    }
}

fn run_case(input: &Value) -> Value {
    let now = parse_timestamp(input["now"].as_str().unwrap()).unwrap();
    let mut models = HashMap::<String, Option<ScannerPriceModel>>::new();
    for (key, source) in input["models"].as_object().unwrap() {
        let model = match source.as_str().unwrap() {
            "statistics" => {
                let entry = &input["statistics"][key];
                let body = serde_json::to_vec(&entry["body"]).unwrap();
                let stored =
                    stored_statistics_from_body(&body, "base", entry["fetchedAt"].as_str().unwrap()).unwrap();
                price_model(&stored, now)
            }
            _ => price_model_from_history_rows(
                input["history"][key].as_array().unwrap().iter().map(history_row).collect(),
                now,
            ),
        };
        models.insert(key.clone(), model);
    }
    let model_of = |key: &str| models.get(key).cloned().flatten();

    let set_entries: Vec<ArbitrageScannerSetEntry> = input["sets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|set| set_entry(set, now, &model_of))
        .collect();

    let catalog = &input["catalog"];
    let slug_to_item_key: HashMap<String, String> =
        serde_json::from_value(catalog["slugToItemKey"].clone()).unwrap();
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
            let variants: Vec<(String, String)> = serde_json::from_value(relic["variants"].clone()).unwrap();
            let drops = relic_reward_profiles(&variants, &slug_to_item_key, |slug| {
                catalog["images"].get(slug).and_then(opt_str)
            })
            .unwrap();
            relic_roi_entry(&root, drops, |key, _, _| Ok(model_of(key))).unwrap()
        })
        .collect();

    json!({
        "board": board(input, &set_entries),
        "models": models,
        "relicEntries": relic_entries,
        "setEntries": set_entries,
    })
}

fn set_entry(
    set: &Value,
    now: OffsetDateTime,
    model_of: &dyn Fn(&str) -> Option<ScannerPriceModel>,
) -> ArbitrageScannerSetEntry {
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
}

/// The market half of `compute_opportunities`: a flip per set, the hand-built cards, the new-item
/// penalty, then the ranking.
fn board(input: &Value, set_entries: &[ArbitrageScannerSetEntry]) -> Vec<Opportunity> {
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
    rank_and_diversify(opportunities, &config)
}

#[test]
fn market_fixtures_match_without_a_database() {
    let dir: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/market-fixtures");
    let mut cases: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("market fixtures folder")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("input.json").is_file())
        .collect();
    cases.sort();
    assert!(!cases.is_empty());
    let mut failures = Vec::new();
    for case in cases {
        let input: Value =
            serde_json::from_str(&std::fs::read_to_string(case.join("input.json")).unwrap()).unwrap();
        let actual = serde_json::to_string_pretty(&run_case(&input)).unwrap() + "\n";
        let expected = std::fs::read_to_string(case.join("expected.json")).unwrap_or_default();
        if actual != expected {
            let out = std::env::temp_dir().join(format!(
                "warstonks-core-market-{}.actual.json",
                case.file_name().unwrap().to_string_lossy()
            ));
            std::fs::write(&out, &actual).unwrap();
            failures.push(format!("{} (actual written to {})", case.display(), out.display()));
        }
    }
    assert!(failures.is_empty(), "fixtures differ:\n{}", failures.join("\n"));
}
