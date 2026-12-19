// How often does a first look's verdict hold up? Replays an app database's stored order book
// snapshots through the kit (the app's own maths): each item variant as if it had never been seen
// before (one snapshot plus the hourly rows of that moment), then again once 6, 8 and 12 snapshots
// had been taken. Counts the Buys and Holds that later became Caution, how much of everything is
// Caution, and whether High manipulation risk was followed by a lower price a day later.
//
//   node bot-kit/build.mjs                       (once: the kit under test)
//   node bot-kit/first-look-replay.mjs <market_observatory.sqlite> [--stats <folder>]… [--json <file>]
//
// Offline: opens the database read-only and makes no network request. `--stats` adds raw
// Warframe.Market statistics bodies, one folder per collector run (`<slug>.json.gz`, WSHistory's
// `/var/lib/wshistory/hourly/runs/<run>`), for the hours the database itself does not hold.
//
// What it cannot reproduce: the full list of live sell orders is never stored (only its six
// cheapest levels), so the exit zone comes from history alone, as in the app's cached builds. Both
// sides of each comparison share that.

import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import { createRequire } from 'node:module';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath, pathToFileURL } from 'node:url';

const HOUR = 3_600_000;
const DAY = 24 * HOUR;
/** Warframe.Market publishes an hour's row 60 to 80 minutes after the hour starts (measured on
 *  6,000 rows, 2026-12-18) and a day's row within an hour or two of midnight. */
const HOURLY_LAG = 80 * 60_000;
const DAILY_LAG = DAY + 2 * HOUR;
/** The app keeps the newest 12 snapshots for its signals. The pattern checks need 6 to run, and one
 *  signal alone is High risk only when both halves of the 12 show it: so compare at each. */
const LOOKS = [6, 8, 12];
const WINDOW = 12;
/** "A day later" is the first snapshot 24 to 30 hours on; a fall or a rise is 5% or more. */
const OUTLOOK = [24 * HOUR, 30 * HOUR];
const MOVE = 0.05;

const FIELDS = ['min_price', 'max_price', 'open_price', 'closed_price', 'avg_price', 'wa_price', 'median',
  'moving_avg', 'donch_top', 'donch_bot'];
const camel = (name) => name.replace(/_(\w)/g, (_, letter) => letter.toUpperCase());

/** Every statistics row known for one item variant, and the spans of hours it is complete for. */
class Statistics {
  rows = new Map();
  fetches = new Set();

  add(bucketHours, kind, at, row, fetchedAt) {
    if (!Number.isFinite(at) || !Number.isFinite(fetchedAt)) return;
    if (bucketHours === 1) this.fetches.add(fetchedAt);
    const key = `${bucketHours}|${kind}|${at}`;
    const known = this.rows.get(key);
    if (!known || fetchedAt >= known.fetchedAt) this.rows.set(key, { bucketHours, kind, at, row, fetchedAt });
  }

  /** Whether some fetch covers every published hour of the 48 before `now`. A quiet hour has no
   *  row, so this is judged by the fetches, not the rows. */
  covers(now) {
    const spans = [...this.fetches].map((at) => [at - 48 * HOUR, at - HOURLY_LAG]).sort((a, b) => a[0] - b[0]);
    let reached = now - 47 * HOUR;
    for (const [from, to] of spans) if (from <= reached) reached = Math.max(reached, to);
    return reached >= now - HOURLY_LAG - HOUR;
  }

  /** The `/statistics` body Warframe.Market would have answered at `now`. */
  bodyAt(now, variantKey) {
    const body = { statistics_closed: { '48hours': [], '90days': [] }, statistics_live: { '48hours': [], '90days': [] } };
    const rank = variantKey.startsWith('rank:') ? { mod_rank: Number(variantKey.slice(5)) } : {};
    for (const { bucketHours, kind, at, row } of this.rows.values()) {
      const [domain, span, lag] = bucketHours === 1 ? ['48hours', 49 * HOUR, HOURLY_LAG] : ['90days', 91 * DAY, DAILY_LAG];
      if (at < now - span || at > now - lag) continue;
      const record = { datetime: new Date(at).toISOString(), ...rank, ...row };
      if (kind === 'closed') body.statistics_closed[domain].push(record);
      else body.statistics_live[domain].push({ ...record, order_type: kind === 'live_buy' ? 'buy' : 'sell' });
    }
    return { payload: body };
  }
}

function tableExists(db, name) {
  return db.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?").get(name) !== undefined;
}

