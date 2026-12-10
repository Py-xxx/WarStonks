import { test } from 'node:test';
import assert from 'node:assert/strict';

import { OverviewCache } from './overviewCache.ts';

test('a fetch that started before a write does not replace it', () => {
  const cache = new OverviewCache<string, string[]>();
  cache.set('mode', ['old']);
  const since = cache.writeCount;
  // A listing is created while the fetch is in flight.
  cache.set('mode', ['old', 'new listing']);

  const kept = cache.commitFetched('mode', ['old'], since);

  assert.deepEqual(kept, ['old', 'new listing']);
  assert.deepEqual(cache.get('mode'), ['old', 'new listing']);
});

test('a fetch with no write since it began is stored', () => {
  const cache = new OverviewCache<string, string[]>();
  cache.set('mode', ['old']);
  const since = cache.writeCount;

  assert.deepEqual(cache.commitFetched('mode', ['fresh'], since), ['fresh']);
  assert.deepEqual(cache.get('mode'), ['fresh']);
});

test('a fetch fills an empty slot even if another key was written meanwhile', () => {
  const cache = new OverviewCache<string, string[]>();
  const since = cache.writeCount;
  cache.set('other', ['x']);

  assert.deepEqual(cache.commitFetched('mode', ['fresh'], since), ['fresh']);
});
