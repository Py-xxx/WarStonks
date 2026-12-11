/**
 * Tabs — adapted from shadcn/ui's Base UI tabs (MIT), in `ui-reference/shadcn-vite`.
 *
 * Changes from the source:
 * - Every `dark:` variant dropped. We have one theme; carrying both doubled the class list
 *   and made it hard to see what actually applies.
 * - `transition-all` replaced with named properties (the skill forbids `transition-all` on
 *   surfaces that re-render on a poll).
 * - `line` is the default variant, not `solid`. It matches the underline sub-tabs the app
 *   already uses (Home's Overview / Watchlist / Alerts), so migrating a page doesn't silently
 *   restyle its navigation.
 * - The active-underline uses an `::after` that animates opacity only — no layout properties,
 *   so switching tabs can't reflow the panel below it.
 *
 * Restyle 2026-12 (`.claude/design/restyle-direction.md` §3): `solid` is the SEGMENTED look — a
 * recessed `bg-well` track, a raised thumb (`thumb-top` → `thumb-bottom`, `shadow-thumb`). Track
 * `rounded-md` (10) holds the thumb `rounded-sm` (7) at 3px: concentric. The classes are exported
 * (`SEGMENTED_*`) so `SegmentedControl`, which picks a VALUE rather than switching panels, draws
 * exactly the same control. `line` keeps its underline, in `primary`. Triggers are 13px.
 */
import { Tabs as TabsPrimitive } from '@base-ui/react/tabs';
import { cva, type VariantProps } from 'class-variance-authority';

import { cn } from '@/lib/utils';

function Tabs({ className, ...props }: TabsPrimitive.Root.Props) {
  return (
    <TabsPrimitive.Root
      data-slot="tabs"
      className={cn('group/tabs flex flex-col gap-3', className)}
      {...props}
    />
  );
}

/** The segmented track: recessed into whatever holds it. Shared with `SegmentedControl`. */
const SEGMENTED_TRACK_CLASS = 'gap-0.5 rounded-md bg-well p-[3px] shadow-well';

/** A segment. Shared with `SegmentedControl`. The active thumb is written out per state attribute
 *  in each file (`data-active` here, `data-pressed` there), because Tailwind cannot generate a
 *  variant from a string built at runtime. */
const SEGMENTED_ITEM_CLASS = cn(
  'h-7 min-w-[84px] rounded-sm px-3 text-sm font-semibold text-ink-dim',
  'transition-[color,background-color,box-shadow] duration-150 ease-out hover:text-ink',
);

const tabsListVariants = cva('group/tabs-list inline-flex w-fit items-center', {
  variants: {
    variant: {
      line: 'gap-4 border-b border-line',
      solid: SEGMENTED_TRACK_CLASS,
    },
  },
  defaultVariants: { variant: 'line' },
});

function TabsList({
  className,
  variant = 'line',
  ...props
}: TabsPrimitive.List.Props & VariantProps<typeof tabsListVariants>) {
  return (
    <TabsPrimitive.List
      data-slot="tabs-list"
      data-variant={variant}
      className={cn(tabsListVariants({ variant }), className)}
      {...props}
    />
  );
}

function TabsTrigger({ className, ...props }: TabsPrimitive.Tab.Props) {
  return (
    <TabsPrimitive.Tab
      data-slot="tabs-trigger"
      className={cn(
        'relative inline-flex items-center justify-center gap-1.5 whitespace-nowrap',
        'cursor-default border-0 bg-transparent font-sans text-sm font-medium text-ink-dim',
        'transition-[color] duration-150 ease-out hover:text-ink',
        'outline-none focus-visible:ring-2 focus-visible:ring-ring/50',
        'disabled:pointer-events-none disabled:opacity-50',
        "[&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-3.5",
        'data-active:text-ink',
        // line: underline sits on the list's border, opacity-only so nothing reflows.
        'group-data-[variant=line]/tabs-list:px-0.5 group-data-[variant=line]/tabs-list:pb-2',
        'group-data-[variant=line]/tabs-list:after:absolute group-data-[variant=line]/tabs-list:after:inset-x-0',
        'group-data-[variant=line]/tabs-list:after:-bottom-px group-data-[variant=line]/tabs-list:after:h-0.5',
        'group-data-[variant=line]/tabs-list:after:bg-primary group-data-[variant=line]/tabs-list:after:opacity-0',
        'group-data-[variant=line]/tabs-list:after:transition-opacity group-data-[variant=line]/tabs-list:after:duration-150',
        'group-data-[variant=line]/tabs-list:data-active:after:opacity-100',
        // solid: the segmented thumb (the same look as `SegmentedControl`).
        'group-data-[variant=solid]/tabs-list:h-7 group-data-[variant=solid]/tabs-list:min-w-[84px]',
        'group-data-[variant=solid]/tabs-list:rounded-sm group-data-[variant=solid]/tabs-list:px-3',
        'group-data-[variant=solid]/tabs-list:font-semibold',
        'group-data-[variant=solid]/tabs-list:transition-[color,background-color,box-shadow]',
        'group-data-[variant=solid]/tabs-list:data-active:bg-linear-to-b',
        'group-data-[variant=solid]/tabs-list:data-active:from-thumb-top',
        'group-data-[variant=solid]/tabs-list:data-active:to-thumb-bottom',
        'group-data-[variant=solid]/tabs-list:data-active:shadow-thumb',
        className,
      )}
      {...props}
    />
  );
}

function TabsContent({ className, ...props }: TabsPrimitive.Panel.Props) {
  return (
    <TabsPrimitive.Panel
      data-slot="tabs-content"
      className={cn('flex-1 outline-none', className)}
      {...props}
    />
  );
}

export {
  Tabs,
  TabsList,
  TabsTrigger,
  TabsContent,
  tabsListVariants,
  SEGMENTED_TRACK_CLASS,
  SEGMENTED_ITEM_CLASS,
};
