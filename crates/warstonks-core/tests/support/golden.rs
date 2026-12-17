//! The golden cases' runners: build the inputs from each case's `input.json` with no database,
//! exactly as the app's SQLite would hand them over, and run the crate. Shared by the native tests
//! (`tests/fixtures.rs`, `tests/market_fixtures.rs`) and the WASM build (`warstonks-core-wasm`,
//! feature `golden`), so both prove the same thing on their own platform.
#![allow(dead_code)]

/// The per-item cases (`fixtures/`): analysis, analytics at four ranges, the price model.
pub mod item {
    //! What SQLite would do to the inputs is reproduced here and nowhere else: statistics as
    //! stored (`stored_statistics_from_body`), the kept history's upserts, snapshots read back in
    //! `captured_at` order without their depth levels.
    use std::collections::BTreeMap;

    use serde_json::{json, Value};
    use time::{Duration, OffsetDateTime};
    use warstonks_core::*;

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

    /// The chart ranges each case records.
    pub const CHARTS: [(&str, &str); 4] = [("48h", "1h"), ("7d", "3h"), ("30d", "24h"), ("90d", "24h")];

    /// What the app would hand the core for one case: an `ItemInput` per chart range (in
    /// `CHARTS` order), and the analysis input (48h, with the item's facts and supply).
    pub fn case_inputs(input: &Value) -> (Vec<ItemInput>, ItemInput) {
        let case = load_case(input);
        let charts = CHARTS
            .iter()
            .map(|(domain, _)| item_input(&case, AnalyticsDomainKey::try_from(*domain).unwrap()))
            .collect();
        let item_details: ItemDetailSummary =
            serde_json::from_value(input["itemDetails"].clone()).expect("item details");
        let mut item = item_input(&case, AnalyticsDomainKey::FortyEightHours);
        item.supply = supply(&case, &item_details);
        item.item_details = Some(item_details);
        (charts, item)
    }

    pub fn run_case(input: &Value) -> Value {
        let (chart_inputs, item) = case_inputs(input);
        let mut charts = serde_json::Map::new();
        for ((domain, bucket), chart_input) in CHARTS.iter().zip(&chart_inputs) {
            let response = item_analytics(
                chart_input,
                AnalyticsDomainKey::try_from(*domain).unwrap(),
                AnalyticsBucketSizeKey::try_from(*bucket).unwrap(),
                ChartDetail::Full,
            )
            .expect("analytics");
            charts.insert(format!("{domain}/{bucket}"), serde_json::to_value(response).unwrap());
        }
        let output = analyze_item(&item).expect("analysis");

        json!({
            "analysis": output.analysis,
            "analytics": Value::Object(charts),
            "priceModel": price_model(&item.statistics, item.now),
        })
    }
}

/// The market case (`market-fixtures/`): set flips, relic ROI, the opportunities board.
pub mod market {
    use std::collections::{HashMap, HashSet};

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
        let f = |index: usize| row[index].as_f64();
        InternalStatsRow {
            // Midnight UTC of the day, as `parse_history_day` gives it.
            bucket_at: parse_timestamp(&format!("{day}T00:00:00Z")).expect("history day"),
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

    pub fn run_case(input: &Value) -> Value {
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
}
