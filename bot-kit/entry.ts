// The shared TypeScript libs the bot uses, bundled by build.mjs into one CommonJS file
// (`shared.cjs`). The libs are the app's own, unchanged: the bot ranks, labels and charts exactly
// as the app does. Add a lib here only if it is pure (no React, no store, no Tauri).
export * from '../src/lib/chartModel.ts';
export * from '../src/lib/chartIndicators.ts';
// What a chart draws by default (ranges, buckets), and every series' name and colour token.
export * from '../src/lib/chartSettings.ts';
export * from '../src/pages/Market/charts/chartLabels.ts';
export * from '../src/lib/farmParts.ts';
export * from '../src/lib/relicDropOdds.ts';
export * from '../src/lib/setCards.ts';
export * from '../src/lib/ducats.ts';
export * from '../src/lib/itemSearch.ts';
export * from '../src/lib/healthLabels.ts';
// healthLabels takes a translate function: `(key, vars) => translate('en', key, vars)`.
export { translate } from '../src/i18n/translate.ts';
export { en } from '../src/i18n/en.ts';
