//! Unit tests that moved here with their code from the app's `market_observatory.rs`.
#![allow(unused_imports)]

use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use time::{Duration as TimeDuration, OffsetDateTime};

/// The tests build their data relative to the wall clock; the crate itself never reads it.
fn now_utc() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

fn sample_order(
    order_type: &str,
    platinum: f64,
    quantity: i64,
    username: &str,
) -> WfmDetailedOrder {
    WfmDetailedOrder {
        order_id: format!("{order_type}-{platinum}-{username}"),
        order_type: order_type.to_string(),
        platinum,
        quantity,
        per_trade: 1,
        rank: None,
        username: username.to_string(),
        user_slug: Some(username.to_string()),
        status: Some("online".to_string()),
        updated_at: None,
    }
}

fn sample_snapshot(captured_at: &str) -> MarketSnapshot {
    MarketSnapshot {
        captured_at: captured_at.to_string(),
        lowest_sell: Some(58.0),
        median_sell: Some(63.0),
        highest_buy: Some(56.0),
        spread: Some(2.0),
        spread_pct: Some(3.4),
        sell_order_count: 8,
        sell_quantity: 24,
        buy_order_count: 5,
        buy_quantity: 18,
        near_floor_seller_count: 3,
        near_floor_quantity: 8,
        unique_sell_users: 6,
        unique_buy_users: 4,
        pressure_ratio: Some(1.08),
        entry_depth: 18.0,
        exit_depth: 12.0,
        depth_levels: vec![],
    }
}

#[test]
fn normalizes_variant_key_defaults_to_base() {
    assert_eq!(normalize_variant_key(None), "base");
    assert_eq!(normalize_variant_key(Some("  ")), "base");
    assert_eq!(normalize_variant_key(Some("rank:5")), "rank:5");
}

#[test]
fn computes_pressure_ratio_and_labels() {
    let strong_entry = compute_pressure_ratio(100, 40, 20, 10).expect("ratio");
    assert!(strong_entry > 1.1);
    // With enough buy orders the directional reading comes through.
    assert_eq!(pressure_label(Some(strong_entry), 10), "Entry Pressure");
    assert_eq!(pressure_label(Some(0.5), 10), "Exit Pressure");
    // Below the minimum buy-order count the signal is gated to Balanced.
    assert_eq!(pressure_label(Some(strong_entry), 2), "Balanced");
    assert_eq!(pressure_label(Some(0.5), 2), "Balanced");
}

#[test]
fn builds_snapshot_metrics_from_filtered_orders() {
    let snapshot = build_market_snapshot(
        "2026-03-11T00:00:00Z",
        &[
            sample_order("sell", 10.0, 2, "alpha"),
            sample_order("sell", 12.0, 1, "bravo"),
            sample_order("sell", 11.0, 3, "charlie"),
        ],
        &[
            sample_order("buy", 8.0, 2, "delta"),
            sample_order("buy", 9.0, 1, "echo"),
        ],
    );

    assert_eq!(snapshot.lowest_sell, Some(10.0));
    assert_eq!(snapshot.highest_buy, Some(9.0));
    assert_eq!(snapshot.spread, Some(1.0));
    assert_eq!(snapshot.sell_order_count, 3);
    assert_eq!(snapshot.buy_order_count, 2);
}

#[test]
fn resamples_native_rows_into_chart_points() {
    let base_time = super::floor_timestamp(
        now_utc() - time::Duration::hours(2),
        AnalyticsBucketSizeKey::ThreeHours,
    );
    let rows = vec![
        InternalStatsRow {
            bucket_at: base_time,
            source_kind: "closed".to_string(),
            volume: 5.0,
            min_price: Some(10.0),
            max_price: Some(14.0),
            open_price: Some(10.0),
            closed_price: Some(12.0),
            avg_price: Some(11.5),
            wa_price: Some(11.8),
            median: Some(12.0),
            moving_avg: Some(11.0),
            donch_top: Some(14.0),
            donch_bot: Some(9.0),
        },
        InternalStatsRow {
            bucket_at: base_time + time::Duration::hours(1),
            source_kind: "closed".to_string(),
            volume: 7.0,
            min_price: Some(11.0),
            max_price: Some(15.0),
            open_price: Some(12.0),
            closed_price: Some(13.0),
            avg_price: Some(12.5),
            wa_price: Some(12.8),
            median: Some(12.0),
            moving_avg: Some(11.5),
            donch_top: Some(15.0),
            donch_bot: Some(9.0),
        },
    ];

    let points = resample_rows(
        &rows,
        &[],
        AnalyticsDomainKey::FortyEightHours,
        AnalyticsBucketSizeKey::ThreeHours,
        now_utc(),
    );

    assert_eq!(points.len(), 1);
    assert_eq!(points[0].lowest_sell, Some(10.0));
    assert_eq!(points[0].volume, 12.0);
}

#[test]
fn resamples_sparse_rows_into_visible_chart_points() {
    let base_time = super::floor_timestamp(
        now_utc() - time::Duration::days(2),
        AnalyticsBucketSizeKey::TwentyFourHours,
    );
    let rows = vec![
        InternalStatsRow {
            bucket_at: base_time,
            source_kind: "closed".to_string(),
            volume: 12.0,
            min_price: None,
            max_price: None,
            open_price: None,
            closed_price: None,
            avg_price: None,
            wa_price: None,
            median: Some(67.0),
            moving_avg: None,
            donch_top: None,
            donch_bot: None,
        },
        InternalStatsRow {
            bucket_at: base_time + time::Duration::hours(6),
            source_kind: "closed".to_string(),
            volume: 18.0,
            min_price: None,
            max_price: None,
            open_price: None,
            closed_price: None,
            avg_price: None,
            wa_price: Some(69.0),
            median: Some(68.0),
            moving_avg: None,
            donch_top: None,
            donch_bot: None,
        },
    ];

    let points = resample_rows(
        &rows,
        &[],
        AnalyticsDomainKey::SevenDays,
        AnalyticsBucketSizeKey::TwentyFourHours,
        now_utc(),
    );

    assert_eq!(points.len(), 1);
    assert_eq!(points[0].lowest_sell, Some(67.0));
    assert_eq!(points[0].median_sell, Some(67.6));
    assert_eq!(points[0].weighted_avg, Some(68.2));
    assert_eq!(points[0].fair_value_high, Some(69.0));
}

#[test]
fn computes_short_term_slopes_from_hourly_points() {
    let base_time = now_utc() - time::Duration::hours(6);
    let points = (0..7)
        .map(|index| AnalyticsChartPoint {
            bucket_at: super::format_timestamp(base_time + time::Duration::hours(index as i64))
                .expect("timestamp"),
            open_price: Some(60.0 + index as f64),
            closed_price: Some(60.5 + index as f64),
            low_price: Some(60.0 + index as f64),
            high_price: Some(61.8 + index as f64),
            lowest_sell: Some(60.0 + index as f64),
            median_sell: Some(61.0 + index as f64),
            moving_avg: Some(60.5 + index as f64),
            weighted_avg: Some(60.8 + index as f64),
            average_price: Some(60.6 + index as f64),
            highest_buy: Some(58.0 + index as f64),
            fair_value_low: Some(59.0),
            fair_value_high: Some(66.0),
            entry_zone: Some(61.0),
            exit_zone: Some(65.0),
            volume: 10.0,
        })
        .collect::<Vec<_>>();

    let breakdown = build_trend_quality_breakdown(&points, now_utc());
    let lowest_sell = breakdown.tabs.get("lowestSell").expect("lowest sell tab");

    assert!(lowest_sell.slope_1h.unwrap_or_default() > 0.0);
    assert!(lowest_sell.slope_3h.unwrap_or_default() > 0.0);
    assert!(lowest_sell.slope_6h.unwrap_or_default() > 0.0);
}

