//! What an item really sells for: the one price behind every "sells at", "costs" and "worth" the
//! app shows (Opportunities, Arbitrage, Set planner, Relic ROI, Ducats, Baro, Portfolio).
//!
//! The zone model prices what a patient seller might hope for: its target can never fall below the
//! top zone, which is built from each bucket's *highest* sale, so one odd 99p sale held Volt Prime
//! Set at 73p while it sold at 40p every day. Measured against the following week's median over
//! 3,048 set prices, that target ran 8% high and was over 15% too high a quarter of the time. The
//! rule here was over 15% too high 3% of the time, with no lean either way.
//!
//! The Market page's verdicts keep the zone model on purpose: changing them restarts their track
//! record (`ACTION_RULE_VERSION`).
//!
//! Everything is read from sales already stored, never a network call: WSHistory's daily files,
//! the app's own Warframe.Market fetches, and the relics.run days.

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use time::OffsetDateTime;

const DAY: i64 = 86_400;
/// Sales older than this say nothing about today's price.
const LOOKBACK_DAYS: i64 = 30;
/// A window needs this many units before its median means anything; otherwise look further back.
const MIN_UNITS: f64 = 5.0;

/// One bucket of completed sales: when, how many units, and their median price.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Sale {
    pub at: i64,
    pub units: f64,
    pub price: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SalePrice {
    /// What to expect when selling: the lower of the 3-day and the 7-day median, so a falling
    /// price shows at once and a rising one has to hold for a week.
    pub sell: f64,
    /// The 7-day median sale: what buying one costs.
    pub median: f64,
    /// The middle half of those sales.
    pub low: f64,
    pub high: f64,
    /// Units sold in the 7 days up to `through`.
    pub sold_week: i64,
    /// How recent the sales data is, not when the last unit sold.
    pub through: OffsetDateTime,
}

/// The volume-weighted value `fraction` of the way through the sales.
fn weighted(sales: &[Sale], fraction: f64) -> Option<f64> {
    let mut sorted: Vec<&Sale> = sales.iter().collect();
    sorted.sort_by(|left, right| left.price.total_cmp(&right.price));
    let target = sorted.iter().map(|sale| sale.units).sum::<f64>() * fraction;
    let mut seen = 0.0;
    for sale in &sorted {
        seen += sale.units;
        if seen >= target {
            return Some(sale.price);
        }
    }
    sorted.last().map(|sale| sale.price)
}

/// The rule itself, free of any database. `through` is the moment the data reaches (Unix seconds);
/// every window ends there, so data that lags two days is not mistaken for two days without a sale.
pub(crate) fn price_from_sales(sales: &[Sale], through: i64) -> Option<SalePrice> {
    let window = |days: i64| -> (Vec<Sale>, f64) {
        let picked: Vec<Sale> = sales
            .iter()
            .filter(|sale| sale.units > 0.0 && sale.price > 0.0)
            .filter(|sale| sale.at < through && sale.at >= through - days * DAY)
            .copied()
            .collect();
        let units = picked.iter().map(|sale| sale.units).sum();
        (picked, units)
    };
    let sold_week = window(7).1.round() as i64;
    let base = [7, 14, LOOKBACK_DAYS].into_iter().find_map(|days| {
        let (picked, units) = window(days);
        (units >= MIN_UNITS || (days == LOOKBACK_DAYS && units > 0.0)).then_some(picked)
    })?;
    let plat = |value: f64| value.round().max(1.0);
    let median = plat(weighted(&base, 0.5)?);
    let (recent, recent_units) = window(3);
    let sell = if recent_units >= MIN_UNITS {
        plat(weighted(&recent, 0.5)?).min(median)
    } else {
        median
    };
    Some(SalePrice {
        sell,
        median,
        low: plat(weighted(&base, 0.25)?).min(sell),
        high: plat(weighted(&base, 0.75)?).max(median),
        sold_week,
        through: OffsetDateTime::from_unix_timestamp(through).ok()?,
    })
}

/// The same day arrives from several sources. Each day is taken from one of them, so no sale counts
/// twice: Warframe.Market's own daily row when there is one (it covers the whole day; the hours can
/// be a partial night), otherwise its hours. Between equals, the fuller one.
#[derive(Default)]
struct DaySources {
    daily: Option<Sale>,
    /// Hours per (table, variant).
    hourly: HashMap<(u8, String), Vec<Sale>>,
}

