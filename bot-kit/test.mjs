// The bot kit's test: the WebAssembly build gives the app's numbers, byte for byte.
//   1. Every golden fixture through the golden WASM build, compared as text with what the app
//      recorded (crates/warstonks-core/tests/*/expected.json).
//   2. The market case through the shipped package's own functions (index.cjs → core/), in the
//      request format the bot sends.
//   3. A few of the TS libs' own test cases against shared.cjs.
// Run after build.mjs: node bot-kit/test.mjs

import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const kitDir = path.dirname(fileURLToPath(import.meta.url));
const fixturesDir = path.resolve(kitDir, '..', 'crates', 'warstonks-core', 'tests');
const kit = require('./dist/package/index.cjs');
const golden = require('./dist/golden/core.js');

const cases = (folder) =>
  fs
    .readdirSync(path.join(fixturesDir, folder))
    .map((name) => path.join(fixturesDir, folder, name))
    .filter((dir) => fs.existsSync(path.join(dir, 'input.json')))
    .sort();
const readJson = (file) => JSON.parse(fs.readFileSync(file, 'utf8'));

test('every golden fixture matches the app through WebAssembly', () => {
  const runs = [
    ...cases('fixtures').map((dir) => ['item', dir]),
    ...cases('market-fixtures').map((dir) => ['market', dir]),
  ];
  assert.ok(runs.length >= 15, `expected the golden cases, found ${runs.length}`);
  for (const [kind, dir] of runs) {
    const actual = golden.runGoldenCase(kind, fs.readFileSync(path.join(dir, 'input.json'), 'utf8'));
    const expected = fs.readFileSync(path.join(dir, 'expected.json'), 'utf8');
    assert.ok(actual === expected, `${path.relative(fixturesDir, dir)} differs from the app's output`);
  }
});

test('the package reproduces the market case from bot requests', () => {
  const dir = cases('market-fixtures')[0];
  const raw = readJson(path.join(dir, 'input.json'));
  const expected = readJson(path.join(dir, 'expected.json'));

  const models = {};
  for (const [key, source] of Object.entries(raw.models)) {
    models[key] =
      source === 'statistics'
        ? kit.priceModel({ now: raw.now, statistics: raw.statistics[key] })
        : kit.priceModel({
            now: raw.now,
            history: raw.history[key].map((r) => ({
              bucketAt: `${r[0]}T00:00:00Z`, sourceKind: 'closed', volume: r[1], minPrice: r[2],
              maxPrice: r[3], openPrice: r[4], closedPrice: r[5], avgPrice: r[6], waPrice: r[7],
              median: r[8], movingAvg: r[9], donchTop: r[10], donchBot: r[11],
            })),
          });
  }
  assert.deepEqual(models, expected.models);
  const modelOf = (key) => (key != null && key in models ? models[key] : null);

  const sets = raw.sets.map((set) =>
    kit.setEntry({
      root: set.root,
      setModel: modelOf(set.root.itemKey),
      parts: set.components.map((part) => ({ ...part, model: modelOf(part.componentItemKey) })),
    }),
  );
  assert.deepEqual(sets, expected.setEntries);

  const relics = raw.relics.map((relic) =>
    kit.relicEntry({
      root: relic.root,
      variants: relic.variants,
      slugToItemKey: raw.catalog.slugToItemKey,
      images: raw.catalog.images,
      models,
    }),
  );
  assert.deepEqual(relics, expected.relicEntries);

  const board = kit.opportunitiesBoard({ sets, extra: raw.extraOpportunities, newSlugs: raw.newSlugs });
  assert.deepEqual(board, expected.board);
});

test('parseOrders captures the snapshot the app analysed', () => {
  let checked = 0;
  for (const dir of cases('fixtures')) {
    const input = readJson(path.join(dir, 'input.json'));
    if (input.orders == null) continue;
    const { snapshot } = kit.parseOrders(input.orders, input.variantKey, input.sellerMode, input.capturedAt);
    const expected = readJson(path.join(dir, 'expected.json'));
    assert.deepEqual(snapshot, expected.analytics['48h/1h'].currentSnapshot, path.basename(dir));
    checked += 1;
  }
  assert.ok(checked >= 5);
});

