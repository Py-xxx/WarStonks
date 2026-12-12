import type { DucatBoard, DucatBoardPart, DucatBoardRelicRefinement, DucatBoardSet } from '../types';

/**
 * Scoring for the Ducats page (model v2, `.claude/design/ducats-inventory.md`). Two questions, one
 * yardstick:
 *
 * - **Owned:** which of my parts cost me the least platinum per ducat to hand to Baro?
 * - **Buy:** which parts or sets get me the most ducats per platinum spent?
 *
 * Both are answered in **ducats per plat, counting every trade as 3p of effort** (higher is
 * better on both sides). The trade cost is added to a buy and taken off a sale. It is flat, so it
 * weighs most on small trades: a 110-ducat set at 5p beats a 45-ducat part at 2p, though their
 * plain ratios are level, because it brings in more than twice the ducats for one trade.
 *
 * ## Owned: one group per set, two stages
 *
 * Stage 1 decides, copy by copy, what to ducat and what to keep:
 *
 * 1. **Whole sets.** Full sets you hold become one line when a set sells for more in one trade
 *    than its parts would loose, after trade costs. Their copies are never offered one by one.
 * 2. **A set you're building.** When at least half a set's value is already in hand (what is
 *    missing costs at most half its sell price to buy), and finishing it pays better than selling
 *    the held parts loose, one copy of each held part is **kept**, unless your relics are
 *    expected to drop another (then cracking replaces it). Unknown relics keep it: ducats cannot
 *    be undone.
 * 3. **Spares.** Every other copy is worth the best of selling it alone or its share of the set,
 *    net of the trade, and is offered when that gives 5+ ducats per plat.
 *
 * Stage 2 ranks the sets by the ratio of what they offer, so a set's parts travel together.
 *
 * ## Buy
 *
 * Ratio is ducats ÷ (price + 3p a trade); a set is one trade per six items. Rank scales that
 * down for items that rarely trade: a 100-ducat part at 3p that changes hands once a week is not
 * a plan. The colour comes from the ratio alone, so depth never makes an expensive row look cheap.
 */

/** What one trade is worth in effort: added to a buy, taken off a sale. */
export const DUCAT_TRADE_COST = 3;
/** Ducats per plat at or above which a row is green. */
export const DUCAT_GOOD_RATIO = 8;
/** Ducats per plat at or above which a row is amber; below it, red. Also Owned's "ducat it" cut. */
export const DUCAT_FAIR_RATIO = 5;
/** Trades a day at which an item counts as fully liquid: one full trade window of six. */
export const DUCAT_FULL_DEPTH_TRADES = 6;
/** Items one trade can carry. */
const TRADE_SLOTS = 6;
/** Rank multiplier for an item with no trades at all. */
const DUCAT_MIN_DEPTH_FACTOR = 0.6;
/** Warframe.Market's floor: nothing sells for less than 1p. Also the floor on a net value. */
const MIN_PRICE = 1;
/** Expected copies from your relics at which a part counts as replaceable by cracking. */
const RELIC_REPLACEABLE_COPIES = 1;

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

/** What one sale leaves you after the trade's effort, never under 1p. */
export function netOfTrade(price: number): number {
  return Math.max(price - DUCAT_TRADE_COST, MIN_PRICE);
}

// ── Owned ───────────────────────────────────────────────────────────────────────────────────

/** Which reading set a line's worth. */
export type OwnedValueBasis = 'alone' | 'setShare' | 'wholeSet';
/** Why a line is not offered. */
export type OwnedKeepReason = 'building' | 'worthMore' | 'sellsAsSet';
export type OwnedAction = 'ducat' | 'keep' | 'unpriced';

export interface OwnedDucatLine {
  key: string;
  kind: 'wholeSet' | 'part';
  /** Null for a whole-set line. */
  part: DucatBoardPart | null;
  /** Copies (or full sets) this line covers. */
  quantity: number;
  ducatsEach: number;
  /** Platinum you give up per copy, net of the trade; null when unpriced or kept for a build. */
  valueEach: number | null;
  basis: OwnedValueBasis | null;
  ratio: number | null;
  band: DucatBand | null;
  action: OwnedAction;
  keepReason: OwnedKeepReason | null;
}

