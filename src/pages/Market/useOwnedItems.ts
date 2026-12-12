import { useEffect, useState } from 'react';
import { getSetCompletionOwnedItems } from '../../lib/tauriClient';
import { useAppStore } from '../../stores/useAppStore';

/**
 * Owned copies per item slug, from the planner inventory (local, no request). `null` until it has
 * loaded, or when it could not be read: callers show "unknown", never 0. Re-read when the
 * inventory changes (`inventoryEpoch`).
 */
export function useOwnedItems(): ReadonlyMap<string, number> | null {
  const inventoryEpoch = useAppStore((s) => s.inventoryEpoch);
  const [owned, setOwned] = useState<ReadonlyMap<string, number> | null>(null);

  useEffect(() => {
    let alive = true;
    getSetCompletionOwnedItems()
      .then((items) => {
        if (alive) setOwned(new Map(items.map((item) => [item.slug, item.quantity])));
      })
      .catch(() => {
        if (alive) setOwned(null);
      });
    return () => {
      alive = false;
    };
  }, [inventoryEpoch]);

  return owned;
}
