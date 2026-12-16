//! Set flips: the cost of a set's parts against what the assembled set sells for (`/set`, the
//! arbitrage scanner).
#![allow(unused_imports)]

use crate::*;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use time::format_description::well_known::Rfc3339;
use time::{Duration as TimeDuration, OffsetDateTime};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArbitrageScannerComponentEntry {
    pub item_key: Option<String>,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub quantity_in_set: i64,
    pub recommended_entry_low: Option<f64>,
    pub recommended_entry_high: Option<f64>,
    pub recommended_entry_price: Option<f64>,
    pub current_stats_price: Option<f64>,
    pub entry_at_or_below_price: bool,
    pub liquidity_score: f64,
    pub confidence_summary: MarketConfidenceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArbitrageScannerSetEntry {
    pub set_item_key: String,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
    pub component_count: usize,
    pub basket_entry_cost: Option<f64>,
    pub set_exit_low: Option<f64>,
    pub set_exit_high: Option<f64>,
    pub recommended_set_exit_price: Option<f64>,
    pub gross_margin: Option<f64>,
    pub roi_pct: Option<f64>,
    pub liquidity_score: f64,
    pub arbitrage_score: f64,
    pub sale_state: String,
    pub confidence_summary: MarketConfidenceSummary,
    pub note: String,
    pub components: Vec<ArbitrageScannerComponentEntry>,
}

#[derive(Debug, Clone)]
pub struct SetRootCatalogRecord {
    pub item_key: String,
    pub slug: String,
    pub name: String,
    pub image_path: Option<String>,
}

pub fn build_arbitrage_score(
    gross_margin: Option<f64>,
    roi_pct: Option<f64>,
    liquidity_score: f64,
    component_entries: &[ArbitrageScannerComponentEntry],
    confidence_summary: &MarketConfidenceSummary,
) -> f64 {
    // Score the absolute-plat margin and the percentage ROI independently, then take
    // the better of the two (the original logic was an OR across the same tiers).
    // Interpolating between the tier anchors removes the cliff effect where one extra
    // plat of margin could jump the score 18 points.
    let gross = gross_margin.unwrap_or_default();
    let roi = roi_pct.unwrap_or_default();
    let gross_component = piecewise_lerp(
        gross,
        &[(0.0, 0.0), (8.0, 46.0), (15.0, 64.0), (25.0, 82.0), (40.0, 100.0)],
    );
    let roi_component = piecewise_lerp(
        roi,
        &[(0.0, 0.0), (8.0, 46.0), (14.0, 64.0), (22.0, 82.0), (35.0, 100.0)],
    );
    let margin_score = gross_component.max(roi_component);

    let acquisition_score = if component_entries.is_empty() {
        20.0
    } else {
        let total = component_entries
            .iter()
            .map(|entry| {
                let mut score = (confidence_percent(&entry.confidence_summary) * 0.65)
                    + (entry.liquidity_score * 0.25);
                if entry.entry_at_or_below_price {
                    score += 10.0;
                }
                score.clamp(20.0, 100.0)
            })
            .sum::<f64>();
        total / component_entries.len() as f64
    };

    ((margin_score * 0.45)
        + (liquidity_score * 0.3)
        + (acquisition_score * 0.15)
        + (confidence_percent(confidence_summary) * 0.1))
        .clamp(0.0, 100.0)
}

pub fn build_arbitrage_note(
    priced_component_count: usize,
    total_component_count: usize,
    _entry_ready_count: usize,
    sale_state: &str,
    confidence_summary: &MarketConfidenceSummary,
) -> String {
    let mut parts = Vec::new();
    if priced_component_count < total_component_count {
        parts.push(format!(
            "Incomplete component stats ({priced_component_count}/{total_component_count})"
        ));
    }
    parts.push(format!("Set sale state: {sale_state}"));
    if confidence_summary.level != "high" && !confidence_summary.reasons.is_empty() {
        parts.push(confidence_summary.reasons.join(", "));
    }
    parts.join(" · ")
}

pub fn build_arbitrage_set_entry(
    set_root: &SetRootCatalogRecord,
    set_model: Option<&ScannerPriceModel>,
    component_records: &[CachedSetComponentRecord],
    component_models: &[Option<ScannerPriceModel>],
) -> ArbitrageScannerSetEntry {
    let mut basket_entry_cost = 0.0;
    let mut priced_component_count = 0;
    let mut entry_ready_count = 0;
    let mut components = Vec::new();
    let mut confidence_refs = Vec::new();
    let mut extra_reasons = Vec::new();

    for (component_record, model) in component_records.iter().zip(component_models.iter()) {
        let confidence_summary = model
            .as_ref()
            .map(|entry| entry.confidence_summary.clone())
            .unwrap_or_else(|| build_confidence_summary("low", vec!["Missing stats".to_string()]));
        if let Some(model) = model {
            confidence_refs.push(&model.confidence_summary);
            if let Some(entry_price) = model.recommended_entry_price {
                basket_entry_cost += entry_price * component_record.quantity_in_set as f64;
                priced_component_count += 1;
            }
            if model
                .current_stats_price
                .zip(model.recommended_entry_price)
                .map(|(current, entry)| current <= entry)
                .unwrap_or(false)
            {
                entry_ready_count += 1;
            }
        } else {
            extra_reasons.push("Missing component stats");
        }

        components.push(ArbitrageScannerComponentEntry {
            item_key: component_record.component_item_key.clone(),
            slug: component_record.component_slug.clone(),
            name: component_record.component_name.clone(),
            image_path: component_record.component_image_path.clone(),
            quantity_in_set: component_record.quantity_in_set,
            recommended_entry_low: model.as_ref().and_then(|entry| entry.entry_low),
            recommended_entry_high: model.as_ref().and_then(|entry| entry.entry_high),
            recommended_entry_price: model
                .as_ref()
                .and_then(|entry| entry.recommended_entry_price),
            current_stats_price: model.as_ref().and_then(|entry| entry.current_stats_price),
            entry_at_or_below_price: model
                .as_ref()
                .and_then(|entry| {
                    entry
                        .current_stats_price
                        .zip(entry.recommended_entry_price)
                        .map(|(current, recommended)| current <= recommended)
                })
                .unwrap_or(false),
            liquidity_score: model
                .as_ref()
                .map(|entry| entry.liquidity_score)
                .unwrap_or(20.0),
            confidence_summary,
        });
    }

    let fallback_set_confidence =
        build_confidence_summary("low", vec!["Missing set stats".to_string()]);
    let set_confidence = set_model
        .map(|entry| &entry.confidence_summary)
        .unwrap_or(&fallback_set_confidence);
    confidence_refs.push(set_confidence);

    if priced_component_count < component_records.len() {
        extra_reasons.push("Partial set basket");
    }
    let confidence_summary = combined_confidence(&confidence_refs, &extra_reasons);

    let basket_entry_cost =
        if priced_component_count == component_records.len() && !component_records.is_empty() {
            Some(round_platinum(basket_entry_cost))
        } else {
            None
        };
    let recommended_set_exit_price = set_model.and_then(|entry| entry.recommended_exit_price);
    let gross_margin = match (recommended_set_exit_price, basket_entry_cost) {
        (Some(exit), Some(entry)) => Some(round_platinum(exit - entry)),
        _ => None,
    };
    let roi_pct = match (gross_margin, basket_entry_cost) {
        (Some(margin), Some(entry)) if entry > 0.0 => Some(((margin / entry) * 100.0).round()),
        _ => None,
    };
    let liquidity_score = set_model.map(|entry| entry.liquidity_score).unwrap_or(20.0);
    let sale_state = set_model
        .map(|entry| entry.sale_state.clone())
        .unwrap_or_else(|| "Thin".to_string());
    let arbitrage_score = build_arbitrage_score(
        gross_margin,
        roi_pct,
        liquidity_score,
        &components,
        &confidence_summary,
    );
    let note = build_arbitrage_note(
        priced_component_count,
        component_records.len(),
        entry_ready_count,
        &sale_state,
        &confidence_summary,
    );

    ArbitrageScannerSetEntry {
        set_item_key: set_root.item_key.clone(),
        slug: set_root.slug.clone(),
        name: set_root.name.clone(),
        image_path: set_root.image_path.clone(),
        component_count: component_records.len(),
        basket_entry_cost,
        set_exit_low: set_model.and_then(|entry| entry.exit_low),
        set_exit_high: set_model.and_then(|entry| entry.exit_high),
        recommended_set_exit_price,
        gross_margin,
        roi_pct,
        liquidity_score,
        arbitrage_score,
        sale_state,
        confidence_summary,
        note,
        components,
    }
}
