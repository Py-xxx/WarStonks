import { useEffect, useState, type RefObject } from 'react';

/**
 * The element's content width, kept current with a ResizeObserver. Market › Charts draws its SVG
 * in real pixels at this width (dots stay round and text stays crisp, which a stretched viewBox
 * cannot do). Rounded, so sub-pixel jitter does not re-render the chart.
 */
export function useElementWidth(ref: RefObject<HTMLElement | null>): number {
  const [width, setWidth] = useState(0);
  useEffect(() => {
    const element = ref.current;
    if (!element) return undefined;
    setWidth(Math.round(element.clientWidth));
    const observer = new ResizeObserver((entries) => {
      const next = Math.round(entries[0]?.contentRect.width ?? 0);
      setWidth((current) => (current === next ? current : next));
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [ref]);
  return width;
}
