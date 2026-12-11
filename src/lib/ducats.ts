import type { DucatBoard, DucatBoardPart, DucatBoardSet } from '../types';

/**
 * Scoring for the Ducats page. Two questions, one yardstick:
 *
 * - **Owned:** which of my parts cost me the least platinum per ducat to hand to Baro?
 * - **Buy:** which parts or sets get me the most ducats per platinum spent?
 *
 * Both are answered in **ducats per plat** (higher is better on both sides), so a green row means
 * the same thing in either column.
 *
 * ## Owned: what a part is really worth
 *
 * A part's own price undersells it when its set is worth more than the parts summed. Three
 * readings, and the highest wins:
 *
 * 1. **Alone** — the part's sell price.
 * 2. **Set share** — the set's sell price split across its parts by what each costs to buy. When
 *    sets sell at a premium over their parts, every part carries a slice of that premium.
 * 3. **Breaking a set** — only for copies that complete a set from your *own* inventory. Ducat
 *    one of those and you lose the set sale, keeping the rest as loose parts:
 *    `set − (other parts sold alone)`. This is the "3p part in a 60p set" case: the chassis that
 *    completes your 60p set costs you ~23p, not 3p.
 *
 * Copies beyond what your inventory can complete are spares, valued on (1) and (2) only. So the
 * board says "ducat the three extra chassis, keep the one in your set", which is the right call.
 *
 * ## Buy: price and depth
 *
 * Rank is ducats per plat, scaled down for items that rarely trade: a 100-ducat part at 3p that
 * changes hands once a week is not a plan. The colour comes from the price alone, so depth never
 * makes an expensive row look cheap.
 */

/** Ducats per plat at or above which a row is green. */
export const DUCAT_GOOD_RATIO = 10;
/** Ducats per plat at or above which a row is yellow; below it, red. */
export const DUCAT_FAIR_RATIO = 6;
/** Trades a day at which an item counts as fully liquid: one full trade window of six. */
export const DUCAT_FULL_DEPTH_TRADES = 6;
/** Rank multiplier for an item with no trades at all. */
const DUCAT_MIN_DEPTH_FACTOR = 0.6;
/** Warframe.Market's floor: nothing sells for less than 1p. */
const MIN_PRICE = 1;

export type DucatBand = 'good' | 'fair' | 'poor';

export function ducatBand(ratio: number | null): DucatBand | null {
  if (ratio === null || !Number.isFinite(ratio)) {
    return null;
  }
  if (ratio >= DUCAT_GOOD_RATIO) {
    return 'good';
  }
  if (ratio >= DUCAT_FAIR_RATIO) {
    return 'fair';
  }
  return 'poor';
}

function ratioOf(ducats: number, plat: number | null): number | null {
  if (plat === null || !Number.isFinite(plat)) {
    return null;
  }
  return ducats / Math.max(plat, MIN_PRICE);
}

function maxOf(values: Array<number | null>): number | null {
  const present = values.filter((value): value is number => value !== null && Number.isFinite(value));
  return present.length > 0 ? Math.max(...present) : null;
}

// ── Owned ───────────────────────────────────────────────────────────────────────────────────

/** Which reading set a part's value. */
export type OwnedValueBasis = 'alone' | 'setShare' | 'breaksSet';

export interface OwnedDucatRow {
  key: string;
  part: DucatBoardPart;
  set: DucatBoardSet;
  /** Copies this row covers. */
  quantity: number;
  /** True for copies that complete a set from your own inventory *and* are worth more there. */
  inFullSet: boolean;
  ducatsEach: number;
  /** Platinum you give up per copy, or null when nothing prices it. */
  valueEach: number | null;
  basis: OwnedValueBasis | null;
  ratio: number | null;
  band: DucatBand | null;
}

/** Full sets the inventory can assemble on its own, counting every part (ducat-able or not). */
export function completeSetCount(set: DucatBoardSet): number {
  if (set.parts.length === 0) {
    return 0;
  }
  return Math.min(...set.parts.map((part) => Math.floor(part.owned / Math.max(part.quantityInSet, 1))));
}

