/**
 * Best times to trade, in the user's local time.
 *
 * The backend returns the evidence per UTC hour of the week (`hourOfWeek`, 7 × 24) and this file
 * folds it into the on-screen grid: local weekday × 2-hour block (7 × 12). The bucketing lives
 * here, not in Rust, because the offset changes with daylight saving and the backend shouldn't
 * know it (`.claude/design/layout-pass-2026-12.md` §4).
 *
 * Heat is scored the same way `build_time_of_day_liquidity` scores its UTC buckets: liquidity
 * and volume each normalised to the strongest cell, weighted 0.65 / 0.35, then normalised again
 * so the hottest cell is 1. A cell with no samples has `sampleCount` 0 and is drawn empty, never
 * as zero activity.
 */
import type { HourOfWeekCell } from '../types';

export interface LocalTimeOfDayCell {
  /** 0 = Monday … 6 = Sunday, local. */
  weekday: number;
  /** 0–11; the block starts at `blockIndex * 2` local. */
  blockIndex: number;
  /** "10:00–12:00", local. */
  label: string;
  /** The same block in UTC, "Tue 08:00–10:00"-style parts for the hover title. */
  utcWeekday: number;
  utcLabel: string;
  avgLiquidityScore: number;
  avgHourlyVolume: number;
  sampleCount: number;
  heatScore: number;
}

const HOURS_PER_WEEK = 168;

function pad(hour: number): string {
  return hour.toString().padStart(2, '0');
}

function blockLabel(startHour: number, startMinute = 0): string {
  const start = ((startHour % 24) + 24) % 24;
  const end = (start + 2) % 24;
  const minutes = pad(startMinute);
  return `${pad(start)}:${minutes}–${pad(end)}:${minutes}`;
}

/**
 * @param hourOfWeek the backend's UTC cells (any order; missing hours count as no data)
 * @param offsetMinutes local time minus UTC, in minutes (`-new Date().getTimezoneOffset()`)
 */
export function buildLocalTimeOfDayGrid(
  hourOfWeek: readonly HourOfWeekCell[],
  offsetMinutes: number,
): LocalTimeOfDayCell[][] {
  // Per local hour of week: sums, so two UTC hours folding into one block weight by samples.
  const liquiditySum = new Array<number>(HOURS_PER_WEEK).fill(0);
  const liquiditySamples = new Array<number>(HOURS_PER_WEEK).fill(0);
  const volumeSum = new Array<number>(HOURS_PER_WEEK).fill(0);
  const volumeSamples = new Array<number>(HOURS_PER_WEEK).fill(0);

  for (const cell of hourOfWeek) {
    const utcMinutes = (cell.weekday * 24 + cell.hour) * 60;
    // Floor, so a half-hour offset (+5:30) puts 04:00 UTC (09:30 local) in the 09:00 hour.
    const localHour =
      ((Math.floor((utcMinutes + offsetMinutes) / 60) % HOURS_PER_WEEK) + HOURS_PER_WEEK) %
      HOURS_PER_WEEK;
    liquiditySum[localHour] += cell.avgLiquidityScore * cell.liquiditySamples;
    liquiditySamples[localHour] += cell.liquiditySamples;
    volumeSum[localHour] += cell.avgHourlyVolume * cell.volumeSamples;
    volumeSamples[localHour] += cell.volumeSamples;
  }

  const minutesPerWeek = HOURS_PER_WEEK * 60;
  const grid: LocalTimeOfDayCell[][] = [];
  for (let weekday = 0; weekday < 7; weekday += 1) {
    const row: LocalTimeOfDayCell[] = [];
    for (let blockIndex = 0; blockIndex < 12; blockIndex += 1) {
      const first = weekday * 24 + blockIndex * 2;
      const hours = [first, first + 1];
      const liqSamples = hours.reduce((sum, hour) => sum + liquiditySamples[hour], 0);
      const volSamples = hours.reduce((sum, hour) => sum + volumeSamples[hour], 0);
      const utcStartMinutes =
        (((first * 60 - offsetMinutes) % minutesPerWeek) + minutesPerWeek) % minutesPerWeek;
      row.push({
        weekday,
        blockIndex,
        label: blockLabel(blockIndex * 2),
        utcWeekday: Math.floor(utcStartMinutes / 1440),
        utcLabel: blockLabel(Math.floor(utcStartMinutes / 60) % 24, utcStartMinutes % 60),
        avgLiquidityScore:
          liqSamples > 0 ? hours.reduce((sum, hour) => sum + liquiditySum[hour], 0) / liqSamples : 0,
        avgHourlyVolume:
          volSamples > 0 ? hours.reduce((sum, hour) => sum + volumeSum[hour], 0) / volSamples : 0,
        sampleCount: Math.max(liqSamples, volSamples),
        heatScore: 0,
      });
    }
    grid.push(row);
  }

  const cells = grid.flat();
  const maxLiquidity = Math.max(0, ...cells.map((cell) => cell.avgLiquidityScore));
  const maxVolume = Math.max(0, ...cells.map((cell) => cell.avgHourlyVolume));
  let strongest = 0;
  for (const cell of cells) {
    const liquidity = maxLiquidity > 0 ? cell.avgLiquidityScore / maxLiquidity : 0;
    const volume = maxVolume > 0 ? cell.avgHourlyVolume / maxVolume : 0;
    cell.heatScore = liquidity * 0.65 + volume * 0.35;
    strongest = Math.max(strongest, cell.heatScore);
  }
  for (const cell of cells) {
    cell.heatScore = strongest > 0 ? Math.min(1, cell.heatScore / strongest) : 0;
  }
  return grid;
}

/** Local weekday, 0 = Monday. */
export function localWeekday(now: Date): number {
  return (now.getDay() + 6) % 7;
}

/** The best (hottest first) blocks of one weekday, at most `limit`, as their labels. */
export function bestBlockLabels(row: readonly LocalTimeOfDayCell[], limit = 3): string[] {
  return [...row]
    .filter((cell) => cell.sampleCount > 0 && cell.heatScore > 0)
    .sort((a, b) => b.heatScore - a.heatScore)
    .slice(0, limit)
    .map((cell) => cell.label);
}

/** The hottest block of the whole week, or null when the grid is empty. */
export function strongestBlock(grid: readonly LocalTimeOfDayCell[][]): LocalTimeOfDayCell | null {
  let best: LocalTimeOfDayCell | null = null;
  for (const cell of grid.flat()) {
    if (cell.sampleCount > 0 && (best === null || cell.heatScore > best.heatScore)) {
      best = cell;
    }
  }
  return best;
}