export interface OwnedDucatGroup {
  key: string;
  set: DucatBoardSet;
  /** Whole set first, then what to ducat by ratio, then what to keep, then unpriced. */
  lines: OwnedDucatLine[];
  /** Over the ducat lines; over the scored keep lines when there are none. */
  ducats: number;
  plat: number;
  ratio: number | null;
  band: DucatBand | null;
  /** True when at least one line is worth ducating. */
  offers: boolean;
  /** For a set you're building: the share of its sell price already in hand, 0–1. */
  buildProgress: number | null;
}

/** Full sets the inventory can assemble on its own, counting every part (ducat-able or not). */
export function completeSetCount(set: DucatBoardSet): number {
  if (set.parts.length === 0) {
    return 0;
  }
  return Math.min(...set.parts.map((part) => Math.floor(part.owned / Math.max(part.quantityInSet, 1))));
}

/** Ducats for one whole set: every part × its quantity. */
export function setDucats(set: DucatBoardSet): number {
  return set.parts.reduce((sum, part) => sum + (part.ducats ?? 0) * part.quantityInSet, 0);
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
 * Whether full sets sell better whole than as parts, after trade costs: one trade for the set
 * against one per loose part. Null when anything is unpriced.
 */
export function wholeSetNet(set: DucatBoardSet): { setNet: number; looseNet: number } | null {
  if (set.sellPrice === null || set.parts.some((part) => part.sellPrice === null)) {
    return null;
  }
  const looseNet = set.parts.reduce(
    (sum, part) => sum + netOfTrade(part.sellPrice ?? 0) * part.quantityInSet,
    0,
  );
  return { setNet: netOfTrade(set.sellPrice), looseNet };
}

export interface SetBuild {
  /** Plat to buy what is missing, plus a trade per copy. */
  finishCost: number;
  /** Share of the set's sell price already in hand, 0–1. */
  progress: number;
  /** Half done by value, and finishing pays better than selling the held parts loose. */
  building: boolean;
}

/**
 * The partial set left after the full ones (`owned − fullSets × quantityInSet` per part). Null
 * when there is no partial set (nothing held, or nothing missing) or when it cannot be priced.
 */
export function setBuild(set: DucatBoardSet, fullSets: number): SetBuild | null {
  if (set.sellPrice === null || set.sellPrice <= 0) {
    return null;
  }
  const leftovers = set.parts.map((part) => ({ part, held: part.owned - fullSets * part.quantityInSet }));
  const holdsSome = leftovers.some(({ held }) => held > 0);
  const missesSome = leftovers.some(({ part, held }) => held < part.quantityInSet);
  if (!holdsSome || !missesSome) {
    return null;
  }
  let finishCost = 0;
  let heldNet = 0;
  for (const { part, held } of leftovers) {
    const missing = Math.max(part.quantityInSet - held, 0);
    if (missing > 0) {
      const price = part.buyPrice ?? part.sellPrice;
      if (price === null) {
        return null;
      }
      finishCost += missing * (Math.max(price, MIN_PRICE) + DUCAT_TRADE_COST);
    }
    const kept = Math.min(Math.max(held, 0), part.quantityInSet);
    // An unpriced held part counts at the floor, which only makes protecting it likelier.
    heldNet += kept * (part.sellPrice === null ? MIN_PRICE : netOfTrade(part.sellPrice));
  }
  const halfDone = finishCost <= set.sellPrice / 2;
  const finishingPays = netOfTrade(set.sellPrice) - finishCost > heldNet;
  return {
    finishCost,
    progress: Math.max(0, 1 - finishCost / set.sellPrice),
    building: halfDone && finishingPays,
  };
}

/** True when your relics are expected to drop another copy, so cracking can replace this one. */
export function replaceableByRelics(part: DucatBoardPart): boolean {
  return part.relicCopies !== null && part.relicCopies >= RELIC_REPLACEABLE_COPIES;
}

function scoredLine(
  key: string,
  kind: OwnedDucatLine['kind'],
  part: DucatBoardPart | null,
  quantity: number,
  ducatsEach: number,
  readings: Array<[OwnedValueBasis, number | null]>,
  lowReason: OwnedKeepReason,
): OwnedDucatLine {
  let value: number | null = null;
  let basis: OwnedValueBasis | null = null;
  for (const [reading, raw] of readings) {
    if (raw === null || !Number.isFinite(raw)) {
      continue;
    }
    const net = netOfTrade(raw);
    if (value === null || net > value) {
      value = net;
      basis = reading;
    }
  }
  const ratio = value === null ? null : ducatsEach / value;
  const action: OwnedAction = ratio === null ? 'unpriced' : ratio >= DUCAT_FAIR_RATIO ? 'ducat' : 'keep';
  return {
    key,
    kind,
    part,
    quantity,
    ducatsEach,
    valueEach: value,
    basis,
    ratio,
    band: ducatBand(ratio),
    action,
    keepReason: action === 'keep' ? lowReason : null,
  };
}

/** What a spare copy could sell for: alone, or as its share of the set. */
function spareReadings(set: DucatBoardSet, part: DucatBoardPart): Array<[OwnedValueBasis, number | null]> {
  return [
    ['alone', part.sellPrice],
    ['setShare', setShareEach(set, part)],
  ];
}

const ACTION_ORDER: Record<OwnedAction, number> = { ducat: 0, keep: 1, unpriced: 2 };

function compareLines(a: OwnedDucatLine, b: OwnedDucatLine): number {
  if (a.kind !== b.kind) {
    return a.kind === 'wholeSet' ? -1 : 1;
  }
  return (
    ACTION_ORDER[a.action] - ACTION_ORDER[b.action] ||
    // Kept-for-a-build lines have no ratio; they sit at the top of the keeps.
    (b.ratio ?? Infinity) - (a.ratio ?? Infinity) ||
    (a.part?.name ?? '').localeCompare(b.part?.name ?? '')
  );
}

/** One set's group, or null when you hold nothing in it that Baro takes. */
export function buildOwnedGroup(
  set: DucatBoardSet,
  isHome: (part: DucatBoardPart) => boolean = () => true,
): OwnedDucatGroup | null {
  const fullSets = completeSetCount(set);
  const lines: OwnedDucatLine[] = [];

  // 1. Whole sets, when they sell better whole than loose. A set holding a part that belongs to
  //    another set never forms one, or that part's copies would be counted twice.
  const whole = fullSets > 0 && set.parts.every(isHome) ? wholeSetNet(set) : null;
  const sellsWhole = whole !== null && whole.setNet > whole.looseNet;
  if (sellsWhole) {
    lines.push(
      scoredLine(`${set.itemKey}:whole`, 'wholeSet', null, fullSets, setDucats(set), [
        ['wholeSet', set.sellPrice],
      ], 'sellsAsSet'),
    );
  }

  // 2. A set you're building.
  const build = setBuild(set, fullSets);
  const building = build?.building ?? false;

  // 3. Every other copy.
  for (const part of set.parts) {
    if (part.owned <= 0 || part.ducats === null || !isHome(part)) {
      continue;
    }
    const inWholeSets = sellsWhole ? fullSets * part.quantityInSet : 0;
    const leftover = part.owned - fullSets * part.quantityInSet;
    const kept =
      building && leftover > 0 && !replaceableByRelics(part) ? Math.min(leftover, part.quantityInSet) : 0;
    const spares = part.owned - inWholeSets - kept;
    if (kept > 0) {
      lines.push({
        key: `${part.itemKey}:building`,
        kind: 'part',
        part,
        quantity: kept,
        ducatsEach: part.ducats,
        valueEach: null,
        basis: null,
        ratio: null,
        band: null,
        action: 'keep',
        keepReason: 'building',
      });
    }
    if (spares > 0) {
      lines.push(
        scoredLine(`${part.itemKey}:spare`, 'part', part, spares, part.ducats, spareReadings(set, part), 'worthMore'),
      );
    }
  }

  if (lines.length === 0) {
    return null;
  }
  lines.sort(compareLines);

  const offered = lines.filter((line) => line.action === 'ducat');
  const counted = offered.length > 0 ? offered : lines.filter((line) => line.valueEach !== null);
  let ducats = 0;
  let plat = 0;
  for (const line of counted) {
    ducats += line.ducatsEach * line.quantity;
    plat += (line.valueEach ?? 0) * line.quantity;
  }
  const ratio = counted.length > 0 && plat > 0 ? ducats / plat : null;
  return {
    key: set.itemKey,
    set,
    lines,
    ducats,
    plat,
    ratio,
    band: ducatBand(ratio),
    offers: offered.length > 0,
    buildProgress: building && build ? build.progress : null,
  };
}

function groupTier(group: OwnedDucatGroup): number {
  if (group.offers) {
    return 0;
  }
  return group.ratio === null ? 2 : 1;
}

/**
 * Sets that offer something first, by ratio; then sets where everything is kept, by ratio; then
 * sets with nothing priced, by name.
 */
function compareGroups(a: OwnedDucatGroup, b: OwnedDucatGroup): number {
  return (
    groupTier(a) - groupTier(b) ||
    (b.ratio ?? 0) - (a.ratio ?? 0) ||
    b.ducats - a.ducats ||
    a.set.name.localeCompare(b.set.name)
  );
}

/**
 * Each part's home set. A part listed under more than one set belongs to the one that sells for
 * most: the cautious home, since ducats cannot be turned back into a part. (No current prime part
 * is shared.)
 */
function partHomes(board: DucatBoard): Map<string, { set: DucatBoardSet; price: number }> {
  const home = new Map<string, { set: DucatBoardSet; price: number }>();
  for (const set of board.sets) {
    const price = set.sellPrice ?? -1;
    for (const part of set.parts) {
      const current = home.get(part.itemKey);
      if (!current || price > current.price) {
        home.set(part.itemKey, { set, price });
      }
    }
  }
  return home;
}

export function buildOwnedDucatGroups(board: DucatBoard): OwnedDucatGroup[] {
  const home = partHomes(board);
  const groups: OwnedDucatGroup[] = [];
  for (const set of board.sets) {
    const group = buildOwnedGroup(set, (part) => home.get(part.itemKey)?.set.itemKey === set.itemKey);
    if (group) {
      groups.push(group);
    }
  }
  return groups.sort(compareGroups);
}

export interface DucatTotals {
  ducats: number;
  plat: number;
}

/** Ducats and platinum given up across every line worth ducating. */
export function ownedDucatTotals(groups: OwnedDucatGroup[]): DucatTotals {
  let ducats = 0;
  let plat = 0;
  for (const group of groups) {
    for (const line of group.lines) {
      if (line.action === 'ducat' && line.valueEach !== null) {
        ducats += line.ducatsEach * line.quantity;
        plat += line.valueEach * line.quantity;
      }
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
  /** Trades it takes: one for a part, one per six items for a set. */
  trades: number;
  tradesPerDay: number | null;
  /** Ducats ÷ (price + trade cost): the shown, banded figure. */
  ratio: number;
  /** Ducats ÷ price, with no trade cost. */
  plainRatio: number;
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
  items: number,
  buyPrice: number | null,
  tradesPerDay: number | null,
): BuyDucatRow | null {
  if (ducats <= 0 || buyPrice === null || !Number.isFinite(buyPrice)) {
    return null;
  }
  const price = Math.max(buyPrice, MIN_PRICE);
  const trades = Math.max(Math.ceil(items / TRADE_SLOTS), 1);
  const ratio = ducats / (price + DUCAT_TRADE_COST * trades);
  return {
    key: `${kind}:${source.itemKey}`,
    kind,
    itemKey: source.itemKey,
    slug: source.slug,
    name: source.name,
    imagePath: source.imagePath,
    ducats,
    price,
    trades,
    tradesPerDay,
    ratio,
    plainRatio: ducats / price,
    score: ratio * depthFactor(tradesPerDay),
    band: ducatBand(ratio) ?? 'poor',
  };
}

/** Every priced part and set, best buy first. Parts shared between sets appear once. */
export function buildBuyDucatRows(board: DucatBoard): BuyDucatRow[] {
  const rows = new Map<string, BuyDucatRow>();
  for (const set of board.sets) {
    const items = set.parts.reduce((sum, part) => sum + part.quantityInSet, 0);
    const setRow = buyRow('set', set, setDucats(set), items, set.buyPrice, set.tradesPerDay);
    if (setRow) {
      rows.set(setRow.key, setRow);
    }
    for (const part of set.parts) {
      const partRow = buyRow('part', part, part.ducats ?? 0, 1, part.buyPrice, part.tradesPerDay);
      if (partRow) {
        rows.set(partRow.key, partRow);
      }
    }
  }
  return [...rows.values()].sort((a, b) => b.score - a.score || a.name.localeCompare(b.name));
}

// ── Relics ──────────────────────────────────────────────────────────────────────────────────

export interface RelicDucatRow {
  key: string;
  slug: string;
  /** `Lith A1`. */
  name: string;
  refinement: DucatBoardRelicRefinement['refinement'];
  /** Copies held at this refinement. */
  count: number;
  /** Expected ducats from one run, counting only drops worth ducating: Σ chance × ducats. */
  ducatsPerRun: number;
}

/**
 * Which relics you hold, at the refinement you hold them, crack into the most ducats.
 *
 * A drop counts only when it is worth ducating by Owned's own rule: a fresh copy is a spare, so
 * its worth is the best of selling it alone or its set share, net of the trade, and it needs 5+
 * ducats per plat. An expensive drop counts 0 (you would sell it), an unpriced one too (no way to
 * tell it is cheap), and so does anything Baro does not take (Forma). Then, per refinement held,
 * `Σ chance × ducats`, so drop chance weighs every part.
 *
 * One row per relic and refinement: 1 Radiant and 17 Intact of one relic are two rows, because
 * they run at different odds. Rows that would yield nothing are left out. Best first.
 */
export function buildRelicDucatRows(board: DucatBoard): RelicDucatRow[] {
  if (!board.relics) {
    return [];
  }
  const homes = partHomes(board);
  const ducatsBySlug = new Map<string, number>();
  for (const set of board.sets) {
    for (const part of set.parts) {
      if (part.ducats === null || homes.get(part.itemKey)?.set !== set) {
        continue;
      }
      let worth: number | null = null;
      for (const [, raw] of spareReadings(set, part)) {
        if (raw !== null && Number.isFinite(raw)) {
          worth = Math.max(worth ?? 0, netOfTrade(raw));
        }
      }
      if (worth !== null && part.ducats / worth >= DUCAT_FAIR_RATIO) {
        ducatsBySlug.set(part.slug, part.ducats);
      }
    }
  }

  const rows: RelicDucatRow[] = [];
  for (const relic of board.relics) {
    for (const held of relic.refinements) {
      let perRun = 0;
      for (const reward of held.rewards) {
        perRun += (reward.chance / 100) * (ducatsBySlug.get(reward.slug) ?? 0);
      }
      if (perRun <= 0 || held.count <= 0) {
        continue;
      }
      rows.push({
        key: `${relic.slug}:${held.refinement}`,
        slug: relic.slug,
        name: relic.name,
        refinement: held.refinement,
        count: held.count,
        ducatsPerRun: Math.round(perRun * 10) / 10,
      });
    }
  }
  return rows.sort(
    (a, b) => b.ducatsPerRun - a.ducatsPerRun || b.count - a.count || a.name.localeCompare(b.name),
  );
}
