//! The §2.2 golden fixtures (`/set`, `/opportunities`, relic ROI) through `warstonks-core` alone.
//! The app runs the same cases through SQLite and its catalog
//! (`src-tauri/src/market_observatory_fixtures.rs`); both must match `expected.json` exactly.

#[path = "support/check.rs"]
mod check;
#[path = "support/golden.rs"]
mod golden;

#[test]
fn market_fixtures_match_without_a_database() {
    check::check_cases("market-fixtures", 1, golden::market::run_case);
}
