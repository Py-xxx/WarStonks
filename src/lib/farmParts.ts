import { computeDropOdds, REFINEMENT_KEYS, type RefinementKey } from './relicDropOdds.ts';
import type {
  ArbitrageScannerComponentEntry,
  ArbitrageScannerSetEntry,
  OwnedRelicEntry,
  RelicRoiDropEntry,
  RelicRoiEntry,
} from '../types';

/**
 * What to farm (design pass 2026-12, option A1): one card per part you are **missing** from a set
 * you have started, joined to the relics you hold that drop it. A search widens that to every part
 * a relic drops (`scope: 'all'`, over `farmSearchSets`), held or not, so a set you hold none of can
 * still be farmed; `dropsFrom` lists every relic that drops a part, for the cards you hold none of.
 *
 * It starts from what you need rather than from your relics: the old page ranked relics and made
 * you work out which part each one was for. Relic ranking by platinum moved to Scanners → Relic
 * ROI's "Owned only" switch.
 *
 * Pure, so the join (two id spaces), the refinement choice and the odds are testable without the
 * page. Chances arrive from the scanner as percentages and leave as percentages; the odds maths in
 * `relicDropOdds` works in 0..1.
 */

/** A set you have started, as the planner sees it. Structural, so `PlannerSetEntry` fits. */
export interface FarmPlannerSet {
  entry: { slug: string; name: string };
  ownedPartsCount: number;
  totalPartsNeeded: number;
  completionProfit: number | null;
  components: Array<{ component: ArbitrageScannerComponentEntry; missingQuantity: number }>;
}

export interface FarmPartRelic {
  relic: RelicRoiEntry;
  owned: OwnedRelicEntry;
  /** `Lith P8`. */
  label: string;
  /** Copies held, all refinements. */
  count: number;
  /** The refinement to run for this part: the best chance among those you hold. */
  refinement: RefinementKey;
  /** Per-run chance of this part at `refinement`, as a percentage. */
  chance: number;
}

/** A relic that drops the part, whether you hold it or not: what a 0-relic card lists. */
export interface FarmDropRelic {
  slug: string;
  /** `Lith P8`. */
  label: string;
  isUnvaulted: boolean;
  /** Per-run chance at Intact and at Radiant, as percentages. */
  chanceIntact: number | null;
  chanceRadiant: number | null;
  /** Copies held, all refinements; 0 when you hold none. */
  owned: number;
}

export interface FarmPart {
  component: ArbitrageScannerComponentEntry;
  /** The set this card speaks for: the closest to done of those missing the part. */
  set: { slug: string; name: string; held: number; total: number; profit: number | null };
  missingQuantity: number;
  /** Relics you hold that drop it, best chance first. Empty → the "No relics owned" section. */
  relics: FarmPartRelic[];
  /** Every relic that drops it, held or not: unvaulted first, then the best Radiant chance. */
  dropsFrom: FarmDropRelic[];
  /** Chance of at least one if you open every relic you hold that drops it (0..1). */
  atLeastOne: number | null;
  /** Runs at the best refinement to reach `ODDS_TARGET`. */
  runsForTarget: number | null;
  /** Ducats the part trades for at Baro; `null` when the catalog has none. */
  ducats: number | null;
  /** Expected platinum from one run of your best relic for it: chance × the part's sell price. */
  platPerRun: number | null;
  /** Expected ducats from the same run: chance × `ducats`. */
  ducatsPerRun: number | null;
}

export type FarmPartSort = 'closest' | 'odds' | 'profit' | 'plat' | 'ducats';
export const FARM_PART_SORTS: FarmPartSort[] = ['closest', 'odds', 'profit', 'plat', 'ducats'];

function dropKeys(item: { itemKey: string | null; slug: string | null }): string[] {
  return [
    item.itemKey !== null ? `item:${item.itemKey}` : null,
    item.slug ? `slug:${item.slug}` : null,
  ].filter((value): value is string => Boolean(value));
}

function chanceAt(drop: RelicRoiDropEntry, refinement: RefinementKey): number | null {
  const raw = drop.chanceProfile?.[refinement];
  return typeof raw === 'number' && Number.isFinite(raw) ? raw : null;
}

/** The refinement you hold that gives the best chance of `drop`; `null` if you hold none. */
function bestHeldRefinement(
  drop: RelicRoiDropEntry,
  owned: OwnedRelicEntry,
): { refinement: RefinementKey; chance: number } | null {
  let best: { refinement: RefinementKey; chance: number } | null = null;
  for (const refinement of REFINEMENT_KEYS) {
    if ((owned.counts[refinement] ?? 0) <= 0) continue;
    const chance = chanceAt(drop, refinement);
    if (chance !== null && (best === null || chance > best.chance)) {
      best = { refinement, chance };
    }
  }
  return best;
}

