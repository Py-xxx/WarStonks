//! "Import from AlecaFrame": the player's buy and sell history from AlecaFrame, into the trade log.
//!
//! AlecaFrame keeps trade history only on its server (`/api/stats/public?token=…`, the player's
//! public link); its local app data holds the inventory, not trades. So this is the one place the
//! app still calls AlecaFrame's API, and only when the user clicks Import: the polling that got
//! the app refused with 503s (removed in August, plan §1) does not come back.
//!
//! De-duplication is not done here. The rows go through `trades::apply_detected_trade_entries`,
//! the single write path the game log and the WFM import share, whose matching rule is written
//! up on `trades::cross_source_match_distance` and `trades::append_trade_entries_counted`.
//! What this module guarantees is **deterministic ids**, byte for byte the scheme of the old
//! "Migrate from Alecaframe" (March–August 2026), so re-imports and trades migrated back then are
//! recognised as already in the log.

use anyhow::{anyhow, Context, Result};
use serde::Deserialize;
use sha2::Digest;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::trades::PortfolioTradeLogEntry;

pub const TRADE_SOURCE_ALECAFRAME: &str = "alecaframe";
const PLATINUM_ITEM_NAME: &str = "/AF_Special/Platinum";
/// `publicParts` bit for "trades are public" (AlecaFrame's `PublicLinkParts`).
const PUBLIC_PART_TRADES: i64 = 1;

