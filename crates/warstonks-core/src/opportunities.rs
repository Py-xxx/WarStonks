//! Market-wide opportunity scoring (`/opportunities`): set flips, the new-item penalty and the
//! board's ranking. The personal plays (sets you own parts of, holdings, listings) stay in the app:
//! they need the user's inventory and orders.
#![allow(unused_imports)]

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// A single, actionable, explained play surfaced on the Opportunities board. Every detector emits
/// this shape, so the board, scoring, and UI never need to special-case a detector.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Opportunity {
    /// Stable id (e.g. `set-complete:wisp_prime_set`) for dedupe / dismiss / live-update.
    pub id: String,
    /// Stable key for the underlying SUBJECT (a set, a holding) that survives the recommendation
    /// changing — e.g. `set:wisp_prime_set` stays the same whether the play is complete/sell/flip.
    /// Pins track this, so a pinned "complete set" auto-becomes "sell set" once you own the parts.
    pub subject_key: String,
    pub category: String,
    /// i18n key for the title; the frontend interpolates `title_params` into it. Kept as a key
    /// instead of a pre-formatted English string so the UI can render it in any app language.
    pub title_key: String,
    pub title_params: HashMap<String, String>,
    pub subtitle_key: Option<String>,
    pub subtitle_params: HashMap<String, String>,
    pub set_slug: Option<String>,
    pub image_path: Option<String>,
    /// Estimated plat you gain by acting (meaning depends on `value_basis`).
    pub est_value: i64,
    /// Upfront plat needed to act (buy missing parts / the basket). 0 for sell/reprice/farm plays.
    /// Drives the "what can I afford" budget filter.
    pub cost: i64,
    /// `profit` (complete & sell), `liquidation` (sell parts you hold).
    pub value_basis: String,
    /// When the underlying prices were last computed (the scan time) — for a freshness indicator.
    pub priced_at: Option<String>,
    /// 0..1 — how much to trust the numbers (data freshness / liquidity / price completeness).
    pub confidence: f64,
    pub confidence_label: String,
    /// `persistent` | `expiring` | `timed` — set plays are persistent for now.
    pub urgency: String,
    /// The WHY — structured so the UI renders chips and the user can sanity-check.
    pub reasons: Vec<OpportunityReason>,
    pub actions: Vec<OpportunityAction>,
    /// Ranking score. Currently `est_value * confidence`; the future Strategy tab feeds weights in.
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OpportunityReason {
    /// Semantic icon key the frontend maps to a glyph (`inventory` | `market` | `relics` | `math`).
    pub icon: String,
    pub text_key: String,
    pub text_params: HashMap<String, String>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OpportunityAction {
    /// `buyPart` | `sellPart` | `sellSet` | `farmRelic` | `openWfm`.
    pub kind: String,
    pub label_key: String,
    pub label_params: HashMap<String, String>,
    pub item_slug: Option<String>,
    pub item_name: Option<String>,
    /// Suggested whisper / list price in plat, when applicable.
    pub price: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct EvalConfig {
    /// Only suggest *completion* when at most this many distinct parts are missing (≈ "close").
    pub max_missing_distinct: i64,
    /// Ignore opportunities worth less than this.
    pub min_value_plat: f64,
    /// A held position must be up at least this fraction of its cost to flag a "good exit".
    pub holding_min_profit_pct: f64,
    /// …and up at least this many plat in absolute terms.
    pub holding_min_profit_plat: i64,
    /// A speculative set flip (buy all parts → sell set) needs at least this ROI to be worth it.
    pub flip_min_roi_pct: f64,
    /// …and at least this liquidity (0–100) so the set actually sells.
    pub flip_min_liquidity: f64,
    /// An active listing is "overpriced" once it's at least this ratio above where the item sells.
    pub reprice_overpriced_ratio: f64,
    /// …and at least this many plat above it (ignore tiny gaps).
    pub reprice_min_gap: i64,
    /// A held, unlisted position is "stale" once it's been sitting at least this many days.
    pub stale_hold_min_days: i64,
    /// Max cards on the board — a quest board, not a data dump.
    pub board_cap: usize,
    /// Per-category weight decay each time a category is picked, so the board interleaves play
    /// types instead of showing all set-completions then all sells. 1.0 = pure score order; lower
    /// = more variety. The future Strategy tab tunes this.
    pub diversity_factor: f64,
}

impl Default for EvalConfig {
    fn default() -> Self {
        // Balanced defaults; the future Strategy tab will let the user tune these.
        Self {
            max_missing_distinct: 2,
            min_value_plat: 15.0,
            holding_min_profit_pct: 0.25,
            holding_min_profit_plat: 15,
            flip_min_roi_pct: 0.35,
            flip_min_liquidity: 45.0,
            reprice_overpriced_ratio: 1.15,
            reprice_min_gap: 5,
            stale_hold_min_days: 21,
            board_cap: 15,
            diversity_factor: 0.7,
        }
    }
}

/// A speculative set flip (own none of it; buy all parts, build, sell the set), for the market
/// "lucky find" detector.
#[derive(Debug, Clone)]
pub struct FlipInput {
    pub set_slug: String,
    pub set_name: String,
    pub image_path: Option<String>,
    pub component_count: i64,
    /// Cost to buy the whole basket of parts now.
    pub basket_entry_cost: Option<f64>,
    /// What the assembled set sells for.
    pub set_sell_price: Option<f64>,
    pub liquidity: f64,
}

/// Flags a set whose parts are cheap enough vs. the assembled set to flip for profit. Speculative
/// (you must buy every part), so it's gated hard on ROI + liquidity and rated low confidence.
pub fn evaluate_set_flip(flip: &FlipInput, config: &EvalConfig) -> Option<Opportunity> {
    let cost = flip.basket_entry_cost?;
    let sell = flip.set_sell_price?;
    if cost <= 0.0 {
        return None;
    }
    let margin = sell - cost;
    let roi = margin / cost;
    if margin < config.min_value_plat
        || roi < config.flip_min_roi_pct
        || flip.liquidity < config.flip_min_liquidity
    {
        return None;
    }

    // Discounted vs. owned-item plays — full-basket execution risk + it's not personal.
    let confidence = ((flip.liquidity / 100.0) * 0.7).clamp(0.0, 0.7);
    let est_value = round_plat(margin);

    Some(Opportunity {
        id: format!("set-flip:{}", flip.set_slug),
        subject_key: format!("set:{}", flip.set_slug),
        category: "flip".into(),
        title_key: "opp.flipTitle".into(),
        title_params: params(&[("name", flip.set_name.clone())]),
        subtitle_key: Some("opp.flipSubtitle".into()),
        subtitle_params: params(&[("n", flip.component_count.to_string())]),
        set_slug: Some(flip.set_slug.clone()),
        image_path: flip.image_path.clone(),
        est_value,
        cost: round_plat(cost),
        value_basis: "profit".into(),
        priced_at: None,
        confidence,
        confidence_label: confidence_label(confidence).into(),
        urgency: "persistent".into(),
        reasons: vec![
            OpportunityReason {
                icon: "math".into(),
                text_key: "opp.reasonPartsCostVsSell".into(),
                text_params: params(&[
                    ("cost", round_plat(cost).to_string()),
                    ("sell", round_plat(sell).to_string()),
                    ("roi", ((roi * 100.0).round() as i64).to_string()),
                ]),
                source: "market".into(),
            },
            OpportunityReason {
                icon: "market".into(),
                text_key: "opp.reasonSpeculative".into(),
                text_params: HashMap::new(),
                source: "market".into(),
            },
        ],
        actions: vec![OpportunityAction {
            kind: "viewItem".into(),
            label_key: "opp.actionViewSetAnalysis".into(),
            label_params: HashMap::new(),
            item_slug: Some(flip.set_slug.clone()),
            item_name: Some(flip.set_name.clone()),
            price: Some(round_plat(sell)),
        }],
        score: est_value as f64 * confidence,
    })
}

/// Builds a param map for an i18n key from `(name, value)` pairs — used for `title_params`,
/// `subtitle_params`, `text_params`, and `label_params` so the frontend can interpolate the
/// English-language key into the user's chosen app language.
pub fn params(pairs: &[(&str, String)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect()
}

pub fn confidence_label(confidence: f64) -> &'static str {
    if confidence >= 0.75 {
        "High"
    } else if confidence >= 0.45 {
        "Medium"
    } else {
        "Low"
    }
}

pub fn round_plat(value: f64) -> i64 {
    value.round() as i64
}

/// Orders the board for a quest-board feel: highest value first, but interleaving categories so a
/// run of high-value set-completions doesn't bury every sell/snipe play. Each time a category is
/// picked its remaining items are weighted down by `diversity_factor`, so a much-higher-value
/// category can still repeat — variety, not rigid round-robin. Capped at `board_cap`.
pub fn rank_and_diversify(opportunities: Vec<Opportunity>, config: &EvalConfig) -> Vec<Opportunity> {
    let mut remaining = opportunities;
    let mut picked = Vec::with_capacity(remaining.len().min(config.board_cap));
    let mut picks_per_category: HashMap<String, i32> = HashMap::new();

    while !remaining.is_empty() && picked.len() < config.board_cap {
        let best = remaining
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                let weight =
                    |opp: &Opportunity| {
                        let n = *picks_per_category.get(&opp.category).unwrap_or(&0);
                        opp.score * config.diversity_factor.powi(n)
                    };
                weight(a)
                    .partial_cmp(&weight(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(index, _)| index);

        let Some(index) = best else { break };
        let opportunity = remaining.remove(index);
        *picks_per_category.entry(opportunity.category.clone()).or_insert(0) += 1;
        picked.push(opportunity);
    }

    picked
}

/// What a play built on a new item keeps of its confidence and score. Half: the launch price is
/// the one input every detector leans on, and it is the one most likely to be wrong for weeks.
/// The Market verdict is not touched (`ACTION_RULE_VERSION`), only the board's ranking.
pub const NEW_ITEM_PENALTY: f64 = 0.5;

/// Every item a play is about: its set and the items its actions buy or sell.
pub fn opportunity_item_slugs(opportunity: &Opportunity) -> Vec<String> {
    opportunity
        .set_slug
        .iter()
        .cloned()
        .chain(opportunity.actions.iter().filter_map(|action| action.item_slug.clone()))
        .collect()
}

/// Scales confidence and score of every play that touches a new item (`new_slugs`, from
/// `market_observatory::new_item_slugs`), relabels its confidence, and puts the reason first so
/// the card's three-reason cap cannot hide it. Runs before `rank_and_diversify`.
pub fn apply_new_item_penalty(opportunities: &mut [Opportunity], new_slugs: &HashSet<String>) {
    if new_slugs.is_empty() {
        return;
    }
    for opportunity in opportunities.iter_mut() {
        if !opportunity_item_slugs(opportunity).iter().any(|slug| new_slugs.contains(slug)) {
            continue;
        }
        opportunity.confidence = (opportunity.confidence * NEW_ITEM_PENALTY).clamp(0.0, 1.0);
        opportunity.confidence_label = confidence_label(opportunity.confidence).into();
        opportunity.score *= NEW_ITEM_PENALTY;
        opportunity.reasons.insert(
            0,
            OpportunityReason {
                icon: "warning".into(),
                text_key: "opp.reasonNewItem".into(),
                text_params: HashMap::new(),
                source: "market".into(),
            },
        );
    }
}

// Moved here with their code from the app's `opportunities.rs`.
#[cfg(test)]
mod tests {
    use super::*;

    fn scored(category: &str, score: f64) -> Opportunity {
        Opportunity {
            id: format!("{category}:{score}"),
            subject_key: format!("{category}:{score}"),
            category: category.into(),
            title_key: String::new(),
            title_params: HashMap::new(),
            subtitle_key: None,
            subtitle_params: HashMap::new(),
            set_slug: None,
            image_path: None,
            est_value: score as i64,
            cost: 0,
            value_basis: "profit".into(),
            priced_at: None,
            confidence: 1.0,
            confidence_label: "High".into(),
            urgency: "persistent".into(),
            reasons: vec![],
            actions: vec![],
            score,
        }
    }

    #[test]
    fn a_new_item_is_caught_through_an_action_not_only_the_set() {
        let mut reprice = scored("reprice", 40.0);
        reprice.actions.push(OpportunityAction {
            kind: "sellPart".into(),
            label_key: String::new(),
            label_params: HashMap::new(),
            item_slug: Some("new_mod".into()),
            item_name: None,
            price: None,
        });
        let mut plays = vec![reprice];
        apply_new_item_penalty(&mut plays, &["new_mod".to_string()].into_iter().collect());
        assert_eq!(plays[0].score, 20.0);
    }

    fn flip(cost: Option<f64>, sell: Option<f64>, liquidity: f64) -> FlipInput {
        FlipInput {
            set_slug: "s".into(),
            set_name: "S".into(),
            image_path: None,
            component_count: 4,
            basket_entry_cost: cost,
            set_sell_price: sell,
            liquidity,
        }
    }

    #[test]
    fn ignores_thin_or_low_roi_flips() {
        // Good ROI but illiquid (won't sell).
        assert!(evaluate_set_flip(&flip(Some(100.0), Some(160.0), 20.0), &EvalConfig::default()).is_none());
        // Liquid but ROI too low (10%).
        assert!(evaluate_set_flip(&flip(Some(100.0), Some(110.0), 80.0), &EvalConfig::default()).is_none());
    }

    #[test]
    fn diversify_respects_board_cap() {
        let config = EvalConfig {
            board_cap: 2,
            ..EvalConfig::default()
        };
        let input = vec![
            scored("setCompletion", 100.0),
            scored("setCompletion", 90.0),
            scored("sellInventory", 80.0),
        ];
        assert_eq!(rank_and_diversify(input, &config).len(), 2);
    }
}