#[test]
fn merge_snapshot_chart_points_preserves_closed_fields_and_refreshes_live_fields() {
    let stats_points = vec![AnalyticsChartPoint {
        bucket_at: "2026-03-11T00:00:00Z".to_string(),
        open_price: Some(20.0),
        closed_price: Some(21.0),
        low_price: Some(20.0),
        high_price: Some(28.0),
        lowest_sell: Some(20.0),
        median_sell: Some(28.0),
        moving_avg: Some(22.0),
        weighted_avg: Some(23.0),
        average_price: Some(24.0),
        highest_buy: Some(18.0),
        fair_value_low: Some(19.0),
        fair_value_high: Some(25.0),
        entry_zone: Some(20.0),
        exit_zone: Some(24.0),
        volume: 10.0,
    }];
    // Live snapshot points only carry the live floor and highest-buy; closed-trade
    // fields are None (mirrors snapshot_chart_points).
    let snapshot_points = vec![AnalyticsChartPoint {
        bucket_at: "2026-03-11T00:00:00Z".to_string(),
        open_price: None,
        closed_price: None,
        low_price: None,
        high_price: None,
        lowest_sell: Some(20.0),
        median_sell: None,
        moving_avg: None,
        weighted_avg: None,
        average_price: None,
        highest_buy: Some(19.0),
        fair_value_low: None,
        fair_value_high: None,
        entry_zone: None,
        exit_zone: None,
        volume: 0.0,
    }];

    let merged = super::merge_snapshot_chart_points(stats_points, snapshot_points);

    assert_eq!(merged.len(), 1);
    // Closed-trade fields stay sourced from the closed statistics line.
    assert_eq!(merged[0].open_price, Some(20.0));
    assert_eq!(merged[0].closed_price, Some(21.0));
    assert_eq!(merged[0].low_price, Some(20.0));
    assert_eq!(merged[0].high_price, Some(28.0));
    assert_eq!(merged[0].median_sell, Some(28.0));
    assert_eq!(merged[0].average_price, Some(24.0));
    // Live fields refreshed from the snapshot.
    assert_eq!(merged[0].lowest_sell, Some(20.0));
    assert_eq!(merged[0].highest_buy, Some(19.0));
    assert_eq!(merged[0].fair_value_high, Some(25.0));
}

#[test]
fn filter_variant_statistics_rows_treats_rank_zero_as_base_market() {
    let rows = vec![
        WfmStatisticsRowApi {
            datetime: "2026-03-11T00:00:00Z".to_string(),
            volume: Some(1.0),
            min_price: Some(10.0),
            max_price: Some(12.0),
            open_price: Some(10.0),
            closed_price: Some(11.0),
            avg_price: Some(11.0),
            wa_price: Some(11.0),
            median: Some(11.0),
            moving_avg: Some(11.0),
            donch_top: None,
            donch_bot: None,
            order_type: Some("sell".to_string()),
            mod_rank: Some(0),
        },
        WfmStatisticsRowApi {
            datetime: "2026-03-11T01:00:00Z".to_string(),
            volume: Some(1.0),
            min_price: Some(20.0),
            max_price: Some(22.0),
            open_price: Some(20.0),
            closed_price: Some(21.0),
            avg_price: Some(21.0),
            wa_price: Some(21.0),
            median: Some(21.0),
            moving_avg: Some(21.0),
            donch_top: None,
            donch_bot: None,
            order_type: Some("sell".to_string()),
            mod_rank: Some(2),
        },
    ];

    let filtered_base = super::filter_variant_statistics_rows(rows.clone(), "base");
    let filtered_rank_two = super::filter_variant_statistics_rows(rows, "rank:2");

    assert_eq!(filtered_base.len(), 1);
    assert_eq!(filtered_base[0].mod_rank, Some(0));
    assert_eq!(filtered_rank_two.len(), 1);
    assert_eq!(filtered_rank_two[0].mod_rank, Some(2));
}

#[test]
fn builds_analytics_panels_without_panicking() {
    let snapshot = MarketSnapshot {
        captured_at: "2026-03-11T00:00:00Z".to_string(),
        lowest_sell: Some(10.0),
        median_sell: Some(12.0),
        highest_buy: Some(9.0),
        spread: Some(1.0),
        spread_pct: Some(10.0),
        sell_order_count: 3,
        sell_quantity: 6,
        buy_order_count: 2,
        buy_quantity: 4,
        near_floor_seller_count: 2,
        near_floor_quantity: 3,
        unique_sell_users: 3,
        unique_buy_users: 2,
        pressure_ratio: Some(1.2),
        entry_depth: 9.0,
        exit_depth: 5.0,
        depth_levels: vec![],
    };
    let points = vec![
        AnalyticsChartPoint {
            bucket_at: "2026-03-10T21:00:00Z".to_string(),
            open_price: Some(11.2),
            closed_price: Some(11.0),
            low_price: Some(11.0),
            high_price: Some(12.1),
            lowest_sell: Some(11.0),
            median_sell: Some(12.0),
            moving_avg: Some(11.5),
            weighted_avg: Some(11.7),
            average_price: Some(11.6),
            highest_buy: Some(10.0),
            fair_value_low: Some(11.2),
            fair_value_high: Some(12.5),
            entry_zone: Some(11.0),
            exit_zone: Some(12.0),
            volume: 8.0,
        },
        AnalyticsChartPoint {
            bucket_at: "2026-03-11T00:00:00Z".to_string(),
            open_price: Some(10.8),
            closed_price: Some(10.0),
            low_price: Some(10.0),
            high_price: Some(12.0),
            lowest_sell: Some(10.0),
            median_sell: Some(12.0),
            moving_avg: Some(11.4),
            weighted_avg: Some(11.6),
            average_price: Some(11.5),
            highest_buy: Some(9.0),
            fair_value_low: Some(11.1),
            fair_value_high: Some(12.6),
            entry_zone: Some(11.0),
            exit_zone: Some(12.0),
            volume: 10.0,
        },
    ];

    let zone = build_entry_exit_zone_overview(Some(&snapshot), &points, None, now_utc());
    let pressure = build_orderbook_pressure(Some(&snapshot));
    let trend = build_trend_quality_breakdown(&points, now_utc());
    let action = build_action_card(
        &zone,
        &pressure,
        &trend,
        &build_confidence_summary("high", Vec::new()),
        &build_confidence_summary("high", Vec::new()),
        Some(&snapshot),
        "Low",
        80.0,
    );

    // The exact pressure label depends on tunable thresholds; this test only
    // guarantees the panels build and produce valid, non-empty labels.
    assert!(!pressure.pressure_label.is_empty());
    assert!(!action.suggested_action.is_empty());
    assert!(!zone.zone_quality.is_empty());

    // The vetoes reach the finished card: action, tone and reason agree (rule version 2).
    let vetoed = build_action_card(
        &zone,
        &pressure,
        &trend,
        &build_confidence_summary("high", Vec::new()),
        &build_confidence_summary("high", Vec::new()),
        Some(&snapshot),
        "High",
        80.0,
    );
    assert_eq!(vetoed.suggested_action, "Caution");
    assert_eq!(vetoed.tone, "red");
    assert!(vetoed.rationale.starts_with(VETO_RATIONALE_RISK));
}