/// The part of AlecaFrame's `PlayerStatsData` the import reads.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlecaframeTradePayload {
    #[serde(default)]
    pub trades: Vec<AlecaframeTrade>,
    /// Bit flags of what the link shares; `None` when the server leaves it out.
    #[serde(default)]
    pub public_parts: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlecaframeTrade {
    /// Kept verbatim: it is part of the row id.
    pub ts: String,
    /// 0 sale, 1 purchase, 2 item-for-item ("Trade").
    #[serde(rename = "type")]
    pub trade_type: i64,
    #[serde(default)]
    pub total_plat: Option<i64>,
    /// Items the player gave.
    #[serde(default)]
    pub tx: Vec<AlecaframeTradeItem>,
    /// Items the player received.
    #[serde(default)]
    pub rx: Vec<AlecaframeTradeItem>,
    /// The other player. Shown as a multi-item trade's label, like the game log's partner.
    #[serde(default)]
    pub user: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlecaframeTradeItem {
    /// The game's unique name (`/Lotus/…`), or `/AF_Special/Platinum`.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub cnt: i64,
    /// -1 for items without a rank.
    #[serde(default = "unranked")]
    pub rank: i64,
}

fn unranked() -> i64 {
    -1
}

/// A catalog match for an AlecaFrame item: (slug, English name, image).
pub type ResolvedTradeItem = (String, String, Option<String>);

pub fn parse_payload(body: &str) -> Result<AlecaframeTradePayload> {
    serde_json::from_str(body).context("failed to read AlecaFrame's trade history")
}

/// `Err` with a message for the user when the link does not share trades: an empty history
/// would otherwise read as "nothing to import".
pub fn ensure_trades_are_public(payload: &AlecaframeTradePayload) -> Result<()> {
    match payload.public_parts {
        Some(parts) if parts & PUBLIC_PART_TRADES == 0 && payload.trades.is_empty() => Err(anyhow!(
            "This AlecaFrame link doesn't share trades. In AlecaFrame, include Trades in your public link, then import again."
        )),
        _ => Ok(()),
    }
}

fn is_platinum(item: &AlecaframeTradeItem) -> bool {
    item.name.as_deref() == Some(PLATINUM_ITEM_NAME)
}

fn item_path(item: &AlecaframeTradeItem) -> &str {
    item.name.as_deref().unwrap_or_default()
}

/// The last path segment, readable: `/Lotus/…/NovaPrimeChassisComponent` → `NovaPrimeChassisComponent`.
fn prettify_name(value: &str) -> String {
    value
        .trim()
        .rsplit('/')
        .next()
        .unwrap_or(value)
        .replace('_', " ")
}

/// The old migrate's group id. Do not change: rows imported with it must keep matching.
fn stable_trade_group_id(
    username: &str,
    direction: &str,
    timestamp: &str,
    total_platinum: i64,
    item_keys: &[String],
) -> String {
    let seed = format!(
        "{username}|{direction}|{timestamp}|{total_platinum}|{}",
        item_keys.join("|")
    );
    let digest = sha2::Sha256::digest(seed.as_bytes());
    format!("af-group-{}", hex::encode(&digest[..12]))
}

/// The old migrate's row id. Do not change, for the same reason.
fn stable_trade_row_id(group_id: &str, sort_order: usize, item_key: &str) -> String {
    let seed = format!("{group_id}|{sort_order}|{item_key}");
    let digest = sha2::Sha256::digest(seed.as_bytes());
    format!("af-trade-{}", hex::encode(&digest[..12]))
}

/// Splits a trade's platinum across its items by quantity; the parts always sum to the total.
fn allocated_row_totals(total_platinum: i64, unit_counts: &[i64]) -> Vec<i64> {
    let total_units = unit_counts.iter().map(|units| (*units).max(0)).sum::<i64>();
    if total_units <= 0 {
        return vec![0; unit_counts.len()];
    }
    let base = total_platinum.div_euclid(total_units);
    let mut remainder = total_platinum.rem_euclid(total_units);
    unit_counts
        .iter()
        .map(|units| {
            let units = (*units).max(0);
            let extra = remainder.min(units);
            remainder -= extra;
            base * units + extra
        })
        .collect()
}

/// Converts AlecaFrame's history into trade-log rows, one per item, oldest trade first.
///
/// * **Only purchases and sales.** Item-for-item trades (type 2) have no price, and a "sale"
///   that also received items, or paid platinum out, is not a clean sale: skipped, as the game
///   log's converter skips them.
/// * The platinum total is split across a multi-item trade by quantity and marked as an
///   automatic split, exactly like a game-log group, so the log asks the user to price it.
/// * An item the catalog does not know keeps AlecaFrame's name and an empty slug, as the game
///   log does; the trade is still recorded.
pub fn trade_log_entries_from_payload(
    username: &str,
    payload: &AlecaframeTradePayload,
    resolve: &dyn Fn(&AlecaframeTradeItem) -> Option<ResolvedTradeItem>,
) -> Vec<PortfolioTradeLogEntry> {
    let mut trades: Vec<&AlecaframeTrade> = payload.trades.iter().collect();
    trades.sort_by(|left, right| left.ts.cmp(&right.ts));

    let mut entries = Vec::new();
    for trade in trades {
        let (order_type, goods, platinum_side, other_side) = match trade.trade_type {
            0 => ("sell", &trade.tx, &trade.rx, &trade.tx),
            1 => ("buy", &trade.rx, &trade.tx, &trade.rx),
            _ => continue,
        };
        // Platinum must flow one way only, and nothing but platinum may come back for the goods.
        if other_side.iter().any(is_platinum) || platinum_side.iter().any(|item| !is_platinum(item)) {
            continue;
        }
        let Some(occurred_at) = OffsetDateTime::parse(trade.ts.trim(), &Rfc3339).ok() else {
            continue;
        };
        let closed_at = occurred_at.format(&Rfc3339).unwrap_or_else(|_| trade.ts.clone());

        // Same order of fallbacks as the old migrate, because the total is part of the id.
        let total_platinum = trade.total_plat.unwrap_or_else(|| {
            platinum_side
                .iter()
                .filter(|item| is_platinum(item))
                .map(|item| item.cnt.max(0))
                .sum()
        });
        let items: Vec<&AlecaframeTradeItem> = goods
            .iter()
            .filter(|item| !is_platinum(item) && item.cnt > 0)
            .collect();
        if items.is_empty() || total_platinum <= 0 {
            continue;
        }

        let item_keys: Vec<String> = items.iter().map(|item| item_path(item).to_string()).collect();
        let is_group = items.len() > 1;
        let group_id = is_group.then(|| {
            stable_trade_group_id(username, order_type, &trade.ts, total_platinum, &item_keys)
        });
        let quantities: Vec<i64> = items.iter().map(|item| item.cnt.max(1)).collect();
        let shares = allocated_row_totals(total_platinum, &quantities);
        let partner = trade
            .user
            .as_deref()
            .map(str::trim)
            .filter(|user| !user.is_empty())
            .map(str::to_string);

        for (index, item) in items.iter().enumerate() {
            let resolved = resolve(item);
            let item_name = resolved
                .as_ref()
                .map(|(_, name, _)| name.clone())
                .or_else(|| item.display_name.clone().filter(|name| !name.trim().is_empty()))
                .unwrap_or_else(|| prettify_name(item_path(item)));
            let quantity = quantities[index];
            let share = shares[index];
            let id = match &group_id {
                Some(group_id) => stable_trade_row_id(group_id, index, item_path(item)),
                None => stable_trade_row_id(
                    &format!("af-single-{order_type}-{}", trade.ts),
                    0,
                    item_path(item),
                ),
            };

            entries.push(PortfolioTradeLogEntry {
                id,
                item_name,
                slug: resolved.as_ref().map(|(slug, _, _)| slug.clone()).unwrap_or_default(),
                image_path: resolved.and_then(|(_, _, image)| image),
                order_type: order_type.to_string(),
                source: TRADE_SOURCE_ALECAFRAME.to_string(),
                platinum: share / quantity,
                quantity,
                rank: (item.rank >= 0).then_some(item.rank),
                closed_at: closed_at.clone(),
                updated_at: closed_at.clone(),
                profit: None,
                margin: None,
                status: None,
                keep_item: false,
                group_id: group_id.clone(),
                group_label: group_id.as_ref().and(partner.clone()),
                group_total_platinum: is_group.then_some(total_platinum),
                group_item_count: is_group.then_some(items.len() as i64),
                allocation_total_platinum: Some(share),
                group_sort_order: is_group.then_some(index as i64),
                allocation_mode: None,
                cost_basis_confidence: None,
                cost_basis_label: None,
                matched_cost: None,
                matched_quantity: None,
                matched_buy_count: 0,
                matched_buy_rows: Vec::new(),
                set_component_rows: Vec::new(),
                profit_formula: None,
                duplicate_risk: false,
            });
        }
    }
    entries
}

fn import_alecaframe_trade_log_inner(
    app: &tauri::AppHandle,
    username: &str,
    public_link: Option<&str>,
    mark_open_kept: bool,
) -> Result<crate::trades::DetectedTradeOutcome> {
    let username = username.trim();
    if username.is_empty() {
        return Err(anyhow!("Sign in to Warframe.Market first: the trade log belongs to your account."));
    }
    let settings = crate::settings::load_settings_inner(app)?;
    if !settings.alecaframe.enabled {
        return Err(anyhow!("Turn on AlecaFrame in Settings first."));
    }
    let link = public_link
        .map(str::trim)
        .filter(|link| !link.is_empty())
        .map(str::to_string)
        .or(settings.alecaframe.trade_import_link)
        .ok_or_else(|| anyhow!("Paste your AlecaFrame public link to import."))?;
    let token = crate::settings::extract_public_token(&link)
        .ok_or_else(|| anyhow!("That doesn't look like an AlecaFrame public link."))?;

    // One request per click, through the shared cache and back-off.
    let body = crate::settings::fetch_public_stats_body_cached(
        &token,
        crate::settings::PUBLIC_STATS_MAX_AGE,
    )?;
    let payload = parse_payload(&body)?;
    ensure_trades_are_public(&payload)?;

    let catalog = crate::item_catalog_v2::open_catalog_v2_readonly(app)?;
    let lookup = |query: &str| {
        crate::item_catalog_v2::lookup_traded_item(&catalog, query)
            .ok()
            .flatten()
    };
    let resolve = |item: &AlecaframeTradeItem| {
        lookup(item_path(item))
            .or_else(|| item.display_name.as_deref().and_then(lookup))
            .map(|found| (found.slug, found.name_en, found.preferred_image))
    };
    let entries = trade_log_entries_from_payload(username, &payload, &resolve);

    // No session start: an import is history. Nothing notifies, nothing touches the watchlist or
    // a listing the user has up today.
    let outcome = crate::trades::apply_detected_trade_entries(
        app,
        username,
        &entries,
        TRADE_SOURCE_ALECAFRAME,
        None,
        mark_open_kept,
    )?;
    crate::settings::remember_alecaframe_trade_import_link(
        app,
        &crate::settings::build_public_link(&token),
    )?;
    Ok(outcome)
}

/// `async` and off the main thread: a network request, then SQLite.
#[tauri::command]
pub async fn import_alecaframe_trade_log(
    app: tauri::AppHandle,
    username: String,
    public_link: Option<String>,
    mark_open_kept: bool,
) -> Result<crate::trades::DetectedTradeOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || {
        import_alecaframe_trade_log_inner(
            &app,
            &username,
            public_link.as_deref(),
            mark_open_kept,
        )
        .map_err(|error| {
            crate::error_log::log_feature_error_best_effort(
                &app,
                "trade-log",
                "alecaframe-import",
                "Import from AlecaFrame failed.",
                &error,
            );
            format!("{error:#}")
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    //! Fixtures are synthetic, built from AlecaFrame's documented format (`PlayerStatsData`):
    //! no real player's history, no network.
    use super::*;
    use crate::trades::{append_trade_entries_counted_for_test, TradeAppendCounts};

    const USER: &str = "Tester";
    const EELOG: &str = crate::ee_log_shadow::TRADE_SOURCE_EELOG;

    fn plat(count: i64) -> serde_json::Value {
        serde_json::json!({ "name": PLATINUM_ITEM_NAME, "displayName": null, "cnt": count, "rank": -1 })
    }

    fn goods(path: &str, count: i64, rank: i64) -> serde_json::Value {
        serde_json::json!({ "name": path, "displayName": null, "cnt": count, "rank": rank })
    }

    fn sale(ts: &str, items: Vec<serde_json::Value>, platinum: i64) -> serde_json::Value {
        serde_json::json!({ "ts": ts, "type": 0, "totalPlat": null, "tx": items, "rx": [plat(platinum)], "user": "Buyer" })
    }

    fn purchase(ts: &str, items: Vec<serde_json::Value>, platinum: i64) -> serde_json::Value {
        serde_json::json!({ "ts": ts, "type": 1, "totalPlat": null, "tx": [plat(platinum)], "rx": items, "user": "Seller" })
    }

    const CHASSIS: &str = "/Lotus/Types/Recipes/WarframeRecipes/NovaPrimeChassisComponent";
    const NOVA_BP: &str = "/Lotus/Types/Recipes/WarframeRecipes/NovaPrimeBlueprint";
    const NOVA_HELMET: &str = "/Lotus/Types/Recipes/WarframeRecipes/NovaPrimeHelmetComponent";
    const MOLECULAR: &str = "/Lotus/Powersuits/AntiMatter/MolecularPrimeAugmentCard";
    const WISP_SYSTEMS: &str = "/Lotus/Types/Recipes/WarframeRecipes/WispPrimeSystemsComponent";

    /// The catalog, for the five items the fixture trades.
    fn resolve(item: &AlecaframeTradeItem) -> Option<ResolvedTradeItem> {
        let (slug, name) = match item.name.as_deref()? {
            CHASSIS => ("nova_prime_chassis_blueprint", "Nova Prime Chassis Blueprint"),
            NOVA_BP => ("nova_prime_blueprint", "Nova Prime Blueprint"),
            NOVA_HELMET => ("nova_prime_neuroptics_blueprint", "Nova Prime Neuroptics Blueprint"),
            MOLECULAR => ("molecular_prime", "Molecular Prime"),
            WISP_SYSTEMS => ("wisp_prime_systems_blueprint", "Wisp Prime Systems Blueprint"),
            _ => return None,
        };
        Some((slug.to_string(), name.to_string(), None))
    }

    /// One afternoon of trading, as AlecaFrame reports it:
    /// T1 chassis sold 34p · T2 Molecular Prime 10p · T3 the same again 2 min later (another
    /// buyer) · T4 the same again at 11:30 · T5 two Wisp systems bought for 30p while the app
    /// was closed · T6 two Nova parts sold together for 50p · T7 an item-for-item swap.
    fn alecaframe_history() -> AlecaframeTradePayload {
        let body = serde_json::json!({
            "lastUpdate": "2026-03-06T18:00:00Z",
            "publicParts": 255,
            "trades": [
                sale("2026-03-06T11:30:00.0000001Z", vec![goods(MOLECULAR, 1, 0)], 10),
                sale("2026-03-06T10:00:00.8900411Z", vec![goods(CHASSIS, 1, -1)], 34),
                sale("2026-03-06T11:00:00.5000000Z", vec![goods(MOLECULAR, 1, 0)], 10),
                sale("2026-03-06T11:02:00.2500000Z", vec![goods(MOLECULAR, 1, 0)], 10),
                purchase("2026-03-06T14:00:00.0000000Z", vec![goods(WISP_SYSTEMS, 2, -1)], 30),
                sale("2026-03-06T12:00:00.1234567Z", vec![goods(NOVA_BP, 1, -1), goods(NOVA_HELMET, 1, -1)], 50),
                { "ts": "2026-03-06T13:00:00Z", "type": 2, "totalPlat": null,
                  "tx": [goods(CHASSIS, 1, -1)], "rx": [goods(NOVA_BP, 1, -1)], "user": "Swapper" },
            ],
        });
        parse_payload(&body.to_string()).expect("fixture parses")
    }

    fn row(id: &str, source: &str, side: &str, slug: &str, name: &str, quantity: i64, unit: i64, at: &str) -> PortfolioTradeLogEntry {
        let mut entry = trade_log_entries_from_payload(
            USER,
            &parse_payload(&serde_json::json!({ "trades": [sale(at, vec![goods(CHASSIS, quantity, -1)], unit * quantity)] }).to_string()).unwrap(),
            &resolve,
        )
        .remove(0);
        entry.id = id.to_string();
        entry.source = source.to_string();
        entry.order_type = side.to_string();
        entry.slug = slug.to_string();
        entry.item_name = name.to_string();
        entry.platinum = unit;
        entry.allocation_total_platinum = None;
        entry
    }

    /// What the game log recorded (the app was closed for T5). The parser's shape: one row per
    /// item, a group for a multi-item trade, ids from the session key. T1's name did not resolve.
    fn game_log_rows() -> Vec<PortfolioTradeLogEntry> {
        let molecular = |key: &str, at: &str| {
            let mut entry = row(&format!("ee-{key}-sell-0"), EELOG, "sell", "molecular_prime", "Molecular Prime", 1, 10, at);
            entry.rank = Some(0);
            entry
        };
        let t2 = molecular("s|3600", "2026-03-06T11:00:02Z");
        let t3 = molecular("s|3720", "2026-03-06T11:02:01Z");
        let t4 = molecular("s|5400", "2026-03-06T11:30:01Z");
        let t1 = row("ee-s|0-sell-0", EELOG, "sell", "", "NOVA PRIME CHASSIS BLUEPRINT", 1, 34, "2026-03-06T10:00:03Z");
        let mut t6 = vec![
            row("ee-s|7200-sell-0", EELOG, "sell", "nova_prime_blueprint", "Nova Prime Blueprint", 1, 25, "2026-03-06T12:00:02Z"),
            row("ee-s|7200-sell-1", EELOG, "sell", "nova_prime_neuroptics_blueprint", "Nova Prime Neuroptics Blueprint", 1, 25, "2026-03-06T12:00:02Z"),
        ];
        for (index, entry) in t6.iter_mut().enumerate() {
            entry.group_id = Some("s|7200".to_string());
            entry.group_total_platinum = Some(50);
            entry.group_item_count = Some(2);
            entry.group_sort_order = Some(index as i64);
        }
        let mut rows = vec![t1, t2, t3, t4];
        rows.extend(t6);
        rows
    }

    /// Warframe.Market's closed orders: the listing price, the close time (minutes after the
    /// trade), and the WFM name. Only T1 and T5 went through a listing.
    fn wfm_rows() -> Vec<PortfolioTradeLogEntry> {
        vec![
            row("wfm-order-1", "wfm", "sell", "nova_prime_chassis_blueprint", "Nova Prime Chassis Blueprint", 1, 35, "2026-03-06T10:02:10Z"),
            row("wfm-order-2", "wfm", "buy", "wisp_prime_systems_blueprint", "Wisp Prime Systems Blueprint", 2, 15, "2026-03-06T14:03:00Z"),
        ]
    }

    fn trades_in(ledger: &[PortfolioTradeLogEntry]) -> usize {
        let mut groups = std::collections::HashSet::new();
        ledger
            .iter()
            .filter(|entry| entry.group_id.as_ref().map_or(true, |group| groups.insert((entry.source.clone(), group.clone()))))
            .count()
    }

    #[test]
    fn converts_purchases_and_sales_and_skips_item_for_item_swaps() {
        let entries = trade_log_entries_from_payload(USER, &alecaframe_history(), &resolve);

        // T1, T2, T3, T4, T5 one row each; T6 two rows; T7 none.
        assert_eq!(entries.len(), 7);
        assert!(entries.windows(2).all(|pair| pair[0].closed_at <= pair[1].closed_at), "oldest first");
        assert!(entries.iter().all(|entry| entry.source == TRADE_SOURCE_ALECAFRAME));

        let chassis = &entries[0];
        assert_eq!((chassis.order_type.as_str(), chassis.slug.as_str()), ("sell", "nova_prime_chassis_blueprint"));
        assert_eq!((chassis.platinum, chassis.quantity, chassis.rank), (34, 1, None));
        assert_eq!(chassis.closed_at, "2026-03-06T10:00:00.8900411Z");
        assert_eq!(chassis.group_id, None, "one item is not a group");

        let wisp = entries.iter().find(|entry| entry.order_type == "buy").unwrap();
        assert_eq!((wisp.quantity, wisp.platinum, wisp.allocation_total_platinum), (2, 15, Some(30)));

        let molecular = entries.iter().find(|entry| entry.slug == "molecular_prime").unwrap();
        assert_eq!(molecular.rank, Some(0), "a rank-0 mod keeps its rank");

        let group: Vec<_> = entries.iter().filter(|entry| entry.group_id.is_some()).collect();
        assert_eq!(group.len(), 2);
        assert_eq!(group[0].group_label.as_deref(), Some("Buyer"), "labelled with the other player");
        assert_eq!(group.iter().map(|entry| entry.allocation_total_platinum.unwrap()).sum::<i64>(), 50);
        assert_eq!(group[0].allocation_mode, None, "an automatic split, so the log asks for prices");
    }

    /// Rows the old "Migrate from Alecaframe" wrote before August must be recognised, so the ids
    /// are pinned to values computed independently from that scheme.
    #[test]
    fn ids_match_the_old_migrate_byte_for_byte() {
        let entries = trade_log_entries_from_payload(USER, &alecaframe_history(), &resolve);
        assert_eq!(entries[0].id, "af-trade-0c68af542ea93102866fd3f3");
        let group: Vec<_> = entries.iter().filter(|entry| entry.group_id.is_some()).collect();
        assert_eq!(group[0].group_id.as_deref(), Some("af-group-0b7db6bba86e0c7ce7d6d393"));
        assert_eq!(group[0].id, "af-trade-44238ed77ced2a77024ccdb2");
        assert_eq!(group[1].id, "af-trade-70fd913a2a4c353479807fa3");
    }

    #[test]
    fn an_unknown_item_is_still_recorded_under_alecaframes_name() {
        let payload = parse_payload(
            &serde_json::json!({ "trades": [sale("2026-03-06T10:00:00Z", vec![goods("/Lotus/Types/New/ShinyThing", 1, -1)], 5)] }).to_string(),
        )
        .unwrap();
        let entries = trade_log_entries_from_payload(USER, &payload, &resolve);
        assert_eq!(entries.len(), 1);
        assert_eq!((entries[0].slug.as_str(), entries[0].item_name.as_str()), ("", "ShinyThing"));
    }

    #[test]
    fn mixed_or_unpriced_trades_are_not_clean_sales() {
        let payload = parse_payload(
            &serde_json::json!({ "trades": [
                // A "sale" that also received an item.
                { "ts": "2026-03-06T10:00:00Z", "type": 0, "tx": [goods(CHASSIS, 1, -1)], "rx": [plat(20), goods(NOVA_BP, 1, -1)] },
                // A sale with no platinum at all.
                { "ts": "2026-03-06T10:01:00Z", "type": 0, "tx": [goods(CHASSIS, 1, -1)], "rx": [] },
                // An unreadable timestamp.
                sale("yesterday", vec![goods(CHASSIS, 1, -1)], 10),
            ] })
            .to_string(),
        )
        .unwrap();
        assert!(trade_log_entries_from_payload(USER, &payload, &resolve).is_empty());
    }

    #[test]
    fn a_link_that_hides_trades_says_so() {
        let hidden = parse_payload(r#"{ "publicParts": 2, "trades": [] }"#).unwrap();
        assert!(ensure_trades_are_public(&hidden).is_err());
        let empty_but_shared = parse_payload(r#"{ "publicParts": 1, "trades": [] }"#).unwrap();
        assert!(ensure_trades_are_public(&empty_but_shared).is_ok());
        let unknown = parse_payload(r#"{ "trades": [] }"#).unwrap();
        assert!(ensure_trades_are_public(&unknown).is_ok());
    }

    /// The requirement: no duplicate trades, whichever source arrives first and however often
    /// each runs. Every order of the three sources, each run twice, ends with the same 6 trades
    /// (7 rows: T6 has two; T7 is a swap), and the second round adds nothing.
    #[test]
    fn every_order_of_sources_repeated_yields_each_trade_once() {
        let alecaframe = trade_log_entries_from_payload(USER, &alecaframe_history(), &resolve);
        let sources = [("alecaframe", alecaframe), ("eelog", game_log_rows()), ("wfm", wfm_rows())];
        let orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];

        for order in orders {
            let mut ledger: Vec<PortfolioTradeLogEntry> = Vec::new();
            for round in 0..2 {
                for &index in &order {
                    let (next, counts) = append_trade_entries_counted_for_test(&ledger, &sources[index].1);
                    if round == 1 {
                        assert_eq!(counts.added, 0, "{order:?}: re-running {} added rows", sources[index].0);
                    }
                    ledger = next;
                }
            }
            let names: Vec<_> = ledger.iter().map(|e| format!("{} {} {}", e.source, e.slug, e.closed_at)).collect();
            assert_eq!(trades_in(&ledger), 6, "{order:?}: {names:#?}");
            assert_eq!(ledger.len(), 7, "{order:?}: {names:#?}");
            // The three Molecular Prime sales are three trades, not one.
            assert_eq!(ledger.iter().filter(|e| e.slug == "molecular_prime").count(), 3, "{order:?}");
            assert_eq!(ledger.iter().filter(|e| e.order_type == "buy").count(), 1, "{order:?}");
        }
    }

    #[test]
    fn an_import_reports_what_was_new_and_what_was_already_logged() {
        let (ledger, _) = append_trade_entries_counted_for_test(&[], &game_log_rows());
        let alecaframe = trade_log_entries_from_payload(USER, &alecaframe_history(), &resolve);

        let (ledger, counts) = append_trade_entries_counted_for_test(&ledger, &alecaframe);
        // Only T5 (bought while the app was closed) is new; T1–T4 and T6 were seen live.
        assert_eq!(counts, TradeAppendCounts { added: 1, already_in_log: 5, needs_a_look: 0 });

        let (_, again) = append_trade_entries_counted_for_test(&ledger, &alecaframe);
        assert_eq!(again, TradeAppendCounts { added: 0, already_in_log: 6, needs_a_look: 0 });
    }

    /// A different price, a different time inside the window and differently written names are
    /// still one trade; a different rank is not.
    #[test]
    fn near_duplicates_merge_but_a_different_rank_does_not() {
        let alecaframe = trade_log_entries_from_payload(USER, &alecaframe_history(), &resolve);
        let chassis = vec![alecaframe[0].clone()];

        // WFM: 35p listing vs 34p paid, closed 2 min 10 s later, WFM's own name.
        let (_, counts) = append_trade_entries_counted_for_test(&wfm_rows()[..1], &chassis);
        assert_eq!(counts.already_in_log, 1);
        // Game log: the name in capitals and unresolved (no slug).
        let (_, counts) = append_trade_entries_counted_for_test(&game_log_rows()[..1], &chassis);
        assert_eq!(counts.already_in_log, 1);

        // A rank-3 copy of the mod at the same moment is a different item.
        let molecular: Vec<_> = alecaframe.iter().filter(|e| e.slug == "molecular_prime").take(1).cloned().collect();
        let mut ranked = row("wfm-r3", "wfm", "sell", "molecular_prime", "Molecular Prime", 1, 10, &molecular[0].closed_at);
        ranked.rank = Some(3);
        let (_, counts) = append_trade_entries_counted_for_test(&[ranked], &molecular);
        assert_eq!(counts.added, 1);
    }

    /// Two quick sales of one item, but only one source saw the second: the stored row may
    /// absorb one of them, never both.
    #[test]
    fn one_logged_trade_absorbs_at_most_one_import() {
        let alecaframe = trade_log_entries_from_payload(USER, &alecaframe_history(), &resolve);
        let quick_pair: Vec<_> = alecaframe
            .iter()
            .filter(|e| e.slug == "molecular_prime" && e.closed_at < "2026-03-06T11:10".to_string())
            .cloned()
            .collect();
        assert_eq!(quick_pair.len(), 2);
        let only_first = game_log_rows()[1..2].to_vec();

        let (ledger, counts) = append_trade_entries_counted_for_test(&only_first, &quick_pair);
        assert_eq!(counts, TradeAppendCounts { added: 1, already_in_log: 1, needs_a_look: 0 });
        assert_eq!(ledger.len(), 2);
    }

    /// Outside the window, the same item at the same price is another trade, from any source.
    #[test]
    fn the_same_trade_hours_later_is_another_trade() {
        let wfm = wfm_rows();
        let mut later = wfm[0].clone();
        later.id = "wfm-order-9".to_string();
        later.closed_at = "2026-03-06T16:00:00Z".to_string();
        let alecaframe = trade_log_entries_from_payload(USER, &alecaframe_history(), &resolve);
        let (_, counts) = append_trade_entries_counted_for_test(&[later], &alecaframe[..1]);
        assert_eq!(counts.added, 1);
    }

    /// A multi-item trade where only part matches is skipped whole, never imported as half a
    /// trade carrying part of the platinum.
    #[test]
    fn a_partly_matching_multi_item_trade_is_skipped_and_counted() {
        let alecaframe = trade_log_entries_from_payload(USER, &alecaframe_history(), &resolve);
        let group: Vec<_> = alecaframe.iter().filter(|e| e.group_id.is_some()).cloned().collect();
        let mut only_helmet = game_log_rows().pop().unwrap();
        only_helmet.group_id = None;

        let (ledger, counts) = append_trade_entries_counted_for_test(&[only_helmet], &group);
        assert_eq!(counts, TradeAppendCounts { added: 0, already_in_log: 0, needs_a_look: 1 });
        assert_eq!(ledger.len(), 1);
    }

    /// A WFM row per part and one in-game trade of both parts are the same sale.
    #[test]
    fn a_multi_item_trade_matches_separate_rows_of_another_source() {
        let alecaframe = trade_log_entries_from_payload(USER, &alecaframe_history(), &resolve);
        let group: Vec<_> = alecaframe.iter().filter(|e| e.group_id.is_some()).cloned().collect();
        let separate = vec![
            row("wfm-bp", "wfm", "sell", "nova_prime_blueprint", "Nova Prime Blueprint", 1, 30, "2026-03-06T12:01:00Z"),
            row("wfm-helm", "wfm", "sell", "nova_prime_neuroptics_blueprint", "Nova Prime Neuroptics Blueprint", 1, 30, "2026-03-06T12:01:30Z"),
        ];
        let (ledger, counts) = append_trade_entries_counted_for_test(&separate, &group);
        assert_eq!(counts.already_in_log, 1);
        assert_eq!(ledger.len(), 2);
    }
}
