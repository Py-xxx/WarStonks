import { computeDropOdds, REFINEMENT_KEYS, type RefinementKey } from './relicDropOdds.ts';
import type {
  ArbitrageScannerComponentEntry,
  OwnedRelicEntry,
  RelicRoiDropEntry,
  RelicRoiEntry,
} from '../types';

/**
 * What to farm (design pass 2026-12, option A1): one card per part you are **missing** from a set
 * you have started, joined to the relics you hold that drop it.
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

export interface FarmPart {
  component: ArbitrageScannerComponentEntry;
  /** The set this card speaks for: the closest to done of those missing the part. */
  set: { slug: string; name: string; held: number; total: number; profit: number | null };
  missingQuantity: number;
  /** Relics you hold that drop it, best chance first. Empty → the "No relics owned" section. */
  relics: FarmPartRelic[];
  /** Chance of at least one if you open every relic you hold that drops it (0..1). */
  atLeastOne: number | null;
  /** Runs at the best refinement to reach `ODDS_TARGET`. */
  runsForTarget: number | null;
}

export type FarmPartSort = 'closest' | 'odds' | 'profit';
export const FARM_PART_SORTS: FarmPartSort[] = ['closest', 'odds', 'profit'];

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

export function buildFarmParts(
  plannerSets: FarmPlannerSet[],
  relics: RelicRoiEntry[],
  ownedRelics: OwnedRelicEntry[],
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
      if (state.missingQuantity <= 0) continue;
      const existing = parts.get(state.component.slug);
      if (!existing) {
        parts.set(state.component.slug, {
          component: state.component,
          set,
          missingQuantity: state.missingQuantity,
          relics: [],
          atLeastOne: null,
          runsForTarget: null,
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

  // 2. Join the relics you hold that drop each part.
  const ownedByKey = new Map(ownedRelics.map((relic) => [`${relic.tier}:${relic.code}`, relic]));
  for (const relic of relics) {
    const [tier, code] = relic.name.trim().split(/\s+/);
    const owned = tier && code ? ownedByKey.get(`${tier}:${code}`) : undefined;
    if (!owned || (owned.counts.total ?? 0) <= 0) continue;
    for (const drop of relic.drops) {
      const part = dropKeys(drop)
        .map((key) => partByDropKey.get(key))
        .find((candidate) => candidate !== undefined);
      if (!part || part.relics.some((line) => line.relic.slug === relic.slug)) continue;
      const best = bestHeldRefinement(drop, owned);
      if (!best) continue;
      part.relics.push({
        relic,
        owned,
        label: `${tier} ${code}`,
        count: owned.counts.total,
        refinement: best.refinement,
        chance: best.chance,
      });
    }
  }

  // 3. Odds over every relic you hold that drops it, at the refinements you hold them in.
  for (const part of parts.values()) {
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
