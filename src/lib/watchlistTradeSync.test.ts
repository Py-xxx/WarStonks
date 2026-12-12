import test from 'node:test';
import assert from 'node:assert/strict';
import type { TradeSellOrder, WatchlistItem } from '../types';
import {
  applyWatchlistBuys,
  buildTradeBuyOrderVariantKey,
  findMissingWatchlistBuyOrderIds,
  indexTradeBuyOrdersByVariant,
} from './watchlistTradeSync.ts';

function createBuyOrder(input: Partial<TradeSellOrder> & Pick<TradeSellOrder, 'orderId' | 'slug' | 'updatedAt'>): TradeSellOrder {
  return {
    orderId: input.orderId,
    orderType: 'buy',
    wfmId: input.wfmId ?? 'wfm-id',
    itemId: input.itemId ?? 1,
    name: input.name ?? 'Test Item',
    slug: input.slug,
    imagePath: input.imagePath ?? null,
    rank: input.rank ?? null,
    maxRank: input.maxRank ?? null,
    quantity: input.quantity ?? 1,
    perTrade: input.perTrade ?? 1,
    bulkTradable: input.bulkTradable ?? false,
    yourPrice: input.yourPrice ?? 10,
    marketLow: input.marketLow ?? null,
    priceGap: input.priceGap ?? null,
    visible: input.visible ?? true,
    updatedAt: input.updatedAt,
    createdAt: input.updatedAt,
    healthScore: input.healthScore ?? null,
    healthNote: input.healthNote ?? null,
    health: input.health ?? null,
  };
}

function createWatchlistItem(
  input: Pick<WatchlistItem, 'id' | 'slug' | 'variantKey'> & { quantity?: number },
): WatchlistItem {
  return {
    id: input.id,
    itemId: 1,
    wfmId: 'test-wfm-id',
    name: 'Test Item',
    displayName: 'Test Item',
    slug: input.slug,
    variantKey: input.variantKey,
    variantLabel: 'Base Market',
    imagePath: null,
    itemFamily: null,
    targetPrice: 10,
    currentPrice: null,
    currentSeller: null,
    currentUserSlug: null,
    currentOrderId: null,
    currentQuantity: null,
    currentRank: null,
    maxRank: null,
    entryPrice: null,
    exitPrice: null,
    volume: 0,
    delta24h: 0,
    score: 0,
    lastUpdatedAt: null,
    nextScanAt: 0,
    retryCount: 0,
    lastError: null,
    ignoredUserKeys: [],
    linkedBuyOrderId: null,
    quantity: input.quantity ?? 1,
  };
}

test('buildTradeBuyOrderVariantKey normalizes rank values', () => {
  assert.equal(buildTradeBuyOrderVariantKey(null), 'base');
  assert.equal(buildTradeBuyOrderVariantKey(3), 'rank:3');
});

test('indexTradeBuyOrdersByVariant keeps the latest order per slug and rank', () => {
  const orderMap = indexTradeBuyOrdersByVariant([
    createBuyOrder({ orderId: 'old', slug: 'barrel-diffusion', rank: 0, updatedAt: '2026-03-15T08:00:00Z' }),
    createBuyOrder({ orderId: 'new', slug: 'barrel-diffusion', rank: 0, updatedAt: '2026-03-15T09:00:00Z' }),
    createBuyOrder({ orderId: 'base', slug: 'barrel-diffusion', rank: null, updatedAt: '2026-03-15T07:00:00Z' }),
  ]);

  assert.equal(orderMap.get('barrel-diffusion:rank:0')?.orderId, 'new');
  assert.equal(orderMap.get('barrel-diffusion:base')?.orderId, 'base');
});

test('findMissingWatchlistBuyOrderIds only returns watchlist rows without matching remote buy orders', () => {
  const watchlist = [
    createWatchlistItem({ id: 'base', slug: 'barrel-diffusion', variantKey: 'base' }),
    createWatchlistItem({ id: 'rank0', slug: 'barrel-diffusion', variantKey: 'rank:0' }),
    createWatchlistItem({ id: 'other', slug: 'blind-rage', variantKey: 'base' }),
  ];
  const buyOrders = [
    createBuyOrder({ orderId: 'one', slug: 'barrel-diffusion', rank: null, updatedAt: '2026-03-15T07:00:00Z' }),
    createBuyOrder({ orderId: 'two', slug: 'barrel-diffusion', rank: 0, updatedAt: '2026-03-15T08:00:00Z' }),
  ];

  assert.deepEqual(findMissingWatchlistBuyOrderIds(watchlist, buyOrders), ['other']);
});

test('applyWatchlistBuys fulfils a single-unit want and lowers a larger one', () => {
  const watchlist = [
    createWatchlistItem({ id: 'one', slug: 'wisp_prime_systems', variantKey: 'base' }),
    createWatchlistItem({ id: 'three', slug: 'wisp_prime_chassis', variantKey: 'base', quantity: 3 }),
  ];
  const outcome = applyWatchlistBuys(watchlist, [
    { slug: 'wisp_prime_systems', rank: null, quantity: 1, unitPrice: 8 },
    { slug: 'wisp_prime_chassis', rank: null, quantity: 1, unitPrice: 12 },
  ]);
  assert.equal(outcome.changed, true);
  assert.deepEqual(outcome.fulfilledIds, ['one']);
  assert.equal(outcome.watchlist.find((item) => item.id === 'three')?.quantity, 2);
});

test('applyWatchlistBuys adds up several purchases of one item, and stops at zero', () => {
  const watchlist = [createWatchlistItem({ id: 'three', slug: 'wisp_prime_chassis', variantKey: 'base', quantity: 3 })];
  const twice = applyWatchlistBuys(watchlist, [
    { slug: 'wisp_prime_chassis', rank: null, quantity: 1, unitPrice: 12 },
    { slug: 'wisp_prime_chassis', rank: null, quantity: 1, unitPrice: 12 },
  ]);
  assert.equal(twice.watchlist[0].quantity, 1);
  assert.deepEqual(twice.fulfilledIds, []);
  const more = applyWatchlistBuys(watchlist, [{ slug: 'wisp_prime_chassis', rank: null, quantity: 5, unitPrice: 12 }]);
  assert.deepEqual(more.fulfilledIds, ['three']);
});

test('applyWatchlistBuys needs the same variant', () => {
  const watchlist = [createWatchlistItem({ id: 'maxed', slug: 'primed_flow', variantKey: 'rank:10' })];
  const outcome = applyWatchlistBuys(watchlist, [{ slug: 'primed_flow', rank: 0, quantity: 1, unitPrice: 20 }]);
  assert.equal(outcome.changed, false);
  assert.equal(outcome.watchlist, watchlist);
  assert.equal(
    applyWatchlistBuys(watchlist, [{ slug: 'primed_flow', rank: 10, quantity: 1, unitPrice: 90 }]).fulfilledIds[0],
    'maxed',
  );
});