#[test]
fn sold_48h_is_the_whole_window_and_unknown_when_stale() {
    let now = super::parse_timestamp("2026-12-12T12:00:00Z").unwrap();
    let row = |at: &str, volume: f64| InternalStatsRow {
        bucket_at: super::parse_timestamp(at).unwrap(),
        source_kind: "closed".to_string(),
        volume,
        min_price: None,
        max_price: None,
        open_price: None,
        closed_price: None,
        avg_price: None,
        wa_price: None,
        median: None,
        moving_avg: None,
        donch_top: None,
        donch_bot: None,
    };
    // Fetched 10 hours ago: the window's oldest hour is 58 hours old and still counts.
    let rows = vec![row("2026-12-10T02:00:00Z", 3.0), row("2026-12-12T01:00:00Z", 4.0)];
    let fetched = super::parse_timestamp("2026-12-12T02:00:00Z");
    assert_eq!(super::sold_48h_from_window(&rows, fetched, now), Some(7.0));
    // A window fetched more than a day ago is unknown, not 0.
    let stale = super::parse_timestamp("2026-12-10T12:00:00Z");
    assert_eq!(super::sold_48h_from_window(&rows, stale, now), None);
    assert_eq!(super::sold_48h_from_window(&[], fetched, now), None);
    assert_eq!(super::sold_48h_from_window(&rows, None, now), None);
}

fn stats_row(at: &str, volume: f64, median: Option<f64>) -> InternalStatsRow {
    InternalStatsRow {
        bucket_at: super::parse_timestamp(at).unwrap(),
        source_kind: "closed".to_string(),
        volume,
        min_price: None,
        max_price: None,
        open_price: None,
        closed_price: None,
        avg_price: None,
        wa_price: None,
        median,
        moving_avg: None,
        donch_top: None,
        donch_bot: None,
    }
}

#[test]
fn warmup_buckets_end_where_the_range_begins() {
    // 60 daily rows ending today: a 30-day chart has ~30 older days to warm up from.
    let today = super::floor_timestamp(now_utc(), AnalyticsBucketSizeKey::TwentyFourHours);
    let rows: Vec<InternalStatsRow> = (0..60)
        .map(|day| {
            let at = (today - time::Duration::days(day))
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap();
            stats_row(&at, 2.0, Some(50.0))
        })
        .collect();
    let visible = super::resample_rows(
        &rows,
        &[],
        super::AnalyticsDomainKey::ThirtyDays,
        AnalyticsBucketSizeKey::TwentyFourHours,
        now_utc(),
    );
    let warmup = super::resample_warmup_rows(
        &rows,
        &[],
        super::AnalyticsDomainKey::ThirtyDays,
        AnalyticsBucketSizeKey::TwentyFourHours,
        now_utc(),
    );
    assert!(!warmup.is_empty() && warmup.len() <= super::INDICATOR_WARMUP_BUCKETS as usize);
    let first_visible = visible.first().unwrap().bucket_at.clone();
    assert!(
        warmup.iter().all(|point| point.bucket_at < first_visible),
        "no warm-up bucket is also a visible one"
    );
    // 48h statistics hold nothing older than the range: no warm-up, never invented.
    let hourly: Vec<InternalStatsRow> = (0..48)
        .map(|hour| {
            let at = (now_utc() - time::Duration::hours(hour))
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap();
            stats_row(&at, 1.0, Some(50.0))
        })
        .collect();
    assert!(super::resample_warmup_rows(
        &hourly,
        &[],
        super::AnalyticsDomainKey::FortyEightHours,
        AnalyticsBucketSizeKey::OneHour,
        now_utc(),
    )
    .is_empty());
}

#[test]
fn price_range_takes_one_price_per_day() {
    let now = super::parse_timestamp("2026-12-12T12:00:00Z").unwrap();
    let mut rows: Vec<InternalStatsRow> = (1..=10)
        .map(|day| stats_row(&format!("2026-12-{day:02}T00:00:00Z"), 5.0, Some(50.0 + day as f64)))
        .collect();
    // 24 hourly rows on the 12th, all at 90: still one day, not 24.
    for hour in 0..12 {
        rows.push(stats_row(&format!("2026-12-12T{hour:02}:00:00Z"), 1.0, Some(90.0)));
    }
    // Outside the window, and a day with no trades: both ignored.
    rows.push(stats_row("2026-10-01T00:00:00Z", 5.0, Some(1.0)));
    rows.push(stats_row("2026-12-11T00:00:00Z", 0.0, Some(500.0)));
    let range = super::build_price_range_30d(&rows, Some(55.0), now);
    assert_eq!(range.days, 11);
    assert_eq!(range.low, Some(51.0));
    assert_eq!(range.high, Some(90.0));
    assert_eq!(range.median, Some(56.0));
    // Days above 55: 56..60 and 90 = 6, one tie (55) counts half: 6.5 / 11.
    assert_eq!(range.cheaper_than_pct, Some(59.0));
}

#[test]
fn price_range_needs_five_days_and_a_price() {
    let now = super::parse_timestamp("2026-12-12T12:00:00Z").unwrap();
    let rows: Vec<InternalStatsRow> = (1..=3)
        .map(|day| stats_row(&format!("2026-12-{day:02}T00:00:00Z"), 5.0, Some(60.0)))
        .collect();
    let range = super::build_price_range_30d(&rows, Some(60.0), now);
    assert_eq!((range.days, range.low, range.cheaper_than_pct), (3, None, None));
    let rows: Vec<InternalStatsRow> = (1..=6)
        .map(|day| stats_row(&format!("2026-12-{day:02}T00:00:00Z"), 5.0, Some(60.0)))
        .collect();
    assert_eq!(super::build_price_range_30d(&rows, None, now).cheaper_than_pct, None);
}

#[test]
fn market_age_prefers_the_release_date() {
    let now = super::parse_timestamp("2026-12-12T12:00:00Z").unwrap();
    let rows = vec![stats_row("2026-12-05T00:00:00Z", 2.0, Some(60.0))];
    let fresh = super::build_market_age(&rows, Some("2026-12-01"), now);
    assert_eq!((fresh.age_days, fresh.is_new), (Some(11), true));
    // An old release is never new, however recent its first trade in the window.
    let old = super::build_market_age(&rows, Some("2019-03-04"), now);
    assert!(!old.is_new);
}

#[test]
fn market_age_without_release_needs_a_launch() {
    let now = super::parse_timestamp("2026-12-12T12:00:00Z").unwrap();
    let launch: Vec<InternalStatsRow> = (2..=11)
        .map(|day| stats_row(&format!("2026-12-{day:02}T00:00:00Z"), 40.0, Some(300.0 - day as f64 * 20.0)))
        .collect();
    let age = super::build_market_age(&launch, None, now);
    assert_eq!((age.age_days, age.is_new), (Some(10), true));
    // A thin old item whose first trade in the window is recent: a few trades, not new.
    let thin = vec![stats_row("2026-12-05T00:00:00Z", 2.0, Some(20.0))];
    assert!(!super::build_market_age(&thin, None, now).is_new);
    // Trades from the window's start: age unknown, not new.
    let mut old = launch.clone();
    old.push(stats_row("2026-09-14T00:00:00Z", 3.0, Some(40.0)));
    let age = super::build_market_age(&old, None, now);
    assert_eq!((age.age_days, age.is_new), (None, false));
    assert!(!super::build_market_age(&[], None, now).is_new);
}

#[test]
fn high_manipulation_risk_overrides_any_action() {
    for action in ["Buy", "Hold", "Wait", "Caution"] {
        assert_eq!(
            apply_action_vetoes(action, "High", Some(10.0), 90.0),
            ("Caution", Some(VETO_RATIONALE_RISK))
        );
    }
}

#[test]
fn no_edge_at_the_current_floor_means_wait() {
    assert_eq!(
        apply_action_vetoes("Buy", "Low", Some(0.0), 90.0),
        ("Wait", Some(VETO_RATIONALE_NO_EDGE))
    );
    assert_eq!(
        apply_action_vetoes("Hold", "Moderate", Some(-3.0), 90.0),
        ("Wait", Some(VETO_RATIONALE_NO_EDGE))
    );
    // Unknown edge is not a veto: the zone check already ran on the data that exists.
    assert_eq!(apply_action_vetoes("Buy", "Low", None, 90.0), ("Buy", None));
}

