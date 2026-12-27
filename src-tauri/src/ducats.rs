//! Ducats board — the raw facts behind "what should I turn into ducats, and what should I buy to
//! turn into ducats".
//!
//! Nothing here fetches and nothing here scores. It joins four things the app already holds:
//!
//! - **Ducat values and set makeup** from the v2 catalog (`items.ducats`, `set_parts`).
//! - **Prices** through [`market_observatory::cached_item_prices`]: what each part really sells
//!   for, from stored sales (`sale_price`). Pricing every prime part live would be ~1,000 WFM
//!   calls; this costs none.
//! - **Trades per day** from the relics.run backfill's `closed` volume over the last week — the
//!   honest answer to "how many of these can I actually buy".
//! - **Owned quantities** from `owned_set_components`, which AlecaFrame keeps in sync when it is
//!   connected and the manual inventory feeds otherwise.
//! - **Relic copies**: per part, how many copies the relics you hold are expected to drop
//!   (count × chance at each refinement), from `owned_relic_inventory_cache` and the catalog's
//!   relic reward tables. The scoring uses it to decide whether a part you are building a set
//!   with can be replaced by cracking, or should be kept.
//! - **Held relics**: each relic you hold, per refinement held, with that refinement's reward
//!   table, for the "relics for ducats" list (`buildRelicDucatRows` scores it).
//!
//! The scoring (set-aware owned valuation, ducats per plat, colour bands) lives in
//! `src/lib/ducats.ts`, where it is pure and tested, and where the bands can change without a
//! Rust rebuild.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::HashMap;
use time::format_description::well_known::Rfc3339;
use time::{Duration as TimeDuration, OffsetDateTime};

use crate::{item_catalog_v2, market_observatory};

