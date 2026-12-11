import { Button } from '@/components/ui/button';
import { cn } from '@/lib/utils';

/**
 * The farming verbs. Amber is the farming session's colour (`ELEMENTS.md` §5), so both read as
 * "farm it" wherever they sit: on a Farm Now card, in the set dialog, on a planner card, in the
 * relic dialog. Moved out of `FarmNow.tsx` when the design pass gave them four homes.
 */

/**
 * Starting a farming run — the one action this whole tab exists to lead you to.
 *
 * **Amber, and a pill.** This is not an accent spent for decoration: amber is the farming
 * session's colour throughout the app — the floating session panel this button opens is
 * amber-bordered with an amber eyebrow — and the shipped `.fn-farm-this-btn` was an amber pill for
 * exactly that reason. An earlier pass ported it as a plain `secondary` chip, which made the
 * page's primary action look identical to "Copy" and easy to read straight past.
 *
 * The ring is the Expressive tier's one indulgence on this view: it gives the button presence
 * without motion, on a page where everything else is deliberately quiet.
 */
export function FarmThisButton({
  active,
  onClick,
  label,
  size = 'default',
  title,
  className,
}: {
  active: boolean;
  onClick: () => void;
  label: string;
  size?: 'sm' | 'default';
  title?: string;
  className?: string;
}) {
  return (
    <Button
      size={size}
      disabled={active}
      onClick={onClick}
      title={title}
      className={cn(
        'w-fit rounded-full border-accent-amber/40 bg-accent-amber/15 font-semibold text-accent-amber ' +
        'ring-1 ring-accent-amber/10 ' +
        'hover:bg-accent-amber/25 hover:ring-accent-amber/25 ' +
        'disabled:ring-0',
        className,
      )}
    >
      <i className="ti ti-flame" aria-hidden="true" />
      {label}
    </Button>
  );
}

/**
 * The amber "farm it" chip — amber is the farming session's colour (`ELEMENTS.md` §5), so this
 * reads as the alternative to buying that it is.
 */
export function FarmChip({
  label,
  title,
  onClick,
  className,
}: {
  label: string;
  title?: string;
  onClick: () => void;
  /** The dialog's part rows keep it at h-6 (the default); a card row's action sets `h-7`. */
  className?: string;
}) {
  return (
    <Button
      variant="tinted"
      tone="amber"
      shape="pill"
      size="sm"
      static
      onClick={onClick}
      title={title}
      className={cn('h-6 w-fit px-2.5', className)}
    >
      <i className="ti ti-diamond" aria-hidden="true" />
      {label}
    </Button>
  );
}