test('statisticsRows hands over the rows the app records into its history', () => {
  const raw = readJson(path.join(cases('market-fixtures')[0], 'input.json'));
  const statistics = Object.values(raw.statistics)[0];
  const payload = statistics.body.payload;
  const rows = kit.statisticsRows(statistics.body, 'base');
  assert.deepEqual(Object.keys(rows).sort(), ['48hours', '90days']);
  for (const domain of ['48hours', '90days']) {
    // `base` takes rows with no rank or rank 0, closed and live alike.
    const base = (list) => (list[domain] || []).filter((row) => (row.mod_rank ?? 0) === 0);
    const live = base(payload.statistics_live);
    assert.equal(rows[domain].filter((row) => row.sourceKind === 'closed').length, base(payload.statistics_closed).length);
    assert.equal(
      rows[domain].filter((row) => row.sourceKind.startsWith('live_')).length,
      live.filter((row) => row.order_type === 'buy' || row.order_type === 'sell').length,
    );
  }
  const first = payload.statistics_closed['48hours'][0];
  const match = rows['48hours'].find(
    (row) => row.sourceKind === 'closed' && Date.parse(row.bucketAt) === Date.parse(first.datetime),
  );
  assert.equal(match.median, first.median);
  assert.equal(match.volume, first.volume);
  assert.equal(match.donchBot, first.donch_bot);
  // A rank the item never trades at has no rows.
  const ranked = kit.statisticsRows(statistics.body, 'rank:5');
  assert.equal(Object.values(ranked).flat().length, 0);
  assert.throws(() => kit.statisticsRows('not json', 'base'));
});

test('versions and errors', () => {
  const pkg = readJson(path.join(kitDir, 'dist', 'package', 'package.json'));
  assert.equal(kit.CORE_VERSION, pkg.version);
  const versions = kit.versions();
  assert.equal(typeof versions.analyticsCacheVersion, 'number');
  assert.equal(typeof versions.actionRuleVersion, 'number');
  assert.throws(() => kit.priceModel({ now: 'yesterday' }), /RFC 3339/);
  assert.throws(() => kit.analyzeItem({}), /analyzeItem/);
});

test('shared.cjs runs the libs as the app does', () => {
  const { shared } = kit;
  // relicDropOdds: 5 radiant runs at 20 % is 67 %, not 100 %.
  assert.ok(Math.abs(shared.atLeastOneChance([{ chance: 0.2, count: 5 }]) - 0.67232) < 1e-5);
  // ducats: bands split at 8 and 5 ducats per plat.
  assert.equal(shared.ducatBand(8), 'good');
  assert.equal(shared.ducatBand(5), 'fair');
  // itemSearch: the English name still finds a localised item.
  const mesa = { name: '虐星 Prime 一套', nameEn: 'Mesa Prime Set', slug: 'mesa_prime_set' };
  assert.equal(shared.scoreItemQuery('mesa prime', mesa), shared.MATCH_PREFIX);
  // healthLabels with the English strings.
  const t = (key, vars) => shared.translate('en', key, vars);
  assert.equal(shared.tHealth(t, 'Thin market'), shared.en['health.thinMarket']);
});

test('the chart names and colours are the app\'s', () => {
  const { shared } = kit;
  assert.equal(shared.DEFAULT_BUCKET_BY_DOMAIN['7d'], '6h');
  const css = fs.readFileSync(path.resolve(kitDir, '..', 'src', 'index.css'), 'utf8');
  const metas = [...Object.values(shared.LINE_META), ...Object.values(shared.OVERLAY_META), ...Object.values(shared.PANE_META), ...Object.values(shared.LEVEL_META)];
  for (const meta of metas) {
    assert.ok(shared.en[meta.label], `${meta.label} has English text`);
    assert.match(kit.color(meta.color), /^(#|rgb)/, `${meta.color} resolves to a colour`);
  }
  assert.ok(css.includes(`--color-chart-lowest: ${kit.theme['chart-lowest']};`));
});

test('selfCheck passes on this build and notices a wrong number', () => {
  assert.deepEqual(kit.selfCheck(), { ok: true, differences: [] });
  const fixture = require('./dist/package/selfcheck.json');
  const right = fixture.expected.analysis.headline.entryPrice;
  fixture.expected.analysis.headline.entryPrice = right + 1;
  assert.deepEqual(kit.selfCheck(), { ok: false, differences: ['analysis.headline.entryPrice'] });
  fixture.expected.analysis.headline.entryPrice = right;
});
