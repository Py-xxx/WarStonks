import { useEffect } from 'react';
import { listenToBackgroundCatalogRefresh } from '../lib/tauriClient';
import { useAppStore } from '../stores/useAppStore';

/**
 * Tells the app when a background rebuild has installed a new item catalog. Without it, every
 * item list loaded at launch (the top-bar search above all) kept the old catalog for the whole
 * session, so a game update's new items only showed up after a second restart.
 *
 * Separate from `BackgroundCatalogRefreshIndicator`, which only draws the progress chip.
 */
export function useCatalogRefreshListener(): void {
  useEffect(() => {
    let dispose: (() => void) | undefined;
    let cancelled = false;
    void listenToBackgroundCatalogRefresh({
      onProgress: () => undefined,
      onComplete: () => useAppStore.getState().noteCatalogRefreshed(),
      onFailed: () => undefined,
    }).then((unlisten) => {
      if (cancelled) {
        unlisten();
      } else {
        dispose = unlisten;
      }
    });
    return () => {
      cancelled = true;
      dispose?.();
    };
  }, []);
}