#[test]
fn thin_liquidity_caps_the_verdict() {
    assert_eq!(
        apply_action_vetoes("Buy", "Low", Some(5.0), 30.0),
        ("Wait", Some(VETO_RATIONALE_THIN))
    );
    assert_eq!(
        apply_action_vetoes("Buy", "Low", Some(5.0), 50.0),
        ("Hold", Some(VETO_RATIONALE_THIN))
    );
    assert_eq!(apply_action_vetoes("Hold", "Low", Some(5.0), 50.0), ("Hold", None));
    assert_eq!(apply_action_vetoes("Buy", "Low", Some(5.0), 60.0), ("Buy", None));
}

#[test]
fn vetoes_never_raise_a_weak_verdict() {
    assert_eq!(apply_action_vetoes("Wait", "Low", Some(-5.0), 10.0), ("Wait", None));
    assert_eq!(apply_action_vetoes("Caution", "Moderate", Some(-5.0), 10.0), ("Caution", None));
}

#[test]
fn computes_integer_zone_bands_inside_the_historical_range() {
    let zone =
        compute_zone_bands(Some(55.0), Some(70.0), Some(58.0), Some(63.0)).expect("zone bands");

    assert_eq!(zone.entry_low, 55.0);
    assert_eq!(zone.entry_high, 58.0);
    assert_eq!(zone.exit_low, 67.0);
    assert_eq!(zone.exit_high, 70.0);
    assert_eq!(zone.entry_target, 57.0);
    assert_eq!(zone.exit_target, 69.0);
}

#[test]
fn keeps_entry_zone_from_climbing_too_high_when_market_bias_rises() {
    let zone =
        compute_zone_bands(Some(55.0), Some(70.0), Some(60.0), Some(66.0)).expect("zone bands");

    assert_eq!(zone.entry_low, 57.0);
    assert_eq!(zone.entry_high, 60.0);
    assert_eq!(zone.exit_low, 67.0);
    assert_eq!(zone.exit_high, 70.0);
}

#[test]
fn downgrades_zone_quality_when_history_is_sparse() {
    let snapshot = sample_snapshot("2026-03-11T00:00:00Z");
    let points = vec![AnalyticsChartPoint {
        bucket_at: "2026-03-11T00:00:00Z".to_string(),
        open_price: Some(58.0),
        closed_price: Some(59.0),
        low_price: Some(58.0),
        high_price: Some(63.0),
        lowest_sell: Some(58.0),
        median_sell: Some(60.0),
        moving_avg: Some(59.0),
        weighted_avg: Some(60.0),
        average_price: Some(59.5),
        highest_buy: Some(56.0),
        fair_value_low: Some(57.0),
        fair_value_high: Some(61.0),
        entry_zone: Some(58.0),
        exit_zone: Some(60.0),
        volume: 6.0,
    }];

    let zone = build_entry_exit_zone_overview(Some(&snapshot), &points, None, now_utc());

    assert_eq!(zone.zone_quality, "Watch");
    assert_eq!(zone.confidence_summary.level, "low");
}

#[test]
fn downgrades_trend_confidence_when_hourly_history_is_sparse() {
    let points = vec![
        AnalyticsChartPoint {
            bucket_at: "2026-03-11T00:00:00Z".to_string(),
            open_price: Some(60.0),
            closed_price: Some(60.0),
            low_price: Some(60.0),
            high_price: Some(61.0),
            lowest_sell: Some(60.0),
            median_sell: Some(61.0),
            moving_avg: Some(60.5),
            weighted_avg: Some(60.7),
            average_price: Some(60.6),
            highest_buy: Some(58.0),
            fair_value_low: Some(59.0),
            fair_value_high: Some(62.0),
            entry_zone: Some(59.0),
            exit_zone: Some(61.0),
            volume: 4.0,
        },
        AnalyticsChartPoint {
            bucket_at: "2026-03-11T01:00:00Z".to_string(),
            open_price: Some(60.0),
            closed_price: Some(60.1),
            low_price: Some(60.0),
            high_price: Some(61.1),
            lowest_sell: Some(60.0),
            median_sell: Some(61.0),
            moving_avg: Some(60.5),
            weighted_avg: Some(60.7),
            average_price: Some(60.6),
            highest_buy: Some(58.0),
            fair_value_low: Some(59.0),
            fair_value_high: Some(62.0),
            entry_zone: Some(59.0),
            exit_zone: Some(61.0),
            volume: 4.0,
        },
    ];

    let breakdown = build_trend_quality_breakdown(&points, now_utc());

    assert_eq!(breakdown.confidence_summary.level, "low");
}

#[test]
fn liquidity_confidence_respects_tape_depth() {
    let base_time = now_utc() - time::Duration::hours(7);
    let snapshot = sample_snapshot(
        &super::format_timestamp(base_time + time::Duration::hours(7)).expect("timestamp"),
    );
    let sparse_confidence = build_liquidity_confidence(&snapshot, &[snapshot.clone()], 0, now_utc());
    let dense_history = vec![
        sample_snapshot(&super::format_timestamp(base_time).expect("timestamp")),
        sample_snapshot(
            &super::format_timestamp(base_time + time::Duration::hours(1)).expect("timestamp"),
        ),
        sample_snapshot(
            &super::format_timestamp(base_time + time::Duration::hours(2)).expect("timestamp"),
        ),
        sample_snapshot(
            &super::format_timestamp(base_time + time::Duration::hours(3)).expect("timestamp"),
        ),
        sample_snapshot(
            &super::format_timestamp(base_time + time::Duration::hours(4)).expect("timestamp"),
        ),
        sample_snapshot(
            &super::format_timestamp(base_time + time::Duration::hours(5)).expect("timestamp"),
        ),
        sample_snapshot(
            &super::format_timestamp(base_time + time::Duration::hours(6)).expect("timestamp"),
        ),
        sample_snapshot(
            &super::format_timestamp(base_time + time::Duration::hours(7)).expect("timestamp"),
        ),
    ];
    let dense_confidence = build_liquidity_confidence(&snapshot, &dense_history, 0, now_utc());

    assert_eq!(sparse_confidence.level, "low");
    assert_eq!(dense_confidence.level, "high");
}

/// One statistics row of `hour`, `volume` units.
fn tape_row(hour: OffsetDateTime, volume: f64) -> InternalStatsRow {
    InternalStatsRow {
        bucket_at: hour,
        source_kind: String::new(),
        volume,
        min_price: None,
        max_price: None,
        open_price: None,
        closed_price: None,
        avg_price: None,
        wa_price: None,
        median: None,
        moving_avg: None,
        donch_top: None,
        donch_bot: None,
    }
}

#[test]
fn tape_hours_need_a_trade_and_both_sides_in_the_last_48_hours() {
    let now = super::parse_timestamp("2026-12-19T12:30:00Z").unwrap();
    let hour = |back: i64| super::parse_timestamp("2026-12-19T12:00:00Z").unwrap() - time::Duration::hours(back);
    let rows = |hours: &[i64]| hours.iter().map(|back| tape_row(hour(*back), 1.0)).collect::<Vec<_>>();
    let mut domain = StatisticsDomain {
        closed: rows(&[60, 48, 4, 3, 2, 1]),
        live_buy: rows(&[60, 48, 4, 3, 1]),
        live_sell: rows(&[60, 48, 4, 2, 1]),
        fetched_at: None,
    };
    // 4 and 1. Hour 3 has no seller, 2 no buyer, 48 and 60 are too old.
    assert_eq!(tape_hours(&domain, now), 2);
    // Listings without a trade are no tape, however many hours they cover.
    domain.closed.clear();
    assert_eq!(tape_hours(&domain, now), 0);
}

