//! Detected trades layered over AlecaFrame's inventory snapshot.
//!
//! AlecaFrame only rewrites its data when the game fetches the inventory again, which in a long
//! dojo trading session can be hours. Every trade the log parser has seen **after** the snapshot's
//! own sync time is replayed on top of it: items leave and arrive, and platinum moves.
//!
//! Nothing is stored. The overlay is recomputed on every read, so when AlecaFrame's sync time
//! moves past a trade, that trade stops being applied and can never be counted twice.
//!
//! **Not for the set planner's owned parts.** Those already layer the trade ledger over the same
//! snapshot (`trades::rebuild_owned_set_components_from_trade_log`); applying this first would
//! subtract every trade twice.

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::alecaframe::{categorize, AlecaframeInventory, AlecaframeItem, RelicRefinement};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradedRow {
    pub name: String,
    pub quantity: i64,
    pub rank: Option<i64>,
    /// WFM slug, resolved when the trade was recorded. Platinum and unknown items have none.
    pub slug: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DetectedTrade {
    pub key: String,
    pub occurred_at: i64,
    pub platinum_in: i64,
    pub platinum_out: i64,
    pub giving: Vec<TradedRow>,
    pub getting: Vec<TradedRow>,
}

#[derive(Deserialize)]
struct Sides {
    giving: Vec<TradedRow>,
    getting: Vec<TradedRow>,
}

/// What the catalog knows about an item the snapshot does not hold yet.
#[derive(Debug, Clone)]
pub struct NewItem {
    pub item_key: String,
    pub name: String,
    pub game_ref: String,
    pub max_rank: Option<i64>,
    pub image_path: Option<String>,
}

/// Trades recorded after `since` (unix seconds), oldest first.
pub fn trades_since(connection: &Connection, since: i64) -> Result<Vec<DetectedTrade>> {
    let table_exists = connection
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'ee_log_trade_shadow'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !table_exists {
        return Ok(Vec::new());
    }

    let mut statement = connection
        .prepare(
            "SELECT trade_key, occurred_at, platinum_in, platinum_out, items_json
             FROM ee_log_trade_shadow
             WHERE occurred_at IS NOT NULL",
        )
        .context("failed to prepare the detected-trade read")?;
    let rows = statement.query_map(params![], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;

    let mut trades = Vec::new();
    for row in rows {
        let (key, occurred_at, platinum_in, platinum_out, items_json) = row?;
        // Compared as instants, not as strings: the stored precision varies.
        let Ok(occurred_at) = OffsetDateTime::parse(&occurred_at, &Rfc3339) else {
            continue;
        };
        if occurred_at.unix_timestamp() <= since {
            continue;
        }
        let Ok(sides) = serde_json::from_str::<Sides>(&items_json) else {
            continue;
        };
        trades.push(DetectedTrade {
            key,
            occurred_at: occurred_at.unix_timestamp(),
            platinum_in,
            platinum_out,
            giving: sides.giving,
            getting: sides.getting,
        });
    }
    trades.sort_by(|left, right| {
        left.occurred_at.cmp(&right.occurred_at).then_with(|| left.key.cmp(&right.key))
    });
    Ok(trades)
}

pub fn platinum_delta(trades: &[DetectedTrade]) -> i64 {
    trades.iter().map(|trade| trade.platinum_in - trade.platinum_out).sum()
}

/// A relic named with its refinement in the trade window. Unmarked relics are Intact.
fn refinement_in(name: &str) -> RelicRefinement {
    let name = name.to_ascii_lowercase();
    if name.contains("radiant") {
        RelicRefinement::Radiant
    } else if name.contains("flawless") {
        RelicRefinement::Flawless
    } else if name.contains("exceptional") {
        RelicRefinement::Exceptional
    } else {
        RelicRefinement::Intact
    }
}

fn refinement_suffix(refinement: RelicRefinement) -> &'static str {
    match refinement {
        RelicRefinement::Intact => "Bronze",
        RelicRefinement::Exceptional => "Silver",
        RelicRefinement::Flawless => "Gold",
        RelicRefinement::Radiant => "Platinum",
    }
}

/// Is this inventory row the same goods as the traded one? Rank must match exactly: selling a
/// ranked arcane must not remove an unranked one.
fn same_goods(item: &AlecaframeItem, slug: &str, row: &TradedRow) -> bool {
    item.slug == slug
        && item.rank.unwrap_or(0) == row.rank.unwrap_or(0)
        && item.refinement.is_none_or(|refinement| refinement == refinement_in(&row.name))
}

fn remove(items: &mut [AlecaframeItem], slug: &str, row: &TradedRow) {
    let mut left = row.quantity.max(0);
    for item in items.iter_mut().filter(|item| same_goods(item, slug, row)) {
        let taken = left.min(item.count.max(0));
        item.count -= taken;
        left -= taken;
        if left == 0 {
            break;
        }
    }
}

fn add(
    items: &mut Vec<AlecaframeItem>,
    slug: &str,
    row: &TradedRow,
    lookup: &dyn Fn(&str) -> Option<NewItem>,
) {
    let quantity = row.quantity.max(0);
    if let Some(item) = items.iter_mut().find(|item| same_goods(item, slug, row)) {
        item.count += quantity;
        return;
    }
    let Some(found) = lookup(slug) else {
        return;
    };
    let category = categorize(&found.game_ref);
    let refinement = found
        .game_ref
        .contains("/Projections/")
        .then(|| refinement_in(&row.name));
    items.push(AlecaframeItem {
        unique_name: match refinement {
            Some(refinement) => format!("{}{}", found.game_ref, refinement_suffix(refinement)),
            None => found.game_ref.clone(),
        },
        name: found.name,
        slug: slug.to_string(),
        item_key: found.item_key,
        count: quantity,
        rank: found.max_rank.map(|_| row.rank.unwrap_or(0)),
        max_rank: found.max_rank,
        refinement,
        image_path: found.image_path,
        bucket: "Traded".to_string(),
        category,
    });
}

/// Replays `trades` (already limited to those after the snapshot) onto it.
pub fn apply(
    inventory: &mut AlecaframeInventory,
    trades: &[DetectedTrade],
    lookup: &dyn Fn(&str) -> Option<NewItem>,
) {
    for trade in trades {
        for row in &trade.giving {
            if let Some(slug) = &row.slug {
                remove(&mut inventory.items, slug, row);
            }
        }
        for row in &trade.getting {
            if let Some(slug) = &row.slug {
                add(&mut inventory.items, slug, row, lookup);
            }
        }
    }
    inventory.items.retain(|item| item.count > 0);
    inventory.account.platinum = (inventory.account.platinum + platinum_delta(trades)).max(0);
    inventory.pending_trade_count = trades.len();
}

/// The catalog read behind [`apply`]'s `lookup`.
pub fn catalog_item(catalog: &Connection, slug: &str) -> Option<NewItem> {
    catalog
        .query_row(
            "SELECT item_key, name_en, game_ref, max_rank, preferred_image
             FROM items WHERE slug = ?1",
            params![slug],
            |row| {
                Ok(NewItem {
                    item_key: row.get(0)?,
                    name: row.get(1)?,
                    game_ref: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    max_rank: row.get(3)?,
                    image_path: row.get(4)?,
                })
            },
        )
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alecaframe::{AlecaframeAccount, ItemCategory};

    fn item(slug: &str, count: i64, rank: Option<i64>) -> AlecaframeItem {
        AlecaframeItem {
            unique_name: format!("/Lotus/{slug}/{}", rank.unwrap_or(0)),
            name: slug.to_string(),
            slug: slug.to_string(),
            item_key: format!("key-{slug}"),
            count,
            rank,
            max_rank: rank.map(|_| 5),
            refinement: None,
            image_path: None,
            bucket: "MiscItems".to_string(),
            category: ItemCategory::Blueprint,
        }
    }

    fn inventory(items: Vec<AlecaframeItem>) -> AlecaframeInventory {
        AlecaframeInventory {
            account: AlecaframeAccount {
                platinum: 100,
                credits: 0,
                fusion_points: 0,
                prime_tokens: 0,
                mastery_rank: 0,
                trades_remaining: 0,
            },
            last_inventory_sync: Some(1_000),
            items,
            untradable_count: 0,
            pending_trade_count: 0,
            revision: String::new(),
        }
    }

    fn row(name: &str, slug: Option<&str>, quantity: i64, rank: Option<i64>) -> TradedRow {
        TradedRow { name: name.to_string(), slug: slug.map(String::from), quantity, rank }
    }

    fn trade(giving: Vec<TradedRow>, getting: Vec<TradedRow>, plat_in: i64, plat_out: i64) -> DetectedTrade {
        DetectedTrade {
            key: "t".to_string(),
            occurred_at: 2_000,
            platinum_in: plat_in,
            platinum_out: plat_out,
            giving,
            getting,
        }
    }

    fn counts(inventory: &AlecaframeInventory) -> Vec<(String, Option<i64>, i64)> {
        inventory.items.iter().map(|i| (i.slug.clone(), i.rank, i.count)).collect()
    }

    fn no_catalog(_: &str) -> Option<NewItem> {
        None
    }

    #[test]
    fn a_sale_takes_the_item_and_adds_the_platinum() {
        let mut held = inventory(vec![item("barrel", 2, None), item("stock", 1, None)]);
        let sale = trade(
            vec![row("Barrel", Some("barrel"), 1, None), row("Stock", Some("stock"), 1, None)],
            vec![row("Platinum", None, 30, None)],
            30,
            0,
        );
        apply(&mut held, &[sale], &no_catalog);
        assert_eq!(counts(&held), vec![("barrel".to_string(), None, 1)]);
        assert_eq!(held.account.platinum, 130);
        assert_eq!(held.pending_trade_count, 1);
    }

    #[test]
    fn selling_a_ranked_copy_leaves_other_ranks_alone() {
        let mut held = inventory(vec![item("arcane", 3, Some(0)), item("arcane", 1, Some(5))]);
        let sale = trade(vec![row("Arcane", Some("arcane"), 1, Some(5))], vec![], 80, 0);
        apply(&mut held, &[sale], &no_catalog);
        assert_eq!(counts(&held), vec![("arcane".to_string(), Some(0), 3)]);
    }

    #[test]
    fn a_purchase_of_something_not_held_adds_a_row_from_the_catalog() {
        let mut held = inventory(vec![]);
        let buy = trade(
            vec![row("Platinum", None, 15, None)],
            vec![row("Lith C11 Relic [RADIANT]", Some("lith_c11_relic"), 2, None)],
            0,
            15,
        );
        apply(&mut held, &[buy], &|slug| {
            Some(NewItem {
                item_key: format!("key-{slug}"),
                name: "Lith C11 Relic".to_string(),
                game_ref: "/Lotus/Types/Game/Projections/T1VoidProjectionX".to_string(),
                max_rank: None,
                image_path: None,
            })
        });
        assert_eq!(held.items.len(), 1);
        assert_eq!(held.items[0].count, 2);
        assert_eq!(held.items[0].category, ItemCategory::Relic);
        assert_eq!(held.items[0].refinement, Some(RelicRefinement::Radiant));
        assert!(held.items[0].unique_name.ends_with("Platinum"));
        assert_eq!(held.account.platinum, 85);
    }

    #[test]
    fn only_trades_after_the_snapshot_are_read() {
        let connection = Connection::open_in_memory().unwrap();
        assert!(trades_since(&connection, 0).unwrap().is_empty(), "no table yet");
        connection
            .execute_batch(
                "CREATE TABLE ee_log_trade_shadow (
                   trade_key TEXT, occurred_at TEXT, platinum_in INTEGER,
                   platinum_out INTEGER, items_json TEXT);",
            )
            .unwrap();
        let sides = r#"{"giving":[{"name":"Barrel","quantity":1,"rank":null,"maxRank":null,"slug":"barrel"}],"getting":[]}"#;
        for (key, at) in [("old", "2026-12-03T10:00:00Z"), ("new", "2026-12-03T10:00:30.5Z")] {
            connection
                .execute(
                    "INSERT INTO ee_log_trade_shadow VALUES (?1, ?2, 10, 0, ?3)",
                    params![key, at, sides],
                )
                .unwrap();
        }
        let since = OffsetDateTime::parse("2026-12-03T10:00:00Z", &Rfc3339).unwrap().unix_timestamp();
        let found = trades_since(&connection, since).unwrap();
        assert_eq!(found.iter().map(|t| t.key.as_str()).collect::<Vec<_>>(), vec!["new"]);
        assert_eq!(found[0].giving[0].slug.as_deref(), Some("barrel"));
    }
}