fn merge_days(days: BTreeMap<i64, DaySources>) -> Vec<Sale> {
    let units = |sales: &Vec<Sale>| sales.iter().map(|sale| sale.units).sum::<f64>();
    days.into_values()
        .flat_map(|day| match day.daily {
            Some(sale) => vec![sale],
            None => day
                .hourly
                .into_values()
                .max_by(|left, right| units(left).total_cmp(&units(right)))
                .unwrap_or_default(),
        })
        .collect()
}

/// Sale prices for many items over one connection, each worked out once.
pub(crate) struct SalePrices<'a> {
    connection: &'a Connection,
    now: i64,
    /// The end of the newest day WSHistory's files have reached.
    files_through: Option<i64>,
    memo: HashMap<(String, String), Option<SalePrice>>,
}

impl<'a> SalePrices<'a> {
    pub(crate) fn new(connection: &'a Connection) -> Self {
        Self::at(connection, OffsetDateTime::now_utc())
    }

    pub(crate) fn at(connection: &'a Connection, now: OffsetDateTime) -> Self {
        let newest = |sql: &str| -> Option<i64> {
            connection
                .query_row(sql, [], |row| row.get::<_, Option<i64>>(0))
                .optional()
                .ok()
                .flatten()
                .flatten()
        };
        let files_through = newest(
            "SELECT CAST(strftime('%s', MAX(day)) AS INTEGER) FROM stats_history_days
             WHERE kind = 'closed'",
        )
        // No hourly files yet (a first launch): the daily ones.
        .or_else(|| {
            newest("SELECT CAST(strftime('%s', MAX(day)) AS INTEGER) FROM price_history_daily")
        })
        .map(|day| day + DAY);
        Self { connection, now: now.unix_timestamp(), files_through, memo: HashMap::new() }
    }

    /// `None` when nothing sold in the last 30 days (or the item is unknown).
    pub(crate) fn get(&mut self, item_key: &str, variant_key: &str) -> Option<SalePrice> {
        let key = (item_key.to_string(), variant_key.to_string());
        if let Some(known) = self.memo.get(&key) {
            return *known;
        }
        let price = self.load(item_key, variant_key).ok().flatten();
        self.memo.insert(key, price);
        price
    }

