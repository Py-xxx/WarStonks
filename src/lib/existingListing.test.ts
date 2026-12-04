import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { TradeSellOrder } from '../types';
import { completeSetCount, findDuplicateListing, setSellState } from './existingListing.ts';

function order(patch: Partial<TradeSellOrder>): TradeSellOrder {
  return {
    orderId: 'o1',
    orderType: 'sell',
    wfmId: 'w1',
    slug: 'saryn_prime_set',
    rank: null,
    subtype: null,
    quantity: 1,
    yourPrice: 120,
    visible: true,
    ...patch,
  } as TradeSellOrder;
}

const draft = { wfmId: 'w1', orderType: 'sell', price: 120, rank: null, subtype: null } as const;

test('a duplicate needs the same item, side, price, rank and variant', () => {
  assert.equal(findDuplicateListing([order({})], draft)?.orderId, 'o1');
  assert.equal(findDuplicateListing([order({ yourPrice: 121 })], draft), null);
  assert.equal(findDuplicateListing([order({ orderType: 'buy' })], draft), null);
  assert.equal(findDuplicateListing([order({ rank: 5 })], { ...draft, rank: 0 }), null);
  assert.equal(findDuplicateListing([order({ subtype: 'radiant' })], { ...draft, subtype: 'intact' }), null);
});

test('sets owned is limited by the scarcest part', () => {
  assert.equal(
    completeSetCount([
      { ownedQuantity: 5, quantityInSet: 2 },
      { ownedQuantity: 3, quantityInSet: 1 },
    ]),
    2,
  );
  assert.equal(completeSetCount([]), 0);
});

test('the set button follows the listed quantity', () => {
  assert.deepEqual(setSellState([], 'saryn_prime_set', 1), { kind: 'sell' });
  assert.deepEqual(setSellState([order({})], 'saryn_prime_set', 1), { kind: 'listed', hidden: false });
  assert.deepEqual(setSellState([order({ visible: false })], 'saryn_prime_set', 1), {
    kind: 'listed',
    hidden: true,
  });

  const state = setSellState(
    [order({ orderId: 'dear', yourPrice: 150 }), order({ orderId: 'cheap', yourPrice: 110 })],
    'saryn_prime_set',
    3,
  );
  assert.equal(state.kind, 'add');
  assert.equal(state.kind === 'add' && state.count, 1);
  assert.equal(state.kind === 'add' && state.order.orderId, 'cheap');
});
