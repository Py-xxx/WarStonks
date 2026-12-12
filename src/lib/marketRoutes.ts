/**
 * Market › Overview's "other ways in" (redesign 2026-12): Set vs parts and Farm it instead.
 *
 * Pure, so both can be tested without the page. Nothing here fetches: the set's parts and their
 * prices come with the analysis (`supplyContext`), owned counts from the planner inventory, and
 * the relic drop tables from the last relic scan, the same inputs What to farm uses.
 */
import { buildFarmParts, type FarmPart, type FarmPlannerSet } from './farmParts.ts';
import type {
  ArbitrageScannerComponentEntry,
  ArbitrageScannerSetEntry,
  ItemSupplyContext,
  OwnedRelicEntry,
  RelicRoiEntry,
} from '../types';

export interface SetPartLine {
  slug: string;
  name: string;
  imagePath: string | null;
  quantityInSet: number;
  /** Copies you hold; `null` when the inventory is not known. */
  owned: number | null;
  /** Copies still needed for one set; `null` when the inventory is not known. */
  missing: number | null;
  /** The cheapest listing now. */
  cheapest: number | null;
  /** The buy price the analysis recommends: what Watch targets. */
  buyAt: number | null;
}

export interface SetVsParts {
  parts: SetPartLine[];
  /** Every part at its cheapest listing; `null` if any part has no price. */
  partsTotal: number | null;
  /** The parts you are missing at their cheapest listings; `null` if unknown. */
  toFinish: number | null;
  /** Parts still needed; `null` when the inventory is not known. */
  missingCount: number | null;
  setPrice: number | null;
}

/** A set item's parts against its own price. `null` for anything that is not a set. */
export function buildSetVsParts(
  supply: ItemSupplyContext | null | undefined,
  ownedBySlug: ReadonlyMap<string, number> | null,
  setPrice: number | null,
): SetVsParts | null {
  if (!supply || supply.mode !== 'set-components' || supply.components.length === 0) return null;

  const parts: SetPartLine[] = supply.components.map((component) => {
    const owned = ownedBySlug ? (ownedBySlug.get(component.slug) ?? 0) : null;
    return {
      slug: component.slug,
      name: component.name,
      imagePath: component.imagePath,
      quantityInSet: component.quantityInSet,
      owned,
      missing: owned === null ? null : Math.max(component.quantityInSet - owned, 0),
      cheapest: component.currentLowestPrice,
      buyAt: component.recommendedEntryPrice,
    };
  });

  const sum = (lines: SetPartLine[], count: (line: SetPartLine) => number): number | null => {
    let total = 0;
    for (const line of lines) {
      const quantity = count(line);
      if (quantity <= 0) continue;
      if (line.cheapest === null) return null;
      total += quantity * line.cheapest;
    }
    return total;
  };

  const inventoryKnown = ownedBySlug !== null;
  return {
    parts,
    partsTotal: sum(parts, (line) => line.quantityInSet),
    toFinish: inventoryKnown ? sum(parts, (line) => line.missing ?? 0) : null,
    missingCount: inventoryKnown ? parts.reduce((total, line) => total + (line.missing ?? 0), 0) : null,
    setPrice,
  };
}

/** A component shell for an item no scanned set contains (Forma Blueprint): only the join keys
 *  and the name matter to `buildFarmParts`. */
function standaloneComponent(slug: string, name: string, imagePath: string | null): ArbitrageScannerComponentEntry {
  return {
    itemKey: null,
    slug,
    name,
    imagePath,
    quantityInSet: 1,
    recommendedEntryLow: null,
    recommendedEntryHigh: null,
    recommendedEntryPrice: null,
    currentStatsPrice: null,
    entryAtOrBelowPrice: false,
    liquidityScore: 0,
    confidenceSummary: { level: 'low', label: '', reasons: [], isDegraded: false },
  };
}

export interface FarmRouteInput {
  slug: string;
  name: string;
  imagePath: string | null;
  scanSets: ArbitrageScannerSetEntry[];
  relics: RelicRoiEntry[];
  ownedRelics: OwnedRelicEntry[];
  /** Owned copies per part slug; `null` when the inventory is not known (every part counts). */
  ownedBySlug: ReadonlyMap<string, number> | null;
}

export interface FarmRoute {
  /** `set`: the parts of this set you are missing. `part`: this one item. */
  kind: 'set' | 'part';
  /** Parts some relic drops: the ones you can farm now first (fewest runs), then the rest. */
  parts: FarmPart[];
}

/**
 * The relics behind this item. For a set, its missing parts; for anything else, the item itself.
 * `null` when no relic drops it, or the set is already complete.
 */
export function buildFarmRoute(input: FarmRouteInput): FarmRoute | null {
  const ownedOf = (slug: string) => input.ownedBySlug?.get(slug) ?? 0;
  const asSet = input.scanSets.find((entry) => entry.slug === input.slug);

  let planner: FarmPlannerSet;
  let kind: FarmRoute['kind'];
  if (asSet) {
    kind = 'set';
    const components = asSet.components.map((component) => ({
      component,
      missingQuantity: Math.max(component.quantityInSet - ownedOf(component.slug), 0),
    }));
    planner = {
      entry: { slug: asSet.slug, name: asSet.name },
      ownedPartsCount: components.reduce(
        (total, state) => total + state.component.quantityInSet - state.missingQuantity,
        0,
      ),
      totalPartsNeeded: asSet.components.reduce((total, component) => total + component.quantityInSet, 0),
      completionProfit: null,
      components,
    };
  } else {
    kind = 'part';
    const parent = input.scanSets.find((entry) =>
      entry.components.some((component) => component.slug === input.slug),
    );
    const component =
      parent?.components.find((entry) => entry.slug === input.slug) ??
      standaloneComponent(input.slug, input.name, input.imagePath);
    planner = {
      entry: { slug: parent?.slug ?? input.slug, name: parent?.name ?? input.name },
      ownedPartsCount: 0,
      totalPartsNeeded: 1,
      completionProfit: null,
      components: [{ component, missingQuantity: 1 }],
    };
  }

  const parts = buildFarmParts([planner], input.relics, input.ownedRelics, new Map(), kind === 'set' ? 'missing' : 'all')
    .filter((part) => part.dropsFrom.length > 0)
    .sort(
      (left, right) =>
        Number(right.relics.length > 0) - Number(left.relics.length > 0) ||
        (left.runsForTarget ?? Number.POSITIVE_INFINITY) - (right.runsForTarget ?? Number.POSITIVE_INFINITY) ||
        left.component.name.localeCompare(right.component.name),
    );

  return parts.length > 0 ? { kind, parts } : null;
}

/**
 * A part's name without its set's: "Neuroptics Blueprint" under "Wisp Prime Set". Rows inside a
 * set's own panel repeat the set name otherwise, and it is what truncated first. A name that does
 * not start with the set's is returned whole.
 */
export function shortPartName(partName: string, setName: string): string {
  const base = setName.replace(/\s+set$/i, '').trim();
  if (!base) return partName;
  const prefix = `${base} `;
  return partName.toLowerCase().startsWith(prefix.toLowerCase()) && partName.length > prefix.length
    ? partName.slice(prefix.length)
    : partName;
}