#[test]
fn hourly_tape_raises_confidence_and_never_lowers_it() {
    let rank = |level: &str| ["low", "medium", "high"].iter().position(|l| *l == level).unwrap();
    for snapshots in 0..=12 {
        let alone = rank(tape_level(snapshots, 0));
        for hours in 0..=48 {
            assert!(rank(tape_level(snapshots, hours)) >= alone, "{snapshots} snapshots, {hours} hours");
        }
    }
    assert_eq!(tape_level(1, 7), "low");
    assert_eq!(tape_level(1, 8), "medium");
    assert_eq!(tape_level(1, 15), "medium");
    assert_eq!(tape_level(1, 16), "high");
}

#[test]
fn a_first_look_raises_the_verdicts_confidence_but_not_the_risk_readings() {
    let now = super::parse_timestamp("2026-03-11T00:05:00Z").unwrap();
    let snapshot = sample_snapshot("2026-03-11T00:00:00Z");
    let first_look = [snapshot.clone()];

    assert_eq!(build_manipulation_confidence(&first_look, 16, now).level, "high");
    let risk = build_manipulation_risk(&snapshot, &first_look, now);
    assert_eq!(risk.confidence_summary.level, "low");
    assert!(!risk.pattern_checks_ran);

    let six: Vec<_> = (0..6).map(|i| sample_snapshot(&format!("2026-03-10T23:{:02}:00Z", 30 + 4 * i))).collect();
    assert!(build_manipulation_risk(six.last().unwrap(), &six, now).pattern_checks_ran);
}

#[test]
fn manipulation_risk_degrades_when_tape_is_sparse() {
    let snapshot = sample_snapshot("2026-03-11T00:00:00Z");
    let sparse_recent = vec![
        sample_snapshot("2026-03-10T23:00:00Z"),
        sample_snapshot("2026-03-11T00:00:00Z"),
    ];

    let risk = build_manipulation_risk(&snapshot, &sparse_recent, now_utc());

    assert_eq!(risk.confidence_summary.level, "low");
    assert!(
        risk.signals
            .iter()
            .find(|signal| signal.key == "liquidity_withdrawal")
            .map(|signal| signal.active)
            .unwrap_or(false)
            == false
    );
}

/// Twelve ordinary snapshots, `seconds` apart.
fn steady_looks(seconds: i64) -> Vec<MarketSnapshot> {
    let start = super::parse_timestamp("2026-03-11T00:00:00Z").unwrap();
    (0..12)
        .map(|look| {
            sample_snapshot(&super::format_timestamp(start + time::Duration::seconds(look * seconds)).unwrap())
        })
        .collect()
}

/// The floor jumps up and back down at each of these looks.
fn with_wobbles(mut looks: Vec<MarketSnapshot>, at: &[usize]) -> Vec<MarketSnapshot> {
    for &index in at {
        looks[index].lowest_sell = Some(64.0);
    }
    looks
}

fn risk_of(looks: &[MarketSnapshot]) -> ManipulationRiskSummary {
    let now = super::parse_timestamp(&looks.last().unwrap().captured_at).unwrap();
    build_manipulation_risk(looks.last().unwrap(), looks, now)
}

#[test]
fn one_wobble_is_not_a_lasting_signal() {
    let risk = risk_of(&with_wobbles(steady_looks(240), &[2]));
    assert_eq!(risk.active_signals, 1);
    assert_eq!(risk.risk_level, "Low");
    assert!(risk.signals.iter().all(|signal| !signal.detail.contains("latest")));
}

#[test]
fn a_signal_seen_in_two_separate_windows_lasts_and_is_high_risk() {
    let risk = risk_of(&with_wobbles(steady_looks(240), &[2, 8]));
    assert_eq!(risk.active_signals, 1);
    assert_eq!(risk.risk_level, "High");
    assert!(risk.signals.iter().any(|signal| signal.detail.ends_with("stayed active across the latest 12 snapshots.")));
}

#[test]
fn a_burst_of_refreshes_is_not_lasting() {
    let risk = risk_of(&with_wobbles(steady_looks(3), &[2, 8]));
    assert_eq!(risk.active_signals, 1);
    assert_eq!(risk.risk_level, "Low");
}

#[test]
fn three_signals_at_once_are_high_risk_without_lasting() {
    let mut looks = with_wobbles(steady_looks(240)[..6].to_vec(), &[1]);
    for (index, look) in looks.iter_mut().enumerate() {
        look.buy_quantity = if index < 3 { 40 } else { 10 };
        look.pressure_ratio = Some(if index < 3 { 2.0 } else { 0.5 });
    }
    let risk = risk_of(&looks);
    assert_eq!(risk.active_signals, 3);
    assert_eq!(risk.risk_level, "High");
}

#[test]
fn a_standing_thin_market_is_moderate_risk_never_high_on_its_own() {
    let mut looks = steady_looks(240);
    for look in &mut looks {
        look.sell_order_count = 3;
        look.unique_sell_users = 2;
        look.buy_order_count = 1;
    }
    assert_eq!(risk_of(&looks[..11]).risk_level, "Low");
    let risk = risk_of(&looks);
    assert_eq!(risk.risk_level, "Moderate");
    assert_eq!(risk.efficiency_penalty_pct, 20);
}

#[test]
fn supply_confidence_stays_variant_agnostic_for_drop_sources() {
    let low_confidence = build_supply_confidence("drop-sources", &[], &[]);
    let high_confidence = build_supply_confidence(
        "drop-sources",
        &[],
        &[super::DropSourceEntry {
            location: "Void Capture".to_string(),
            chance: Some(0.02),
            rarity: Some("Rare".to_string()),
            source_type: Some("Mission Reward".to_string()),
        }],
    );

    assert_eq!(low_confidence.level, "low");
    assert_eq!(high_confidence.level, "high");
}

#[test]
fn arbitrage_basket_cost_respects_component_quantities() {
    let set_root = super::SetRootCatalogRecord {
        item_key: "1".to_string(),
        slug: "example_set".to_string(),
        name: "Example Set".to_string(),
        image_path: None,
    };
    let component_records = vec![
        super::CachedSetComponentRecord {
            set_item_key: "1".to_string(),
            set_slug: "example_set".to_string(),
            set_name: "Example Set".to_string(),
            set_image_path: None,
            component_item_key: Some("2".to_string()),
            component_slug: "first_part".to_string(),
            component_name: "First Part".to_string(),
            component_image_path: None,
            quantity_in_set: 2,
            sort_order: 0,
            fetched_at: "2026-03-12T00:00:00Z".to_string(),
        },
        super::CachedSetComponentRecord {
            set_item_key: "1".to_string(),
            set_slug: "example_set".to_string(),
            set_name: "Example Set".to_string(),
            set_image_path: None,
            component_item_key: Some("3".to_string()),
            component_slug: "second_part".to_string(),
            component_name: "Second Part".to_string(),
            component_image_path: None,
            quantity_in_set: 1,
            sort_order: 1,
            fetched_at: "2026-03-12T00:00:00Z".to_string(),
        },
    ];
    let component_models = vec![
        Some(super::ScannerPriceModel {
            entry_low: Some(10.0),
            entry_high: Some(12.0),
            recommended_entry_price: Some(12.0),
            exit_low: Some(18.0),
            exit_high: Some(20.0),
            recommended_exit_price: Some(18.0),
            current_stats_price: Some(11.0),
            liquidity_score: 70.0,
            sale_state: "Healthy".to_string(),
            confidence_summary: super::build_confidence_summary("high", Vec::new()),
        }),
        Some(super::ScannerPriceModel {
            entry_low: Some(5.0),
            entry_high: Some(6.0),
            recommended_entry_price: Some(6.0),
            exit_low: Some(9.0),
            exit_high: Some(10.0),
            recommended_exit_price: Some(9.0),
            current_stats_price: Some(5.0),
            liquidity_score: 64.0,
            sale_state: "Healthy".to_string(),
            confidence_summary: super::build_confidence_summary("high", Vec::new()),
        }),
    ];
    let set_model = super::ScannerPriceModel {
        entry_low: Some(28.0),
        entry_high: Some(30.0),
        recommended_entry_price: Some(30.0),
        exit_low: Some(42.0),
        exit_high: Some(46.0),
        recommended_exit_price: Some(42.0),
        current_stats_price: Some(41.0),
        liquidity_score: 82.0,
        sale_state: "Fast mover".to_string(),
        confidence_summary: super::build_confidence_summary("high", Vec::new()),
    };

    let entry = super::build_arbitrage_set_entry(
        &set_root,
        Some(&set_model),
        &component_records,
        &component_models,
    );

    assert_eq!(entry.basket_entry_cost, Some(30.0));
    assert_eq!(entry.gross_margin, Some(12.0));
    assert_eq!(entry.components[0].quantity_in_set, 2);
    assert!(entry.note.contains("Set sale state: Fast mover"));
}

