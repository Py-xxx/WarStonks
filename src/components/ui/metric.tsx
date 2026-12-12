/**
 * Metric / MetricGrid — a labelled figure, and a set of them.
 *
 * This is the **metric strip** already registered in `ELEMENTS.md` §2, finally made a component.
 * Market alone hand-rolled it 35 times as `.market-metric-card`, and Trades → Health, Quick View
 * and Portfolio each have their own copy.
 *
 * The one deliberate change from the shipped versions: **no border and no background.** The old
 * `.market-metric-card` was a bordered, tinted box, so a four-metric panel rendered as four boxes
 * inside a box inside a grid — three levels of border doing one job, and the page read as a wall
 * of rectangles with nowhere for the eye to rest.
 *
 * Per `ELEMENTS.md` §5c: space separates, borders claim two things are genuinely different
 * regions. Four metrics in one panel are not four regions. They are one region with four figures
 * in it, and generous spacing says that better than any border can.
 *
 * Density is unaffected — this holds exactly the same facts in the same space. It removes
 * ornament, not information.
 *
 * Restyle 2026-12 (`.claude/design/restyle-direction.md` §3): the label is 12px sentence case in
 * Inter (was mono 9px uppercase), the value 14/600 tabular. `MetricGrid` gained `variant="rows"`:
 * the grouped key/value layout of the board's card wells — two columns of label-left/value-right
 * rows, 36px tall, `line-subtle` between rows. The gap-separated grid stays as `strip` (default).
 */
import { cn } from '@/lib/utils';

type MetricTone = 'neutral' | 'green' | 'amber' | 'red' | 'blue';

const TONE_CLASS: Record<MetricTone, string> = {
  neutral: 'text-ink',
  green: 'text-accent-green',
  amber: 'text-accent-amber',
  red: 'text-accent-red',
  blue: 'text-accent-blue',
};

function Metric({
  label,
  value,
  tone = 'neutral',
  hint,
  className,
  ...props
}: Omit<React.ComponentProps<'div'>, 'children'> & {
  label: string;
  value: React.ReactNode;
  tone?: MetricTone;
  /** Optional trailing node — an InfoHint, a delta, a unit. */
  hint?: React.ReactNode;
}) {
  return (
    <div data-slot="metric" className={cn('flex min-w-0 flex-col gap-1', className)} {...props}>
      <span className="flex min-w-0 items-center gap-1 text-xs text-ink-dim">
        <span className="truncate">{label}</span>
        {hint}
      </span>
      {/* `tabular-nums` unconditionally: these are polled figures, and since mono is gone it is
          the only thing keeping a column of them from jittering on every poll. */}
      <span className={cn('shrink-0 text-base font-semibold tabular-nums', TONE_CLASS[tone])}>
        {value}
      </span>
    </div>
  );
}

/**
 * A set of metrics.
 *
 * `strip` (default) — a row of label-over-value metrics. `gap-x-6` is the point: it is what
 * replaces the borders, and it is deliberately wider than the old 10px grid gap.
 *
 * `rows` — two columns of label-left/value-right rows, 36px tall, a `line-subtle` divider between
 * rows and none under the last row of each column. Row-major, so the last two children are the
 * last row of each column whether the count is odd or even. Meant for a card's well: put it in
 * a `PanelWell`/`CardWell` with no padding of its own. `columns` is ignored.
 */
function MetricGrid({
  className,
  columns = 2,
  variant = 'strip',
  ...props
}: React.ComponentProps<'div'> & { columns?: 2 | 3 | 4 | 5 | 6; variant?: 'strip' | 'rows' }) {
  if (variant === 'rows') {
    return (
      <div
        data-slot="metric-grid"
        data-variant="rows"
        className={cn(
          'grid grid-cols-2 gap-x-6 px-3',
          '[&>[data-slot=metric]]:h-9 [&>[data-slot=metric]]:flex-row [&>[data-slot=metric]]:items-center',
          '[&>[data-slot=metric]]:justify-between [&>[data-slot=metric]]:gap-3',
          '[&>*]:border-b [&>*]:border-line-subtle [&>*:nth-last-child(-n+2)]:border-b-0',
          className,
        )}
        {...props}
      />
    );
  }
  // Always 2 up on narrow widths — five metrics side by side at 400px is unreadable, and a
  // metric that wraps mid-label is worse than one on its own row.
  const columnClass =
    columns === 6
      ? 'grid-cols-3 lg:grid-cols-6'
      : columns === 5
      ? 'grid-cols-2 lg:grid-cols-5'
      : columns === 4
        ? 'grid-cols-2 lg:grid-cols-4'
        : columns === 3
          ? 'grid-cols-2 lg:grid-cols-3'
          : 'grid-cols-2';
  return (
    <div
      data-slot="metric-grid"
      className={cn('grid gap-x-6 gap-y-4', columnClass, className)}
      {...props}
    />
  );
}

export { Metric, MetricGrid };
