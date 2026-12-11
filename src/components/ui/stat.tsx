/**
 * Stat — the app's summary figure.
 *
 * Lineage matters here, because this file changed purpose. It began as a faithful port of the
 * shipped `.info-card` (`legacy.css:9375-9396`) — mono 9px label over a mono 18px value on a
 * bordered rectangle. That port was *correct* and also the problem: matching the shipped app
 * exactly is how the redesign kept arriving at the shipped app's visual quality.
 *
 * This is now the standard rather than a copy of one. The structure — icon medallion, label,
 * then a large value on its own line — is adapted from the `web3-dashboard` stat card in
 * `ui-reference/watermelon` (MIT). Changes from that source:
 * - Their glossy `inset` highlight on a fully saturated medallion is dropped for a 15% tint with
 *   the icon in the accent itself. On a near-black ground the candy treatment reads as a toy,
 *   and a solid accent block that large starts competing with the data.
 * - Their `text-3xl` value is kept — the typographic contrast is the entire point. Every figure
 *   on Home used to sit between 9px and 18px, which is why the page had no focal point.
 * - Colours are our tokens, so accents keep their meaning: green profit, red loss, amber warning.
 *
 * Restyle 2026-12 (`.claude/design/restyle-direction.md` §3): now the board's stat TILE — a raised
 * object (`surface-raised rounded-lg`), label above in 13px `ink-dim` sentence case, value 22/600
 * tabular. `size="hero"` keeps a page's one focal figure at 30px. The medallion is optional and sits
 * on a neutral `fill`; a tone tints the icon and the value only, never the tile.
 */
import { cn } from '@/lib/utils';

type StatTone = 'neutral' | 'positive' | 'negative' | 'muted';

const VALUE_CLASS: Record<StatTone, string> = {
  neutral: 'text-ink',
  positive: 'text-accent-green',
  negative: 'text-accent-red',
  muted: 'text-ink-dim',
};

const ICON_CLASS: Record<StatTone, string> = {
  neutral: 'text-ink-soft',
  positive: 'text-accent-green',
  negative: 'text-accent-red',
  muted: 'text-ink-faint',
};

function Stat({
  label,
  value,
  icon,
  tone = 'neutral',
  size = 'default',
  className,
  ...props
}: Omit<React.ComponentProps<'div'>, 'children'> & {
  label: string;
  value: string;
  /** Tabler glyph name, e.g. `ti-target`. Icons are 16px — one of the three token sizes. */
  icon?: string;
  tone?: StatTone;
  /** `hero` — the ONE figure a page exists to deliver, at 30px. Everything else is a 22px tile. */
  size?: 'default' | 'hero';
}) {
  return (
    <div
      data-slot="stat"
      className={cn(
        'surface-raised flex min-w-0 flex-col gap-1.5 rounded-lg px-3.5 py-2.5',
        className,
      )}
      {...props}
    >
      <div className="flex min-w-0 items-center gap-2">
        {icon ? (
          <span
            className={cn(
              'grid size-6 shrink-0 place-items-center rounded-md bg-fill text-base',
              ICON_CLASS[tone],
            )}
            aria-hidden="true"
          >
            <i className={`ti ${icon}`} />
          </span>
        ) : null}
        <span className="truncate text-sm text-ink-dim">{label}</span>
      </div>
      {/* `tabular-nums`: these counts re-derive on every poll. */}
      <span
        className={cn(
          'font-semibold tracking-tight tabular-nums',
          size === 'hero' ? 'text-3xl' : 'text-xl',
          VALUE_CLASS[tone],
        )}
      >
        {value}
      </span>
    </div>
  );
}

export { Stat };
