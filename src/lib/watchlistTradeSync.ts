import type { TradeSellOrder, WatchlistBoughtItem, WatchlistItem } from '../types';

export function buildTradeBuyOrderVariantKey(rank: number | null): string {
  return rank === null ? 'base' : `rank:${rank}`;
}

function buildTradeBuyOrderLookupKey(slug: string, variantKey: string): string {
  return `${slug}:${variantKey}`;
}

function chooseLatestTradeBuyOrder(
  current: TradeSellOrder | undefined,
  candidate: TradeSellOrder,
): TradeSellOrder {
  if (!current) {
    return candidate;
  }

  return candidate.updatedAt.localeCompare(current.updatedAt) > 0 ? candidate : current;
}

export function indexTradeBuyOrdersByVariant(
  buyOrders: TradeSellOrder[],
): Map<string, TradeSellOrder> {
  const orderMap = new Map<string, TradeSellOrder>();

  for (const order of buyOrders) {
    const key = buildTradeBuyOrderLookupKey(order.slug, buildTradeBuyOrderVariantKey(order.rank));
    orderMap.set(key, chooseLatestTradeBuyOrder(orderMap.get(key), order));
  }

  return orderMap;
}

export function findMissingWatchlistBuyOrderIds(
  watchlist: WatchlistItem[],
  buyOrders: TradeSellOrder[],
): string[] {
  const orderMap = indexTradeBuyOrdersByVariant(buyOrders);

  return watchlist
    .filter((item) => !orderMap.has(buildTradeBuyOrderLookupKey(item.slug, item.variantKey)))
    .map((item) => item.id);
}

export interface WatchlistBuyOutcome {
  /** The watchlist with what is still wanted; fully bought entries are still in it. */
  watchlist: WatchlistItem[];
  /** Entries the purchases covered in full: the caller removes them. */
  fulfilledIds: string[];
  changed: boolean;
}

/**
 * Takes detected purchases off what the watchlist still wants. A watchlist entry is a want of
 * `quantity` units at one variant, so a purchase of that variant lowers it, and one that covers
 * it in full fulfils it. The variant must match exactly: buying a rank-0 mod says nothing about
 * a watch on the maxed one.
 *
 * Pure: the caller removes the fulfilled entries (without closing their buy order, which the
 * backend has already settled) and persists the rest.
 */
export function applyWatchlistBuys(
  watchlist: WatchlistItem[],
  buys: WatchlistBoughtItem[],
): WatchlistBuyOutcome {
  const remaining = new Map(watchlist.map((item) => [item.id, Math.max(1, item.quantity)]));
  let changed = false;
  for (const buy of buys) {
    const variantKey = buildTradeBuyOrderVariantKey(buy.rank);
    const match = watchlist.find((item) => item.slug === buy.slug && item.variantKey === variantKey);
    if (!match) {
      continue;
    }
    const left = remaining.get(match.id) ?? 0;
    if (left <= 0) {
      continue;
    }
    remaining.set(match.id, left - Math.max(1, Math.round(buy.quantity)));
    changed = true;
  }
  if (!changed) {
    return { watchlist, fulfilledIds: [], changed: false };
  }
  const fulfilledIds: string[] = [];
  const next = watchlist.map((item) => {
    const left = remaining.get(item.id) ?? item.quantity;
    if (left <= 0) {
      fulfilledIds.push(item.id);
      return item;
    }
    return left === item.quantity ? item : { ...item, quantity: left };
  });
  return { watchlist: next, fulfilledIds, changed: true };
}