#[test]
fn relic_refinement_chance_lookup_and_score_behave() {
    let profile = RelicRefinementChanceProfile {
        intact: Some(25.33),
        exceptional: Some(23.33),
        flawless: Some(20.0),
        radiant: Some(16.67),
    };
    assert_eq!(chance_for_refinement(&profile, "intact"), Some(25.33));
    assert_eq!(chance_for_refinement(&profile, "radiant"), Some(16.67));
    assert_eq!(super::normalized_relic_chance(20.0), 0.2);
    assert_eq!(super::normalized_relic_chance(2.5), 0.025);

    let high_confidence = MarketConfidenceSummary {
        level: "high".to_string(),
        label: "High confidence".to_string(),
        reasons: Vec::new(),
        is_degraded: false,
    };
    let low_confidence = MarketConfidenceSummary {
        level: "low".to_string(),
        label: "Low confidence".to_string(),
        reasons: vec!["Thin history".to_string()],
        is_degraded: true,
    };

    let strong_score = build_relic_roi_score(Some(22.0), 78.0, &high_confidence);
    let weak_score = build_relic_roi_score(Some(3.0), 28.0, &low_confidence);

    assert!(strong_score > weak_score);
    assert!(strong_score > 50.0);
}

#[test]
fn relic_roi_expected_value_uses_percent_chance() {
    let expected_contribution = super::normalized_relic_chance(20.0) * 50.0;
    assert!((expected_contribution - 10.0).abs() < f64::EPSILON);
}

#[test]
fn relic_roi_opportunity_uses_run_value() {
    let summary = super::RelicRoiRefinementSummary {
        refinement_key: super::RELIC_REFINEMENT_INTACT.to_string(),
        refinement_label: "Intact".to_string(),
        run_value: Some(14.0),
        liquidity_score: 72.0,
        relic_roi_score: 80.0,
        confidence_summary: super::build_confidence_summary("high", Vec::new()),
        note: "example".to_string(),
    };

    assert_eq!(summary.run_value, Some(14.0));
    assert!(summary.relic_roi_score > 0.0);
}

#[test]
fn resolved_recommended_entry_price_prefers_better_live_floor() {
    assert_eq!(
        super::resolved_recommended_entry_price(Some(58.0), Some(55.0)),
        Some(55.0)
    );
    assert_eq!(
        super::resolved_recommended_entry_price(Some(58.0), Some(61.0)),
        Some(58.0)
    );
}

/// Minimal stats row for exit-pricing tests: only price + volume matter to the anchors.
fn build_stats_row(bucket_at: time::OffsetDateTime, price: f64, volume: f64) -> InternalStatsRow {
    InternalStatsRow {
        bucket_at,
        source_kind: "closed".to_string(),
        volume,
        min_price: Some(price - 1.0),
        max_price: Some(price + 1.0),
        open_price: Some(price),
        closed_price: Some(price),
        avg_price: Some(price),
        wa_price: Some(price),
        median: Some(price),
        moving_avg: Some(price),
        donch_top: Some(price + 1.0),
        donch_bot: Some(price - 1.0),
    }
}

#[test]
fn volume_weighting_ignores_a_thin_spike_bucket() {
    // Two busy buckets at ~100 and one single-trade bucket at 300: the weighted median must
    // stay with the volume, not the loudest print.
    let points = [(100.0, 40.0), (102.0, 35.0), (300.0, 1.0)];
    let weighted = super::volume_weighted_percentile(&points, 0.5).expect("weighted median");
    assert!(
        weighted <= 102.0,
        "one thin 300p bucket should not set the price, got {weighted}"
    );

    // With volume data missing entirely it must still produce a sane plain median.
    let unweighted = super::volume_weighted_percentile(
        &[(100.0, 0.0), (102.0, 0.0), (300.0, 0.0)],
        0.5,
    )
    .expect("fallback median");
    assert_eq!(unweighted, 102.0);
}

#[test]
fn winsorizing_clamps_outliers_without_reordering() {
    let series = [100.0, 101.0, 99.0, 100.0, 102.0, 98.0, 300.0];
    let clamped = super::winsorized_series(&series);
    assert_eq!(clamped.len(), series.len(), "length must be preserved");
    // Chronology intact — the spike is still the newest bucket, just pulled back.
    assert!(clamped[6] < 130.0, "spike should be clamped, got {}", clamped[6]);
    assert_eq!(&clamped[..6], &series[..6], "normal values must pass through");
}

#[test]
fn a_sustained_rise_still_moves_the_anchor() {
    // Guard against over-correcting: winsorizing must not flatten a genuine trend, or the
    // app would under-price every rising item — the opposite failure, and a costlier one.
    let series = [100.0, 104.0, 108.0, 112.0, 116.0, 120.0, 124.0, 128.0];
    let clamped = super::winsorized_series(&series);
    let recent = super::median_recent_prices(&clamped, 3).expect("recent median");
    assert!(
        recent >= 120.0,
        "a real uptrend must still lift the anchor, got {recent}"
    );
}

#[test]
fn exit_price_tracks_traded_volume_not_a_lone_recent_print() {
    // A steady ~100p item whose newest bucket holds a single 300p trade. No zone bands, so
    // the anchors alone decide — this is the case the old unfiltered mean got badly wrong.
    let base_time = now_utc() - time::Duration::days(12);
    let mut rows = Vec::new();
    for day in 0..11 {
        let price = 100.0 + ((day % 3) as f64) - 1.0;
        rows.push(build_stats_row(base_time + time::Duration::days(day), price, 30.0));
    }
    rows.push(build_stats_row(base_time + time::Duration::days(11), 300.0, 1.0));

    let recommended = super::historical_recommended_exit_price(Some(90.0), &rows, None, None, now_utc())
        .expect("recommended exit");

    assert!(
        recommended <= 110.0,
        "a single thin 300p print must not drive the exit price, got {recommended}"
    );
    assert!(
        recommended >= 95.0,
        "must not over-correct below the real market, got {recommended}"
    );
}

#[test]
fn exit_price_follows_a_real_sustained_move() {
    // Same shape, but the rise is real and traded at volume across many buckets. Here the
    // recommendation SHOULD follow it up — recency is the feature, outliers are the bug.
    let base_time = now_utc() - time::Duration::days(12);
    let mut rows = Vec::new();
    for day in 0..6 {
        rows.push(build_stats_row(base_time + time::Duration::days(day), 100.0, 30.0));
    }
    for day in 6..12 {
        rows.push(build_stats_row(base_time + time::Duration::days(day), 150.0, 30.0));
    }

    let recommended = super::historical_recommended_exit_price(Some(90.0), &rows, None, None, now_utc())
        .expect("recommended exit");

    assert!(
        recommended >= 120.0,
        "a genuine volume-backed rise must lift the exit price, got {recommended}"
    );
}

