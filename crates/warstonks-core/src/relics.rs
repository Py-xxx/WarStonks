//! Relic ROI: the expected platinum per run of a relic at each refinement, from its rewards'
//! chances and price models.
#![allow(unused_imports)]

use crate::*;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use time::format_description::well_known::Rfc3339;
use time::{Duration as TimeDuration, OffsetDateTime};

pub const RELIC_REFINEMENT_INTACT: &str = "intact";

pub const RELIC_REFINEMENT_EXCEPTIONAL: &str = "exceptional";

pub const RELIC_REFINEMENT_FLAWLESS: &str = "flawless";

pub const RELIC_REFINEMENT_RADIANT: &str = "radiant";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RelicRefinementChanceProfile {
    pub intact: Option<f64>,
    pub exceptional: Option<f64>,
    pub flawless: Option<f64>,
    pub radiant: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelicRoiDropEntry {
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub rarity: Option<String>,
    pub chance_profile: RelicRefinementChanceProfile,
    pub recommended_exit_low: Option<f64>,
    pub recommended_exit_high: Option<f64>,
    pub recommended_exit_price: Option<f64>,
    pub current_stats_price: Option<f64>,
    pub liquidity_score: f64,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelicRoiRefinementSummary {
    pub refinement_key: String,
    pub refinement_label: String,
    pub run_value: Option<f64>,
    pub liquidity_score: f64,
    pub relic_roi_score: f64,
    pub confidence_summary: MarketConfidenceSummary,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelicRoiEntry {
    pub relic_item_id: String,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub is_unvaulted: bool,
    pub drop_count: usize,
    pub confidence_summary: MarketConfidenceSummary,
    pub note: String,
    pub refinements: Vec<RelicRoiRefinementSummary>,
    pub drops: Vec<RelicRoiDropEntry>,
}

#[derive(Debug, Clone)]
pub struct RelicRootCatalogRecord {
    pub item_key: String,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub vaulted: bool,
}

pub fn relic_refinement_label(refinement_key: &str) -> &'static str {
    match refinement_key {
        RELIC_REFINEMENT_EXCEPTIONAL => "Exceptional",
        RELIC_REFINEMENT_FLAWLESS => "Flawless",
        RELIC_REFINEMENT_RADIANT => "Radiant",
        _ => "Intact",
    }
}

pub fn all_relic_refinement_keys() -> [&'static str; 4] {
    [
        RELIC_REFINEMENT_INTACT,
        RELIC_REFINEMENT_EXCEPTIONAL,
        RELIC_REFINEMENT_FLAWLESS,
        RELIC_REFINEMENT_RADIANT,
    ]
}

/// Converts a confidence level string to a numeric score (0–100).
/// Uses the same scale as `confidence_percent` to ensure consistent scoring
/// across all features (arbitrage, relic ROI, efficiency).
pub fn confidence_score(level: &str) -> f64 {
    let summary = build_confidence_summary(level, vec![]);
    confidence_percent(&summary)
}

pub fn chance_for_refinement(
    chance_profile: &RelicRefinementChanceProfile,
    refinement_key: &str,
) -> Option<f64> {
    match refinement_key {
        RELIC_REFINEMENT_EXCEPTIONAL => chance_profile.exceptional,
        RELIC_REFINEMENT_FLAWLESS => chance_profile.flawless,
        RELIC_REFINEMENT_RADIANT => chance_profile.radiant,
        _ => chance_profile.intact,
    }
}

pub fn normalized_relic_chance(chance_percent: f64) -> f64 {
    (chance_percent / 100.0).clamp(0.0, 1.0)
}

/// Canonical relic reward chance brackets per refinement (percent). The rarity strings in the
/// source drop data are unreliable across refinement variants (a Radiant "common" at 16.67%
/// sits BELOW a Radiant "uncommon" at 20%, and whichever variant was processed first used to
/// win), so we classify by nearest canonical chance instead — deterministic Common/Uncommon/Rare.
pub fn relic_rarity_from_chances(profile: &RelicRefinementChanceProfile) -> Option<&'static str> {
    let candidates: [(Option<f64>, (f64, f64, f64)); 4] = [
        (profile.intact, (25.33, 11.0, 2.0)),
        (profile.exceptional, (23.33, 13.0, 4.0)),
        (profile.flawless, (20.0, 17.0, 6.0)),
        (profile.radiant, (16.67, 20.0, 10.0)),
    ];
    for (chance, (common, uncommon, rare)) in candidates {
        if let Some(value) = chance {
            let d_common = (value - common).abs();
            let d_uncommon = (value - uncommon).abs();
            let d_rare = (value - rare).abs();
            return Some(if d_common <= d_uncommon && d_common <= d_rare {
                "Common"
            } else if d_uncommon <= d_rare {
                "Uncommon"
            } else {
                "Rare"
            });
        }
    }
    None
}

pub fn relic_rarity_rank(rarity: Option<&str>) -> u8 {
    match rarity {
        Some("Common") => 0,
        Some("Uncommon") => 1,
        Some("Rare") => 2,
        _ => 3,
    }
}

/// Maximum run value (plat/run EV) that maps to the highest run-value component score.
/// Relics with EV above this still score at max, but the scale is linear below it,
/// so a 40p/run relic and an 80p/run relic are now meaningfully differentiated.
pub const RELIC_ROI_MAX_RUN_VALUE: f64 = 80.0;

pub fn build_relic_roi_score(
    run_value: Option<f64>,
    weighted_liquidity: f64,
    confidence_summary: &MarketConfidenceSummary,
) -> f64 {
    // Scale linearly from 0 → RELIC_ROI_MAX_RUN_VALUE run value, capping at 75 points.
    // Previously capped at 50 * 1.5 = 75 but hit the cap at only 33p EV, meaning
    // all high-value relics scored identically. Now 40p ≈ 37.5 pts, 80p ≈ 75 pts.
    let run_value_component =
        (run_value.unwrap_or_default().max(0.0) / RELIC_ROI_MAX_RUN_VALUE).min(1.0) * 75.0;
    let liquidity_component = weighted_liquidity.clamp(0.0, 100.0) * 0.28;
    let confidence_component = confidence_score(&confidence_summary.level) * 0.18;
    (run_value_component + liquidity_component + confidence_component).clamp(0.0, 100.0)
}

pub fn build_relic_roi_note(
    _drop_count: usize,
    _priced_drop_count: usize,
    _refinement_label: &str,
    confidence_summary: &MarketConfidenceSummary,
) -> String {
    let mut parts = Vec::new();
    if confidence_summary.level != "high" && !confidence_summary.reasons.is_empty() {
        parts.push(confidence_summary.reasons.join(", "));
    }
    parts.join(" · ")
}

/// A relic's ROI at every refinement: each reward priced by `fetch_price_model(item_key, slug,
/// name)`, the run value as chance × recommended exit summed over the priced rewards. `drops` are
/// the relic's rewards with their chances (the app reads them from its catalog). `None` without
/// rewards.
pub fn relic_roi_entry<F>(
    relic_root: &RelicRootCatalogRecord,
    mut drops: Vec<RelicRoiDropEntry>,
    mut fetch_price_model: F,
) -> Result<Option<RelicRoiEntry>>
where
    F: FnMut(&str, &str, &str) -> Result<Option<ScannerPriceModel>>,
{
    if drops.is_empty() {
        return Ok(None);
    }

    let mut entry_confidence_refs = Vec::new();
    for drop in &mut drops {
        let reward_model = match drop.item_key.clone() {
            Some(reward_item_key) => {
                fetch_price_model(&reward_item_key, &drop.slug, &drop.name)?
            }
            None => None,
        };
        drop.recommended_exit_low = reward_model.as_ref().and_then(|entry| entry.exit_low);
        drop.recommended_exit_high = reward_model.as_ref().and_then(|entry| entry.exit_high);
        drop.recommended_exit_price = reward_model
            .as_ref()
            .and_then(|entry| entry.recommended_exit_price);
        drop.current_stats_price = reward_model
            .as_ref()
            .and_then(|entry| entry.current_stats_price);
        drop.liquidity_score = reward_model
            .as_ref()
            .map(|entry| entry.liquidity_score)
            .unwrap_or(20.0);
        drop.confidence_summary = reward_model
            .as_ref()
            .map(|entry| entry.confidence_summary.clone())
            .unwrap_or_else(|| build_confidence_summary("low", vec!["Missing stats".to_string()]));
        entry_confidence_refs.push(drop.confidence_summary.clone());
    }

    let confidence_refs = entry_confidence_refs.iter().collect::<Vec<_>>();
    let mut refinement_summaries = Vec::new();

    for refinement_key in all_relic_refinement_keys() {
        let mut run_value = 0.0;
        let mut priced_drop_count = 0usize;
        let mut weighted_liquidity_numerator = 0.0;
        let mut weighted_liquidity_denominator = 0.0;
        let mut extra_reasons = Vec::new();

        for drop in &drops {
            let Some(chance) = chance_for_refinement(&drop.chance_profile, refinement_key) else {
                continue;
            };
            let Some(exit_price) = drop.recommended_exit_price else {
                extra_reasons.push(format!("Missing exit for {}", drop.name));
                continue;
            };

            let expected_contribution = normalized_relic_chance(chance) * exit_price;
            run_value += expected_contribution;
            priced_drop_count += 1;
            weighted_liquidity_numerator += expected_contribution * drop.liquidity_score;
            weighted_liquidity_denominator += expected_contribution;
        }

        let run_value = if priced_drop_count > 0 {
            Some(round_platinum(run_value))
        } else {
            None
        };
        let weighted_liquidity = if weighted_liquidity_denominator > 0.0 {
            (weighted_liquidity_numerator / weighted_liquidity_denominator).clamp(20.0, 100.0)
        } else {
            20.0
        };

        if priced_drop_count < drops.len() {
            extra_reasons.push(format!(
                "Incomplete priced drops ({priced_drop_count}/{})",
                drops.len()
            ));
        }

        let extra_reason_refs = extra_reasons.iter().map(String::as_str).collect::<Vec<_>>();
        let confidence_summary = combined_confidence(&confidence_refs, &extra_reason_refs);
        let note = build_relic_roi_note(
            drops.len(),
            priced_drop_count,
            relic_refinement_label(refinement_key),
            &confidence_summary,
        );
        refinement_summaries.push(RelicRoiRefinementSummary {
            refinement_key: refinement_key.to_string(),
            refinement_label: relic_refinement_label(refinement_key).to_string(),
            run_value,
            liquidity_score: round_platinum(weighted_liquidity),
            relic_roi_score: build_relic_roi_score(
                run_value,
                weighted_liquidity,
                &confidence_summary,
            ),
            confidence_summary,
            note,
        });
    }

    let default_confidence = refinement_summaries
        .iter()
        .find(|entry| entry.refinement_key == RELIC_REFINEMENT_INTACT)
        .map(|entry| entry.confidence_summary.clone())
        .unwrap_or_else(|| {
            build_confidence_summary("low", vec!["Missing ROI summary".to_string()])
        });
    let default_note = refinement_summaries
        .iter()
        .find(|entry| entry.refinement_key == RELIC_REFINEMENT_INTACT)
        .map(|entry| entry.note.clone())
        .unwrap_or_else(|| "No intact ROI summary available.".to_string());

    Ok(Some(RelicRoiEntry {
        relic_item_id: relic_root.item_key.clone(),
        slug: relic_root.slug.clone(),
        name: relic_root.name.clone(),
        image_path: relic_root.image_path.clone(),
        is_unvaulted: !relic_root.vaulted,
        drop_count: drops.len(),
        confidence_summary: default_confidence,
        note: default_note,
        refinements: refinement_summaries,
        drops,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WfstatRelicRewardApi {
    #[serde(default)]
    pub chance: Option<f64>,
    #[serde(default)]
    pub rarity: Option<String>,
    #[serde(default)]
    pub item: Option<WfstatRelicRewardItemApi>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WfstatRelicRewardItemApi {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub warframe_market: Option<WfstatRelicRewardMarketApi>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WfstatRelicRewardMarketApi {
    #[serde(default)]
    pub url_name: Option<String>,
}
/// A relic's rewards with their chance at each refinement, from its warframestat.us variants
/// (`(refinement, raw JSON)`, as the catalog stores them). Rarity is classified from the chances
/// (`relic_rarity_from_chances`); sorted Common → Rare, then by name. Prices are left empty.
pub fn relic_reward_profiles(
    variants: &[(String, String)],
    slug_to_item_key: &HashMap<String, String>,
    mut image_for_slug: impl FnMut(&str) -> Option<String>,
) -> Result<Vec<RelicRoiDropEntry>> {
    let mut reward_map = BTreeMap::<String, RelicRoiDropEntry>::new();
    for (refinement, raw_json) in variants {
        let refinement_key = match refinement.trim().to_ascii_lowercase().as_str() {
            "exceptional" => RELIC_REFINEMENT_EXCEPTIONAL,
            "flawless" => RELIC_REFINEMENT_FLAWLESS,
            "radiant" => RELIC_REFINEMENT_RADIANT,
            _ => RELIC_REFINEMENT_INTACT,
        };

        let payload = serde_json::from_str::<serde_json::Value>(raw_json)
            .context("failed to parse wfstat relic raw json")?;
        let rewards = payload
            .get("rewards")
            .and_then(|value| {
                serde_json::from_value::<Vec<WfstatRelicRewardApi>>(value.clone()).ok()
            })
            .unwrap_or_default();

        for reward in rewards {
            let Some(item) = reward.item else {
                continue;
            };
            let reward_name = item.name.unwrap_or_default();
            let reward_slug = item
                .warframe_market
                .as_ref()
                .and_then(|entry| entry.url_name.clone());
            let Some(reward_slug) = reward_slug else {
                continue;
            };

            let item_key = slug_to_item_key.get(&reward_slug).cloned();
            let image_path = image_for_slug(&reward_slug);

            let entry =
                reward_map
                    .entry(reward_slug.clone())
                    .or_insert_with(|| RelicRoiDropEntry {
                        item_key,
                        slug: reward_slug.clone(),
                        name: reward_name.clone(),
                        image_path,
                        rarity: reward.rarity.clone(),
                        chance_profile: RelicRefinementChanceProfile::default(),
                        recommended_exit_low: None,
                        recommended_exit_high: None,
                        recommended_exit_price: None,
                        current_stats_price: None,
                        liquidity_score: 20.0,
                        confidence_summary: build_confidence_summary(
                            "low",
                            vec!["Missing stats".to_string()],
                        ),
                    });

            match refinement_key {
                RELIC_REFINEMENT_EXCEPTIONAL => entry.chance_profile.exceptional = reward.chance,
                RELIC_REFINEMENT_FLAWLESS => entry.chance_profile.flawless = reward.chance,
                RELIC_REFINEMENT_RADIANT => entry.chance_profile.radiant = reward.chance,
                _ => entry.chance_profile.intact = reward.chance,
            }
            if entry.rarity.is_none() {
                entry.rarity = reward.rarity.clone();
            }
        }
    }

    let mut drops: Vec<RelicRoiDropEntry> = reward_map.into_values().collect();
    for drop in &mut drops {
        if let Some(derived) = relic_rarity_from_chances(&drop.chance_profile) {
            drop.rarity = Some(derived.to_string());
        }
    }
    drops.sort_by(|left, right| {
        relic_rarity_rank(left.rarity.as_deref())
            .cmp(&relic_rarity_rank(right.rarity.as_deref()))
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(drops)
}
