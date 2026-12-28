//! Every rank 5 arcane with what buying one usually costs, cheapest first (Scanners › Arcanes).
//!
//! The price is [`sale_price`](crate::sale_price)'s 7-day median sale at rank 5, the same "costs"
//! the rest of the app shows. Everything comes from the catalog and the sales already stored: no
//! Warframe.Market call.

use anyhow::{ensure, Result};
use rusqlite::Connection;
use serde::Serialize;
use time::format_description::well_known::Rfc3339;

use crate::arcane_vosfor::rank_five_vosfor;
use crate::sale_price::SalePrices;
use crate::{item_catalog_v2, market_observatory};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArcanePrice {
    pub item_key: String,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    /// `None` when nothing sold in the last 30 days: unknown, never 0.
    pub price: Option<f64>,
    pub sold_week: Option<i64>,
    /// What dissolving it at rank 5 gives. `None` for an arcane newer than our table.
    pub vosfor: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArcanePriceList {
    /// How recent the sales are: the oldest of the rows, so it holds for every price shown.
    pub through: Option<String>,
    pub arcanes: Vec<ArcanePrice>,
}

/// Warframe.Market tags the Peculiar mods as arcanes too; only their game path tells them apart.
fn build_arcane_prices(catalog: &Connection, prices: &mut SalePrices) -> Result<ArcanePriceList> {
    let mut statement = catalog.prepare(
        "SELECT item_key, slug, name_en, preferred_image FROM items
         WHERE item_family = 'arcane' AND max_rank = 5
           AND COALESCE(game_ref, '') NOT LIKE '%/Peculiars/%'",
    )?;
    let mut rows = statement.query([])?;
    let mut arcanes = Vec::new();
    let mut through = None;
    while let Some(row) = rows.next()? {
        let item_key: String = row.get(0)?;
        let slug: String = row.get(1)?;
        let sale = prices.get(&item_key, "rank:5");
        if let Some(sale) = sale {
            through = Some(through.map_or(sale.through, |known| sale.through.min(known)));
        }
        arcanes.push(ArcanePrice {
            image_path: item_catalog_v2::item_image_or(&[Some(&item_key), Some(&slug)], row.get(3)?),
            name: row.get(2)?,
            price: sale.map(|sale| sale.median),
            sold_week: sale.map(|sale| sale.sold_week),
            vosfor: rank_five_vosfor(&slug),
            item_key,
            slug,
        });
    }
    // The catalog always has some, so none means it is not ready, not that there are none.
    ensure!(!arcanes.is_empty(), "the item catalog holds no rank 5 arcanes");
    arcanes.sort_by(|left, right| {
        let price = |arcane: &ArcanePrice| arcane.price.unwrap_or(f64::INFINITY);
        price(left).total_cmp(&price(right)).then_with(|| left.name.cmp(&right.name))
    });
    Ok(ArcanePriceList {
        through: through.map(|at| at.format(&Rfc3339)).transpose()?,
        arcanes,
    })
}

#[tauri::command]
pub async fn get_arcane_prices(app: tauri::AppHandle) -> Result<ArcanePriceList, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let catalog = item_catalog_v2::open_catalog_v2_readonly(&app)?;
        let observatory = market_observatory::open_market_observatory_database(&app)?;
        build_arcane_prices(&catalog, &mut SalePrices::new(&observatory))
    })
    .await
    .map_err(|error| format!("failed to join arcane price worker: {error}"))?
    .map_err(|error| error.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use time::macros::datetime;

    pub(crate) fn catalog(items: &str) -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(&format!(
                "CREATE TABLE items (item_key TEXT, slug TEXT, name_en TEXT, item_family TEXT, max_rank INTEGER, preferred_image TEXT, game_ref TEXT);
                 {items}"
            ))
            .unwrap();
        connection
    }

    pub(crate) fn observatory(sales: &str) -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(&format!(
                "CREATE TABLE stats_history (item_key TEXT, variant_key TEXT, source_kind TEXT, bucket_hours INTEGER, bucket_at INTEGER, volume REAL, median REAL, wa_price REAL, avg_price REAL);
                 CREATE TABLE stats_history_days (day TEXT, kind TEXT);
                 CREATE TABLE price_history_daily (item_key TEXT, variant_key TEXT, order_type TEXT, day TEXT, volume REAL, median REAL, wa_price REAL, avg_price REAL, bucket_days INTEGER);
                 CREATE TABLE statistics_cache (item_key TEXT, variant_key TEXT, domain_key TEXT, bucket_at TEXT, source_kind TEXT, volume REAL, median REAL, wa_price REAL, avg_price REAL, fetched_at TEXT);
                 INSERT INTO stats_history_days VALUES ('2026-12-16', 'closed');
                 {sales}"
            ))
            .unwrap();
        connection
    }

    #[test]
    fn lists_rank_five_arcanes_cheapest_first_with_unpriced_last() {
        let catalog = catalog(
            "INSERT INTO items VALUES ('unsold','arcane_unsold','Arcane Unsold','arcane',5,NULL,NULL);
             INSERT INTO items VALUES ('dear','arcane_energize','Arcane Energize','arcane',5,'dear.png',NULL);
             INSERT INTO items VALUES ('b','arcane_b','Arcane B','arcane',5,NULL,NULL);
             INSERT INTO items VALUES ('a','arcane_a','Arcane A','arcane',5,NULL,NULL);
             INSERT INTO items VALUES ('low','arcane_low','Arcane Low','arcane',3,NULL,NULL);
             INSERT INTO items VALUES ('peculiar','peculiar_bloom','Peculiar Bloom','arcane',5,NULL,'/Lotus/Upgrades/CosmeticEnhancers/Peculiars/FlowerPowerMod');
             INSERT INTO items VALUES ('mod','some_mod','Some Mod','mod',5,NULL,NULL);",
        );
        let sale = |key: &str, variant: &str, price: i64| {
            format!("INSERT INTO price_history_daily VALUES ('{key}','{variant}','closed','2026-12-15',10,{price},NULL,NULL,1);")
        };
        let observatory = observatory(
            &[
                sale("dear", "rank:5", 200),
                // Unranked copies sell for far less and must not leak in.
                sale("dear", "rank:0", 5),
                sale("unsold", "rank:0", 1),
                sale("a", "rank:5", 30),
                sale("b", "rank:5", 30),
                sale("low", "rank:3", 2),
                sale("mod", "rank:5", 3),
                sale("peculiar", "rank:5", 4),
            ]
            .concat(),
        );
        let mut prices = SalePrices::at(&observatory, datetime!(2026-12-18 00:00 UTC));
        let list = build_arcane_prices(&catalog, &mut prices).unwrap();
        let rows: Vec<_> = list
            .arcanes
            .iter()
            .map(|arcane| (arcane.slug.as_str(), arcane.price, arcane.sold_week, arcane.vosfor))
            .collect();
        assert_eq!(
            rows,
            [
                ("arcane_a", Some(30.0), Some(10), None),
                ("arcane_b", Some(30.0), Some(10), None),
                ("arcane_energize", Some(200.0), Some(10), Some(2058)),
                ("arcane_unsold", None, None, None),
            ]
        );
        assert_eq!(list.through.as_deref(), Some("2026-12-17T00:00:00Z"));
    }

    #[test]
    fn a_catalog_without_arcanes_is_an_error_not_an_empty_list() {
        let observatory = observatory("");
        let mut prices = SalePrices::new(&observatory);
        assert!(build_arcane_prices(&catalog(""), &mut prices).is_err());
    }

    /// Copies of the two databases, opened read-only, and the moment to price them at.
    pub(crate) fn database_copies() -> (Connection, Connection, time::OffsetDateTime) {
        let open = |name: &str| {
            Connection::open_with_flags(
                format!("file:{}?mode=ro&immutable=1", std::env::var(name).expect(name)),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
            )
            .unwrap()
        };
        let now = std::env::var("WARSTONKS_NOW").expect("WARSTONKS_NOW").parse().unwrap();
        (
            open("WARSTONKS_CATALOG"),
            open("WARSTONKS_DB"),
            time::OffsetDateTime::from_unix_timestamp(now).unwrap(),
        )
    }

    /// The real list as JSON, from copies of the two databases: `WARSTONKS_CATALOG=…
    /// WARSTONKS_DB=… WARSTONKS_NOW=<unix seconds> cargo test dump_arcane_prices -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn dump_arcane_prices() {
        let (catalog, observatory, now) = database_copies();
        let started = std::time::Instant::now();
        let list = build_arcane_prices(&catalog, &mut SalePrices::at(&observatory, now)).unwrap();
        eprintln!("{} arcanes in {:?}", list.arcanes.len(), started.elapsed());
        println!("{}", serde_json::to_string(&list).unwrap());
    }
}
