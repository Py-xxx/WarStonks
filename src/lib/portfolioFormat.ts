// How Portfolio writes platinum and percentages. One home, so the P&L page and the share card
// (`shareCard.ts`) cannot print the same figure two ways. No imports: node:test loads it as is.

/** `1,234p` in the system locale; `—` when there is no value. */
export function formatPlatinumValue(value: number | null | undefined): string {
  if (value === null || value === undefined || Number.isNaN(value)) {
    return '—';
  }

  return `${new Intl.NumberFormat().format(value)}p`;
}

/** `+1,234p` for a gain, `-56p` for a loss, `0p` for neither. */
export function formatSignedPlatinumValue(value: number): string {
  const prefix = value > 0 ? '+' : '';
  return `${prefix}${formatPlatinumValue(value)}`;
}

/** One decimal, dropped when it is `.0`: `23%`, `23.5%`; `—` when there is no value. */
export function formatPercentValue(value: number | null): string {
  if (value == null || !Number.isFinite(value)) {
    return '—';
  }

  const rounded = Math.round(value * 10) / 10;
  return `${rounded.toFixed(rounded % 1 === 0 ? 0 : 1)}%`;
}