/**
 * The set's sell price split across its parts by buy cost (sell price where a part has no buy
 * price). Null unless the set and every part are priced: a share of an unknown total is a guess.
 */
export function setShareEach(set: DucatBoardSet, part: DucatBoardPart): number | null {
  if (set.sellPrice === null) {
    return null;
  }
  const weightOf = (member: DucatBoardPart) => member.buyPrice ?? member.sellPrice;
  let total = 0;
  for (const member of set.parts) {
    const weight = weightOf(member);
    if (weight === null) {
      return null;
    }
    total += weight * member.quantityInSet;
  }
  const own = weightOf(part);
  if (own === null || total <= 0) {
    return null;
  }
  return (set.sellPrice * own) / total;
}

/**
 * Platinum lost by ducating one copy of `part` out of a set you could otherwise sell whole: the
 * set sale, minus what the leftovers fetch as loose parts. Null unless everything is priced.
 */
export function breakSetLoss(set: DucatBoardSet, part: DucatBoardPart): number | null {
  if (set.sellPrice === null) {
    return null;
  }
  let leftovers = 0;
  for (const member of set.parts) {
    if (member.sellPrice === null) {
      return null;
    }
    const copies = member.itemKey === part.itemKey ? member.quantityInSet - 1 : member.quantityInSet;
    leftovers += member.sellPrice * copies;
  }
  return set.sellPrice - leftovers;
}

function valueReading(
  readings: Array<[OwnedValueBasis, number | null]>,
): { value: number | null; basis: OwnedValueBasis | null } {
  let best: { value: number | null; basis: OwnedValueBasis | null } = { value: null, basis: null };
  for (const [basis, value] of readings) {
    if (value !== null && Number.isFinite(value) && (best.value === null || value > best.value)) {
      best = { value, basis };
    }
  }
  return best;
}

function ownedRow(
  set: DucatBoardSet,
  part: DucatBoardPart,
  quantity: number,
  inFullSet: boolean,
  readings: Array<[OwnedValueBasis, number | null]>,
): OwnedDucatRow {
  const ducatsEach = part.ducats ?? 0;
  const { value, basis } = valueReading(readings);
  const valueEach = value === null ? null : Math.max(value, MIN_PRICE);
  const ratio = ratioOf(ducatsEach, valueEach);
  return {
    key: `${part.itemKey}:${inFullSet ? 'set' : 'spare'}`,
    part,
    set,
    quantity,
    inFullSet,
    ducatsEach,
    valueEach,
    basis,
    ratio,
    band: ducatBand(ratio),
  };
}

/** Best-to-ducat first; unpriced rows last, by name. */
function compareByRatio<T extends { ratio: number | null }>(
  nameOf: (row: T) => string,
) {
  return (a: T, b: T) => {
    if (a.ratio === null || b.ratio === null) {
      if (a.ratio === b.ratio) {
        return nameOf(a).localeCompare(nameOf(b));
      }
      return a.ratio === null ? 1 : -1;
    }
    return b.ratio - a.ratio || nameOf(a).localeCompare(nameOf(b));
  };
}

export function buildOwnedDucatRows(board: DucatBoard): OwnedDucatRow[] {
  // A part listed under more than one set keeps the reading that values it highest: the
  // cautious answer, since ducats cannot be turned back into a part.
  const byPart = new Map<string, OwnedDucatRow[]>();
  for (const set of board.sets) {
    const fullSets = completeSetCount(set);
    for (const part of set.parts) {
      if (part.owned <= 0 || part.ducats === null) {
        continue;
      }
      const share = setShareEach(set, part);
      const spareReadings: Array<[OwnedValueBasis, number | null]> = [
        ['alone', part.sellPrice],
        ['setShare', share],
      ];
      const inSets = Math.min(part.owned, fullSets * part.quantityInSet);
      const spares = part.owned - inSets;
      const inSetRow =
        inSets > 0
          ? ownedRow(set, part, inSets, true, [...spareReadings, ['breaksSet', breakSetLoss(set, part)]])
          : null;
      const rows: OwnedDucatRow[] = [];
      if (inSetRow && inSetRow.basis !== 'breaksSet') {
        // Breaking the set costs nothing extra (it sells at or below its parts), so the copies in
        // it are worth exactly what the spares are. Two identical rows would only be noise.
        rows.push(ownedRow(set, part, part.owned, false, spareReadings));
      } else {
        if (spares > 0) {
          rows.push(ownedRow(set, part, spares, false, spareReadings));
        }
        if (inSetRow) {
          rows.push(inSetRow);
        }
      }
      const existing = byPart.get(part.itemKey);
      const topValue = (list: OwnedDucatRow[]) => maxOf(list.map((row) => row.valueEach)) ?? -1;
      if (!existing || topValue(rows) > topValue(existing)) {
        byPart.set(part.itemKey, rows);
      }
    }
  }
  return [...byPart.values()].flat().sort(compareByRatio<OwnedDucatRow>((row) => row.part.name));
}

