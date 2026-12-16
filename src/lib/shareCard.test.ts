import { strict as assert } from 'node:assert';
import { test } from 'node:test';

import type { TranslateFn } from '../i18n/translate.ts';
import type { PortfolioPnlSummary } from '../types/index.ts';
import { formatPercentValue, formatPlatinumValue, formatSignedPlatinumValue } from './portfolioFormat.ts';
import {
  buildShareCardContent,
  pickBestFlips,
  SHARE_FLIP_LIMIT,
  shareChartPoints,
  shareFlipCandidates,
  shareOfProfit,
  type ShareCardOptions,
} from './shareCard.ts';

// Keys come back as `key{vars}`, so a test reads which string was asked for and with what.
const t: TranslateFn = (key, vars) => (vars ? `${key}${JSON.stringify(vars)}` : key);
const n = (value: number) => new Intl.NumberFormat().format(value);

const rows = [
  { label: 'Wisp Prime Set', value: 2310, tradeCount: 4 },
  { label: 'Volt Prime Systems', value: 1120, tradeCount: 3 },
  { label: 'Ash Prime Blueprint', value: 860, tradeCount: 2 },
  { label: 'Saryn Prime Set', value: 400, tradeCount: 1 },
  { label: 'Loss Item', value: -150, tradeCount: 1 },
  { label: 'Even Item', value: 0, tradeCount: 1 },
];

function summary(overrides: Partial<PortfolioPnlSummary> = {}): PortfolioPnlSummary {
  return {
    period: '30d',
    lastUpdatedAt: null,
    realizedProfit: 12480,
    unrealizedValue: 900,
    unrealizedPnl: 120,
    totalPnl: 12600,
    openExposure: 780,
    turnoverBought: 0,
    turnoverSold: 0,
    totalTrades: 50,
    closedTrades: 42,
    openBuys: 3,
    keptItems: 0,
    costBasisCoveragePct: 100,
    currentValueCoveragePct: 100,
    winRate: 71.43,
    averageMargin: 23,
    averageProfitPerTrade: 297,
    averageHoldHours: 10,
    soldAsSetProfit: 0,
    flipProfit: 0,
    unmatchedSellRevenue: 0,
    partialCostBasisRevenue: 0,
    keptInventoryValue: 0,
    partialSetProfit: 0,
    bestTradeItem: null,
    bestTradeProfit: null,
    worstTradeItem: null,
    worstTradeProfit: null,
    previousRealizedProfit: null,
    itemBreakdown: rows,
    inventoryRows: [],
    auditRows: [],
    categoryBreakdown: [],
    sourceBreakdown: [],
    cumulativeProfitPoints: [
      { bucketAt: '2026-12-01T00:00:00Z', label: '', realizedProfit: 100, cumulativeProfit: 100 },
      { bucketAt: '2026-12-02T00:00:00Z', label: '', realizedProfit: 400, cumulativeProfit: 500 },
    ],
    profitPerTradePoints: [],
    notes: [],
    ...overrides,
  };
}

const plat: ShareCardOptions = { mode: 'plat', showName: true, hiddenItems: new Set() };
const percent: ShareCardOptions = { mode: 'percent', showName: true, hiddenItems: new Set() };

test('the moved formatters print what the page printed', () => {
  assert.equal(formatPlatinumValue(1234), `${n(1234)}p`);
  assert.equal(formatPlatinumValue(null), '—');
  assert.equal(formatSignedPlatinumValue(1234), `+${n(1234)}p`);
  assert.equal(formatSignedPlatinumValue(-56), `${n(-56)}p`);
  assert.equal(formatSignedPlatinumValue(0), '0p');
  assert.equal(formatPercentValue(23), '23%');
  assert.equal(formatPercentValue(71.43), '71.4%');
  assert.equal(formatPercentValue(null), '—');
});

test('candidates are the profitable rows, in the page order', () => {
  assert.deepEqual(
    shareFlipCandidates(rows).map((row) => row.label),
    ['Wisp Prime Set', 'Volt Prime Systems', 'Ash Prime Blueprint', 'Saryn Prime Set'],
  );
});

test('best flips: top 3, a hidden item makes room for the next one', () => {
  assert.equal(SHARE_FLIP_LIMIT, 3);
  assert.deepEqual(
    pickBestFlips(rows, new Set()).map((row) => row.label),
    ['Wisp Prime Set', 'Volt Prime Systems', 'Ash Prime Blueprint'],
  );
  assert.deepEqual(
    pickBestFlips(rows, new Set(['Volt Prime Systems'])).map((row) => row.label),
    ['Wisp Prime Set', 'Ash Prime Blueprint', 'Saryn Prime Set'],
  );
});

