/**
 * Select — a styled native `<select>`.
 *
 * Deliberately **not** Base UI's `Select`, which is a portalled popup with its own positioner. The
 * two things this app selects between are short lists of plain words (relic era, sort order); a
 * native control gets keyboard behaviour, type-ahead and mobile pickers for free, and renders its
 * option list through the OS, so there is no overlay for us to position and no z-index to spend.
 * Reach for Base UI's version only when an option needs rich content — an icon, a second line, a
 * value — which a native `<option>` cannot hold.
 *
 * **`appearance-none` is load-bearing here**, and preflight does not replace it: preflight never
 * touches `appearance`, and on a `<select>` that property is what hides the OS dropdown arrow.
 * The chevron below is ours, so without it the control draws two.
 *
 * The chevron is a sibling span rather than a background-image, so it inherits the disabled and
 * focus colours instead of being a fixed-colour asset.
 *
 * Restyle 2026-12: a select is a CONTROL, not a field — `fill` ground (like a secondary button),
 * `line-strong` frame, 13px medium, 32px tall.
 */
import { cn } from '@/lib/utils';

function Select({
  className,
  children,
  ...props
}: Omit<React.ComponentProps<'select'>, 'size'>) {
  return (
    <span className="relative inline-flex min-w-0 items-center">
      <select
        data-slot="select"
        className={cn(
          'h-8 w-full min-w-0 appearance-none rounded-md border border-line-strong',
          'bg-fill py-0 pr-7 pl-2.5 font-sans text-sm font-medium text-ink hover:bg-fill-hover',
          'transition-[border-color,box-shadow,background-color] duration-150 ease-out',
          'outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring/30',
          'disabled:cursor-not-allowed disabled:opacity-50',
          className,
        )}
        {...props}
      >
        {children}
      </select>
      <i
        className="ti ti-chevron-down pointer-events-none absolute right-2.5 text-xs text-ink-dim"
        aria-hidden="true"
      />
    </span>
  );
}

export { Select };
