/**
 * Panel — the app's primary surface. Modelled on shadcn's Card (MIT) but renamed, because
 * "panel" is what this app has always called these and what `legacy.css` names them
 * (`--bg-panel`, `.market-panel`, `.farm-panel`). Keeping the existing vocabulary means a
 * migrated page reads the same as an un-migrated one during the transition.
 *
 * Borders, not shadows. A dense dark UI relies on borders for separation — the interface-polish
 * skill inverts shadcn's "shadows over borders" for exactly this surface. `PanelHeader` keeps a
 * bottom border rather than floating on elevation.
 *
 * Restyle 2026-12 (`.claude/design/restyle-direction.md` §3): a panel is now a RAISED object —
 * `surface-raised` (sheen, `line-strong` frame, `shadow-raised`) at `rounded-xl` (16). Borders still
 * separate rows and cells inside it; the shadow is the object's elevation, not a divider. The header
 * lost its bottom border (space separates it), `PanelTitle` lost the mono uppercase micro-label and
 * gained a `section` variant, and `PanelWell` is a recessed `bg-well` held at `p-1.5`
 * (16 = 10 + 6, concentric).
 */
import { cn } from '@/lib/utils';

function Panel({ className, ...props }: React.ComponentProps<'section'>) {
  return (
    <section
      data-slot="panel"
      className={cn(
        'surface-raised flex min-w-0 flex-col rounded-xl',
        className,
      )}
      {...props}
    />
  );
}

function PanelHeader({ className, ...props }: React.ComponentProps<'header'>) {
  return (
    <header
      data-slot="panel-header"
      className={cn(
        'flex min-h-11 shrink-0 items-center justify-between gap-2 px-4 pt-3',
        className,
      )}
      {...props}
    />
  );
}

/**
 * Three treatments, because a title does three different jobs.
 *
 * `label` (default) — 12/500 `ink-dim`, sentence case. A small marker over content that speaks
 * for itself. (Before the restyle this was the mono uppercase micro-label; that look is retired.)
 *
 * `heading` — 14/600 in full ink. Use it when the title is the panel's ONLY heading, which is most
 * of the analysis panels.
 *
 * `section` — 17/600, tight tracking. A heading that sits OUTSIDE an object: a planner column, a
 * page section. Not for a title inside a panel.
 *
 * This is a prop rather than a className each caller repeats — the same override string had
 * already been copy-pasted into two files, which is how a third variant starts.
 *
 * Renders an <h2> either way, so the page keeps a real outline for screen readers and keyboard
 * navigation — which matters in a keyboard-heavy tool.
 */
function PanelTitle({
  className,
  variant = 'label',
  ...props
}: React.ComponentProps<'h2'> & { variant?: 'label' | 'heading' | 'section' }) {
  return (
    <h2
      data-slot="panel-title"
      data-variant={variant}
      className={cn(
        'truncate font-sans tracking-normal normal-case',
        variant === 'heading'
          ? 'text-base font-semibold text-ink'
          : variant === 'section'
            ? 'text-lg font-semibold tracking-tight text-ink'
            : 'text-xs font-medium text-ink-dim',
        className,
      )}
      {...props}
    />
  );
}

function PanelBody({ className, ...props }: React.ComponentProps<'div'>) {
  return <div data-slot="panel-body" className={cn('min-w-0 flex-1 p-4', className)} {...props} />;
}

/**
 * PanelWell — an inset, darker ground for a panel's content.
 *
 * Adapted from the `web3-dashboard` template in `ui-reference/watermelon` (MIT), which nests a
 * near-black content area inside a lighter card frame. Changes: their radii and heavy ring
 * shadows are dropped for our tokens, and the ground is `--color-bg-base` rather than pure black.
 *
 * Why it earns its place: every surface in the app was one flat panel colour separated from the
 * next by a 1px line, so a page read as a grid of identical rectangles with no depth and no
 * sense of frame-versus-content. Recessing the content gives the header something to be a header
 * *of*, and it separates by surface rather than by adding yet another border.
 *
 * Restyle 2026-12: the ground is `bg-well` (black/.3, so it darkens whatever object holds it by
 * the same step) with an inset `shadow-well`. Radii are concentric: `Panel` is `rounded-xl` (16)
 * and holds the well at `p-1.5` (6), so the well is `rounded-md` (10) — outer = inner + padding.
 */
function PanelWell({ className, ...props }: React.ComponentProps<'div'>) {
  return (
    <div
      data-slot="panel-well"
      className={cn('min-w-0 overflow-hidden rounded-md bg-well shadow-well', className)}
      {...props}
    />
  );
}

function PanelFooter({ className, ...props }: React.ComponentProps<'footer'>) {
  return (
    <footer
      data-slot="panel-footer"
      className={cn('flex shrink-0 items-center gap-2 border-t border-line-subtle px-4 py-2', className)}
      {...props}
    />
  );
}

export { Panel, PanelHeader, PanelTitle, PanelBody, PanelWell, PanelFooter };