test('best flips never include a loss or a break-even, even when everything else is hidden', () => {
  const hidden = new Set(['Wisp Prime Set', 'Volt Prime Systems', 'Ash Prime Blueprint', 'Saryn Prime Set']);
  assert.deepEqual(pickBestFlips(rows, hidden), []);
});

test('share of profit is a percent of realized profit, and only of a positive one', () => {
  assert.equal(shareOfProfit(2310, 12480)?.toFixed(2), '18.51');
  assert.equal(shareOfProfit(100, 0), null);
  assert.equal(shareOfProfit(100, -50), null);
});

test('plat mode: the page figures, signed and in plat', () => {
  const card = buildShareCardContent(summary(), plat, t, 'Tenno123', '16 Dec 2026');
  assert.equal(card.headlineLabel, 'pf.realizedProfit');
  assert.equal(card.headlineValue, `+${n(12480)}p`);
  assert.equal(card.headlineTone, 'green');
  assert.equal(card.stats, 'pf.tradesCount{"count":42} · pf.winRate 71.4% · pf.avgMargin 23%');
  assert.equal(card.periodLabel, 'share.period30d');
  assert.equal(card.flipsCaption, null);
  assert.deepEqual(card.flips[0], { label: 'Wisp Prime Set', value: `+${n(2310)}p`, tone: 'green' });
  assert.equal(card.footerName, 'Tenno123');
  assert.equal(card.footerDate, '16 Dec 2026');
  assert.deepEqual(card.chart, [100, 500]);
});

test('a losing period leads in red', () => {
  const card = buildShareCardContent(summary({ realizedProfit: -300 }), plat, t, null, 'd');
  assert.equal(card.headlineValue, `${n(-300)}p`);
  assert.equal(card.headlineTone, 'red');
});

test('% mode prints no plat anywhere', () => {
  const card = buildShareCardContent(summary(), percent, t, 'Tenno123', 'd');
  assert.equal(card.headlineLabel, 'pf.avgMargin');
  assert.equal(card.headlineValue, '23%');
  assert.equal(card.stats, 'pf.tradesCount{"count":42} · pf.winRate 71.4%');
  assert.equal(card.flipsCaption, 'share.shareOfProfit');
  assert.deepEqual(
    card.flips.map((flip) => flip.value),
    ['18.5%', '9%', '6.9%'],
  );
  const text = [card.headlineValue, card.stats, ...card.flips.map((flip) => flip.value ?? '')].join(' ');
  assert.doesNotMatch(text, /\dp\b/);
});

test('% mode with no profit to share: names only, no caption', () => {
  const card = buildShareCardContent(summary({ realizedProfit: 0 }), percent, t, null, 'd');
  assert.equal(card.flips.length, 3);
  assert.ok(card.flips.every((flip) => flip.value === null));
  assert.equal(card.flipsCaption, null);
});

test('% mode with no margin: a dash in ink, not a green zero', () => {
  const card = buildShareCardContent(summary({ averageMargin: null }), percent, t, null, 'd');
  assert.equal(card.headlineValue, '—');
  assert.equal(card.headlineTone, 'ink');
});

test('the name shows only when switched on and known', () => {
  assert.equal(buildShareCardContent(summary(), { ...plat, showName: false }, t, 'Tenno123', 'd').footerName, null);
  assert.equal(buildShareCardContent(summary(), plat, t, null, 'd').footerName, null);
});

test('All time reuses the page label', () => {
  assert.equal(buildShareCardContent(summary({ period: 'all' }), plat, t, null, 'd').periodLabel, 'pf.allTime');
});

test('chart points span the box, highest value at the top', () => {
  const points = shareChartPoints([100, 500, 300], { x: 10, y: 20, width: 200, height: 100 });
  assert.deepEqual(points, [
    { x: 10, y: 120 },
    { x: 110, y: 20 },
    { x: 210, y: 70 },
  ]);
});

test('chart: a flat series sits on the floor, one point draws nothing', () => {
  const box = { x: 0, y: 0, width: 100, height: 50 };
  assert.deepEqual(
    shareChartPoints([5, 5], box).map((point) => point.y),
    [50, 50],
  );
  assert.deepEqual(shareChartPoints([5], box), []);
  assert.deepEqual(shareChartPoints([], box), []);
});
