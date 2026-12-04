import type { TradeSellOrder } from '../types';

export interface ListingDraft {
  wfmId: string;
  orderType: 'sell' | 'buy';
  price: number;
  rank: number | null;
  subtype: string | null;
}

/**
 * The listing Warframe.Market would consider `draft` a copy of, which it refuses to create.
 * Rank and variant count: a rank 0 and a rank 5 mod at one price are two listings.
 */
export function findDuplicateListing(
  orders: TradeSellOrder[],
  draft: ListingDraft,
): TradeSellOrder | null {
  return (
    orders.find(
      (order) =>
        order.orderType === draft.orderType &&
        order.wfmId === draft.wfmId &&
        order.yourPrice === draft.price &&
        (order.rank ?? null) === draft.rank &&
        (order.subtype ?? null) === draft.subtype,
    ) ?? null
  );
}

/** How many whole sets the owned parts make. */
export function completeSetCount(
  components: { ownedQuantity: number; quantityInSet: number }[],
): number {
  if (components.length === 0) {
    return 0;
  }
  return Math.min(
    ...components.map((part) => Math.floor(part.ownedQuantity / Math.max(part.quantityInSet, 1))),
  );
}

export type SetSellState =
  | { kind: 'sell' }
  | { kind: 'listed'; hidden: boolean }
  | { kind: 'add'; count: number; order: TradeSellOrder };

/**
 * What a completed set's button should offer, given the sell orders already up. With several
 * listings for one set, extra stock goes on the cheapest visible one: it is the one that sells.
 */
export function setSellState(
  sellOrders: TradeSellOrder[],
  slug: string,
  setsOwned: number,
): SetSellState {
  const listings = sellOrders.filter((order) => order.slug === slug);
  if (listings.length === 0) {
    return { kind: 'sell' };
  }
  const listed = listings.reduce((sum, order) => sum + order.quantity, 0);
  if (setsOwned <= listed) {
    return { kind: 'listed', hidden: listings.every((order) => !order.visible) };
  }
  const [target] = [...listings].sort(
    (left, right) =>
      Number(right.visible) - Number(left.visible) || left.yourPrice - right.yourPrice,
  );
  return { kind: 'add', count: setsOwned - listed, order: target };
}
