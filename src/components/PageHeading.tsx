import { useTranslation } from '../i18n';
import type { TranslationKey } from '../i18n/en';
import type { PageId } from '../types';

/**
 * The heading every page starts with.
 *
 * Pages used to open with a `.subnav` bar carrying the title *and* that page's tab row. The tabs
 * moved to the sidebar, so what remains is a title — and rather than leave seven pages each
 * rendering their own slightly different version of that, it is one component.
 *
 * `aside` sits beside the title (Home's live indicator); `actions` is pushed to the right and
 * takes what used to live in `.subnav-right` — Scanners' auto-scan toggle and Run button, Trades'
 * account controls. Those are page controls, not navigation, so they stay on the page.
 *
 * Restyle 2026-12 (`.claude/design/restyle-direction.md` §3): a large title (30/700, tight), an
 * optional `meta` line under it — "234 sets · scanned 21h ago", the provenance rule's natural home —
 * and the actions bottom-aligned on the right, so they sit on the meta line's baseline.
 */
export function PageHeading({
  page,
  titleKey,
  title,
  leading,
  aside,
  meta,
  actions,
}: {
  /** Uses `nav.<page>` for the label, so the heading and the sidebar can never disagree. */
  page?: PageId;
  /** Escape hatch for a page whose heading is not its nav label. */
  titleKey?: TranslationKey;
  /** A heading that is data, not a label: Market › Overview titles itself with the item open
   *  (redesign 2026-12), where the sidebar already says "Market". Wins over `titleKey`/`page`. */
  title?: string;
  /** Before the title block, bottom-aligned with it: Market's item art. */
  leading?: React.ReactNode;
  aside?: React.ReactNode;
  /** One line under the title: counts and freshness. 13px `ink-dim`. */
  meta?: React.ReactNode;
  actions?: React.ReactNode;
}) {
  const { t } = useTranslation();
  const label = title ?? (titleKey ? t(titleKey) : page ? t(`nav.${page}` as TranslationKey) : '');

  return (
    <div className="flex flex-wrap items-end gap-x-4 gap-y-2 px-5 pt-5">
      {leading ? <div className="shrink-0">{leading}</div> : null}
      <div className="flex min-w-0 flex-col gap-1">
        <div className="flex min-w-0 items-center gap-3">
          <h1 className="truncate text-3xl font-bold tracking-[-0.025em] text-ink">{label}</h1>
          {aside ? <div className="flex min-w-0 items-center gap-2">{aside}</div> : null}
        </div>
        {meta ? <div className="text-sm text-ink-dim tabular-nums">{meta}</div> : null}
      </div>
      {actions ? <div className="ml-auto flex items-center gap-2">{actions}</div> : null}
    </div>
  );
}
