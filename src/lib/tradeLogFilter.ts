import type { PortfolioTradeLogEntry } from '../types';

export interface TradeLogFilters {
  search: string;
  orderType: 'all' | 'buy' | 'sell';
  status: 'all' | 'Flip' | 'Sold As Set' | 'Partial' | 'Open' | 'Kept' | 'none';
  source: 'all' | 'eelog' | 'wfm' | 'alecaframe';
  /** `YYYY-MM-DD`, or empty for no limit. */
  from: string;
  to: string;
}

export const NO_TRADE_LOG_FILTERS: TradeLogFilters = {
  search: '',
  orderType: 'all',
  status: 'all',
  source: 'all',
  from: '',
  to: '',
};

type FilterableEntry = Pick<
  PortfolioTradeLogEntry,
  'id' | 'itemName' | 'slug' | 'orderType' | 'status' | 'source' | 'closedAt'
>;

/** Each row's status from when the user started marking, by row id. */
export type HeldStatuses = ReadonlyMap<string, string | null>;

/**
 * The statuses the status filter goes by while the user marks items as kept.
 *
 * Marking changes the row's own status, and unmarking can rematch sales and so change other
 * rows too. Filtering on the statuses from before keeps the list still. Call it on every
 * toggle: rows already held stay as they were, and rows logged since are added.
 */
export function holdStatuses(
  entries: readonly Pick<FilterableEntry, 'id' | 'status'>[],
  held: HeldStatuses | null,
): HeldStatuses {
  return new Map([
    ...entries.map((entry) => [entry.id, entry.status] as const),
    ...(held ?? []),
  ]);
}

function dayBoundary(value: string, time: string): number | null {
  const timestamp = value ? Date.parse(`${value}T${time}`) : Number.NaN;
  return Number.isFinite(timestamp) ? timestamp : null;
}

export function filterTradeLogEntries<T extends FilterableEntry>(
  entries: readonly T[],
  filters: TradeLogFilters,
  held: HeldStatuses | null = null,
): T[] {
  const query = filters.search.trim().toLowerCase();
  const from = dayBoundary(filters.from, '00:00:00');
  const to = dayBoundary(filters.to, '23:59:59');

  return entries.filter((entry) => {
    if (filters.orderType !== 'all' && entry.orderType !== filters.orderType) {
      return false;
    }
    if (filters.status !== 'all') {
      const status = held?.has(entry.id) ? held.get(entry.id) : entry.status;
      if ((status ?? 'none') !== filters.status) {
        return false;
      }
    }
    if (filters.source !== 'all' && entry.source !== filters.source) {
      return false;
    }
    if (query && !`${entry.itemName} ${entry.slug}`.toLowerCase().includes(query)) {
      return false;
    }
    const closedAt = Date.parse(entry.closedAt);
    if (from != null && Number.isFinite(closedAt) && closedAt < from) {
      return false;
    }
    if (to != null && Number.isFinite(closedAt) && closedAt > to) {
      return false;
    }
    return true;
  });
}