    fn load(&self, item_key: &str, variant_key: &str) -> Result<Option<SalePrice>> {
        // An unranked mod is `base` in one table and `rank:0` in another.
        let alternate = match variant_key {
            "base" => "rank:0",
            "rank:0" => "base",
            other => other,
        };
        let from = self.now - (LOOKBACK_DAYS + 5) * DAY;
        let mut through = self.files_through;
        let mut days: BTreeMap<i64, DaySources> = BTreeMap::new();
        let mut add = |table: u8, variant: String, hours: i64, at: i64, units: f64, price: f64| {
            if units <= 0.0 || price <= 0.0 {
                return;
            }
            through = Some(through.unwrap_or(0).max(at + hours * 3_600));
            let day = days.entry(at.div_euclid(DAY)).or_default();
            if hours == 24 {
                // Placed at noon, so a window that starts mid-day keeps the days mostly inside it.
                if day.daily.map_or(true, |known| units > known.units) {
                    day.daily = Some(Sale { at: at.div_euclid(DAY) * DAY + DAY / 2, units, price });
                }
            } else {
                day.hourly.entry((table, variant)).or_default().push(Sale { at, units, price });
            }
        };

        let mut statement = self.connection.prepare_cached(
            "SELECT variant_key, bucket_hours, bucket_at, volume, COALESCE(median, wa_price, avg_price, 0)
             FROM stats_history
             WHERE item_key = ?1 AND variant_key IN (?2, ?3) AND source_kind = 'closed'
               AND bucket_hours IN (1, 24) AND bucket_at >= ?4",
        )?;
        let mut rows = statement.query(params![item_key, variant_key, alternate, from])?;
        while let Some(row) = rows.next()? {
            add(0, row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?);
        }

        let mut statement = self.connection.prepare_cached(
            "SELECT variant_key, CAST(strftime('%s', day) AS INTEGER), volume,
                    COALESCE(median, wa_price, avg_price, 0)
             FROM price_history_daily
             WHERE item_key = ?1 AND variant_key IN (?2, ?3) AND order_type = 'closed'
               AND bucket_days = 1 AND day >= date(?4, 'unixepoch')",
        )?;
        let mut rows = statement.query(params![item_key, variant_key, alternate, from])?;
        while let Some(row) = rows.next()? {
            add(1, row.get(0)?, 24, row.get(1)?, row.get(2)?, row.get(3)?);
        }

        let mut fetched_at: Option<i64> = None;
        let mut statement = self.connection.prepare_cached(
            "SELECT variant_key, CASE domain_key WHEN '48hours' THEN 1 ELSE 24 END,
                    CAST(strftime('%s', bucket_at) AS INTEGER), volume,
                    COALESCE(median, wa_price, avg_price, 0),
                    CAST(strftime('%s', fetched_at) AS INTEGER)
             FROM statistics_cache
             WHERE item_key = ?1 AND variant_key IN (?2, ?3)
               AND domain_key IN ('48hours', '90days') AND source_kind = 'closed'
               AND bucket_at >= date(?4, 'unixepoch')",
        )?;
        let mut rows = statement.query(params![item_key, variant_key, alternate, from])?;
        while let Some(row) = rows.next()? {
            fetched_at = fetched_at.max(row.get(5)?);
            add(2, row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?);
        }

        let Some(through) = through.max(fetched_at).map(|at| at.min(self.now)) else {
            return Ok(None);
        };
        Ok(price_from_sales(&merge_days(days), through))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY0: i64 = 1_766_534_400; // 2025-12-24, midnight UTC

    fn daily(days_ago: i64, units: f64, price: f64) -> Sale {
        Sale { at: DAY0 - days_ago * DAY + DAY / 2, units, price }
    }

    /// The case that started this: 40p every day, one odd sale at 99p.
    #[test]
    fn odd_high_sales_do_not_move_the_price() {
        let mut sales: Vec<Sale> = (1..=20).map(|ago| daily(ago, 120.0, 40.0)).collect();
        sales.push(daily(2, 1.0, 99.0));
        sales.push(daily(4, 1.0, 100.0));
        let price = price_from_sales(&sales, DAY0).unwrap();
        assert_eq!((price.sell, price.median, price.low, price.high), (40.0, 40.0, 40.0, 40.0));
        assert_eq!(price.sold_week, 842);
    }

    #[test]
    fn a_falling_price_shows_at_once_and_a_rising_one_waits() {
        let falling: Vec<Sale> = (1..=7).map(|ago| daily(ago, 10.0, if ago <= 3 { 30.0 } else { 40.0 })).collect();
        let price = price_from_sales(&falling, DAY0).unwrap();
        assert_eq!((price.sell, price.median), (30.0, 40.0));
        let rising: Vec<Sale> = (1..=7).map(|ago| daily(ago, 10.0, if ago <= 3 { 50.0 } else { 40.0 })).collect();
        assert_eq!(price_from_sales(&rising, DAY0).unwrap().sell, 40.0);
    }

    #[test]
    fn a_slow_item_looks_further_back_and_says_how_little_sold() {
        let sales = [daily(2, 1.0, 90.0), daily(10, 4.0, 60.0), daily(12, 3.0, 62.0)];
        let price = price_from_sales(&sales, DAY0).unwrap();
        assert_eq!((price.sell, price.sold_week), (60.0, 1));
        assert!(price_from_sales(&[daily(40, 9.0, 60.0)], DAY0).is_none());
        assert_eq!(price_from_sales(&[daily(25, 1.0, 60.0)], DAY0).unwrap().sold_week, 0);
    }

    fn database() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE stats_history (item_key TEXT, variant_key TEXT, source_kind TEXT, bucket_hours INTEGER, bucket_at INTEGER, volume REAL, median REAL, wa_price REAL, avg_price REAL);
                 CREATE TABLE stats_history_days (day TEXT, kind TEXT);
                 CREATE TABLE price_history_daily (item_key TEXT, variant_key TEXT, order_type TEXT, day TEXT, volume REAL, median REAL, wa_price REAL, avg_price REAL, bucket_days INTEGER);
                 CREATE TABLE statistics_cache (item_key TEXT, variant_key TEXT, domain_key TEXT, bucket_at TEXT, source_kind TEXT, volume REAL, median REAL, wa_price REAL, avg_price REAL, fetched_at TEXT);
                 INSERT INTO stats_history_days VALUES ('2025-12-23', 'closed');",
            )
            .unwrap();
        connection
    }

    #[test]
    fn a_day_held_by_every_source_counts_once() {
        let connection = database();
        let day = DAY0 - DAY;
        connection
            .execute_batch(&format!(
                "INSERT INTO stats_history VALUES ('i','base','closed',1,{},2,50,NULL,NULL);
                 INSERT INTO stats_history VALUES ('i','base','closed',24,{day},10,40,NULL,NULL);
                 INSERT INTO stats_history VALUES ('i','base','live_sell',24,{day},900,99,NULL,NULL);
                 INSERT INTO price_history_daily VALUES ('i','base','closed','2025-12-23',9,41,NULL,NULL,1);
                 INSERT INTO price_history_daily VALUES ('i','base','closed','2025-12-22',500,80,NULL,NULL,7);
                 INSERT INTO statistics_cache VALUES ('i','base','48hours','2025-12-23T05:00:00Z','closed',2,50,NULL,NULL,'2025-12-23T06:00:00Z');",
                day + 5 * 3_600
            ))
            .unwrap();
        let now = OffsetDateTime::from_unix_timestamp(DAY0 + 2 * DAY).unwrap();
        let price = SalePrices::at(&connection, now).get("i", "base").unwrap();
        assert_eq!((price.sold_week, price.sell), (10, 40.0));
        assert_eq!(price.through.unix_timestamp(), DAY0, "as recent as the newest file");
    }

    #[test]
    fn a_fetch_newer_than_the_files_wins_and_ranks_stay_apart() {
        let connection = database();
        connection
            .execute_batch(
                "INSERT INTO statistics_cache VALUES ('i','rank:0','48hours','2025-12-25T09:00:00Z','closed',6,25,NULL,NULL,'2025-12-25T10:00:00.123Z');
                 INSERT INTO statistics_cache VALUES ('i','rank:5','90days','2025-12-20T00:00:00Z','closed',6,250,NULL,NULL,'2025-12-25T10:00:00.123Z');",
            )
            .unwrap();
        let now = OffsetDateTime::from_unix_timestamp(DAY0 + 2 * DAY).unwrap();
        let mut prices = SalePrices::at(&connection, now);
        let base = prices.get("i", "base").unwrap();
        assert_eq!(base.sell, 25.0);
        assert_eq!(base.through.unix_timestamp(), DAY0 + DAY + 10 * 3_600);
        assert_eq!(prices.get("i", "rank:5").unwrap().sell, 250.0);
        assert!(prices.get("i", "rank:3").is_none());
        assert!(prices.get("unknown", "base").is_none());
    }

    /// Speed and sanity on a copy of a real database: `WARSTONKS_DB=… cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn prices_a_real_database() {
        let path = std::env::var("WARSTONKS_DB").expect("WARSTONKS_DB");
        let connection = Connection::open_with_flags(
            format!("file:{path}?mode=ro&immutable=1"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
        )
        .unwrap();
        let keys: Vec<String> = connection
            .prepare("SELECT DISTINCT item_key FROM statistics_cache LIMIT 1500")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .flatten()
            .collect();
        let now = OffsetDateTime::from_unix_timestamp(1_766_534_400 + 361 * DAY).unwrap();
        let started = std::time::Instant::now();
        let mut prices = SalePrices::at(&connection, now);
        let priced = keys.iter().filter(|key| prices.get(key, "base").is_some()).count();
        println!("{priced}/{} priced in {:?}", keys.len(), started.elapsed());
        println!("Volt Prime Set: {:?}", prices.get("56783f24cbfa8f0432dd89b2", "base"));

        // The backtest: each price against the median of the seven days that followed it.
        let sets: Vec<String> = connection
            .prepare("SELECT DISTINCT item_key FROM statistics_cache WHERE slug LIKE '%\\_prime\\_set' ESCAPE '\\'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .flatten()
            .collect();
        let mut misses: Vec<f64> = Vec::new();
        for weeks_back in 1..=5 {
            let then = OffsetDateTime::from_unix_timestamp(DAY0 + (359 - weeks_back * 7) * DAY).unwrap();
            let mut before = SalePrices::at(&connection, then);
            let mut after = SalePrices::at(&connection, then + time::Duration::days(7));
            for key in &sets {
                let (Some(price), Some(real)) = (before.get(key, "base"), after.get(key, "base")) else {
                    continue;
                };
                if real.median >= 15.0 && real.sold_week > 0 {
                    misses.push(price.sell / real.median - 1.0);
                }
            }
        }
        misses.sort_by(f64::total_cmp);
        let share = |test: &dyn Fn(f64) -> bool| {
            100.0 * misses.iter().filter(|miss| test(**miss)).count() as f64 / misses.len() as f64
        };
        println!(
            "{} checks: median {:+.1}%, over 15% high {:.1}%, over 30% high {:.1}%, over 15% low {:.1}%",
            misses.len(),
            misses[misses.len() / 2] * 100.0,
            share(&|miss| miss > 0.15),
            share(&|miss| miss > 0.30),
            share(&|miss| miss < -0.15)
        );
    }
}
