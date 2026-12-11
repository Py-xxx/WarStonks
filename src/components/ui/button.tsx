/**
 * Button — adapted from shadcn/ui's Base UI button (MIT), in `ui-reference/shadcn-vite`.
 *
 * Changes from the source:
 * - Colours moved onto our tokens.
 * - `transition-all` replaced with named properties. The source uses `transition-all`, which
 *   the interface-polish skill forbids: our panels re-render on every poll, so watching every
 *   animatable property is real cost, and incidental style changes animate visibly.
 * - Press feedback is `active:scale-[0.96]` (the skill's fixed value) rather than the source's
 *   `translate-y-px`, and it is opt-out via `static` for rows and dense contexts.
 * - Sizes shifted up slightly: the source's default is `h-7`, which is tight for a desktop app
 *   driven by mouse rather than a marketing page.
 *
 * Restyle 2026-12 (`.claude/design/restyle-direction.md` §3):
 * - `default` is violet with the `sheen` highlight; hover brightens (`filter`) instead of fading.
 * - `secondary` is a borderless `fill`; `outline` and `ghost` hover onto `fill`, which is alpha, so
 *   the hover reads the same on the window, inside a raised card and inside a well (a solid
 *   `bg-elevated` hover vanished on a card whose own sheen is that colour).
 * - New `tinted` variant with a `tone` (`primary` | `green` | `amber` | `red`): the card action
 *   (Watch, Farm, Show more). `destructive` is now `tinted` red, kept as an alias.
 * - New `shape="pill"` for a page's primary action and card actions. Default stays `rounded-md`, so
 *   joined icon groups and dense rows keep square joins.
 * - `default` size is `text-sm` (13px); `sm` stays `text-xs` (12px).
 */
import { Button as ButtonPrimitive } from '@base-ui/react/button';
import { cva, type VariantProps } from 'class-variance-authority';

import { cn } from '@/lib/utils';

const buttonVariants = cva(
  [
    // `appearance-none bg-transparent` used to live here, because preflight was not imported
    // during the migration and without them any variant setting no background of its own
    // rendered with the UA's light grey button face — which is exactly how `outline` and
    // `ghost` first shipped. Preflight now does both, so they are gone.
    //
    // `font-sans` stays, and is not the same thing: preflight gives buttons `font: inherit`,
    // so a Button inside one of the app's `font-mono` blocks would inherit tabular figures.
    'font-sans',
    'inline-flex shrink-0 items-center justify-center gap-1.5 whitespace-nowrap',
    'border border-transparent font-medium select-none',
    'outline-none focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:border-ring',
    'disabled:pointer-events-none disabled:opacity-50',
    // Named properties only — never `transition-all`.
    'transition-[background-color,border-color,color,box-shadow,scale,filter] duration-150 ease-out',
    "[&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4",
  ],
  {
    variants: {
      variant: {
        default: 'bg-primary text-primary-foreground sheen hover:brightness-110',
        secondary: 'bg-fill text-ink hover:bg-fill-hover',
        outline: 'border-line-strong text-ink hover:bg-fill',
        ghost: 'text-ink-dim hover:bg-fill hover:text-ink',
        /** The card action. Colour comes from `tone`. */
        tinted: '',
        /** Alias of `tinted` + `tone="red"`, kept so callers need no edit. */
        destructive: 'bg-accent-red/16 text-accent-red hover:bg-accent-red/24',
        link: 'text-accent-primary-soft underline-offset-4 hover:underline',
      },
      /** Only read by `variant="tinted"`. */
      tone: { primary: '', green: '', amber: '', red: '' },
      size: {
        sm: 'h-7 px-2.5 text-xs',
        default: 'h-8 px-3 text-sm',
        lg: 'h-9 px-4 text-sm',
        icon: 'size-8',
        'icon-sm': 'size-7',
      },
      /** `pill` for a page's primary action and card actions; `default` keeps square joins. */
      shape: { default: 'rounded-md', pill: 'rounded-full' },
      /** Disables press feedback. Use in dense rows, where a shrinking control reads as broken. */
      static: { true: '', false: 'active:scale-[0.96]' },
    },
    compoundVariants: [
      { variant: 'tinted', tone: 'primary', className: 'bg-primary/16 text-accent-primary-soft hover:bg-primary/24' },
      { variant: 'tinted', tone: 'green', className: 'bg-accent-green/16 text-accent-green hover:bg-accent-green/24' },
      { variant: 'tinted', tone: 'amber', className: 'bg-accent-amber/16 text-accent-amber hover:bg-accent-amber/24' },
      { variant: 'tinted', tone: 'red', className: 'bg-accent-red/16 text-accent-red hover:bg-accent-red/24' },
    ],
    defaultVariants: {
      variant: 'default',
      tone: 'primary',
      size: 'default',
      shape: 'default',
      static: false,
    },
  },
);

function Button({
  className,
  variant,
  tone,
  size,
  shape,
  static: isStatic,
  ...props
}: ButtonPrimitive.Props & VariantProps<typeof buttonVariants>) {
  return (
    <ButtonPrimitive
      data-slot="button"
      className={cn(buttonVariants({ variant, tone, size, shape, static: isStatic, className }))}
      {...props}
    />
  );
}

export { Button, buttonVariants };