export interface DucatTotals {
  ducats: number;
  plat: number;
}

/** Ducats and platinum given up across the green owned rows. */
export function goodOwnedTotals(rows: OwnedDucatRow[]): DucatTotals {
  let ducats = 0;
  let plat = 0;
  for (const row of rows) {
    if (row.band === 'good' && row.valueEach !== null) {
      ducats += row.ducatsEach * row.quantity;
      plat += row.valueEach * row.quantity;
    }
  }
  return { ducats, plat: Math.round(plat) };
}

// ── Buy ─────────────────────────────────────────────────────────────────────────────────────

export interface BuyDucatRow {
  key: string;
  kind: 'part' | 'set';
  itemKey: string;
  slug: string;
  name: string;
  imagePath: string | null;
  ducats: number;
  price: number;
  tradesPerDay: number | null;
  ratio: number;
  /** Ratio scaled by depth; the sort key. */
  score: number;
  band: DucatBand;
}

/** 0.6 for an item nobody trades, rising to 1 at a full trade window a day. */
export function depthFactor(tradesPerDay: number | null): number {
  const trades = Math.max(tradesPerDay ?? 0, 0);
  const depth = Math.min(trades, DUCAT_FULL_DEPTH_TRADES) / DUCAT_FULL_DEPTH_TRADES;
  return DUCAT_MIN_DEPTH_FACTOR + (1 - DUCAT_MIN_DEPTH_FACTOR) * depth;
}

function buyRow(
  kind: BuyDucatRow['kind'],
  source: { itemKey: string; slug: string; name: string; imagePath: string | null },
  ducats: number,
  buyPrice: number | null,
  tradesPerDay: number | null,
): BuyDucatRow | null {
  if (ducats <= 0 || buyPrice === null || !Number.isFinite(buyPrice)) {
    return null;
  }
  const price = Math.max(buyPrice, MIN_PRICE);
  const ratio = ducats / price;
  return {
    key: `${kind}:${source.itemKey}`,
    kind,
    itemKey: source.itemKey,
    slug: source.slug,
    name: source.name,
    imagePath: source.imagePath,
    ducats,
    price,
    tradesPerDay,
    ratio,
    score: ratio * depthFactor(tradesPerDay),
    band: ducatBand(ratio) ?? 'poor',
  };
}

/** Every priced part and set, best buy first. Parts shared between sets appear once. */
export function buildBuyDucatRows(board: DucatBoard): BuyDucatRow[] {
  const rows = new Map<string, BuyDucatRow>();
  for (const set of board.sets) {
    const setDucats = set.parts.reduce((sum, part) => sum + (part.ducats ?? 0) * part.quantityInSet, 0);
    const setRow = buyRow('set', set, setDucats, set.buyPrice, set.tradesPerDay);
    if (setRow) {
      rows.set(setRow.key, setRow);
    }
    for (const part of set.parts) {
      const partRow = buyRow('part', part, part.ducats ?? 0, part.buyPrice, part.tradesPerDay);
      if (partRow) {
        rows.set(partRow.key, partRow);
      }
    }
  }
  return [...rows.values()].sort((a, b) => b.score - a.score || a.name.localeCompare(b.name));
}
