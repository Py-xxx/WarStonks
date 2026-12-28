import type { ArcanePack, PackArcane } from '../types';

/**
 * Scanners › Vosfor packs: which arcanes to buy and dissolve, and what Loid's packs pay back.
 *
 * What a pack earns is played out many times rather than averaged on paper: ranks need 10 or 21
 * copies of one arcane, so luck decides how many full ones a run ends with. Prices are held still,
 * so the spread shows the luck of the drops, not the market moving.
 */

/** What Loid takes for one pack, and how many arcanes it holds. */
export const PACK_VOSFOR = 200;
export const PACK_CREDITS = 50_000;
export const ARCANES_PER_PACK = 3;
/** Trade tax on the platinum a sale brings in. */
export const CREDITS_PER_PLAT = 500;

/** Under a sale a day, a price is one or two people's idea, for buying and selling alike. */
const MIN_SOLD_WEEK = 7;
/** Buying more than this share of a week's sales would move the price. */
const MAX_SHARE_OF_WEEK = 1 / 4;
/** Extras are sold one trade at a time, so only where a buyer is always there and pays something. */
const MIN_EXTRA_SOLD_WEEK = 50;
const MIN_EXTRA_PLAT = 2;

/**
 * Credits the buyer pays for one arcane at full rank (Warframe wiki, Trading, 2026-12-28).
 *
 * Only legendary tax grows with rank: 100,000 per copy, 2.1M at rank 5. The wiki reports the other
 * rarities as stuck on their unranked tax by a game bug; if that is fixed they become 42,000,
 * 84,000 and 168,000 at rank 5. Maroo's Bazaar and dojos add their own share on top.
 */
export function tradeTax(arcane: Pick<PackArcane, 'rarity' | 'copies'>): number {
  switch (arcane.rarity) {
    case 'legendary':
      return 100_000 * arcane.copies;
    case 'rare':
      return 8_000;
    case 'uncommon':
      return 4_000;
    default:
      return 2_000;
  }
}

export interface BuyRow {
  arcane: PackArcane;
  /** Platinum for one at full rank. */
  cost: number;
  /** Vosfor one at full rank dissolves into. */
  vosfor: number;
  tax: number;
  /** How many to buy; 0 for the next best ones. */
  count: number;
}

export interface BuyPlan {
  /** Best Vosfor per platinum first: the ones to buy, then the next best. */
  rows: BuyRow[];
  /** Packs the Vosfor pays for: fewer than asked when too few arcanes are for sale. */
  packs: number;
  vosfor: number;
  cost: number;
  tax: number;
  platPerVosfor: number;
}

/** The cheapest Vosfor for this many packs. `null` when no arcane sells often enough to price. */
export function planPurchase(
  arcanes: PackArcane[],
  packsWanted: number,
  skipLegendary: boolean,
): BuyPlan | null {
  const needed = packsWanted * PACK_VOSFOR;
  const plan = { vosfor: 0, cost: 0, tax: 0 };
  const rows = arcanes
    .filter((arcane) => arcane.soldWeek >= MIN_SOLD_WEEK && !(skipLegendary && arcane.rarity === 'legendary'))
    .flatMap((arcane) =>
      arcane.cost === null
        ? []
        : [{ arcane, cost: arcane.cost, vosfor: arcane.vosfor * arcane.copies, tax: tradeTax(arcane), count: 0 }],
    )
    .sort((a, b) => b.vosfor / b.cost - a.vosfor / a.cost || b.vosfor - a.vosfor);
  for (const row of rows) {
    if (plan.vosfor >= needed) break;
    row.count = Math.min(
      Math.ceil((needed - plan.vosfor) / row.vosfor),
      Math.floor(row.arcane.soldWeek * MAX_SHARE_OF_WEEK),
    );
    plan.vosfor += row.count * row.vosfor;
    plan.cost += row.count * row.cost;
    plan.tax += row.count * row.tax;
  }
  const packs = Math.min(packsWanted, Math.floor(plan.vosfor / PACK_VOSFOR));
  return packs > 0 ? { ...plan, rows, packs, platPerVosfor: plan.cost / plan.vosfor } : null;
}

