import type {
  ArbitrageScannerComponentEntry,
  ArbitrageScannerSetEntry,
  OwnedRelicEntry,
  RelicRoiEntry,
} from '../types';

/**
 * The rules the card surfaces share (design pass 2026-12): Scanners → Arbitrage, the set dialog,
 * the Set planner's board and What to farm. One home each, so a card and the dialog it opens can
 * never disagree about what you hold, what "missing" means or where a set ranks.
 */

/* ----------------------------------------------------------------- holdings */

export interface SetPartState {
  component: ArbitrageScannerComponentEntry;
  /** Copies you hold that count towards this set: `min(owned, quantityInSet)`. */
  held: number;
  /** The shortfall: what is still to buy. */
  missing: number;
}

export function setParts(
  components: ArbitrageScannerComponentEntry[],
  ownedQuantity: (slug: string) => number,
): SetPartState[] {
  return components.map((component) => {
    const needed = Math.max(1, component.quantityInSet ?? 1);
    const held = Math.min(Math.max(0, ownedQuantity(component.slug)), needed);
    return { component, held, missing: needed - held };
  });
}

export interface SetHoldings {
  /** Individual parts held, quantity-weighted (a 2× part counts twice). */
  held: number;
  total: number;
  /** Share of the set's part value held, by recommended entry price (0..1). */
  valueRatio: number;
}

/** Same arithmetic as the planner's `partCountRatio` / `ownedValueRatio`. */
export function setHoldings(parts: SetPartState[]): SetHoldings {
  let held = 0;
  let total = 0;
  let heldValue = 0;
  let totalValue = 0;
  for (const part of parts) {
    const needed = part.held + part.missing;
    const unit = part.component.recommendedEntryPrice ?? 0;
    held += part.held;
    total += needed;
    heldValue += part.held * unit;
    totalValue += needed * unit;
  }
  return { held, total, valueRatio: totalValue > 0 ? heldValue / totalValue : 0 };
}

/* ------------------------------------------------------------ Arbitrage sort */

export type ArbitrageSortKey = 'score' | 'margin' | 'roi' | 'liquidity';
export const ARBITRAGE_SORT_KEYS: ArbitrageSortKey[] = ['score', 'margin', 'roi', 'liquidity'];

export function arbitrageSortValue(
  entry: ArbitrageScannerSetEntry,
  key: ArbitrageSortKey,
): number | null {
  switch (key) {
    case 'margin':
      return entry.grossMargin;
    case 'roi':
      return entry.roiPct;
    case 'liquidity':
      return entry.liquidityScore;
    default:
      return entry.arbitrageScore;
  }
}

/** Best first; an unknown figure ranks last rather than as zero. Ties keep the scan's order. */
export function sortArbitrage(
  entries: ArbitrageScannerSetEntry[],
  key: ArbitrageSortKey,
): ArbitrageScannerSetEntry[] {
  return entries
    .map((entry, index) => ({ entry, index, value: arbitrageSortValue(entry, key) }))
    .sort((left, right) => {
      if (left.value === null && right.value === null) return left.index - right.index;
      if (left.value === null) return 1;
      if (right.value === null) return -1;
      return right.value - left.value || left.index - right.index;
    })
    .map((row) => row.entry);
}

/* -------------------------------------------------------------- Relic sort */

export type RelicSortKey = 'score' | 'runValue' | 'liquidity';
export const RELIC_SORT_KEYS: RelicSortKey[] = ['score', 'runValue', 'liquidity'];

export function relicSummaryAt(entry: RelicRoiEntry, refinement: string) {
  return (
    entry.refinements.find((summary) => summary.refinementKey === refinement) ??
    entry.refinements[0] ??
    null
  );
}

export function relicSortValue(
  entry: RelicRoiEntry,
  refinement: string,
  key: RelicSortKey,
): number | null {
  const summary = relicSummaryAt(entry, refinement);
  if (!summary) return null;
  switch (key) {
    case 'runValue':
      return summary.runValue;
    case 'liquidity':
      return summary.liquidityScore;
    default:
      return summary.relicRoiScore;
  }
}

export function sortRelics(
  entries: RelicRoiEntry[],
  refinement: string,
  key: RelicSortKey,
): RelicRoiEntry[] {
  return entries
    .map((entry, index) => ({ entry, index, value: relicSortValue(entry, refinement, key) }))
    .sort((left, right) => {
      if (left.value === null && right.value === null) return left.index - right.index;
      if (left.value === null) return 1;
      if (right.value === null) return -1;
      return right.value - left.value || left.index - right.index;
    })
    .map((row) => row.entry);
}

