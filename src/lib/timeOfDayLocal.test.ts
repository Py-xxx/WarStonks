import assert from 'node:assert/strict';
import { test } from 'node:test';

import { bestBlockLabels, buildLocalTimeOfDayGrid, strongestBlock } from './timeOfDayLocal.ts';
import type { HourOfWeekCell } from '../types';

function cell(weekday: number, hour: number, volume: number, liquidity = 0): HourOfWeekCell {
  return {
    weekday,
    hour,
    avgLiquidityScore: liquidity,
    liquiditySamples: liquidity > 0 ? 1 : 0,
    avgHourlyVolume: volume,
    volumeSamples: 1,
  };
}

test('UTC hours shift into the local weekday and block', () => {
  // Monday 23:00 UTC is Tuesday 01:00 at UTC+2, so it lands in Tuesday's 00:00–02:00 block.
  const grid = buildLocalTimeOfDayGrid([cell(0, 23, 10)], 120);
  const tuesday = grid[1][0];
  assert.equal(tuesday.sampleCount, 1);
  assert.equal(tuesday.avgHourlyVolume, 10);
  assert.equal(tuesday.utcWeekday, 0);
  assert.equal(tuesday.utcLabel, '22:00–00:00');
  assert.equal(grid[0][11].sampleCount, 0, 'Monday 22:00–24:00 local stays empty');
});

test('a negative offset wraps Monday back to Sunday', () => {
  // Monday 02:00 UTC is Sunday 21:00 at UTC−5.
  const grid = buildLocalTimeOfDayGrid([cell(0, 2, 4)], -300);
  assert.equal(grid[6][10].sampleCount, 1);
  assert.equal(grid[6][10].label, '20:00–22:00');
});

test('a half-hour offset floors into the earlier local hour', () => {
  // 04:00 UTC is 09:30 at UTC+5:30, so it counts towards the 08:00–10:00 block.
  const grid = buildLocalTimeOfDayGrid([cell(2, 4, 3)], 330);
  assert.equal(grid[2][4].sampleCount, 1);
  assert.equal(grid[2][4].utcLabel, '02:30–04:30');
});

test('cells with no samples are empty, not zero activity, and heat peaks at 1', () => {
  const grid = buildLocalTimeOfDayGrid([cell(3, 10, 20, 80), cell(3, 14, 5, 40)], 0);
  const hot = grid[3][5];
  const warm = grid[3][7];
  assert.equal(hot.heatScore, 1);
  assert.ok(warm.heatScore > 0 && warm.heatScore < 1);
  assert.equal(grid[0][0].sampleCount, 0);
  assert.equal(grid[0][0].heatScore, 0);
  assert.deepEqual(bestBlockLabels(grid[3]), ['10:00–12:00', '14:00–16:00']);
  assert.equal(strongestBlock(grid)?.label, '10:00–12:00');
});

test('two UTC hours in one block are weighted by their samples', () => {
  const grid = buildLocalTimeOfDayGrid(
    [
      { weekday: 4, hour: 6, avgLiquidityScore: 0, liquiditySamples: 0, avgHourlyVolume: 10, volumeSamples: 3 },
      { weekday: 4, hour: 7, avgLiquidityScore: 0, liquiditySamples: 0, avgHourlyVolume: 2, volumeSamples: 1 },
    ],
    0,
  );
  assert.equal(grid[4][3].avgHourlyVolume, 8);
  assert.equal(grid[4][3].sampleCount, 4);
});

test('an empty week has no strongest block and no best labels', () => {
  const grid = buildLocalTimeOfDayGrid([], 60);
  assert.equal(strongestBlock(grid), null);
  assert.deepEqual(bestBlockLabels(grid[0]), []);
});