/** Small seeded generator (mulberry32): the same question always gets the same answer. */
function seededRandom(seed: number): () => number {
  let state = seed;
  return () => {
    state = (state + 0x6d2b79f5) | 0;
    let mixed = Math.imul(state ^ (state >>> 15), 1 | state);
    mixed = (mixed + Math.imul(mixed ^ (mixed >>> 7), 61 | mixed)) ^ mixed;
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 4294967296;
  };
}

const ROLL_BUCKETS = 256;

export interface PackDraws {
  runs: number;
  /** Copies of drop `d` in run `r`, at `r * drops.length + d`. */
  counts: Uint16Array;
}

/**
 * Opens the packs over and over and counts what drops. The slow part, and it depends on nothing but
 * the pack and how many are opened, so the page keeps it while its switches change.
 */
export function drawPacks(pack: ArcanePack, packs: number, runs = packs > 100 ? 500 : 1000): PackDraws {
  const drops = pack.drops.length;
  const counts = new Uint16Array(runs * drops);
  // Each drop owns the stretch of 0..1 up to its end; past the last one nothing drops, which only
  // happens when the catalog is missing an arcane. Otherwise the ends reach 1 but for rounding.
  const ends = new Float64Array(drops + 1).fill(Infinity);
  let end = 0;
  pack.drops.forEach((drop, index) => (ends[index] = end += drop.chance));
  if (end > 1 - 1e-6) ends[drops - 1] = 1;
  // Where to start looking for a roll, so millions of rolls do not each walk the whole list.
  const starts = Uint16Array.from({ length: ROLL_BUCKETS }, (_, bucket) =>
    ends.findIndex((stop) => stop > bucket / ROLL_BUCKETS),
  );
  const random = seededRandom(7);
  for (let run = 0; run < runs; run += 1) {
    for (let slot = 0; slot < packs * ARCANES_PER_PACK; slot += 1) {
      const roll = random();
      let drop = starts[Math.floor(roll * ROLL_BUCKETS)];
      while (ends[drop] <= roll) drop += 1;
      if (drop < drops) counts[run * drops + drop] += 1;
    }
  }
  return { runs, counts };
}

export type DropUse = 'rankUp' | 'sellUnranked' | 'reinvest';

export interface DropResult {
  arcane: PackArcane;
  chance: number;
  /** Average copies over the run. */
  copies: number;
  use: DropUse;
  /** What the Vosfor of one at full rank would cost to buy. */
  vosforWorth: number;
}

export interface PackResult {
  id: string;
  drops: DropResult[];
  /** Profit of every run, lowest first. */
  profits: Float64Array;
  /** Averages over the runs, in platinum unless named otherwise. */
  profit: number;
  winShare: number;
  sales: number;
  extraSales: number;
  extraTrades: number;
  leftoverVosfor: number;
  /** Packs, trade tax on the arcanes bought, and on the platinum received. */
  credits: number;
}

/**
 * What opening the plan's packs earns. Each drop is ranked up and sold when that brings more than
 * its Vosfor costs to buy and it sells often enough; otherwise it goes back into packs. Copies that
 * do not fill a rank are sold unranked where there is a market (`sellExtras`) or dissolved, and
 * Vosfor left over counts at what the plan paid for it.
 */