function setRatio(set: FarmPart['set']): number {
  return set.total > 0 ? set.held / set.total : 0;
}

/** Closer to done first, then the more profitable set. */
function closerSet(left: FarmPart['set'], right: FarmPart['set']): boolean {
  const delta = setRatio(left) - setRatio(right);
  if (delta !== 0) return delta > 0;
  return (left.profit ?? Number.NEGATIVE_INFINITY) > (right.profit ?? Number.NEGATIVE_INFINITY);
}

/** What one copy of the part sells for: the relic scan's exit price, else the scanner's. */
function partSellPrice(drop: RelicRoiDropEntry | undefined, component: ArbitrageScannerComponentEntry) {
  return (
    drop?.recommendedExitPrice ??
    drop?.currentStatsPrice ??
    component.currentStatsPrice ??
    component.recommendedEntryPrice ??
    null
  );
}

/**
 * A set you hold none of, in the planner's shape: held 0, every part missing, profit = the set's
 * exit price less buying every part (`null` on any pricing gap, as the planner does).
 */
export function unstartedFarmSet(entry: ArbitrageScannerSetEntry): FarmPlannerSet {
  let basket: number | null = 0;
  for (const component of entry.components) {
    const price = component.recommendedEntryPrice;
    if (price === null || basket === null) {
      basket = null;
      continue;
    }
    basket += component.quantityInSet * price;
  }
  return {
    entry: { slug: entry.slug, name: entry.name },
    ownedPartsCount: 0,
    totalPartsNeeded: entry.components.reduce((sum, component) => sum + component.quantityInSet, 0),
    completionProfit:
      basket !== null && entry.recommendedSetExitPrice !== null
        ? entry.recommendedSetExitPrice - basket
        : null,
    components: entry.components.map((component) => ({
      component,
      missingQuantity: component.quantityInSet,
    })),
  };
}

/**
 * What a search looks through: every set in the scan, the ones you started as the planner has
 * them (so held counts and profit match the default list), the rest as `unstartedFarmSet`.
 */
export function farmSearchSets(
  scanSets: ArbitrageScannerSetEntry[],
  startedSets: FarmPlannerSet[],
): FarmPlannerSet[] {
  const started = new Map(startedSets.map((set) => [set.entry.slug, set]));
  return scanSets.map((entry) => started.get(entry.slug) ?? unstartedFarmSet(entry));
}

/**
 * - `missing` (the default list): parts you are missing from the sets given.
 * - `all` (a search): every part of the sets given that a relic drops, held or not.
 */
export type FarmPartScope = 'missing' | 'all';

/** Unvaulted first (you can get them), then the best Radiant chance, then name. */
function compareDropRelics(left: FarmDropRelic, right: FarmDropRelic): number {
  return (
    Number(right.isUnvaulted) - Number(left.isUnvaulted) ||
    (right.chanceRadiant ?? -1) - (left.chanceRadiant ?? -1) ||
    left.label.localeCompare(right.label)
  );
}

