/**
 * The gate and formatter "What to farm" shares with the page. The part derivation itself lives in
 * `lib/farmParts` (pure, tested); the relic-row types, refinement guidance and tone maps of the
 * old relic-ranking modes went with them (design pass 2026-12).
 *
 * Named `farmNowModel.ts`, not `farmNow.ts`: macOS is case-insensitive, so `farmNow.ts` and
 * `FarmNow.tsx` are the same file to TypeScript.
 */

import type { FarmPartRelic, FarmPartSort } from '../../lib/farmParts.ts';

/**
 * The card's relic lines in the order the sort reads them. Under Plat profit / Most ducats the
 * card's figure is the best relic's whole-run value, so that relic goes first and the figure
 * names the line under it; otherwise the best chance of the part comes first (`buildFarmParts`).
 */
export function orderRelicLines(lines: FarmPartRelic[], sort: FarmPartSort): FarmPartRelic[] {
  if (sort !== 'plat' && sort !== 'ducats') return lines;
  const value = (line: FarmPartRelic) =>
    (sort === 'plat' ? line.platPerRun : line.ducatsPerRun) ?? Number.NEGATIVE_INFINITY;
  return [...lines].sort((left, right) => {
    const delta = value(right) - value(left);
    return (Number.isNaN(delta) ? 0 : delta) || right.chance - left.chance;
  });
}

/**
 * Everything that can stand between the user and the part cards, resolved to one value. The
 * states route to different places ("no scan" → Scanners, "no relics" → Owned relics, "no
 * inventory" → Inventory), so none of them collapse into a generic "nothing here".
 */
export type FarmNowGate =
  | { kind: 'loading' }
  | { kind: 'noScan' }
  | { kind: 'relicsLoading' }
  | { kind: 'relicsError'; message: string }
  | { kind: 'needsRelicLoad' }
  | { kind: 'noOwnedRelics' }
  | { kind: 'noInventory' }
  | { kind: 'ready' };

/**
 * The gates a search goes past (user, 2026-12-12): no owned relics, no owned parts, and relic
 * counts that never loaded or failed only stop the default list, which is built from them. A
 * search lists any farmable part, so it still has something true to show. Loading and "no scan"
 * still block: the drop tables and prices come from the relic scan.
 */
const SEARCHABLE_GATES = new Set<FarmNowGate['kind']>([
  'noOwnedRelics',
  'noInventory',
  'needsRelicLoad',
  'relicsError',
]);

export function effectiveFarmGate(gate: FarmNowGate, searching: boolean): FarmNowGate {
  return searching && SEARCHABLE_GATES.has(gate.kind) ? { kind: 'ready' } : gate;
}

/**
 * Whether "you hold none of these relics" is a fact. When the relic counts never loaded or
 * failed, 0 means "not told", and the section must not say "No relics owned".
 */
export function relicCountsKnown(gate: FarmNowGate): boolean {
  return gate.kind !== 'needsRelicLoad' && gate.kind !== 'relicsError';
}

export function formatPlat(value: number | null | undefined): string {
  if (value === null || value === undefined || Number.isNaN(value)) {
    return '—';
  }

  return `${Math.round(value)}p`;
}