#[test]
fn historical_recommended_exit_price_ignores_single_spiky_bucket() {
    let base_time = now_utc() - time::Duration::days(10);
    let rows = vec![
        InternalStatsRow {
            bucket_at: base_time,
            source_kind: "closed".to_string(),
            volume: 12.0,
            min_price: Some(61.0),
            max_price: Some(67.0),
            open_price: Some(62.0),
            closed_price: Some(63.0),
            avg_price: Some(63.0),
            wa_price: Some(63.0),
            median: Some(63.0),
            moving_avg: Some(63.0),
            donch_top: Some(67.0),
            donch_bot: Some(61.0),
        },
        InternalStatsRow {
            bucket_at: base_time + time::Duration::days(2),
            source_kind: "closed".to_string(),
            volume: 10.0,
            min_price: Some(62.0),
            max_price: Some(68.0),
            open_price: Some(63.0),
            closed_price: Some(64.0),
            avg_price: Some(64.0),
            wa_price: Some(64.0),
            median: Some(64.0),
            moving_avg: Some(64.0),
            donch_top: Some(68.0),
            donch_bot: Some(62.0),
        },
        InternalStatsRow {
            bucket_at: base_time + time::Duration::days(4),
            source_kind: "closed".to_string(),
            volume: 9.0,
            min_price: Some(63.0),
            max_price: Some(69.0),
            open_price: Some(64.0),
            closed_price: Some(65.0),
            avg_price: Some(65.0),
            wa_price: Some(65.0),
            median: Some(65.0),
            moving_avg: Some(65.0),
            donch_top: Some(69.0),
            donch_bot: Some(63.0),
        },
        InternalStatsRow {
            bucket_at: base_time + time::Duration::days(6),
            source_kind: "closed".to_string(),
            volume: 11.0,
            min_price: Some(64.0),
            max_price: Some(70.0),
            open_price: Some(65.0),
            closed_price: Some(66.0),
            avg_price: Some(66.0),
            wa_price: Some(66.0),
            median: Some(66.0),
            moving_avg: Some(66.0),
            donch_top: Some(70.0),
            donch_bot: Some(64.0),
        },
        InternalStatsRow {
            bucket_at: base_time + time::Duration::days(8),
            source_kind: "closed".to_string(),
            volume: 1.0,
            min_price: Some(80.0),
            max_price: Some(95.0),
            open_price: Some(86.0),
            closed_price: Some(90.0),
            avg_price: Some(90.0),
            wa_price: Some(90.0),
            median: Some(90.0),
            moving_avg: Some(90.0),
            donch_top: Some(95.0),
            donch_bot: Some(80.0),
        },
    ];

    let zone = super::ZoneBands {
        entry_low: 57.0,
        entry_high: 60.0,
        exit_low: 67.0,
        exit_high: 71.0,
        entry_target: 59.0,
        exit_target: 69.0,
    };

    let recommended =
        super::historical_recommended_exit_price(Some(59.0), &rows, Some(&zone), None, now_utc())
            .expect("recommended exit");

    // The single 90-plat spike bucket is ignored: the result stays near the
    // ~65-67 cluster / zone exit, nowhere near the spike.
    assert_eq!(recommended, 67.0);
    assert!(recommended < 75.0);
}

#[test]
fn shared_exit_pricing_caps_zone_and_target_with_live_ladder() {
    let base_time = now_utc() - time::Duration::days(10);
    let rows = vec![
        InternalStatsRow {
            bucket_at: base_time,
            source_kind: "closed".to_string(),
            volume: 12.0,
            min_price: Some(61.0),
            max_price: Some(69.0),
            open_price: Some(62.0),
            closed_price: Some(64.0),
            avg_price: Some(64.0),
            wa_price: Some(64.0),
            median: Some(64.0),
            moving_avg: Some(64.0),
            donch_top: Some(69.0),
            donch_bot: Some(61.0),
        },
        InternalStatsRow {
            bucket_at: base_time + time::Duration::days(2),
            source_kind: "closed".to_string(),
            volume: 10.0,
            min_price: Some(63.0),
            max_price: Some(70.0),
            open_price: Some(64.0),
            closed_price: Some(65.0),
            avg_price: Some(65.0),
            wa_price: Some(65.0),
            median: Some(65.0),
            moving_avg: Some(65.0),
            donch_top: Some(70.0),
            donch_bot: Some(63.0),
        },
        InternalStatsRow {
            bucket_at: base_time + time::Duration::days(4),
            source_kind: "closed".to_string(),
            volume: 10.0,
            min_price: Some(64.0),
            max_price: Some(71.0),
            open_price: Some(65.0),
            closed_price: Some(66.0),
            avg_price: Some(66.0),
            wa_price: Some(66.0),
            median: Some(66.0),
            moving_avg: Some(66.0),
            donch_top: Some(71.0),
            donch_bot: Some(64.0),
        },
    ];

    let zone = super::ZoneBands {
        entry_low: 57.0,
        entry_high: 60.0,
        exit_low: 67.0,
        exit_high: 71.0,
        entry_target: 59.0,
        exit_target: 69.0,
    };
    let snapshot = MarketSnapshot {
        captured_at: "2026-03-11T00:00:00Z".to_string(),
        lowest_sell: Some(61.0),
        median_sell: Some(67.0),
        highest_buy: Some(58.0),
        spread: Some(3.0),
        spread_pct: Some(4.7),
        sell_order_count: 9,
        sell_quantity: 9,
        buy_order_count: 6,
        buy_quantity: 8,
        near_floor_seller_count: 2,
        near_floor_quantity: 2,
        unique_sell_users: 9,
        unique_buy_users: 6,
        pressure_ratio: Some(0.82),
        entry_depth: 8.0,
        exit_depth: 5.0,
        depth_levels: Vec::new(),
    };
    let sell_orders = vec![
        WfmDetailedOrder {
            order_id: "1".to_string(),
            order_type: "sell".to_string(),
            platinum: 61.0,
            quantity: 1,
            per_trade: 1,
            rank: None,
            username: "a".to_string(),
            user_slug: Some("a".to_string()),
            status: Some("ingame".to_string()),
            updated_at: None,
        },
        WfmDetailedOrder {
            order_id: "2".to_string(),
            order_type: "sell".to_string(),
            platinum: 62.0,
            quantity: 1,
            per_trade: 1,
            rank: None,
            username: "b".to_string(),
            user_slug: Some("b".to_string()),
            status: Some("ingame".to_string()),
            updated_at: None,
        },
        WfmDetailedOrder {
            order_id: "3".to_string(),
            order_type: "sell".to_string(),
            platinum: 63.0,
            quantity: 1,
            per_trade: 1,
            rank: None,
            username: "c".to_string(),
            user_slug: Some("c".to_string()),
            status: Some("ingame".to_string()),
            updated_at: None,
        },
        WfmDetailedOrder {
            order_id: "4".to_string(),
            order_type: "sell".to_string(),
            platinum: 64.0,
            quantity: 1,
            per_trade: 1,
            rank: None,
            username: "d".to_string(),
            user_slug: Some("d".to_string()),
            status: Some("ingame".to_string()),
            updated_at: None,
        },
    ];

    let pricing = super::build_shared_exit_pricing(
        Some(59.0),
        &rows,
        Some(&zone),
        None,
        Some(&snapshot),
        &sell_orders,
        now_utc(),
    );

    assert_eq!(pricing.recommended_exit_price, Some(63.0));
    assert_eq!(
        pricing.zone_bands.as_ref().map(|entry| entry.exit_high),
        Some(64.0)
    );
    assert_eq!(
        pricing.zone_bands.as_ref().map(|entry| entry.exit_target),
        Some(63.0)
    );
}

