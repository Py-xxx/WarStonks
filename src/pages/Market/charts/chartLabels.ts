/**
 * Names and colours for everything Market › Charts can draw. One table, so the menu, the legend,
 * the crosshair card and the levels ladder cannot name or colour a series differently.
 * Colours are `--color-chart-*` tokens (`src/index.css`), never hex.
 */
import type { TranslationKey } from '../../../i18n/en';
import type {
  ChartDomainKey,
  ChartLineKey,
  ChartMarkerKey,
  ChartOverlayKey,
  ChartPaneKey,
} from '../../../lib/chartSettings';
import type { ChartEventKind, LevelKey } from '../../../lib/chartModel';

export const LINE_META: Record<ChartLineKey, { label: TranslationKey; short: TranslationKey; color: string }> = {
  lowest: { label: 'chart.line.lowest', short: 'chart.line.lowestShort', color: 'var(--color-chart-lowest)' },
  median: { label: 'chart.line.median', short: 'chart.line.medianShort', color: 'var(--color-chart-median)' },
  average: { label: 'chart.line.average', short: 'chart.line.average', color: 'var(--color-chart-average)' },
  weighted: { label: 'chart.line.weighted', short: 'chart.line.weighted', color: 'var(--color-chart-weighted)' },
  topBuy: { label: 'chart.line.topBuy', short: 'chart.line.topBuy', color: 'var(--color-chart-top-buy)' },
};

export const OVERLAY_META: Record<ChartOverlayKey, { label: TranslationKey; short: TranslationKey; color: string; dashed?: boolean }> = {
  ema: { label: 'chart.overlay.ema', short: 'chart.overlay.ema', color: 'var(--color-chart-ema-fast)' },
  sma: { label: 'chart.overlay.sma', short: 'chart.overlay.sma', color: 'var(--color-chart-sma)' },
  bollinger: { label: 'chart.overlay.bollinger', short: 'chart.overlay.bollingerShort', color: 'var(--color-chart-bollinger)' },
  donchian: { label: 'chart.overlay.donchian', short: 'chart.overlay.donchian', color: 'var(--color-chart-donchian)' },
  vwap: { label: 'chart.overlay.vwap', short: 'chart.overlay.vwap', color: 'var(--color-chart-vwap)', dashed: true },
};

export const PANE_META: Record<ChartPaneKey, { label: TranslationKey; color: string }> = {
  volume: { label: 'chart.pane.volume', color: 'var(--color-chart-volume-average)' },
  rsi: { label: 'chart.pane.rsi', color: 'var(--color-chart-rsi)' },
  macd: { label: 'chart.pane.macd', color: 'var(--color-chart-macd)' },
  spread: { label: 'chart.pane.spread', color: 'var(--color-chart-top-buy)' },
};

export const MARKER_META: Record<ChartMarkerKey, { label: TranslationKey }> = {
  trades: { label: 'chart.marker.trades' },
  watch: { label: 'chart.marker.watch' },
  listing: { label: 'chart.marker.listing' },
  events: { label: 'chart.marker.events' },
};

/** Ladder rows: label (and the lower-case form used after another label on a shared row). */
export const LEVEL_META: Record<LevelKey, { label: TranslationKey; inline: TranslationKey; color: string; style: 'solid' | 'dashed' | 'dotted' | 'dot' }> = {
  fairHigh: { label: 'chart.level.fairHigh', inline: 'chart.level.fairHigh', color: 'var(--color-chart-fair)', style: 'solid' },
  sellAt: { label: 'mkt.strip.sellAt', inline: 'mkt.strip.sellAt', color: 'var(--color-chart-exit)', style: 'dashed' },
  listing: { label: 'chart.level.listing', inline: 'chart.level.listingInline', color: 'var(--color-chart-you)', style: 'dotted' },
  cheapest: { label: 'mkt.strip.cheapestNow', inline: 'mkt.strip.cheapestNow', color: 'var(--color-chart-lowest)', style: 'dot' },
  buyAt: { label: 'mkt.strip.buyAt', inline: 'mkt.strip.buyAt', color: 'var(--color-chart-entry)', style: 'dashed' },
  fairLow: { label: 'chart.level.fairLow', inline: 'chart.level.fairLow', color: 'var(--color-chart-fair)', style: 'solid' },
  watch: { label: 'chart.level.watch', inline: 'chart.level.watchInline', color: 'var(--color-chart-you)', style: 'dotted' },
};

export const EVENT_LABEL: Record<ChartEventKind, TranslationKey> = {
  baro: 'chart.event.baro',
  primeResurgence: 'chart.event.primeResurgence',
  primeAccess: 'chart.event.primeAccess',
  released: 'chart.event.released',
  vaulted: 'chart.event.vaulted',
  other: 'chart.event.other',
};

export const DOMAIN_SHORT: Record<ChartDomainKey, string> = { '48h': '48h', '7d': '7d', '30d': '30d', '90d': '90d' };
export const DOMAIN_LABEL: Record<ChartDomainKey, TranslationKey> = {
  '48h': 'mkt.domain48h',
  '7d': 'mkt.domain7d',
  '30d': 'mkt.domain30d',
  '90d': 'mkt.domain90d',
};

export const BUCKET_MS: Record<string, number> = {
  '1h': 3_600_000,
  '3h': 3 * 3_600_000,
  '6h': 6 * 3_600_000,
  '12h': 12 * 3_600_000,
  '24h': 24 * 3_600_000,
  '7d': 7 * 24 * 3_600_000,
  '14d': 14 * 24 * 3_600_000,
};

/** SVG dash patterns, matched to the legend swatches. */
export const DASH = { level: '6 5', you: '2 4', vwap: '5 3', bridge: '2 4', event: '3 3' } as const;
