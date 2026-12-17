//! The per-item golden fixtures through `warstonks-core` alone, with no database. The app runs the
//! same cases through SQLite (`src-tauri/src/market_observatory_fixtures.rs`); both must match
//! `expected.json` exactly. The runner is shared with the WASM build: `support/golden.rs`.

#[path = "support/check.rs"]
mod check;
#[path = "support/golden.rs"]
mod golden;

#[test]
fn golden_fixtures_match_without_a_database() {
    check::check_cases("fixtures", 10, golden::item::run_case);
}
