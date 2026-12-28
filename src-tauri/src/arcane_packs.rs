//! Loid's arcane packs and the prices that decide which is worth opening (Scanners › Vosfor packs).
//!
//! The backend hands over facts: what every arcane costs, sells for and dissolves into, and what
//! each pack can drop. What to buy and what a pack earns is worked out in `lib/vosforPacks.ts`, so
//! the page's switches answer at once. No Warframe.Market call.

use std::collections::HashSet;

use anyhow::{ensure, Result};
use rusqlite::Connection;
use serde::Serialize;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::arcane_vosfor::{arcane_facts, copies_at_rank, Rarity};
use crate::sale_price::SalePrices;
use crate::{item_catalog_v2, market_observatory};

/// Pack id (named in `src/i18n`, pictured in `src/assets/packImages`), then per rarity: the chance in percent that one of its three arcanes has that rarity, and
/// the arcanes (Warframe.Market slugs) sharing it equally.
///
/// Neither Warframe.Market nor the catalog has this, so it ships with the app. Taken 2026-12-28 from
/// the Warframe wiki's Arcane Enhancement page; the packs older than Jade Shadows were checked
/// against the game's own data (warframe-public-export-plus). Descendia is left out: Roathe sells
/// it for Ignia, not for Vosfor.
#[rustfmt::skip]
const PACKS: &[(&str, &[(u32, &[&str])])] = &[
    ("cavia", &[
        (45, &[
            "melee_fortification", "melee_retaliation",
        ]),
        (50, &[
            "melee_animosity", "melee_exposure", "melee_influence", "melee_vortex",
        ]),
        (5, &[
            "melee_crescendo", "melee_duplicate",
        ]),
    ]),
    ("duviri", &[
        (45, &[
            "arcane_intention", "magus_aggress",
        ]),
        (50, &[
            "akimbo_slip_shot", "arcane_power_ramp", "primary_blight", "primary_exhilarate",
            "primary_obstruct", "secondary_outburst", "shotgun_vendetta",
        ]),
        (5, &[
            "arcane_reaper", "longbow_sharpshot", "secondary_shiver",
        ]),
    ]),
    ("eidolon", &[
        (40, &[
            "arcane_consequence", "arcane_ice", "arcane_momentum", "arcane_nullifier",
            "arcane_tempo", "arcane_warmth",
        ]),
        (35, &[
            "arcane_acceleration", "arcane_agility", "arcane_awakening", "arcane_deflection",
            "arcane_eruption", "arcane_guardian", "arcane_healing", "arcane_phantasm",
            "arcane_resistance", "arcane_strike", "arcane_trickery", "arcane_velocity",
            "arcane_victory",
        ]),
        (20, &[
            "arcane_aegis", "arcane_arachne", "arcane_avenger", "arcane_fury",
            "arcane_precision", "arcane_pulse", "arcane_rage", "arcane_ultimatum",
        ]),
        (5, &[
            "arcane_barrier", "arcane_energize", "arcane_grace",
        ]),
    ]),
    ("holdfasts", &[
        (100, &[
            "arcane_blessing", "arcane_rise", "cascadia_accuracy", "cascadia_empowered",
            "cascadia_flare", "cascadia_overcharge", "conjunction_voltage",
            "emergence_dissipate", "emergence_renewed", "emergence_savior", "eternal_eradicate",
            "eternal_logistics", "eternal_onslaught", "fractalized_reset", "molt_augmented",
            "molt_efficiency", "molt_reconstruct", "molt_vigor", "primary_frostbite",
        ]),
    ]),
    ("hollvania", &[
        (95, &[
            "arcane_bellicose", "arcane_camisado", "arcane_crepuscular", "arcane_impetus",
            "arcane_truculence", "melee_doughty", "primary_crux", "secondary_enervate",
        ]),
        (5, &[
            "arcane_escapist", "arcane_hot_shot", "arcane_universal_fallout",
        ]),
    ]),
    ("jade-shadows", &[
        (100, &[
            "arcane_battery", "arcane_ice_storm", "arcane_sculptor", "melee_afflictions",
            "melee_assimilation", "primary_compression", "secondary_cryogenic",
            "secondary_fortifier", "secondary_surge",
        ]),
    ]),
    ("necralisk", &[
        (100, &[
            "arcane_double_back", "arcane_steadfast", "primary_plated_round", "residual_boils",
            "residual_malodor", "residual_shock", "residual_viremia", "secondary_encumber",
            "secondary_kinship", "theorem_contagion", "theorem_demulcent", "theorem_infection",
        ]),
    ]),
    ("ostron", &[
        (60, &[
            "magus_husk", "magus_vigor", "virtuos_null", "virtuos_tempo",
        ]),
        (30, &[
            "exodia_triumph", "exodia_valor", "magus_cadence", "magus_cloud", "magus_replenish",
            "virtuos_fury", "virtuos_strike",
        ]),
        (10, &[
            "exodia_brave", "exodia_force", "exodia_hunt", "exodia_might", "magus_elevate",
            "magus_nourish", "virtuos_ghost", "virtuos_shadow",
        ]),
    ]),
    ("solaris", &[
        (60, &[
            "magus_accelerant", "magus_anomaly", "magus_drive", "magus_firewall",
            "magus_overload", "virtuos_spike", "virtuos_surge",
        ]),
        (30, &[
            "magus_glitch", "magus_repair", "virtuos_forge", "virtuos_trojan",
        ]),
        (10, &[
            "magus_destruct", "magus_lockdown", "magus_melt", "magus_revert", "pax_bolt",
            "pax_charge", "pax_seeker", "pax_soar",
        ]),
    ]),
    ("steel", &[
        (100, &[
            "arcane_blade_charger", "arcane_bodyguard", "arcane_pistoleer",
            "arcane_primary_charger", "arcane_tanker", "primary_deadhead", "primary_dexterity",
            "primary_merciless", "secondary_deadhead", "secondary_dexterity",
            "secondary_merciless",
        ]),
    ]),
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackArcane {
    pub item_key: String,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub rarity: Rarity,
    pub max_rank: i64,
    /// Unranked copies one at full rank takes.
    pub copies: i64,
    /// Vosfor for one unranked copy.
    pub vosfor: i64,
    /// Full rank: what buying one costs and what selling one brings. `None` when none sold in 30 days.
    pub cost: Option<f64>,
    pub sell: Option<f64>,
    pub sold_week: i64,
    pub unranked_sell: Option<f64>,
    pub unranked_sold_week: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackDrop {
    pub slug: String,
    /// Chance that one of the pack's three arcanes is this one.
    pub chance: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArcanePack {
    pub id: String,
    pub drops: Vec<PackDrop>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArcanePackBoard {
    /// How recent the sales are: the oldest price used, so it holds for every figure.
    pub through: Option<String>,
    pub arcanes: Vec<PackArcane>,
    pub packs: Vec<ArcanePack>,
}

fn packs() -> Vec<ArcanePack> {
    PACKS
        .iter()
        .map(|(id, rarities)| ArcanePack {
            id: (*id).to_string(),
            drops: rarities
                .iter()
                .flat_map(|(percent, slugs)| {
                    let chance = f64::from(*percent) / 100.0 / slugs.len() as f64;
                    slugs.iter().map(move |slug| PackDrop { slug: (*slug).to_string(), chance })
                })
                .collect(),
        })
        .collect()
}

fn build_arcane_packs(catalog: &Connection, prices: &mut SalePrices) -> Result<ArcanePackBoard> {
    let mut statement = catalog.prepare(
        "SELECT item_key, slug, name_en, preferred_image, max_rank FROM items
         WHERE item_family = 'arcane' AND max_rank > 0",
    )?;
    let mut rows = statement.query([])?;
    let mut arcanes = Vec::new();
    let mut through: Option<OffsetDateTime> = None;
    while let Some(row) = rows.next()? {
        let item_key: String = row.get(0)?;
        let slug: String = row.get(1)?;
        // Without its Vosfor an arcane can be neither bought for it nor dissolved.
        let Some((vosfor, rarity)) = arcane_facts(&slug) else { continue };
        let max_rank: i64 = row.get(4)?;
        let ranked = prices.get(&item_key, &format!("rank:{max_rank}"));
        let unranked = prices.get(&item_key, "rank:0");
        for sale in [ranked, unranked].into_iter().flatten() {
            through = Some(through.map_or(sale.through, |known| sale.through.min(known)));
        }
        arcanes.push(PackArcane {
            image_path: item_catalog_v2::item_image_or(&[Some(&item_key), Some(&slug)], row.get(3)?),
            name: row.get(2)?,
            rarity,
            max_rank,
            copies: copies_at_rank(max_rank),
            vosfor,
            cost: ranked.map(|sale| sale.median),
            sell: ranked.map(|sale| sale.sell),
            sold_week: ranked.map_or(0, |sale| sale.sold_week),
            unranked_sell: unranked.map(|sale| sale.sell),
            unranked_sold_week: unranked.map_or(0, |sale| sale.sold_week),
            item_key,
            slug,
        });
    }
    // The catalog always has some, so none means it is not ready, not that there are none.
    ensure!(!arcanes.is_empty(), "the item catalog holds no arcanes");
    // A drop the catalog does not know yet has no name or price; its chance goes unsold.
    let known: HashSet<&str> = arcanes.iter().map(|arcane| arcane.slug.as_str()).collect();
    let mut packs = packs();
    for pack in &mut packs {
        pack.drops.retain(|drop| known.contains(drop.slug.as_str()));
    }
    Ok(ArcanePackBoard {
        through: through.map(|at| at.format(&Rfc3339)).transpose()?,
        arcanes,
        packs,
    })
}

#[tauri::command]
pub async fn get_arcane_packs(app: tauri::AppHandle) -> Result<ArcanePackBoard, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let catalog = item_catalog_v2::open_catalog_v2_readonly(&app)?;
        let observatory = market_observatory::open_market_observatory_database(&app)?;
        build_arcane_packs(&catalog, &mut SalePrices::new(&observatory))
    })
    .await
    .map_err(|error| format!("failed to join arcane pack worker: {error}"))?
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arcane_prices::tests::{catalog, observatory};
    use time::macros::datetime;

    #[test]
    fn every_pack_adds_up_and_every_drop_has_its_vosfor() {
        let packs = packs();
        assert_eq!(packs.len(), 10);
        for pack in &packs {
            let total: f64 = pack.drops.iter().map(|drop| drop.chance).sum();
            assert!((total - 1.0).abs() < 1e-9, "{} adds up to {total}", pack.id);
            let slugs: HashSet<_> = pack.drops.iter().map(|drop| &drop.slug).collect();
            assert_eq!(slugs.len(), pack.drops.len(), "{} lists a drop twice", pack.id);
            for drop in &pack.drops {
                assert!(arcane_facts(&drop.slug).is_some(), "{} has no Vosfor", drop.slug);
            }
        }
    }

    #[test]
    fn carries_both_ranks_prices_and_skips_what_it_cannot_value() {
        let catalog = catalog(
            "INSERT INTO items VALUES ('s','arcane_sculptor','Arcane Sculptor','arcane',5,NULL,NULL);
             INSERT INTO items VALUES ('p','pax_charge','Pax Charge','arcane',3,NULL,NULL);
             INSERT INTO items VALUES ('new','arcane_unknown','Arcane Unknown','arcane',5,NULL,NULL);",
        );
        let sale = |variant: &str, day: u8, price: i64| {
            format!("INSERT INTO price_history_daily VALUES ('s','{variant}','closed','2026-12-{day}',10,{price},NULL,NULL,1);")
        };
        let observatory = observatory(
            &[sale("rank:5", 11, 200), sale("rank:5", 12, 200), sale("rank:5", 16, 160), sale("rank:0", 15, 6)].concat(),
        );
        let mut prices = SalePrices::at(&observatory, datetime!(2026-12-18 00:00 UTC));
        let board = build_arcane_packs(&catalog, &mut prices).unwrap();
        assert_eq!(board.arcanes.len(), 2);
        let sculptor = &board.arcanes[0];
        // Falling: still 200 to buy one this week, but only 160 to expect when selling.
        assert_eq!((sculptor.cost, sculptor.sell), (Some(200.0), Some(160.0)));
        assert_eq!((sculptor.unranked_sell, sculptor.unranked_sold_week), (Some(6.0), 10));
        assert_eq!((sculptor.copies, sculptor.vosfor), (21, 24));
        let pax = &board.arcanes[1];
        assert_eq!((pax.copies, pax.cost, pax.sold_week), (10, None, 0));
        // Drops the catalog does not know are left out, never shown nameless.
        let jade = board.packs.iter().find(|pack| pack.id == "jade-shadows").unwrap();
        assert_eq!(jade.drops.len(), 1);
        assert!((jade.drops[0].chance - 1.0 / 9.0).abs() < 1e-9);
    }

    /// The real board as JSON; run it as `arcane_prices::dump_arcane_prices` describes.
    #[test]
    #[ignore]
    fn dump_arcane_packs() {
        let (catalog, observatory, now) = crate::arcane_prices::tests::database_copies();
        let started = std::time::Instant::now();
        let board = build_arcane_packs(&catalog, &mut SalePrices::at(&observatory, now)).unwrap();
        eprintln!("{} arcanes in {:?}", board.arcanes.len(), started.elapsed());
        println!("{}", serde_json::to_string(&board).unwrap());
    }
}
