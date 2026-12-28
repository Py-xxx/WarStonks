import { useEffect, useState } from 'react';

import { getArcanePacks } from '../../lib/tauriClient';
import { useAppStore } from '../../stores/useAppStore';
import type { ArcanePackBoard } from '../../types';

/** The last board read, so returning to a tab shows it while it is read again. */
let lastLoadedBoard: ArcanePackBoard | null = null;

/** Every arcane's full-rank prices and Vosfor, and the packs. A local read, no request. */
export function useArcanePackBoard(): {
  board: ArcanePackBoard | null;
  /** The latest read failed; a board read before it is still given. */
  failed: boolean;
  retry: () => void;
} {
  const catalogEpoch = useAppStore((s) => s.catalogEpoch);
  const [board, setBoard] = useState(lastLoadedBoard);
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let cancelled = false;
    getArcanePacks()
      .then((next) => {
        lastLoadedBoard = next;
        if (!cancelled) {
          setBoard(next);
          setFailed(false);
        }
      })
      .catch((error) => {
        console.error('[scanners] arcane packs failed to load', error);
        if (!cancelled) {
          setFailed(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [catalogEpoch, attempt]);

  return {
    board,
    failed,
    retry: () => {
      setFailed(false);
      setAttempt((value) => value + 1);
    },
  };
}
