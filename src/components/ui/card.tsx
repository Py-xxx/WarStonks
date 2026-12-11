/**
 * Card — the frame of an object you can act on: a set, a relic, a part, a play.
 *
 * **Extracted from `OpportunityCard`'s frame**, not written beside it: that card had the app's one
 * good object frame (`line-strong` border, its own `bg-elevated` ground, `rounded-lg`) and four
 * more surfaces were about to want it — Scanners, the Set planner and What to farm (design pass
 * 2026-12, `.claude/design/design-pass-2026-12-cards.md`). `OpportunityCard` now composes this and
 * keeps only what is its own: the 3px tone edge and the accepted/expiring frame states.
 *
 * What it adds over the shipped frame:
 * - Elevation (`surface-raised`): the pages read as "very flat" because every surface was one
 *   shade with one 1px line; the sheen and lift make a card an object on the page.
 * - `interactive`: a hover that lifts the frame (`line-hover`) and the shadow
 *   (`shadow-raised-hover`) with named transitions — never `transition: all`, these cards sit on
 *   polled pages.
 * - `isolate`, so the `z-(--z-raised)` that lifts a card's own buttons above its stretched target
 *   stays inside the card and never competes with a neighbour or an overlay.
 *
 * **Whole-card target.** A card that opens a detail view cannot be one `<button>`: it holds buttons
 * of its own (Watch, Farm, Sell now), and an interactive element cannot nest in another — the same
 * reason `ListRow` keeps its `aside` outside the toggle. So the *title* is the button
 * (`CardTarget`), and its `::after` is stretched over the whole card; secondary actions sit above it
 * in `CardRaised`. The focus ring is drawn on the stretched area, so keyboard focus outlines the
 * card, not the title text.
 *
 * Colours and surfaces are tokens only. A token/primitive restyle follows this pass and has to reach
 * every card through this file.
 *
 * Restyle 2026-12 (`.claude/design/restyle-direction.md` §3): the frame is `surface-raised` (sheen,
 * `line-strong` frame, `shadow-raised`) at `rounded-xl`, padding 16. Hover lifts the frame and the
 * shadow (`line-hover`, `shadow-raised-hover`) and no longer shifts the ground. `CardFigure` puts a
 * 28px value over a sentence-case 12px label below it. The grid gap is 16.
 *
 * Restyle step 6: `Card variant="group"` + `CardRow` is the grouped list (`restyle-direction.md`
 * §3) — one raised frame holding rows split by dividers inset past the thumb. The Set planner's
 * columns are this instead of a stack of cards: a column of a dozen framed cards is a dozen
 * frames saying the same thing.
 */
import { Button } from '@/components/ui/button';
import { PanelWell } from '@/components/ui/panel';
import { Skeleton } from '@/components/ui/skeleton';
import { cn } from '@/lib/utils';

/**
 * The card grid: `repeat(auto-fill, minmax(320px, 1fr))`, gap 16 (12 before the restyle).
 *
 * Moved here from `OpportunityBoard` (its `GRID_CLASS`) when Scanners, the Set planner and What to
 * farm became its second, third and fourth users. 320px is the floor at which a title, a figure and
 * two action buttons still fit; `min(320px, 100%)` stops a narrow window overflowing instead.
 * No padding: the container that places the grid owns its own spacing.
 */
const CARD_GRID_CLASS = 'grid gap-4 grid-cols-[repeat(auto-fill,minmax(min(320px,100%),1fr))]';

function Card({
  className,
  interactive = false,
  variant = 'object',
  ...props
}: React.ComponentProps<'article'> & {
  /** Hover feedback. Set it when the card opens something (`CardTarget`) or is a unit you act on. */
  interactive?: boolean;
  /**
   * `object` (default): one thing you act on, padded, in the card grid.
   * `group`: the grouped list — one raised frame, no padding, holding `CardRow`s. It is a
   * `section`, not an `article`: the rows are the objects. `interactive` is ignored (each row
   * has its own hover).
   */
  variant?: 'object' | 'group';
}) {
  if (variant === 'group') {
    return (
      <section
        data-slot="card"
        data-variant="group"
        className={cn(
          'surface-raised relative isolate flex min-w-0 flex-col overflow-hidden rounded-xl',
          // The last row draws no divider under itself, whatever follows it (a footer button
          // brings its own top border).
          '[&>[data-slot=card-row]:last-of-type>[data-slot=card-row-body]]:border-b-0',
          className,
        )}
        {...props}
      />
    );
  }
  return (
    <article
      data-slot="card"
      className={cn(
        'surface-raised relative isolate flex min-w-0 flex-col gap-3 rounded-xl p-4',
        'transition-[border-color,box-shadow] duration-150 ease-out',
        interactive && 'hover:border-line-hover hover:shadow-raised-hover',
        className,
      )}
      {...props}
    />
  );
}

/**
 * One object in a grouped list (`Card variant="group"`): a thumb, then a body whose bottom border
 * is the divider, so the divider starts at the text, not at the frame's edge (inset past the
 * thumb). The row is `relative`, so a `CardTarget` in it stretches over the row, not the group;
 * give that target `after:rounded-none`, since the group's frame clips the row square.
 *
 * Hover is a background (`white/3`, as `ListRow`), named in the transition: rows sit on polled
 * pages.
 */
