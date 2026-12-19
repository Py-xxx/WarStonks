# @warstonks/bot-kit

The WarStonks app's market maths for the Pulse Discord bot, so the bot's numbers are the app's.

- `core/`: `warstonks-core` (the Rust the app runs) compiled to WebAssembly. One file for every
  host: x64, Windows, the ARM Pi.
- `shared.cjs`: the app's TypeScript libs (`src/lib`): chart model, settings, labels and indicators, farming odds,
  set and ducat sorting, item search, health labels, the English strings.
- `theme.json`: the app's colour tokens (`src/index.css`), as `kit.theme` and `kit.color('var(--color-…)')`.
- `selfcheck.json`: one golden fixture; `kit.selfCheck()` runs it and compares with the app's answer.
- `version.json`: `CORE_VERSION`, the WarStonks release it was built from.

One kit per WarStonks release, attached to the GitHub release as
`warstonks-bot-kit-<version>.tgz`. Pin it by URL in the bot's `package.json`; `package-lock.json`
records its hash. Nothing is downloaded at runtime.

```js
const kit = require('@warstonks/bot-kit');
const { snapshot, sellOrders } = kit.parseOrders(ordersBody, 'base', 'ingame', capturedAt);
const { analysis } = kit.analyzeItem({ now, itemKey, slug, variantKey: 'base', sellerMode: 'ingame',
  statistics: { body: statisticsBody, fetchedAt }, snapshot, liveSellOrders: sellOrders, /* … */ });
```

History: `statisticsRows(body, variantKey)` gives the rows the app records into its kept history
on every statistics fetch (`48hours` as 1-hour buckets, `90days` as 24-hour ones);
`tierHistoryRows` folds kept rows as they age and `pickFinest` picks what to read.

Requests: `crates/warstonks-core-wasm/src/lib.rs` documents every field. The inputs are what the
app reads from its SQLite; the bot's store must hand over the same (see `ItemInput` in
`crates/warstonks-core/src/analysis.rs`).

Build: `node bot-kit/build.mjs [--pack]`, then `node bot-kit/test.mjs`. The test runs every golden
fixture through the WebAssembly build and compares it with what the app recorded, byte for byte.
