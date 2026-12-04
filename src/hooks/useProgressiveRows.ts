import { useCallback, useState } from 'react';

const STEP = 100;

function scrollParent(node: HTMLElement): HTMLElement | null {
  for (let parent = node.parentElement; parent; parent = parent.parentElement) {
    if (/auto|scroll/.test(getComputedStyle(parent).overflowY)) {
      return parent;
    }
  }
  return null;
}

/**
 * Renders a long list in slices: the first screenful straight away, the rest as the user nears
 * the end. Building six hundred rows in one go is what made switching to an inventory tab hang.
 *
 * Only rendering is sliced. Search, sort and totals must keep working on the whole list.
 *
 * `resetKey` is whatever makes it a different list (tab, sort, search): a new key starts again
 * from the first slice. Put `sentinelRef` on an element right after the last row.
 */
export function useProgressiveRows<T>(rows: T[], resetKey: string, first = 60) {
  const [grown, setGrown] = useState({ key: resetKey, count: first });
  const count = grown.key === resetKey ? grown.count : first;
  const hasMore = count < rows.length;

  // Re-created whenever the count moves, so a sentinel that is still in view fires again.
  const sentinelRef = useCallback(
    (node: HTMLElement | null) => {
      if (!node) {
        return undefined;
      }
      const observer = new IntersectionObserver(
        (entries) => {
          if (entries.some((entry) => entry.isIntersecting)) {
            observer.disconnect();
            setGrown({ key: resetKey, count: count + STEP });
          }
        },
        // The margin only works against the box that actually scrolls: it loads the next slice
        // before the user reaches the end of this one.
        { root: scrollParent(node), rootMargin: '800px 0px' },
      );
      observer.observe(node);
      return () => observer.disconnect();
    },
    [resetKey, count],
  );

  return { visible: hasMore ? rows.slice(0, count) : rows, hasMore, sentinelRef };
}