export function buildFarmParts(
  plannerSets: FarmPlannerSet[],
  relics: RelicRoiEntry[],
  ownedRelics: OwnedRelicEntry[],
  /** Ducats per part slug, from the item catalog. */
  ducatsBySlug: ReadonlyMap<string, number> = new Map(),
  scope: FarmPartScope = 'missing',
): FarmPart[] {
  // 1. Missing parts, one per component slug, speaking for the closest set that lacks it.
  const parts = new Map<string, FarmPart>();
  for (const planner of plannerSets) {
    const set = {
      slug: planner.entry.slug,
      name: planner.entry.name,
      held: planner.ownedPartsCount,
      total: planner.totalPartsNeeded,
      profit: planner.completionProfit,
    };
    for (const state of planner.components) {
      if (scope === 'missing' && state.missingQuantity <= 0) continue;
      const existing = parts.get(state.component.slug);
      if (!existing) {
        parts.set(state.component.slug, {
          component: state.component,
          set,
          missingQuantity: Math.max(state.missingQuantity, 0),
          relics: [],
          dropsFrom: [],
          atLeastOne: null,
          runsForTarget: null,
          ducats: ducatsBySlug.get(state.component.slug) ?? null,
          platPerRun: null,
          ducatsPerRun: null,
        });
      } else {
        existing.missingQuantity += state.missingQuantity;
        if (closerSet(set, existing.set)) existing.set = set;
      }
    }
  }

  // Both id spaces point at the same part: dropping either loses matches.
  const partByDropKey = new Map<string, FarmPart>();
  for (const part of parts.values()) {
    for (const key of dropKeys(part.component)) partByDropKey.set(key, part);
  }

  // 2. Join every relic that drops each part; the ones you hold also become run lines.
  const ownedByKey = new Map(ownedRelics.map((relic) => [`${relic.tier}:${relic.code}`, relic]));
  for (const relic of relics) {
    const [tier, code] = relic.name.trim().split(/\s+/);
    const label = tier && code ? `${tier} ${code}` : relic.name;
    const found = tier && code ? ownedByKey.get(`${tier}:${code}`) : undefined;
    const owned = found && (found.counts.total ?? 0) > 0 ? found : undefined;
    for (const drop of relic.drops) {
      const part = dropKeys(drop)
        .map((key) => partByDropKey.get(key))
        .find((candidate) => candidate !== undefined);
      if (!part || part.dropsFrom.some((line) => line.slug === relic.slug)) continue;
      part.dropsFrom.push({
        slug: relic.slug,
        label,
        isUnvaulted: relic.isUnvaulted,
        chanceIntact: chanceAt(drop, 'intact'),
        chanceRadiant: chanceAt(drop, 'radiant'),
        owned: owned?.counts.total ?? 0,
      });
      if (!owned) continue;
      const best = bestHeldRefinement(drop, owned);
      if (!best) continue;
      part.relics.push({
        relic,
        owned,
        label,
        count: owned.counts.total,
        refinement: best.refinement,
        chance: best.chance,
      });
    }
  }

  // A search lists only what can be farmed: a part no relic drops is not one.
  if (scope === 'all') {
    for (const [slug, part] of parts) {
      if (part.dropsFrom.length === 0) parts.delete(slug);
    }
  }

  // 3. Odds over every relic you hold that drops it, at the refinements you hold them in.
  for (const part of parts.values()) {
    part.dropsFrom.sort(compareDropRelics);
    if (part.relics.length === 0) continue;
    part.relics.sort((left, right) => right.chance - left.chance || right.count - left.count);
    const summary = computeDropOdds(
      part.relics.map((line) => {
        const drop = line.relic.drops.find((candidate) =>
          dropKeys(candidate).some((key) => dropKeys(part.component).includes(key)),
        );
        const chances: Partial<Record<RefinementKey, number>> = {};
        for (const refinement of REFINEMENT_KEYS) {
          const chance = drop ? chanceAt(drop, refinement) : null;
          chances[refinement] = chance === null ? 0 : chance / 100;
        }
        return {
          label: line.label,
          chances,
          counts: {
            intact: line.owned.counts.intact ?? 0,
            exceptional: line.owned.counts.exceptional ?? 0,
            flawless: line.owned.counts.flawless ?? 0,
            radiant: line.owned.counts.radiant ?? 0,
          },
        };
      }),
    );
    part.atLeastOne = summary.totalRelics > 0 ? summary.atLeastOne : null;
    part.runsForTarget = summary.runsForTargetOdds;

    // Your best relic for it, at the refinement you hold: the run you would actually do.
    const best = part.relics[0];
    const bestDrop = best.relic.drops.find((candidate) =>
      dropKeys(candidate).some((key) => dropKeys(part.component).includes(key)),
    );
    const price = partSellPrice(bestDrop, part.component);
    const perRun = (value: number | null) =>
      value === null ? null : Math.round((best.chance / 100) * value * 10) / 10;
    part.platPerRun = perRun(price);
    part.ducatsPerRun = perRun(part.ducats);
  }

  return [...parts.values()];
}

const nullsLast = (value: number | null) => value ?? Number.NEGATIVE_INFINITY;

/** Descending by the chosen key; ties fall back to closest, then name, so the order is stable. */
export function sortFarmParts(parts: FarmPart[], sort: FarmPartSort): FarmPart[] {
  const closest = (left: FarmPart, right: FarmPart) =>
    setRatio(right.set) - setRatio(left.set) ||
    nullsLast(right.set.profit) - nullsLast(left.set.profit);
  const compare = (left: FarmPart, right: FarmPart): number => {
    let primary = 0;
    if (sort === 'odds') primary = nullsLast(right.atLeastOne) - nullsLast(left.atLeastOne);
    if (sort === 'profit') primary = nullsLast(right.set.profit) - nullsLast(left.set.profit);
    if (sort === 'plat') primary = nullsLast(right.platPerRun) - nullsLast(left.platPerRun);
    if (sort === 'ducats') primary = nullsLast(right.ducatsPerRun) - nullsLast(left.ducatsPerRun);
    // `-Infinity - -Infinity` is NaN: treat two unknowns as a tie.
    if (Number.isNaN(primary)) primary = 0;
    const fallback = closest(left, right);
    return (
      primary ||
      (Number.isNaN(fallback) ? 0 : fallback) ||
      left.component.name.localeCompare(right.component.name)
    );
  };
  return [...parts].sort(compare);
}