export function valuePack(
  pack: ArcanePack,
  arcanes: ReadonlyMap<string, PackArcane>,
  draws: PackDraws,
  plan: BuyPlan,
  sellExtras: boolean,
): PackResult {
  const { runs, counts } = draws;
  const drops = pack.drops.flatMap(({ slug, chance }, index) => {
    const arcane = arcanes.get(slug);
    if (!arcane) return [];
    const copyWorth = arcane.vosfor * plan.platPerVosfor;
    const vosforWorth = copyWorth * arcane.copies;
    const rankUp = arcane.soldWeek >= MIN_SOLD_WEEK && (arcane.sell ?? 0) > vosforWorth;
    const extraPlat =
      sellExtras &&
      arcane.unrankedSoldWeek >= MIN_EXTRA_SOLD_WEEK &&
      (arcane.unrankedSell ?? 0) >= Math.max(MIN_EXTRA_PLAT, copyWorth)
        ? arcane.unrankedSell
        : null;
    const use: DropUse = rankUp ? 'rankUp' : extraPlat !== null ? 'sellUnranked' : 'reinvest';
    return [{ index, arcane, chance, copies: 0, use, vosforWorth, extraPlat }];
  });
  const profits = new Float64Array(runs);
  const totals = { sales: 0, extraSales: 0, extraTrades: 0, leftoverVosfor: 0, profit: 0, wins: 0 };
  for (let run = 0; run < runs; run += 1) {
    let sales = 0;
    let extraSales = 0;
    let vosfor = plan.vosfor - plan.packs * PACK_VOSFOR;
    for (const drop of drops) {
      const count = counts[run * pack.drops.length + drop.index];
      drop.copies += count / runs;
      const full = drop.use === 'rankUp' ? Math.floor(count / drop.arcane.copies) : 0;
      const loose = count - full * drop.arcane.copies;
      sales += full * (drop.arcane.sell ?? 0);
      if (drop.extraPlat !== null) {
        extraSales += loose * drop.extraPlat;
        totals.extraTrades += loose;
      } else {
        vosfor += loose * drop.arcane.vosfor;
      }
    }
    const profit = sales + extraSales + vosfor * plan.platPerVosfor - plan.cost;
    profits[run] = profit;
    totals.sales += sales;
    totals.extraSales += extraSales;
    totals.leftoverVosfor += vosfor;
    totals.profit += profit;
    totals.wins += profit > 0 ? 1 : 0;
  }
  const sales = totals.sales / runs;
  const extraSales = totals.extraSales / runs;
  return {
    id: pack.id,
    drops: drops
      .map(({ arcane, chance, copies, use, vosforWorth }) => ({ arcane, chance, copies, use, vosforWorth }))
      .sort((a, b) => dropValue(b) - dropValue(a)),
    profits: profits.sort(),
    profit: totals.profit / runs,
    winShare: totals.wins / runs,
    sales,
    extraSales,
    extraTrades: totals.extraTrades / runs,
    leftoverVosfor: totals.leftoverVosfor / runs,
    credits: plan.packs * PACK_CREDITS + plan.tax + (sales + extraSales) * CREDITS_PER_PLAT,
  };
}

/** How much a drop adds per pack at its full-rank price, for ordering. */
function dropValue({ arcane, chance }: DropResult): number {
  return (chance * (arcane.sell ?? 0)) / arcane.copies;
}

/** The highest rank this many copies make; -1 for none. */
export function rankReached(copies: number, maxRank: number): number {
  let rank = -1;
  while (rank < maxRank && copies >= ((rank + 2) * (rank + 3)) / 2) rank += 1;
  return rank;
}

export interface ProfitSpread {
  /** The axis ends, with 0 always inside; the luckiest and unluckiest 1% of runs fall outside. */
  low: number;
  high: number;
  bars: { count: number; loss: boolean }[];
}

/** Bars for the chart of results. `profits` lowest first. */
export function spreadProfits(profits: Float64Array, bars = 36): ProfitSpread {
  const at = (share: number) => profits[Math.floor(share * (profits.length - 1))] ?? 0;
  const low = Math.min(at(0.01), 0);
  const high = Math.max(at(0.99), low + 1);
  const width = (high - low) / bars;
  const counts = Array.from({ length: bars }, (_, index) => ({ count: 0, loss: low + (index + 0.5) * width < 0 }));
  for (const profit of profits) {
    if (profit >= low && profit <= high) {
      counts[Math.min(bars - 1, Math.floor((profit - low) / width))].count += 1;
    }
  }
  return { low, high, bars: counts };
}