/// How far back "trades per day" looks. A week smooths out the weekend swing without letting a
/// month-old spike stand in for today's market.
const VOLUME_WINDOW_DAYS: i64 = 7;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DucatBoardPart {
    pub item_key: String,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub quantity_in_set: i64,
    /// Null for set members Baro does not take (none in a prime set today, but the catalog says
    /// so per part, not per set).
    pub ducats: Option<i64>,
    pub buy_price: Option<f64>,
    pub sell_price: Option<f64>,
    pub live_price: bool,
    pub trades_per_day: Option<f64>,
    pub owned: i64,
    /// Copies your relics are expected to drop. `None` when the relic inventory has never been
    /// synced, so "no relics" and "unknown" stay apart.
    pub relic_copies: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DucatBoardSet {
    pub item_key: String,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub buy_price: Option<f64>,
    pub sell_price: Option<f64>,
    pub live_price: bool,
    pub trades_per_day: Option<f64>,
    pub parts: Vec<DucatBoardPart>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DucatBoardRelicReward {
    /// Warframe.Market slug of the drop.
    pub slug: String,
    /// Per-run chance at this refinement, as a percent.
    pub chance: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DucatBoardRelicRefinement {
    /// `intact` / `exceptional` / `flawless` / `radiant`.
    pub refinement: String,
    /// Copies held at this refinement; never 0.
    pub count: i64,
    pub rewards: Vec<DucatBoardRelicReward>,
}

/// A relic you hold, with the reward table of each refinement you hold it at.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DucatBoardRelic {
    /// `lith_a1_relic`.
    pub slug: String,
    /// `Lith A1`.
    pub name: String,
    pub refinements: Vec<DucatBoardRelicRefinement>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DucatBoard {
    pub computed_at: String,
    pub sets: Vec<DucatBoardSet>,
    /// The relics you hold; `None` when the relic inventory has never been synced.
    pub relics: Option<Vec<DucatBoardRelic>>,
}

struct CatalogPart {
    item_key: String,
    slug: String,
    name: String,
    image: Option<String>,
    quantity_in_set: i64,
    ducats: Option<i64>,
}

struct CatalogSet {
    item_key: String,
    slug: String,
    name: String,
    image: Option<String>,
    parts: Vec<CatalogPart>,
}

/// Every set with at least one part Baro takes, with its parts. In practice: every prime set.
fn load_ducat_sets(catalog: &Connection) -> Result<Vec<CatalogSet>> {
    let mut set_statement = catalog.prepare(
        "SELECT item_key, slug, name_en, preferred_image
         FROM items
         WHERE set_root = 1
         ORDER BY name_en",
    )?;
    let roots = set_statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut part_statement = catalog.prepare(
        "SELECT p.item_key, p.slug, p.name_en, p.preferred_image, sp.quantity_in_set, p.ducats
         FROM set_parts sp JOIN items p ON p.item_key = sp.part_key
         WHERE sp.set_key = ?1
         ORDER BY p.name_en",
    )?;

    let mut sets = Vec::new();
    for (item_key, slug, name, image) in roots {
        let parts = part_statement
            .query_map(params![item_key], |row| {
                Ok(CatalogPart {
                    item_key: row.get(0)?,
                    slug: row.get(1)?,
                    name: row.get(2)?,
                    image: row.get(3)?,
                    quantity_in_set: row.get::<_, i64>(4)?.max(1),
                    ducats: row.get::<_, Option<i64>>(5)?.filter(|value| *value > 0),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if parts.iter().any(|part| part.ducats.is_some()) {
            sets.push(CatalogSet { item_key, slug, name, image, parts });
        }
    }
    Ok(sets)
}

/// Owned quantity per item key, with slug as the fallback key for rows the catalog never
/// resolved (manual entries from before the v2 catalog).
fn load_owned(observatory: &Connection) -> Result<HashMap<String, i64>> {
    let mut statement = observatory.prepare(
        "SELECT component_item_key, component_slug, quantity
         FROM owned_set_components
         WHERE quantity > 0",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut owned = HashMap::new();
    for (item_key, slug, quantity) in rows {
        *owned.entry(item_key.unwrap_or(slug)).or_insert(0) += quantity;
    }
    Ok(owned)
}

/// The relics you hold, one entry per relic, each refinement you hold with its reward table.
/// `None` when the relic inventory has never been synced (no meta row): the board must not read
/// "never synced" as "holds no relics". A relic the catalog cannot place is left out.
fn load_held_relics(
    catalog: &Connection,
    observatory: &Connection,
) -> Result<Option<Vec<DucatBoardRelic>>> {
    let synced: Option<String> = observatory
        .query_row(
            "SELECT updated_at FROM owned_relic_inventory_meta
             WHERE cache_key = 'owned_relic_inventory'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if synced.is_none() {
        return Ok(None);
    }
    let mut statement = observatory.prepare(
        "SELECT relic_tier, relic_code, intact_count, exceptional_count, flawless_count, radiant_count
         FROM owned_relic_inventory_cache",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                [
                    ("intact", row.get::<_, i64>(2)?.max(0)),
                    ("exceptional", row.get::<_, i64>(3)?.max(0)),
                    ("flawless", row.get::<_, i64>(4)?.max(0)),
                    ("radiant", row.get::<_, i64>(5)?.max(0)),
                ],
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut relics = Vec::new();
    for (tier, code, counts) in rows {
        if counts.iter().all(|(_, count)| *count == 0) {
            continue;
        }
        let tier_label = title_case(tier.trim());
        let code_label = code.trim().to_ascii_uppercase();
        let name = format!("{tier_label} {code_label}");
        // Same lookup the relic inventory uses: "Lith A1 Relic" within its tier.
        let relic_key: Option<String> = catalog
            .query_row(
                "SELECT item_key FROM items
                 WHERE relic_tier = ?1 COLLATE NOCASE AND name_en = ?2 COLLATE NOCASE
                 LIMIT 1",
                params![tier.trim(), format!("{} {} Relic", tier.trim(), code.trim())],
                |row| row.get(0),
            )
            .optional()?;
        let Some(relic_key) = relic_key else {
            continue;
        };
        let mut refinements = Vec::new();
        for (refinement, raw_json) in item_catalog_v2::load_relic_variant_raw_json(catalog, &relic_key)? {
            let refinement = refinement.trim().to_ascii_lowercase();
            let held = counts
                .iter()
                .find(|(key, _)| *key == refinement)
                .map(|(_, count)| *count)
                .unwrap_or(0);
            if held == 0 {
                continue;
            }
            refinements.push(DucatBoardRelicRefinement {
                refinement,
                count: held,
                rewards: parse_rewards(&raw_json),
            });
        }
        if refinements.is_empty() {
            continue;
        }
        relics.push(DucatBoardRelic {
            slug: format!(
                "{}_{}_relic",
                tier.trim().to_ascii_lowercase(),
                code.trim().to_ascii_lowercase()
            ),
            name,
            refinements,
        });
    }
    Ok(Some(relics))
}

fn title_case(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect(),
        None => String::new(),
    }
}

/// Every reward in one relic variant's raw JSON that names a Warframe.Market item, with its
/// chance as a percent.
fn parse_rewards(raw_json: &str) -> Vec<DucatBoardRelicReward> {
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(raw_json) else {
        return Vec::new();
    };
    let Some(rewards) = payload.get("rewards").and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    rewards
        .iter()
        .filter_map(|reward| {
            let slug = reward
                .pointer("/item/warframeMarket/urlName")
                .and_then(|value| value.as_str())?;
            let chance = reward.get("chance").and_then(|value| value.as_f64())?;
            Some(DucatBoardRelicReward {
                slug: slug.to_string(),
                chance: chance.clamp(0.0, 100.0),
            })
        })
        .collect()
}

/// Expected copies per reward slug from the relics you hold: for each relic, the count at each
/// refinement × the reward's chance there.
fn relic_copies(relics: &[DucatBoardRelic]) -> HashMap<String, f64> {
    let mut copies = HashMap::<String, f64>::new();
    for relic in relics {
        for refinement in &relic.refinements {
            for reward in &refinement.rewards {
                *copies.entry(reward.slug.clone()).or_insert(0.0) +=
                    refinement.count as f64 * reward.chance / 100.0;
            }
        }
    }
    copies
}

/// The first day inside the volume window, as `price_history_daily` spells days.
fn volume_window_start(now: OffsetDateTime) -> String {
    (now - TimeDuration::days(VOLUME_WINDOW_DAYS)).date().to_string()
}

/// How many distinct days the window actually holds. On a fresh install the backfill may still
/// be arriving; dividing a two-day total by seven would undercount every item by 3.5×.
fn days_in_window(observatory: &Connection, window_start: &str) -> Result<i64> {
    let days: i64 = observatory.query_row(
        "SELECT COUNT(DISTINCT day) FROM price_history_daily
         WHERE order_type = 'closed' AND day >= ?1",
        params![window_start],
        |row| row.get(0),
    )?;
    Ok(days)
}

/// Average closed trades per day over the window. Days with no row traded nothing, which is
/// why the divisor is the window's day count and not this item's row count.
fn trades_per_day(
    observatory: &Connection,
    item_key: &str,
    window_start: &str,
    window_days: i64,
) -> Result<Option<f64>> {
    if window_days <= 0 {
        return Ok(None);
    }
    let total: Option<f64> = observatory.query_row(
        "SELECT SUM(volume) FROM price_history_daily
         WHERE item_key = ?1 AND variant_key = 'base' AND order_type = 'closed' AND day >= ?2",
        params![item_key, window_start],
        |row| row.get(0),
    )?;
    Ok(Some(total.unwrap_or(0.0) / window_days as f64))
}

fn round_tenth(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

pub(crate) fn build_ducat_board(app: &tauri::AppHandle) -> Result<DucatBoard> {
    let catalog = item_catalog_v2::open_catalog_v2_readonly(app)?;
    let observatory = market_observatory::open_market_observatory_database(app)?;
    build_ducat_board_from(&catalog, &observatory)
}

/// The board from two open connections, so it can be exercised against a copy of a real
/// database without an `AppHandle`.
fn build_ducat_board_from(catalog: &Connection, observatory: &Connection) -> Result<DucatBoard> {
    let now = OffsetDateTime::now_utc();
    let window_start = volume_window_start(now);
    let window_days = days_in_window(observatory, &window_start)?;
    let owned = load_owned(observatory)?;
    let held_relics = load_held_relics(catalog, observatory)?;
    let relic_copies = held_relics.as_deref().map(relic_copies);

    let mut prices = crate::sale_price::SalePrices::new(observatory);
    let mut price_for = |item_key: &str| -> Result<(Option<f64>, Option<f64>, bool, Option<f64>)> {
        let found = market_observatory::cached_item_prices(observatory, &mut prices, item_key)?;
        let volume = trades_per_day(observatory, item_key, &window_start, window_days)?;
        Ok(match found {
            Some(found) => (found.buy, found.sell, found.live, volume.map(round_tenth)),
            None => (None, None, false, volume.map(round_tenth)),
        })
    };

    let mut sets = Vec::new();
    for set in load_ducat_sets(catalog)? {
        let (set_buy, set_sell, set_live, set_volume) = price_for(&set.item_key)?;
        let mut parts = Vec::with_capacity(set.parts.len());
        for part in set.parts {
            let (buy, sell, live, volume) = price_for(&part.item_key)?;
            let owned_quantity = owned
                .get(&part.item_key)
                .or_else(|| owned.get(&part.slug))
                .copied()
                .unwrap_or(0);
            let part_relic_copies = relic_copies
                .as_ref()
                .map(|copies| copies.get(&part.slug).copied().unwrap_or(0.0));
            parts.push(DucatBoardPart {
                image_path: item_catalog_v2::item_image_or(
                    &[Some(part.item_key.as_str()), Some(part.slug.as_str())],
                    part.image,
                ),
                item_key: part.item_key,
                slug: part.slug,
                name: part.name,
                quantity_in_set: part.quantity_in_set,
                ducats: part.ducats,
                buy_price: buy,
                sell_price: sell,
                live_price: live,
                trades_per_day: volume,
                owned: owned_quantity,
                relic_copies: part_relic_copies,
            });
        }
        sets.push(DucatBoardSet {
            image_path: item_catalog_v2::item_image_or(
                &[Some(set.item_key.as_str()), Some(set.slug.as_str())],
                set.image,
            ),
            item_key: set.item_key,
            slug: set.slug,
            name: set.name,
            buy_price: set_buy,
            sell_price: set_sell,
            live_price: set_live,
            trades_per_day: set_volume,
            parts,
        });
    }

    Ok(DucatBoard {
        computed_at: now.format(&Rfc3339)?,
        sets,
        relics: held_relics,
    })
}

#[tauri::command]
pub async fn get_ducat_board(app: tauri::AppHandle) -> Result<DucatBoard, String> {
    tauri::async_runtime::spawn_blocking(move || build_ducat_board(&app))
        .await
        .map_err(|error| format!("failed to join ducat board worker: {error}"))?
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history_db() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE price_history_daily (
                   item_key TEXT, variant_key TEXT, order_type TEXT, day TEXT, volume REAL
                 );",
            )
            .unwrap();
        connection
    }

    #[test]
    fn trades_per_day_divides_by_the_days_the_window_holds_not_the_item_rows() {
        let db = history_db();
        // Three days of data exist; the item traded on only two of them.
        for (key, day, volume) in [
            ("chassis", "2026-12-08", 6.0),
            ("chassis", "2026-12-10", 3.0),
            ("other", "2026-12-09", 1.0),
        ] {
            db.execute(
                "INSERT INTO price_history_daily VALUES (?1, 'base', 'closed', ?2, ?3)",
                params![key, day, volume],
            )
            .unwrap();
        }
        let days = days_in_window(&db, "2026-12-04").unwrap();
        assert_eq!(days, 3);
        assert_eq!(trades_per_day(&db, "chassis", "2026-12-04", days).unwrap(), Some(3.0));
        assert_eq!(trades_per_day(&db, "never-traded", "2026-12-04", days).unwrap(), Some(0.0));
    }

    #[test]
    fn trades_per_day_is_unknown_when_no_history_has_arrived() {
        let db = history_db();
        assert_eq!(trades_per_day(&db, "chassis", "2026-12-04", 0).unwrap(), None);
    }

    /// Writes the board built from real databases to `WARSTONKS_DUCAT_DUMP`. Point it at copies:
    /// `WARSTONKS_DUCAT_CATALOG=… WARSTONKS_DUCAT_OBSERVATORY=… WARSTONKS_DUCAT_DUMP=out.json
    /// cargo test --lib ducats::tests::dump_board -- --ignored`
    #[test]
    #[ignore]
    fn dump_board() {
        let catalog = Connection::open(std::env::var("WARSTONKS_DUCAT_CATALOG").unwrap()).unwrap();
        let observatory =
            Connection::open(std::env::var("WARSTONKS_DUCAT_OBSERVATORY").unwrap()).unwrap();
        let board = build_ducat_board_from(&catalog, &observatory).unwrap();
        std::fs::write(
            std::env::var("WARSTONKS_DUCAT_DUMP").unwrap(),
            serde_json::to_string(&board).unwrap(),
        )
        .unwrap();
    }

    fn relic_dbs() -> (Connection, Connection) {
        let catalog = Connection::open_in_memory().unwrap();
        catalog
            .execute_batch(
                "CREATE TABLE items (item_key TEXT, relic_tier TEXT, name_en TEXT);
                 CREATE TABLE wfstat_relic_variants (item_key TEXT, refinement TEXT, raw_json TEXT);
                 INSERT INTO items VALUES ('relic-a1', 'Lith', 'Lith A1 Relic');",
            )
            .unwrap();
        let reward = |chance: f64| {
            format!(
                r#"{{"rewards":[{{"chance":{chance},"item":{{"warframeMarket":{{"urlName":"wisp_prime_neuroptics_blueprint"}}}}}}]}}"#
            )
        };
        for (refinement, chance) in [("intact", 25.33), ("radiant", 16.67)] {
            catalog
                .execute(
                    "INSERT INTO wfstat_relic_variants VALUES ('relic-a1', ?1, ?2)",
                    params![refinement, reward(chance)],
                )
                .unwrap();
        }
        let observatory = Connection::open_in_memory().unwrap();
        observatory
            .execute_batch(
                "CREATE TABLE owned_relic_inventory_meta (cache_key TEXT, updated_at TEXT);
                 CREATE TABLE owned_relic_inventory_cache (
                   relic_tier TEXT, relic_code TEXT, intact_count INTEGER, exceptional_count INTEGER,
                   flawless_count INTEGER, radiant_count INTEGER, total_count INTEGER
                 );",
            )
            .unwrap();
        (catalog, observatory)
    }

    #[test]
    fn relic_copies_sum_count_times_chance_across_refinements() {
        let (catalog, observatory) = relic_dbs();
        observatory
            .execute_batch(
                "INSERT INTO owned_relic_inventory_meta VALUES ('owned_relic_inventory', '2026-12-11');
                 INSERT INTO owned_relic_inventory_cache VALUES ('lith', 'a1', 2, 0, 0, 3, 5);",
            )
            .unwrap();
        let relics = load_held_relics(&catalog, &observatory).unwrap().unwrap();
        assert_eq!(relics.len(), 1);
        assert_eq!(relics[0].name, "Lith A1");
        assert_eq!(relics[0].slug, "lith_a1_relic");
        // Only the refinements held, each with its own chances.
        let held: Vec<(&str, i64, f64)> = relics[0]
            .refinements
            .iter()
            .map(|entry| (entry.refinement.as_str(), entry.count, entry.rewards[0].chance))
            .collect();
        assert_eq!(held, vec![("intact", 2, 25.33), ("radiant", 3, 16.67)]);
        let copies = relic_copies(&relics);
        // 2 × 25.33% + 3 × 16.67% = 1.0067
        let neuro = copies["wisp_prime_neuroptics_blueprint"];
        assert!((neuro - 1.0067).abs() < 1e-9, "{neuro}");
    }

    #[test]
    fn relic_copies_are_unknown_until_the_relic_inventory_has_synced() {
        let (catalog, observatory) = relic_dbs();
        assert!(load_held_relics(&catalog, &observatory).unwrap().is_none());
        observatory
            .execute(
                "INSERT INTO owned_relic_inventory_meta VALUES ('owned_relic_inventory', '2026-12-11')",
                [],
            )
            .unwrap();
        assert_eq!(load_held_relics(&catalog, &observatory).unwrap(), Some(Vec::new()));
    }

    #[test]
    fn the_window_starts_a_week_back_in_the_history_day_format() {
        let now = OffsetDateTime::parse("2026-12-11T15:00:00Z", &Rfc3339).unwrap();
        assert_eq!(volume_window_start(now), "2026-12-04");
    }
}
