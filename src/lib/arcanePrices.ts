import type { ArcanePrice } from '../types';

export type ArcaneSortKey = 'name' | 'price' | 'soldWeek' | 'vosfor' | 'vosforPerPlat';

export interface ArcaneSort {
  key: ArcaneSortKey;
  descending: boolean;
}

export const DEFAULT_ARCANE_SORT: ArcaneSort = { key: 'price', descending: false };

/** What one platinum buys in Vosfor; null when the price or the Vosfor is unknown. */
export function vosforPerPlat(arcane: ArcanePrice): number | null {
  return arcane.vosfor && arcane.price ? arcane.vosfor / arcane.price : null;
}

/** The sort after a click: the same column turns around, a new one starts at its useful end. */
export function nextArcaneSort(current: ArcaneSort, key: ArcaneSortKey): ArcaneSort {
  return key === current.key
    ? { key, descending: !current.descending }
    : { key, descending: key !== 'name' && key !== 'price' };
}

/** Unknown figures stay last either way; ties keep the order given, which is cheapest first. */
export function sortArcanes(
  arcanes: ArcanePrice[],
  { key, descending }: ArcaneSort,
  nameOf: (arcane: ArcanePrice) => string,
): ArcanePrice[] {
  const direction = descending ? -1 : 1;
  if (key === 'name') {
    return [...arcanes].sort((a, b) => direction * nameOf(a).localeCompare(nameOf(b)));
  }
  const figure = (arcane: ArcanePrice) =>
    key === 'vosforPerPlat' ? vosforPerPlat(arcane) : arcane[key];
  return [...arcanes].sort((a, b) => {
    const left = figure(a);
    const right = figure(b);
    if (left === null || right === null) {
      return Number(left === null) - Number(right === null);
    }
    return direction * (left - right);
  });
}
