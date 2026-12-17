'use strict';
// @warstonks/bot-kit: the WarStonks app's own market maths for the Pulse bot.
//
// `core/` is warstonks-core compiled to WebAssembly: the same Rust the app runs, so a verdict,
// zone or flip here is the app's, to the last digit. `shared.cjs` is the app's TypeScript libs.
// Every core function takes a plain object and returns one; times are RFC 3339 strings.
// Nothing here touches the network, a clock or a disk.

const core = require('./core/core.js');
const shared = require('./shared.cjs');
const { CORE_VERSION } = require('./version.json');

const call = (fn, request) => JSON.parse(fn(JSON.stringify(request)));
const text = (body) => (typeof body === 'string' ? body : JSON.stringify(body));

module.exports = {
  /** The WarStonks release this kit was built from. */
  CORE_VERSION,
  /** `{ core, analyticsCacheVersion, actionRuleVersion }`. */
  versions: () => JSON.parse(core.versions()),
  /** A WFM `/v2/orders/item/{slug}` body → `{ snapshot, sellOrders, buyOrders }`. */
  parseOrders: (body, variantKey, sellerMode, capturedAt) =>
    JSON.parse(core.parseOrders(text(body), variantKey, sellerMode, capturedAt)),
  /** A WFM `/v1/items/{slug}/statistics` body → `{ '48hours': rows, '90days': rows }` for one
   *  variant: what the app records into its kept history on every statistics fetch. */
  statisticsRows: (body, variantKey) => JSON.parse(core.statisticsRows(text(body), variantKey)),
  /** The Overview: `{ analytics, analysis }`. */
  analyzeItem: (request) => call(core.analyzeItem, request),
  /** One chart range: `domain` 48h/7d/30d/90d, `bucket`, `detail` full or signals. */
  itemAnalytics: (request) => call(core.itemAnalytics, request),
  /** The 30-day price model, or null. */
  priceModel: (request) => call(core.priceModel, request),
  /** A set flip (`/set`). */
  setEntry: (request) => call(core.setEntry, request),
  /** A relic's ROI at every refinement, or null. */
  relicEntry: (request) => call(core.relicEntry, request),
  /** The opportunities board (`/opportunities`). */
  opportunitiesBoard: (request) => call(core.opportunitiesBoard, request),
  /** The history rows to keep (hourly 30 days → daily 180 days → weekly). */
  tierHistoryRows: (request) => call(core.tierHistoryRows, request),
  /** The kept rows to read for `[from, to)`, finest first per day. */
  pickFinest: (request) => call(core.pickFinest, request),
  /** The app's TypeScript libs (chart model and indicators, farming odds, set and ducat sorting,
   *  item search, health labels, the English strings). */
  shared,
};
