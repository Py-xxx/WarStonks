import assert from 'node:assert/strict';
import test from 'node:test';

import type { FarmPartRelic } from '../../lib/farmParts.ts';
import {
  effectiveFarmGate,
  orderRelicLines,
  relicCountsKnown,
  type FarmNowGate,
} from './farmNowModel.ts';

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

test('plat and ducats sorts put the relic worth the most per run first; other sorts keep chance order', () => {
  const line = (label: string, chance: number, plat: number | null, ducats: number | null) =>
    ({ label, chance, platPerRun: plat, ducatsPerRun: ducats }) as FarmPartRelic;
  // Built in chance order, as buildFarmParts leaves them.
  const lines = [line('A', 20, 1.5, 30), line('B', 10, 6, 12), line('C', 5, null, null)];
  assert.deepEqual(orderRelicLines(lines, 'plat').map((l) => l.label), ['B', 'A', 'C']);
  assert.deepEqual(orderRelicLines(lines, 'ducats').map((l) => l.label), ['A', 'B', 'C']);
  assert.deepEqual(orderRelicLines(lines, 'odds').map((l) => l.label), ['A', 'B', 'C']);
});
