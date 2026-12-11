/**
 * Input — adapted from shadcn/ui's Base UI input (MIT), in `ui-reference/shadcn-vite`.
 *
 * Changes from the source: `dark:` variants dropped (one theme), colours on our tokens, and
 * `appearance-none` plus an explicit font added.
 *
 * The explicit font is now redundant — preflight gives inputs `font: inherit` — but
 * **`appearance-none` stays**, and not for the reason the migration-era comment gave. Preflight
 * does not touch `appearance`, and this component is also used for `type="date"` and
 * `type="number"`, where the property governs the browser's own picker and spinner chrome.
 * Removing it changes those two controls, not the text ones.
 *
 * `tabular-nums` is NOT applied here by default: an input holding a name should use
 * proportional figures. Numeric inputs must opt in — `<Input className="tabular-nums" />` —
 * which is the one place the skill's "when in doubt, apply it" rule is inverted, because the
 * component cannot know what it holds.
 *
 * Restyle 2026-12 (`.claude/design/restyle-direction.md` §3): a text field is RECESSED — `bg-well`
 * inside a `line-strong` frame, 13px, placeholder in `ink-dim`. **`variant="search"`** is the
 * top bar's field: a `fill` field with no frame, a leading search glyph and an optional `trailing`
 * node (a shortcut hint). `className` styles the `<input>`; `wrapperClassName` sizes the search
 * variant's wrapper.
 */
import { Input as InputPrimitive } from '@base-ui/react/input';

import { cn } from '@/lib/utils';

function Input({
  className,
  wrapperClassName,
  type,
  variant = 'default',
  trailing,
  ...props
}: React.ComponentProps<'input'> & {
  variant?: 'default' | 'search';
  /** Search variant only: classes for the wrapper that holds the glyph and the field. */
  wrapperClassName?: string;
  /** Search variant only: a node at the field's right edge (a `Ctrl K` hint). */
  trailing?: React.ReactNode;
}) {
  const field = (
    <InputPrimitive
      type={type}
      data-slot="input"
      data-variant={variant}
      className={cn(
        'h-8 w-full min-w-0 appearance-none rounded-md border font-sans text-sm text-ink',
        'placeholder:text-ink-dim',
        'transition-[border-color,box-shadow,background-color] duration-150 ease-out',
        'outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring/30',
        'disabled:cursor-not-allowed disabled:opacity-50',
        'aria-invalid:border-destructive aria-invalid:ring-2 aria-invalid:ring-destructive/20',
        variant === 'search'
          ? cn('border-transparent bg-fill pl-8 hover:bg-fill-hover', trailing ? 'pr-14' : 'pr-2.5')
          : 'border-line-strong bg-well px-2.5',
        className,
      )}
      {...props}
    />
  );
  if (variant !== 'search') return field;
  return (
    <span className={cn('relative flex min-w-0 items-center', wrapperClassName)}>
      <i
        className="ti ti-search pointer-events-none absolute left-2.5 text-sm text-ink-dim"
        aria-hidden="true"
      />
      {field}
      {trailing ? (
        <span className="pointer-events-none absolute right-2 flex items-center">{trailing}</span>
      ) : null}
    </span>
  );
}

export { Input };