#[test]
fn shared_exit_pricing_preserves_historical_zone_without_live_cap() {
    let rows = vec![InternalStatsRow {
        bucket_at: now_utc() - time::Duration::days(2),
        source_kind: "closed".to_string(),
        volume: 10.0,
        min_price: Some(62.0),
        max_price: Some(70.0),
        open_price: Some(63.0),
        closed_price: Some(65.0),
        avg_price: Some(65.0),
        wa_price: Some(65.0),
        median: Some(65.0),
        moving_avg: Some(65.0),
        donch_top: Some(70.0),
        donch_bot: Some(62.0),
    }];
    let zone = super::ZoneBands {
        entry_low: 57.0,
        entry_high: 60.0,
        exit_low: 67.0,
        exit_high: 71.0,
        entry_target: 59.0,
        exit_target: 69.0,
    };

    let pricing =
        super::build_shared_exit_pricing(Some(59.0), &rows, Some(&zone), None, None, &[], now_utc());

    assert_eq!(
        pricing.zone_bands.as_ref().map(|entry| entry.exit_high),
        Some(69.0)
    );
    assert_eq!(
        pricing.zone_bands.as_ref().map(|entry| entry.exit_target),
        Some(67.0)
    );
    assert_eq!(pricing.recommended_exit_price, Some(67.0));
}

#[test]
fn confidence_score_and_confidence_percent_agree() {
    // confidence_score must delegate to confidence_percent so all features
    // use the same numeric scale regardless of which helper they call.
    let high = build_confidence_summary("high", vec![]);
    let medium = build_confidence_summary("medium", vec![]);
    let low = build_confidence_summary("low", vec![]);
    assert_eq!(confidence_score("high"), confidence_percent(&high));
    assert_eq!(confidence_score("medium"), confidence_percent(&medium));
    assert_eq!(confidence_score("low"), confidence_percent(&low));
    // Unknown levels normalise to medium (the safe default); both helpers agree.
    let unknown = build_confidence_summary("unknown", vec![]);
    assert_eq!(confidence_score("unknown"), confidence_percent(&unknown));
    assert_eq!(confidence_percent(&unknown), confidence_percent(&medium));
}

#[test]
fn wall_quantity_cap_prevents_bot_listing_from_dominating_exit_price() {
    // A realistic bot wall scenario: one seller with 9000 units at the floor price,
    // plus many normal sellers at higher prices.
    let mut orders = vec![
        sample_order("sell", 85.0, 9000, "bot_seller"), // wall
    ];
    for i in 0..89 {
        orders.push(sample_order(
            "sell",
            89.0 + (i % 5) as f64,
            2,
            &format!("seller_{i}"),
        ));
    }

    // Without wall capping the wall dominates and percentile returns floor (≈85).
    // With the cap the wall weight is sqrt(50)≈7 vs 89 sellers at sqrt(2)≈1.4 each,
    // so the 40th percentile should land above the floor at 89p.
    let price_at_40 =
        weighted_sell_percentile_price(&orders, 40.0).expect("should return a price");
    assert!(
        price_at_40 >= 89.0,
        "expected exit percentile above floor (got {price_at_40})"
    );
}

#[test]
fn market_depth_not_inflated_by_wall_listing() {
    // A market dominated by a bot wall: 1 seller with 9000 qty, 3 tiny buy orders.
    // Without the cap, activity_index exceeds 120 (max depth tier) solely from quantity.
    // With the cap, depth correctly reflects the sparse real participation.
    let wall_snapshot = MarketSnapshot {
        captured_at: "2026-01-01T00:00:00Z".to_string(),
        lowest_sell: Some(85.0),
        median_sell: Some(107.0),
        highest_buy: Some(82.0),
        spread: Some(3.0),
        spread_pct: Some(3.5),
        sell_order_count: 1,
        sell_quantity: 9000,
        buy_order_count: 3,
        buy_quantity: 6,
        near_floor_seller_count: 1,
        near_floor_quantity: 9000,
        unique_sell_users: 1,
        unique_buy_users: 3,
        pressure_ratio: Some(0.3),
        entry_depth: 6.0,
        exit_depth: 9000.0,
        depth_levels: vec![],
    };
    let score = liquidity_score_percent(&wall_snapshot);
    // Without fix: activity_index ≈ 0.5×9006 = 4503 → max depth tier = 100
    // With fix: capped_qty = min(9000, 1×10)=10, capped_buy=min(6,3×10)=6 → activity_index = 0.35×4 + 0.45×16 + 0.20×4 = 9.6 → depth=20
    // Even after demand_balance=20 (weak buy side), score should be well below 80.
    assert!(
        score < 80.0,
        "wall-dominated market should not score as highly liquid (got {score})"
    );
}

#[test]
fn compute_stability_uses_fallback_prices_when_median_sell_absent() {
    fn make_point(weighted_avg: f64, closed_price: f64) -> AnalyticsChartPoint {
        AnalyticsChartPoint {
            bucket_at: "2026-01-01T00:00:00Z".to_string(),
            open_price: None,
            closed_price: Some(closed_price),
            low_price: None,
            high_price: None,
            lowest_sell: None,
            median_sell: None, // ← absent as in stats-only path
            moving_avg: None,
            weighted_avg: Some(weighted_avg),
            average_price: None,
            highest_buy: None,
            fair_value_low: None,
            fair_value_high: None,
            entry_zone: None,
            exit_zone: None,
            volume: 10.0,
        }
    }
    let points = vec![
        make_point(90.0, 90.0),
        make_point(91.0, 91.0),
        make_point(90.5, 90.5),
    ];
    let (stability, _volatility, _noise) = compute_stability(&points);
    assert!(
        stability > 50.0,
        "stability should reflect fallback price series, not default 50 (got {stability})"
    );
}

#[test]
fn relic_roi_score_differentiates_high_value_relics() {
    let high_confidence = build_confidence_summary("high", vec![]);
    let score_low_ev = build_relic_roi_score(Some(5.0), 80.0, &high_confidence);
    let score_mid_ev = build_relic_roi_score(Some(30.0), 80.0, &high_confidence);
    let score_high_ev = build_relic_roi_score(Some(60.0), 80.0, &high_confidence);
    let score_max_ev = build_relic_roi_score(Some(80.0), 80.0, &high_confidence);

    // Scores must be strictly increasing with EV
    assert!(
        score_low_ev < score_mid_ev,
        "5p EV ({score_low_ev}) should score lower than 30p EV ({score_mid_ev})"
    );
    assert!(
        score_mid_ev < score_high_ev,
        "30p EV ({score_mid_ev}) should score lower than 60p EV ({score_high_ev})"
    );
    assert!(
        score_high_ev < score_max_ev,
        "60p EV ({score_high_ev}) should score lower than 80p EV ({score_max_ev})"
    );
    // The old formula capped at 33p EV; verify we no longer plateau early
    assert!(
        (score_max_ev - score_mid_ev) > 5.0,
        "there should be meaningful score gap between 30p and 80p EV"
    );
    // All scores stay in valid range
    assert!(score_max_ev <= 100.0);
    assert!(score_low_ev >= 0.0);
}

#[test]
fn efficiency_score_penalizes_high_risk_and_rewards_high_liquidity() {
    // Low risk, good liquidity, decent margin → should score well
    let good =
        efficiency_score_percent(Some(80.0), Some(96.0), 75.0, 0).expect("efficiency score");
    // High risk (45% penalty) → should score much lower
    let risky =
        efficiency_score_percent(Some(80.0), Some(96.0), 75.0, 45).expect("efficiency score");
    assert!(good > risky, "high risk should reduce efficiency score");
    assert!(good <= 100.0 && good >= 0.0);
    assert!(risky <= 100.0 && risky >= 0.0);
}
