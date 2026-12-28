import type { AlecaframeItem, PackArcane } from '../types';
import { planPurchase, worthSelling } from './vosforPacks.ts';

/**
 * Scanners › Arcanes, "Your arcanes": which of the arcanes you hold to dissolve and which to sell.
 *
 * The same rule as Vosfor packs, so the two pages never disagree: an arcane is worth selling when
 * full rank brings well over what its Vosfor would cost to buy. Unranked copies are never priced on
 * their own, because hardly anyone sells them that way (user, 2026-12-28).
 */

export interface OwnedArcane {
  key: string;
  arcane: PackArcane;
  rank: number;
  count: number;
  dissolve: boolean;
  /** Vosfor for the whole stack. */
  vosfor: number;
  /** Vosfor for each platinum a sale would bring; null when none sold in 30 days. */
  vosforPerPlat: number | null;
  /** How many the stack makes at full rank, and the copies left after that. */
  full: number;
  spare: number;
  /** Copies still needed for one at full rank; 0 when there is one. */
  missing: number;
}

/** Unranked copies inside one arcane at this rank. */
function copiesAtRank(rank: number): number {
  return ((rank + 1) * (rank + 2)) / 2;
}

/**
 * One row per arcane and rank. What to dissolve comes first, most Vosfor per platinum on top; then
 * what to sell, dearest first with the ones already at full rank ahead. An arcane without a price
 * is never one to dissolve, since that cannot be undone.
 */
export function ownedArcanes(
  items: Pick<AlecaframeItem, 'category' | 'itemKey' | 'rank' | 'count'>[],
  arcanes: PackArcane[],
): OwnedArcane[] {
  const byKey = new Map(arcanes.map((arcane) => [arcane.itemKey, arcane]));
  // What Vosfor costs is what Vosfor packs pays for its default 100 packs.
  const platPerVosfor = planPurchase(arcanes, 100, false)?.platPerVosfor ?? 0;
  return items
    .flatMap((item): OwnedArcane[] => {
      const arcane = item.category === 'arcane' ? byKey.get(item.itemKey) : undefined;
      if (!arcane || item.count <= 0) return [];
      const rank = item.rank ?? 0;
      const each = copiesAtRank(rank);
      // Only unranked copies combine: two at rank 3 do not make one at rank 5.
      const full =
        rank >= arcane.maxRank ? item.count : rank === 0 ? Math.floor(item.count / arcane.copies) : 0;
      return [
        {
          key: `${arcane.itemKey}:${rank}`,
          arcane,
          rank,
          count: item.count,
          dissolve: arcane.sell !== null && !worthSelling(arcane, platPerVosfor),
          vosfor: item.count * each * arcane.vosfor,
          vosforPerPlat: arcane.sell ? (arcane.vosfor * arcane.copies) / arcane.sell : null,
          full,
          spare: rank === 0 ? item.count - full * arcane.copies : 0,
          missing: full > 0 ? 0 : arcane.copies - (rank === 0 ? item.count : each),
        },
      ];
    })
    .sort(
      (a, b) =>
        Number(b.dissolve) - Number(a.dissolve) ||
        (a.dissolve
          ? (b.vosforPerPlat ?? 0) - (a.vosforPerPlat ?? 0) || b.vosfor - a.vosfor
          : Number(b.full > 0) - Number(a.full > 0) || (b.arcane.sell ?? 0) - (a.arcane.sell ?? 0)) ||
        a.arcane.name.localeCompare(b.arcane.name) ||
        b.rank - a.rank,
    );
}
