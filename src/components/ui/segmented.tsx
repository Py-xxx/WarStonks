/**
 * SegmentedControl — pick ONE value from a few (a sort, a mode). New in the 2026-12 restyle
 * (`.claude/design/restyle-direction.md` §3).
 *
 * Built on Base UI's `ToggleGroup` (single value), not on `Tabs`: a sort does not switch panels,
 * and a control that isn't one must not announce itself as `role="tablist"`. It shares its look
 * with `Tabs variant="solid"` through the `SEGMENTED_*` classes in `tabs.tsx`, so the two can never
 * drift apart.
 *
 * Before reaching for it, check `ELEMENTS.md` §4's **filter chip row**: chips FILTER a list (and
 * show counts), segments PICK one mode. A segmented control with more than ~4 options, or options
 * that hide when empty, is a chip row.
 *
 * Changes from Base UI's behaviour: pressing the active segment does nothing. A toggle group lets
 * you un-press every item (`value` becomes `[]`); a segmented control always has a value.
 */
import { Toggle } from '@base-ui/react/toggle';
import { ToggleGroup } from '@base-ui/react/toggle-group';

import { cn } from '@/lib/utils';

import { SEGMENTED_ITEM_CLASS, SEGMENTED_TRACK_CLASS } from './tabs';

type SegmentedOption<V extends string> = {
  value: V;
  label: React.ReactNode;
  /** Tabler glyph name, e.g. `ti-sort-descending`. */
  icon?: string;
  disabled?: boolean;
};

function SegmentedControl<V extends string>({
  value,
  onValueChange,
  options,
  className,
  itemClassName,
  'aria-label': ariaLabel,
  disabled,
}: {
  value: V;
  onValueChange: (value: V) => void;
  options: readonly SegmentedOption<V>[];
  className?: string;
  itemClassName?: string;
  'aria-label': string;
  disabled?: boolean;
}) {
  return (
    <ToggleGroup<V>
      data-slot="segmented"
      value={[value]}
      onValueChange={(next) => {
        const picked = next[0];
        if (picked !== undefined && picked !== value) onValueChange(picked);
      }}
      aria-label={ariaLabel}
      disabled={disabled}
      className={cn('inline-flex w-fit items-center', SEGMENTED_TRACK_CLASS, className)}
    >
      {options.map((option) => (
        <Toggle<V>
          key={option.value}
          value={option.value}
          disabled={option.disabled}
          className={cn(
            'inline-flex items-center justify-center gap-1.5 whitespace-nowrap select-none',
            'border-0 bg-transparent font-sans outline-none',
            'focus-visible:ring-2 focus-visible:ring-ring/50',
            'disabled:pointer-events-none disabled:opacity-50',
            SEGMENTED_ITEM_CLASS,
            // Written out, not derived from a shared string: Tailwind only generates classes it
            // can read in the source. Same thumb as `Tabs variant="solid"`'s `data-active`.
            'data-pressed:bg-linear-to-b data-pressed:from-thumb-top data-pressed:to-thumb-bottom',
            'data-pressed:text-ink data-pressed:shadow-thumb',
            itemClassName,
          )}
        >
          {option.icon ? <i className={cn('ti text-sm', option.icon)} aria-hidden="true" /> : null}
          {option.label}
        </Toggle>
      ))}
    </ToggleGroup>
  );
}

export { SegmentedControl, type SegmentedOption };