function fromDatabase(db, statistics, itemKey, variantKey) {
  // As the app reads them: `base` also holds what was filed under `rank:0`.
  const variants = variantKey === 'base' ? ['rank:0', 'base'] : [variantKey];
  const pick = (row) => ({ volume: row.volume, ...Object.fromEntries(FIELDS.filter((f) => row[f] !== null).map((f) => [f, row[f]])) });
  for (const variant of variants) {
    if (tableExists(db, 'statistics_cache')) {
      for (const row of db.prepare('SELECT * FROM statistics_cache WHERE item_key = ? AND variant_key = ?').all(itemKey, variant)) {
        statistics.add(row.domain_key === '48hours' ? 1 : 24, row.source_kind, Date.parse(row.bucket_at), pick(row), Date.parse(row.fetched_at));
      }
    }
    if (tableExists(db, 'stats_history')) {
      // `wsh` hours are the closed-only backfill: no listings, so they would undercount the tape.
      const rows = db.prepare(
        `SELECT * FROM stats_history WHERE item_key = ? AND variant_key = ?
           AND ((bucket_hours = 1 AND origin = 'wfm') OR bucket_hours = 24)`).all(itemKey, variant);
      for (const row of rows) {
        statistics.add(row.bucket_hours, row.source_kind, row.bucket_at * 1000, pick(row), row.fetched_at * 1000);
      }
    }
  }
}

function fromArchive(kit, folders, statistics, slug, variantKey) {
  for (const folder of folders) {
    const file = path.join(folder, `${slug}.json.gz`);
    if (!fs.existsSync(file)) continue;
    const domains = kit.statisticsRows(JSON.parse(zlib.gunzipSync(fs.readFileSync(file)).toString('utf8')), variantKey);
    const hours = (domains['48hours'] ?? []).map((row) => Date.parse(row.bucketAt));
    if (hours.length === 0) continue;
    // The fetch happened no earlier than the newest row's publication.
    const fetchedAt = hours.reduce((a, b) => Math.max(a, b)) + HOURLY_LAG;
    for (const [domain, bucketHours] of [['48hours', 1], ['90days', 24]]) {
      for (const row of domains[domain] ?? []) {
        const record = { volume: row.volume };
        for (const field of FIELDS) if (row[camel(field)] != null) record[field] = row[camel(field)];
        statistics.add(bucketHours, row.sourceKind, Date.parse(row.bucketAt), record, fetchedAt);
      }
    }
  }
}

const snapshotOf = (row) => ({
  capturedAt: row.captured_at, lowestSell: row.lowest_sell, medianSell: row.median_sell, highestBuy: row.highest_buy,
  spread: row.spread, spreadPct: row.spread_pct, sellOrderCount: row.sell_order_count, sellQuantity: row.sell_quantity,
  buyOrderCount: row.buy_order_count, buyQuantity: row.buy_quantity, nearFloorSellerCount: row.near_floor_seller_count,
  nearFloorQuantity: row.near_floor_quantity, uniqueSellUsers: row.unique_sell_users, uniqueBuyUsers: row.unique_buy_users,
  pressureRatio: row.pressure_ratio, entryDepth: row.entry_depth, exitDepth: row.exit_depth, depthLevels: [],
});

/** Replays every series in the database. Returns one record per window; `first` marks each item
 *  variant's earliest, the independent sample. */
