// The first-look replay on a database built from the golden fixtures: it must judge a stored
// moment as the app did, skip what it cannot judge, and leave the file alone.

import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import { cautionShare, outlook, replay, summarise } from './first-look-replay.mjs';

const kitDir = path.dirname(fileURLToPath(import.meta.url));
const kit = createRequire(import.meta.url)('./dist/package/index.cjs');
const fixture = (name) =>
  JSON.parse(fs.readFileSync(path.join(kitDir, '..', 'crates', 'warstonks-core', 'tests', 'fixtures', name, 'input.json'), 'utf8'));

const STATS = ['volume', 'min_price', 'max_price', 'open_price', 'closed_price', 'avg_price', 'wa_price', 'median', 'moving_avg', 'donch_top', 'donch_bot'];
const SNAPSHOT = ['lowest_sell', 'median_sell', 'highest_buy', 'spread', 'spread_pct', 'sell_order_count', 'sell_quantity',
  'buy_order_count', 'buy_quantity', 'near_floor_seller_count', 'near_floor_quantity', 'unique_sell_users', 'unique_buy_users',
  'pressure_ratio', 'entry_depth', 'exit_depth'];
const camel = (name) => name.replace(/_(\w)/g, (_, letter) => letter.toUpperCase());

/** The fixture's last `looks` snapshots, four minutes apart and ending at its `now`. */
function store(db, input, looks, { slug = input.slug, withStatistics = true } = {}) {
  const { snapshot } = kit.parseOrders(input.orders, input.variantKey, input.sellerMode, input.capturedAt);
  const snapshots = [...input.snapshotHistory, snapshot].slice(-looks);
  snapshots.forEach((entry, index) => {
    const at = new Date(Date.parse(input.now) - (snapshots.length - 1 - index) * 4 * 60_000).toISOString();
    const { lastInsertRowid } = db.prepare(
      `INSERT INTO orderbook_snapshots (item_key, slug, variant_key, seller_mode, captured_at, ${SNAPSHOT.join(', ')})
       VALUES (?, ?, ?, ?, ?, ${SNAPSHOT.map(() => '?').join(', ')})`,
    ).run(slug, slug, input.variantKey, input.sellerMode, at, ...SNAPSHOT.map((name) => entry[camel(name)] ?? null));
    for (const level of entry.depthLevels) {
      db.prepare('INSERT INTO orderbook_snapshot_levels VALUES (?, ?, ?, ?, ?, ?)')
        .run(lastInsertRowid, level.side, level.price, level.quantity, level.orderCount, level.bandKind);
    }
  });
  if (!withStatistics) return;
  const rank = input.variantKey === 'base' ? 0 : Number(input.variantKey.slice(5));
  const { statistics_closed: closed, statistics_live: live } = input.statistics.payload;
  for (const domain of ['48hours', '90days']) {
    for (const row of [...closed[domain], ...live[domain]]) {
      if ((row.mod_rank ?? 0) !== rank) continue;
      const kind = row.order_type ? `live_${row.order_type}` : 'closed';
      db.prepare(`INSERT OR REPLACE INTO statistics_cache VALUES (?, ?, ?, ?, ?, ${STATS.map(() => '?').join(', ')}, ?)`)
        .run(slug, input.variantKey, domain, new Date(row.datetime).toISOString(), kind, ...STATS.map((name) => row[name] ?? null), input.statsFetchedAt);
    }
  }
}

function database(t, fill) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'first-look-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const file = path.join(dir, 'market_observatory.sqlite');
  const db = new DatabaseSync(file);
  db.exec(`
    CREATE TABLE orderbook_snapshots (snapshot_id INTEGER PRIMARY KEY, item_key, slug, variant_key, seller_mode, captured_at, ${SNAPSHOT.join(', ')});
    CREATE TABLE orderbook_snapshot_levels (snapshot_id, side, price, quantity, order_count, band_kind);
    CREATE TABLE statistics_cache (item_key, variant_key, domain_key, bucket_at, source_kind, ${STATS.join(', ')}, fetched_at,
      PRIMARY KEY (item_key, variant_key, domain_key, bucket_at, source_kind));`);
  fill(db);
  db.close();
  return file;
}

test('a stored moment is judged as the app judged it, first look and twelfth', (t) => {
  const input = fixture('arcane_rank5_online');
  const file = database(t, (db) => store(db, input, 12));
  const before = createHash('sha256').update(fs.readFileSync(file)).digest('hex');
  const { coverage, windows } = replay(file, kit);
  assert.deepEqual(coverage, { series: 1, snapshots: 12, tooFewSnapshots: 0, noHourlyRows: 0, replayed: 1 });
  const [{ opening, later }] = windows;
  // Hold as a first look (first_look_hold). Four minutes apart, its floor keeps cycling in both
  // halves of the twelve, so the signal lasts: High risk, Caution.
  assert.equal(later[12].alone, 'Hold');
  assert.equal(later[12].action, 'Caution');
  assert.equal(later[12].risk, 'High');
  const table = summarise(windows, 12);
  assert.equal(table[opening.action].Caution, 1);
  assert.equal(table[opening.action].byTheChecks, 1);
  assert.deepEqual(cautionShare(windows)[12], { replays: 1, Caution: 1, 'High risk': 1 });
  assert.equal(outlook(windows, 12)['High risk'].cases, 0, 'no snapshot a day later, so no outlook');
  assert.equal(createHash('sha256').update(fs.readFileSync(file)).digest('hex'), before, 'the database is untouched');
});

test('what cannot be judged is skipped and counted', (t) => {
  const file = database(t, (db) => {
    store(db, fixture('buy_setup'), 12);
    store(db, fixture('deep_mod'), 5);
    store(db, fixture('history_merge'), 8, { withStatistics: false });
  });
  const { coverage, windows } = replay(file, kit);
  assert.deepEqual(coverage, { series: 3, snapshots: 25, tooFewSnapshots: 1, noHourlyRows: 1, replayed: 1 });
  assert.equal(windows.length, 1);
  assert.deepEqual(Object.keys(windows[0].later), ['6', '8', '12']);
});