function CardRow({
  thumb,
  className,
  bodyClassName,
  children,
  ...props
}: React.ComponentProps<'article'> & {
  /** Leading visual: an `ItemThumb`. Sits outside the divider. */
  thumb?: React.ReactNode;
  bodyClassName?: string;
}) {
  return (
    <article
      data-slot="card-row"
      className={cn(
        'relative flex min-w-0 gap-3 px-3.5 pt-3 transition-colors duration-150 hover:bg-white/3',
        className,
      )}
      {...props}
    >
      {thumb ? <div className="shrink-0">{thumb}</div> : null}
      <div
        data-slot="card-row-body"
        className={cn(
          'flex min-w-0 flex-1 flex-col gap-2 border-b border-line-subtle pb-3',
          bodyClassName,
        )}
      >
        {children}
      </div>
    </article>
  );
}

/**
 * The card's title as its whole-card button. Renders the title text; `::after` covers the card.
 *
 * The card must be `relative` (it is) and nothing between them positioned, or the stretch stops at
 * that ancestor. Text-overflow truncation still works: the button is `block` and `truncate`.
 */
function CardTarget({ className, ...props }: React.ComponentProps<typeof Button>) {
  return (
    <Button
      variant="ghost"
      static
      data-slot="card-target"
      className={cn(
        'block h-auto max-w-full min-w-0 truncate rounded-none border-0 p-0 text-left',
        'font-semibold text-ink hover:bg-transparent hover:text-ink',
        // The ring moves to the stretched area: focus outlines the card, not the title text.
        'focus-visible:border-transparent focus-visible:ring-0',
        "after:absolute after:inset-0 after:rounded-xl after:content-['']",
        'focus-visible:after:ring-2 focus-visible:after:ring-ring/60',
        className,
      )}
      {...props}
    />
  );
}

/** Lifts a card's own controls above the stretched `CardTarget`, so they take their own clicks. */
function CardRaised({ className, ...props }: React.ComponentProps<'div'>) {
  return (
    <div data-slot="card-raised" className={cn('relative z-(--z-raised)', className)} {...props} />
  );
}

/**
 * The figure a card is ranked or judged on, top-right: a big value over a sentence-case label.
 * `lg` (28px) where the figure IS the ranking (Scanners), `md` (17px) on denser cards.
 */
function CardFigure({
  label,
  value,
  tone = 'neutral',
  size = 'lg',
  className,
}: {
  label: string;
  value: React.ReactNode;
  tone?: 'neutral' | 'green' | 'red';
  size?: 'lg' | 'md';
  className?: string;
}) {
  return (
    <span className={cn('flex shrink-0 flex-col items-end gap-1 text-right', className)}>
      <span
        className={cn(
          'leading-none font-semibold tracking-tight tabular-nums',
          size === 'lg' ? 'text-2xl' : 'text-lg',
          tone === 'green' ? 'text-accent-green' : tone === 'red' ? 'text-accent-red' : 'text-ink',
        )}
      >
        {value}
      </span>
      <span className="text-xs text-ink-dim">{label}</span>
    </span>
  );
}

/**
 * A card's recessed figures: `PanelWell` with card padding. Card `rounded-xl` (16) at 16px padding
 * holds the well at `rounded-md` (10); treated as independent surfaces, per the concentric rule's
 * caveat for wide padding.
 */
function CardWell({ className, ...props }: React.ComponentProps<'div'>) {
  return <PanelWell className={cn('flex flex-col gap-2.5 px-3 py-2.5', className)} {...props} />;
}

/**
 * Card-shaped placeholders in the card grid. Same box model as a `Card` with a header line, a well
 * and a footer, so nothing reflows when the cards land.
 *
 * **Gate it like `BoardSkeleton`:** only while a surface has never had data. A refresh over cards
 * the user is reading must never swap them for this.
 */
function CardGridSkeleton({
  count = 6,
  rank = false,
  className,
}: {
  count?: number;
  /** Reserve the rank chip's slot (Scanners). */
  rank?: boolean;
  className?: string;
}) {
  return (
    <div className={cn(CARD_GRID_CLASS, className)} aria-hidden="true">
      {Array.from({ length: count }, (_, index) => (
        <div
          key={index}
          className="surface-raised flex flex-col gap-3 rounded-xl p-4"
        >
          <div className="flex items-start gap-2.5">
            {rank ? (
              <Skeleton type="chip" className="w-auto shrink-0" leafClassName="h-5.5 w-8 rounded-sm" />
            ) : null}
            <Skeleton type="avatar" className="w-auto shrink-0" leafClassName="size-10 rounded-md" />
            <div className="flex min-w-0 flex-1 flex-col gap-1.5">
              <Skeleton type="text" className="w-40" />
              <Skeleton type="text" className="w-24" />
            </div>
            <Skeleton type="text" className="w-14 shrink-0" leafClassName="h-8" />
          </div>
          <Skeleton type="text" className="w-full" leafClassName="h-16 rounded-md" />
          <div className="flex items-center justify-between">
            <Skeleton type="text" className="w-24" />
            <Skeleton type="button" className="w-auto" leafClassName="h-7 w-20" />
          </div>
        </div>
      ))}
    </div>
  );
}

export { Card, CardRow, CardTarget, CardRaised, CardFigure, CardWell, CardGridSkeleton, CARD_GRID_CLASS };