export function replay(databasePath, kit, { stats = [] } = {}) {
  const db = new DatabaseSync(databasePath, { readOnly: true });
  const series = db.prepare(
    `SELECT item_key, MAX(slug) AS slug, variant_key, seller_mode, COUNT(*) AS n
       FROM orderbook_snapshots GROUP BY item_key, variant_key, seller_mode ORDER BY slug, variant_key, seller_mode`).all();
  const levels = db.prepare('SELECT side, price, quantity, order_count AS orderCount, band_kind AS bandKind FROM orderbook_snapshot_levels WHERE snapshot_id = ? ORDER BY side DESC, price');
  const coverage = { series: series.length, snapshots: 0, tooFewSnapshots: 0, noHourlyRows: 0, replayed: 0 };
  const windows = [];

  for (const { item_key: itemKey, slug, variant_key: variantKey, seller_mode: sellerMode, n } of series) {
    coverage.snapshots += n;
    if (n < LOOKS[0]) {
      coverage.tooFewSnapshots += 1;
      continue;
    }
    const stored = db.prepare(
      `SELECT * FROM orderbook_snapshots WHERE item_key = ? AND variant_key = ? AND seller_mode = ?
        ORDER BY captured_at`).all(itemKey, variantKey, sellerMode);
    const statistics = new Statistics();
    fromDatabase(db, statistics, itemKey, variantKey);
    fromArchive(kit, stats, statistics, slug, variantKey);

    const verdict = (index, looks) => {
      const row = stored[index];
      const now = Date.parse(row.captured_at);
      const current = { ...snapshotOf(row), depthLevels: levels.all(row.snapshot_id).map((level) => ({ ...level })) };
      const recent = stored.slice(index - looks + 1, index + 1).map(snapshotOf);
      const { analysis } = kit.analyzeItem({
        now: new Date(now).toISOString(), itemKey, slug, variantKey, sellerMode,
        statistics: { body: statistics.bodyAt(now, variantKey), fetchedAt: new Date(now).toISOString() },
        snapshot: current, recentSnapshots: recent, snapshotHistory: recent,
        itemDetails: { itemKey, name: slug, slug, tags: [], polarities: [], parentNames: [], abilityNames: [], attackNames: [], statHighlights: [] },
      });
      return {
        action: analysis.actionCard.suggestedAction,
        confidence: analysis.actionCard.confidenceSummary.level,
        risk: analysis.manipulationRisk.riskLevel,
        signals: analysis.manipulationRisk.signals.filter((signal) => signal.active).map((signal) => signal.key),
      };
    };

    let first = true;
    for (let start = 0; start + LOOKS[0] <= stored.length;) {
      const at = Date.parse(stored[start].captured_at);
      if (!statistics.covers(at)) {
        start += 1;
        continue;
      }
      const record = { slug, variantKey, sellerMode, at: stored[start].captured_at, first, opening: verdict(start, 1), later: {} };
      for (const looks of LOOKS) {
        const index = start + looks - 1;
        if (index >= stored.length) break;
        const now = Date.parse(stored[index].captured_at);
        if (!statistics.covers(now)) break;
        // The same moment judged as a first look again: what is left is down to the extra looks.
        const after = stored.find((row) => Date.parse(row.captured_at) >= now + OUTLOOK[0]);
        const floor = stored[index].lowest_sell;
        const known = floor && after?.lowest_sell && Date.parse(after.captured_at) <= now + OUTLOOK[1];
        record.later[looks] = {
          ...verdict(index, looks), alone: verdict(index, 1).action, hours: (now - at) / HOUR,
          dayMove: known ? after.lowest_sell / floor - 1 : null,
        };
      }
      if (record.later[LOOKS[0]]) {
        windows.push(record);
        first = false;
        start += WINDOW;
      } else {
        start += 1;
      }
    }
    coverage[first ? 'noHourlyRows' : 'replayed'] += 1;
  }
  db.close();
  return { coverage, windows };
}

/** First-look verdict → what became of it after `looks` snapshots. */
export function summarise(windows, looks) {
  const table = {};
  for (const { opening, later } of windows) {
    const then = later[looks];
    if (!then) continue;
    const row = (table[opening.action] ??= { total: 0, Buy: 0, Hold: 0, Wait: 0, Caution: 0, byTheChecks: 0, hours: [] });
    row.total += 1;
    row[then.action] += 1;
    if (then.action === 'Caution' && then.alone !== 'Caution') row.byTheChecks += 1;
    row.hours.push(then.hours);
  }
  for (const row of Object.values(table)) {
    row.hours.sort((a, b) => a - b);
    row.medianHours = row.hours[Math.floor(row.hours.length / 2)];
    delete row.hours;
  }
  return table;
}

/** The share of every replay that is Caution, whatever the first look said. */
export function cautionShare(windows) {
  const share = (verdicts) => ({ replays: verdicts.length, Caution: verdicts.filter((v) => v.action === 'Caution').length,
    'High risk': verdicts.filter((v) => v.risk === 'High').length });
  return Object.fromEntries([[1, windows.map((window) => window.opening)],
    ...LOOKS.map((looks) => [looks, windows.map((window) => window.later[looks]).filter(Boolean)])]
    .map(([looks, verdicts]) => [looks, share(verdicts)]));
}

/** What the cheapest listing did in the day after, for High risk and for the rest. */
export function outlook(windows, looks) {
  return Object.fromEntries([['High risk', true], ['The rest', false]].map(([name, high]) => {
    const cases = windows.filter(({ later }) => later[looks]?.dayMove != null && (later[looks].risk === 'High') === high);
    const moves = cases.map(({ later }) => later[looks].dayMove).sort((a, b) => a - b);
    return [name, {
      cases: cases.length,
      items: new Set(cases.map((window) => `${window.slug} ${window.variantKey}`)).size,
      fell: moves.filter((move) => move <= -MOVE).length,
      rose: moves.filter((move) => move >= MOVE).length,
      median: moves[Math.floor(moves.length / 2)] ?? null,
    }];
  }));
}

