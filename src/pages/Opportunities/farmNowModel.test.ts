import assert from 'node:assert/strict';
import test from 'node:test';

import { effectiveFarmGate, relicCountsKnown, type FarmNowGate } from './farmNowModel.ts';

const kinds: FarmNowGate[] = [
  { kind: 'loading' },
  { kind: 'noScan' },
  { kind: 'relicsLoading' },
  { kind: 'relicsError', message: 'boom' },
  { kind: 'needsRelicLoad' },
  { kind: 'noOwnedRelics' },
  { kind: 'noInventory' },
  { kind: 'ready' },
];

test('with nothing searched, every gate stands', () => {
  for (const gate of kinds) assert.deepEqual(effectiveFarmGate(gate, false), gate);
});

test('a search goes past the gates about your relics and parts, not past loading or no scan', () => {
  const passed = kinds
    .filter((gate) => effectiveFarmGate(gate, true).kind === 'ready' && gate.kind !== 'ready')
    .map((gate) => gate.kind);
  assert.deepEqual(passed, ['relicsError', 'needsRelicLoad', 'noOwnedRelics', 'noInventory']);
  assert.equal(effectiveFarmGate({ kind: 'noScan' }, true).kind, 'noScan');
  assert.equal(effectiveFarmGate({ kind: 'loading' }, true).kind, 'loading');
  assert.equal(effectiveFarmGate({ kind: 'relicsLoading' }, true).kind, 'relicsLoading');
});

test('relic counts are unknown only when they never loaded or failed', () => {
  assert.equal(relicCountsKnown({ kind: 'relicsError', message: 'x' }), false);
  assert.equal(relicCountsKnown({ kind: 'needsRelicLoad' }), false);
  assert.equal(relicCountsKnown({ kind: 'noOwnedRelics' }), true);
  assert.equal(relicCountsKnown({ kind: 'noInventory' }), true);
  assert.equal(relicCountsKnown({ kind: 'ready' }), true);
});