/* ------------------------------------------------------- owned relic lookup */

/** `"Meso O2"` → `Meso:O2`, the key owned relics are indexed by. */
export function relicKey(name: string): string | null {
  const tokens = name.trim().split(/\s+/);
  return tokens[0] && tokens[1] ? `${tokens[0]}:${tokens[1]}` : null;
}

export function ownedRelicsByKey(ownedRelics: OwnedRelicEntry[]): Map<string, OwnedRelicEntry> {
  return new Map(ownedRelics.map((relic) => [`${relic.tier}:${relic.code}`, relic]));
}

export type OwnedRelicHint = {
  key: string;
  label: string;
  fullName: string;
  totalCount: number;
};

/**
 * Owned relics that drop each part, keyed by **both** `item:<itemKey>` and `slug:<slug>` — two id
 * spaces, and dropping either loses matches. Most-held first.
 *
 * Moved out of the Opportunities page when the set dialog (opened from Scanners too) needed the
 * same "Farm · N relics owned" chip the planner shows.
 */
export function ownedRelicHintsByDrop(ownedRelics: OwnedRelicEntry[]): Map<string, OwnedRelicHint[]> {
  const byDropKey = new Map<string, OwnedRelicHint[]>();

  for (const relic of ownedRelics) {
    if ((relic.counts?.total ?? 0) <= 0) {
      continue;
    }
    const hint: OwnedRelicHint = {
      key: `${relic.tier}:${relic.code}`,
      label: `${relic.tier} ${relic.code}`,
      fullName: relic.name,
      totalCount: relic.counts.total,
    };
    for (const drop of relic.drops) {
      const keys = [
        drop.itemKey !== null ? `item:${drop.itemKey}` : null,
        drop.slug ? `slug:${drop.slug}` : null,
      ].filter((value): value is string => Boolean(value));
      for (const key of keys) {
        const existing = byDropKey.get(key) ?? [];
        if (!existing.some((entry) => entry.key === hint.key)) {
          existing.push(hint);
          byDropKey.set(key, existing);
        }
      }
    }
  }

  for (const hints of byDropKey.values()) {
    hints.sort((left, right) =>
      right.totalCount !== left.totalCount
        ? right.totalCount - left.totalCount
        : left.label.localeCompare(right.label),
    );
  }
  return byDropKey;
}

export function relicHintsFor(
  hints: Map<string, OwnedRelicHint[]>,
  component: { itemKey: string | null; slug: string },
): OwnedRelicHint[] {
  return (
    (component.itemKey !== null ? hints.get(`item:${component.itemKey}`) : undefined) ??
    hints.get(`slug:${component.slug}`) ??
    []
  );
}

/* ------------------------------------------------------------ planner board */

export type PlannerColumnId = 'complete' | 'high' | 'mid' | 'low';
export const PLANNER_COLUMN_IDS: PlannerColumnId[] = ['complete', 'high', 'mid', 'low'];

/**
 * Which completion column a set sits in, by **part count**: Complete · 75–99% · 50–74% · under 50%.
 * Disjoint by construction — a set is complete only when every part is held, so 99.9% is "high".
 */
export function plannerColumnOf(held: number, total: number): PlannerColumnId {
  if (total > 0 && held >= total) return 'complete';
  const ratio = total > 0 ? held / total : 0;
  if (ratio >= 0.75) return 'high';
  if (ratio >= 0.5) return 'mid';
  return 'low';
}

/** Profit descending; an unknown profit (a pricing gap) goes last, not as zero. */
export function compareByProfit(
  left: { completionProfit: number | null },
  right: { completionProfit: number | null },
): number {
  if (left.completionProfit === null && right.completionProfit === null) return 0;
  if (left.completionProfit === null) return 1;
  if (right.completionProfit === null) return -1;
  return right.completionProfit - left.completionProfit;
}

export function buildPlannerColumns<
  T extends { ownedPartsCount: number; totalPartsNeeded: number; completionProfit: number | null },
>(entries: T[]): Record<PlannerColumnId, T[]> {
  const columns: Record<PlannerColumnId, T[]> = { complete: [], high: [], mid: [], low: [] };
  for (const entry of entries) {
    columns[plannerColumnOf(entry.ownedPartsCount, entry.totalPartsNeeded)].push(entry);
  }
  for (const id of PLANNER_COLUMN_IDS) {
    // `Array.prototype.sort` is stable, so equal profits keep the planner's own order.
    columns[id].sort(compareByProfit);
  }
  return columns;
}
