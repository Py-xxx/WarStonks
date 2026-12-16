// The Portfolio share card's content: what it says, in which mode, with which items. Pure, so
// node:test covers it; `shareCardCanvas.ts` only draws what this returns.
//
// Every figure is read from the same `PortfolioPnlSummary` the P&L page renders, through the same
// formatters (`portfolioFormat.ts`), so the card cannot disagree with the page:
//   headline (plat)  realizedProfit        = the page's focal figure
//   headline (%)     averageMargin         = the page's Avg margin
//   stats            closedTrades, winRate = the page's metric strip
//   best flips       itemBreakdown         = the page's "Top items by profit" (Rust sorts it)
//   chart            cumulativeProfitPoints = the page's Cumulative profit chart
// The one figure the page does not print is a flip's share of the period's profit (% mode); it
// is a ratio of two figures the page does print. Holdings are never on the card (D15).

import type { TranslateFn } from '../i18n/translate.ts';
import type { PortfolioBreakdownRow, PortfolioPnlPeriod, PortfolioPnlSummary } from '../types/index.ts';
import { formatPercentValue, formatSignedPlatinumValue } from './portfolioFormat.ts';

export type ShareAmountMode = 'plat' | 'percent';

export interface ShareCardOptions {
  mode: ShareAmountMode;
  /** Print the WFM name in the footer. */
  showName: boolean;
  /** `itemBreakdown` labels the player switched off. */
  hiddenItems: ReadonlySet<string>;
}

export type ShareTone = 'green' | 'red' | 'ink';

export interface ShareCardFlip {
  label: string;
  /** `+2,310p`, `19%`, or `null` when % mode has no profit to take a share of. */
  value: string | null;
  tone: ShareTone;
}

export interface ShareCardContent {
  periodLabel: string;
  headlineLabel: string;
  headlineValue: string;
  headlineTone: ShareTone;
  stats: string;
  flipsTitle: string;
  /** Right-aligned caption over the flips' figures; only % mode needs one. */
  flipsCaption: string | null;
  /** Empty when nothing is left to show; the card then drops the section. */
  flips: ShareCardFlip[];
  /** Cumulative realized profit, oldest first. Under 2 points, the card draws no chart. */
  chart: number[];
  footerName: string | null;
  footerDate: string;
}

/** The card shows this many flips. */
export const SHARE_FLIP_LIMIT = 3;

/**
 * Items the player can pick from: profitable rows of the page's Top items, in its order. A loss
 * is not a flip to show off, so the dialog never offers one.
 */
export function shareFlipCandidates(rows: readonly PortfolioBreakdownRow[]): PortfolioBreakdownRow[] {
  return rows.filter((row) => row.value > 0);
}

/** The flips the card prints: candidates still switched on, best first, at most `limit`. */
export function pickBestFlips(
  rows: readonly PortfolioBreakdownRow[],
  hidden: ReadonlySet<string>,
  limit: number = SHARE_FLIP_LIMIT,
): PortfolioBreakdownRow[] {
  return shareFlipCandidates(rows)
    .filter((row) => !hidden.has(row.label))
    .slice(0, Math.max(0, limit));
}

/** An item's share of the period's realized profit, in percent; `null` unless profit is positive. */
export function shareOfProfit(itemProfit: number, realizedProfit: number): number | null {
  if (!(realizedProfit > 0) || !Number.isFinite(itemProfit)) {
    return null;
  }
  return (itemProfit / realizedProfit) * 100;
}

function signTone(value: number | null): ShareTone {
  if (value === null || value === 0) {
    return 'ink';
  }
  return value > 0 ? 'green' : 'red';
}

const PERIOD_KEYS: Record<PortfolioPnlPeriod, 'share.period7d' | 'share.period30d' | 'share.period90d' | 'pf.allTime'> = {
  '7d': 'share.period7d',
  '30d': 'share.period30d',
  '90d': 'share.period90d',
  all: 'pf.allTime',
};

export function sharePeriodLabel(period: PortfolioPnlPeriod, t: TranslateFn): string {
  return t(PERIOD_KEYS[period]);
}

/**
 * Everything the card says. `name` is the WFM account; `dateLabel` is today, already formatted in
 * the app's language (the card's provenance: these are the figures as of that day).
 */
export function buildShareCardContent(
  summary: PortfolioPnlSummary,
  options: ShareCardOptions,
  t: TranslateFn,
  name: string | null,
  dateLabel: string,
): ShareCardContent {
  const percent = options.mode === 'percent';
  const trades = t('pf.tradesCount', { count: summary.closedTrades });
  const winRate = `${t('pf.winRate')} ${formatPercentValue(summary.winRate)}`;
  const margin = `${t('pf.avgMargin')} ${formatPercentValue(summary.averageMargin)}`;

  const flips = pickBestFlips(summary.itemBreakdown, options.hiddenItems).map((row): ShareCardFlip => {
    if (!percent) {
      return { label: row.label, value: formatSignedPlatinumValue(row.value), tone: 'green' };
    }
    const share = shareOfProfit(row.value, summary.realizedProfit);
    return { label: row.label, value: share === null ? null : formatPercentValue(share), tone: 'green' };
  });

  return {
    periodLabel: sharePeriodLabel(summary.period, t),
    headlineLabel: percent ? t('pf.avgMargin') : t('pf.realizedProfit'),
    headlineValue: percent
      ? formatPercentValue(summary.averageMargin)
      : formatSignedPlatinumValue(summary.realizedProfit),
    headlineTone: percent
      ? signTone(summary.averageMargin)
      : summary.realizedProfit >= 0
        ? 'green'
        : 'red',
    // In % mode the margin is the headline, so the stats line does not repeat it.
    stats: percent ? `${trades} · ${winRate}` : `${trades} · ${winRate} · ${margin}`,
    flipsTitle: t('share.bestFlips'),
    flipsCaption: percent && flips.some((flip) => flip.value !== null) ? t('share.shareOfProfit') : null,
    flips,
    chart: summary.cumulativeProfitPoints.map((point) => point.cumulativeProfit),
    footerName: options.showName && name ? name : null,
    footerDate: dateLabel,
  };
}

export interface ChartBox {
  x: number;
  y: number;
  width: number;
  height: number;
}

/**
 * The cumulative-profit line in a box, scaled like the page's chart (`buildLineChartGeometry`:
 * min to max over the series, range at least 1). Fewer than 2 values draw nothing.
 */
export function shareChartPoints(values: readonly number[], box: ChartBox): { x: number; y: number }[] {
  const finite = values.filter((value) => Number.isFinite(value));
  if (finite.length < 2) {
    return [];
  }
  const min = Math.min(...finite);
  const max = Math.max(...finite);
  const range = Math.max(Math.abs(max - min), 1);
  return finite.map((value, index) => ({
    x: box.x + (index / (finite.length - 1)) * box.width,
    y: box.y + box.height - ((value - min) / range) * box.height,
  }));
}