function print({ coverage, windows }) {
  console.log(`${coverage.series} item variants with ${coverage.snapshots} snapshots in the database:`);
  console.log(`  ${coverage.replayed} replayed`);
  console.log(`  ${coverage.tooFewSnapshots} skipped: fewer than ${LOOKS[0]} snapshots`);
  console.log(`  ${coverage.noHourlyRows} skipped: no complete 48 hours of hourly rows at any snapshot`);
  for (const [title, sample] of [
    ['One first look per item variant (its earliest)', windows.filter((window) => window.first)],
    [`Every ${WINDOW} snapshots started afresh (the same items repeat)`, windows],
  ]) {
    for (const looks of LOOKS) {
      const table = summarise(sample, looks);
      if (Object.keys(table).length === 0) continue;
      console.log(`\n${title}, after ${looks} snapshots`);
      console.table(Object.fromEntries(['Buy', 'Hold', 'Wait', 'Caution'].filter((action) => table[action]).map((action) => {
        const row = table[action];
        return [`First look: ${action}`, {
          total: row.total, 'now Buy': row.Buy, 'now Hold': row.Hold, 'now Wait': row.Wait, 'now Caution': row.Caution,
          'Caution %': Math.round((100 * row.Caution) / row.total),
          'only by the extra looks': row.byTheChecks,
          'median hours between': Number(row.medianHours.toFixed(1)),
        }];
      })));
    }
  }
  if (windows.length === 0) return;
  const percent = (part, all) => (all ? `${part} (${Math.round((100 * part) / all)}%)` : '-');
  console.log('\nEvery replay, whatever its first look said, by snapshots taken');
  console.table(Object.fromEntries(Object.entries(cautionShare(windows)).map(([looks, row]) => [looks, {
    replays: row.replays, Caution: percent(row.Caution, row.replays), 'High risk': percent(row['High risk'], row.replays) }])));
  console.log(`\nThe cheapest listing a day after ${WINDOW} snapshots (moves of ${MOVE * 100}% or more)`);
  console.table(Object.fromEntries(Object.entries(outlook(windows, WINDOW)).map(([name, row]) => [name, {
    cases: row.cases, items: row.items, fell: percent(row.fell, row.cases), rose: percent(row.rose, row.cases),
    'median %': row.median === null ? '-' : Number((100 * row.median).toFixed(1)) }])));
  const flips = windows
    .filter((window) => window.first && window.opening.action === 'Buy')
    .map((window) => ({ window, looks: LOOKS.find((looks) => window.later[looks]?.action === 'Caution') }))
    .filter(({ looks }) => looks !== undefined);
  if (flips.length > 0) {
    console.log('\nFirst-look Buys that became Caution:');
    for (const { window, looks } of flips) {
      const then = window.later[looks];
      const why = then.alone === 'Caution' ? 'the order book turned' : `${then.risk} risk: ${then.signals.join(', ')}`;
      console.log(`  ${window.slug} ${window.variantKey}  ${window.at}  by snapshot ${looks}  ${why}`);
    }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = process.argv.slice(2);
  const take = (flag) => {
    const found = [];
    for (let at = args.indexOf(flag); at !== -1; at = args.indexOf(flag)) found.push(args.splice(at, 2)[1]);
    return found;
  };
  const stats = take('--stats');
  const [json] = take('--json');
  const [database] = args;
  if (!database || !fs.existsSync(database) || stats.some((folder) => !folder || !fs.existsSync(folder))) {
    console.error('Usage: node bot-kit/first-look-replay.mjs <market_observatory.sqlite> [--stats <folder>]… [--json <file>]');
    process.exit(1);
  }
  const kitPath = path.join(path.dirname(fileURLToPath(import.meta.url)), 'dist', 'package', 'index.cjs');
  if (!fs.existsSync(kitPath)) {
    console.error('Build the kit first: node bot-kit/build.mjs');
    process.exit(1);
  }
  const kit = createRequire(import.meta.url)(kitPath);
  console.log(`Verdict rule ${kit.versions().actionRuleVersion}, kit ${kit.CORE_VERSION}`);
  const result = replay(database, kit, { stats });
  print(result);
  if (json) fs.writeFileSync(json, JSON.stringify(result, null, 1));
}
