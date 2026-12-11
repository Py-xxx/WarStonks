/**
 * The gate and formatter "What to farm" shares with the page. The part derivation itself lives in
 * `lib/farmParts` (pure, tested); the relic-row types, refinement guidance and tone maps of the
 * old relic-ranking modes went with them (design pass 2026-12).
 *
 * Named `farmNowModel.ts`, not `farmNow.ts`: macOS is case-insensitive, so `farmNow.ts` and
 * `FarmNow.tsx` are the same file to TypeScript.
 */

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

export function formatPlat(value: number | null | undefined): string {
  if (value === null || value === undefined || Number.isNaN(value)) {
    return '—';
  }

  return `${Math.round(value)}p`;
}
