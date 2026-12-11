/**
 * Badge — a short tinted label attached to something else.
 *
 * The app had **five** of these. `legacy.css`'s `.badge` + `.badge-*` (mono 10px, `2px 7px`,
 * radius 4), `AlertsPanel`'s `BADGE_CLASS`, `OpportunityCard`'s exported `BADGE_CLASS` (whose
 * callers each rebuilt the wrapper by hand), `FarmNow`'s inline pill at 9px, and Scanners'
 * `ScanPill` at 9px uppercase. They agreed on the tone tints and on almost nothing else — two
 * font sizes, three paddings, and tabular-nums on some of the numeric ones but not others.
 *
 * Kept as a **pill**, deliberately. `ELEMENTS.md` §4 prescribes plain coloured uppercase text for
 * a *status label* in a panel header, where there is whitespace around it; a badge here sits
 * inline beside an item name or inside a dense table cell, where bare coloured text reads as part
 * of its neighbour. `OpportunityConfidence` remains the plain-text treatment and is not a Badge.
 *
 * `tabular-nums` is unconditional: badges routinely hold a figure (`8p`, `3/6`, a count) and it
 * costs nothing on the ones that don't.
 *
 * Restyle 2026-12 (`.claude/design/restyle-direction.md` §3): Inter 11/600 (the type floor), a
 * full pill at 18px, tint `/12`. Tones gain `primary`; `purple` is its old name. `sm` is the same
 * 11px at 16px tall (9px is retired). The `uppercase` prop is gone: labels are sentence case.
 */
import { cn } from '@/lib/utils';

/** The accents keep their meaning here: green profit, red loss, amber warning, blue information,
 *  primary (violet) a selection or a kind of thing, never a judgement. */
const TONE_CLASS = {
  green: 'bg-accent-green/12 text-accent-green',
  amber: 'bg-accent-amber/12 text-accent-amber',
  red: 'bg-accent-red/12 text-accent-red',
  blue: 'bg-accent-blue/12 text-accent-blue',
  primary: 'bg-primary/12 text-accent-primary-soft',
  purple: 'bg-primary/12 text-accent-primary-soft',
  neutral: 'bg-fill text-ink-dim',
} as const;

/** `sm` is for a badge sitting inside a row title beside an item name. Same 11px, less height. */
const SIZE_CLASS = {
  default: 'h-[18px] px-[7px]',
  sm: 'h-4 px-1.5',
} as const;

export type BadgeTone = keyof typeof TONE_CLASS;

function Badge({
  tone = 'neutral',
  size = 'default',
  className,
  ...props
}: React.ComponentProps<'span'> & {
  tone?: BadgeTone;
  size?: keyof typeof SIZE_CLASS;
}) {
  return (
    <span
      data-slot="badge"
      className={cn(
        'inline-flex shrink-0 items-center rounded-full font-sans text-2xs font-semibold',
        'whitespace-nowrap tabular-nums',
        SIZE_CLASS[size],
        TONE_CLASS[tone],
        className,
      )}
      {...props}
    />
  );
}

export { Badge, TONE_CLASS as BADGE_TONE_CLASS };
