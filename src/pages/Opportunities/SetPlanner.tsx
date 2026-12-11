import { useState, type ReactNode } from 'react';

import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card, CardFigure, CardRaised, CardRow, CardTarget } from '@/components/ui/card';
import { Dialog, DialogContent, DialogTitle } from '@/components/ui/dialog';
import { EmptyState } from '@/components/ui/empty-state';
import { PanelTitle } from '@/components/ui/panel';
import { Skeleton } from '@/components/ui/skeleton';
import { Stat } from '@/components/ui/stat';
import { cn } from '@/lib/utils';

import { FarmChip } from '../../components/FarmActions';
import { ItemThumb } from '../../components/ListRow';
import { SetDetailDialog } from '../../components/SetDetailDialog';
import { useTranslation } from '../../i18n';
import type { TranslationKey } from '../../i18n/en';
import type { SetSellState } from '../../lib/existingListing';
import {
  PLANNER_COLUMN_IDS,
  buildPlannerColumns,
  relicHintsFor,
  type OwnedRelicHint,
  type PlannerColumnId,
  type SetPartState,
} from '../../lib/setCards';
import { resolveWfmAssetUrl } from '../../lib/wfmAssets';
import type { ArbitrageScannerComponentEntry } from '../../types';
import { formatPlat } from './farmNowModel';
import type { PlannerSetEntry, SetPlannerGate } from './setPlannerModel';

/**
 * Inventory → Set Completion Planner (design pass 2026-12, "P2, four columns").
 *
 * The headline `Stat` strip, then a board: Complete · 75–99% · 50–74% · Under 50%, bucketed on part
 * count. Four independent columns rather than one grid, because their heights differ. Each set is
 * a row whose name opens `SetDetailDialog`, which replaced the old accordion body: one dialog
 * answers "what am I short of, and how do I get it" for Scanners and the planner alike.
 *
 * Restyle step 6: a column is a `section`-titled grouped list (`Card variant="group"` + `CardRow`),
 * not a stack of framed cards on a ground panel. The column's meaning moved from a tone dot to the
 * title: Complete is green (done, sell it), Under 50% recedes, the frame of Complete is green.
 */

export type SetPlannerProps = {
  gate: SetPlannerGate;
  errorMessage: string | null;
  entries: PlannerSetEntry[];

  summary: {
    profitableSetCount: number;
    expectedInvestment: number;
    expectedValue: number;
    expectedProfit: number;
  };

  /** When the prices behind these sets were computed (provenance, in the dialog). */
  pricedAt: string | null;
  targetInputs: Record<string, string>;
  ownedRelicHints: Map<string, OwnedRelicHint[]>;
  recentlyAddedKeys: Record<string, boolean>;
  onTargetChange: (component: ArbitrageScannerComponentEntry, value: string, setSlug: string) => void;
  onAddToWatchlist: (
    component: ArbitrageScannerComponentEntry,
    setSlug: string,
    missingQuantity: number,
  ) => void;
  /** A card's Watch: every missing part at its default target, with one `set:<slug>` feedback. */
  onWatchMissingSet: (planner: PlannerSetEntry) => void;
  onFarmComponent: (component: ArbitrageScannerComponentEntry) => void;
  onSellSet: (planner: PlannerSetEntry) => void;
  /** `null` while the user's orders are still loading. */
  sellStateFor: (planner: PlannerSetEntry) => SetSellState | null;
  addingSlug: string | null;
  onAddToListing: (planner: PlannerSetEntry, state: Extract<SetSellState, { kind: 'add' }>) => void;
  onOpenScanners: () => void;

  defaultTargetFor: (component: ArbitrageScannerComponentEntry) => string;
  localizeName: (item: { name: string; slug?: string | null }) => string;
};

const COLUMN_TITLE: Record<PlannerColumnId, TranslationKey> = {
  complete: 'plan.complete',
  high: 'plan.col75',
  mid: 'plan.col50',
  low: 'plan.under50',
};

/** Title tone: green is "done, sell it"; the two in-progress columns are plain; the long tail
 *  recedes. */
const COLUMN_TITLE_TONE: Record<PlannerColumnId, string> = {
  complete: 'text-accent-green',
  high: 'text-ink',
  mid: 'text-ink',
  low: 'text-ink-dim',
};

/** Every column shows its top rows, then `Show N more`, which opens the whole column in a dialog.
 *  The board stays one screen tall instead of one column running down the page. */
const COLUMN_PREVIEW = 6;

/** A column: its section title over its grouped list. */
const COLUMN_CLASS = 'flex min-w-0 flex-col gap-2.5';

/**
 * The board never scrolls sideways. A container query, not a viewport breakpoint, because the
 * sidebar decides how wide the page is: four columns from 4 × 280px + gaps, two (a 2×2 board)
 * from 2 × 280px, one below that. 280px is the width a row's name, figure and actions need.
 */
const BOARD_GRID_CLASS =
  'grid grid-cols-1 items-start gap-4 @min-[576px]:grid-cols-2 @min-[1168px]:grid-cols-4';

function signedPlat(value: number | null): string {
  if (value === null) return '—';
  return `${value >= 0 ? '+' : ''}${formatPlat(value)}`;
}

function isCompleteSet(planner: PlannerSetEntry): boolean {
  return planner.totalPartsNeeded > 0 && planner.ownedPartsCount >= planner.totalPartsNeeded;
}


/** A finished set's action: list it, add the extra sets to its listing, or nothing to do. */
function SetSellAction({ planner, props }: { planner: PlannerSetEntry; props: SetPlannerProps }) {
  const { t } = useTranslation();
  const state = props.sellStateFor(planner);

  if (!state) {
    return <Skeleton type="button" className="w-auto" leafClassName="h-7 w-20" />;
  }

  // Not a button: there is nothing to press.
  if (state.kind === 'listed') {
    return (
      <Badge tone={state.hidden ? 'neutral' : 'green'}>
        {t(state.hidden ? 'opp.listedHidden' : 'opp.alreadyListed')}
      </Badge>
    );
  }

  if (state.kind === 'add') {
    const saving = props.addingSlug === planner.entry.slug;
    return (
      <Button
        variant="tinted"
        tone="green"
        shape="pill"
        size="sm"
        disabled={props.addingSlug !== null}
        onClick={() => props.onAddToListing(planner, state)}
        title={t('opp.addToListingHint', {
          price: state.order.yourPrice,
          from: state.order.quantity,
          to: state.order.quantity + state.count,
        })}
      >
        <i className="ti ti-tag" aria-hidden="true" />
        {saving ? t('common.saving') : t('opp.addToListing', { n: state.count })}
      </Button>
    );
  }

  return (
    <Button
      variant="tinted"
      tone="green"
      shape="pill"
      size="sm"
      onClick={() => props.onSellSet(planner)}
      title={t('opp.sellNowHint', { item: planner.entry.name })}
    >
      <i className="ti ti-tag" aria-hidden="true" />
      {t('opp.sellNow')}
    </Button>
  );
}

function PlannerRow({
  planner,
  props,
  onOpen,
}: {
  planner: PlannerSetEntry;
  props: SetPlannerProps;
  onOpen: () => void;
}) {
  const { t } = useTranslation();
  const complete = isCompleteSet(planner);
  const pct = planner.totalPartsNeeded
    ? Math.round((planner.ownedPartsCount / planner.totalPartsNeeded) * 100)
    : 0;
  const missing = planner.components.filter((state) => state.missingQuantity > 0);
  // Farm shows only when a relic you hold drops something you are missing: that is the "you may
  // not need to buy this" answer, and it carries you to the odds for exactly that part.
  const farmable = missing.find((state) => relicHintsFor(props.ownedRelicHints, state.component).length > 0);
  const watching = Boolean(props.recentlyAddedKeys[`set:${planner.entry.slug}`]);
  const profitNegative = planner.completionProfit !== null && planner.completionProfit < 0;

  return (
    <CardRow
      thumb={
        <ItemThumb
          src={resolveWfmAssetUrl(planner.entry.imagePath, planner.entry.slug)}
          fallback={planner.entry.name.slice(0, 2)}
          size="size-8"
        />
      }
    >
      <div className="flex items-start gap-2">
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <h3 className="min-w-0 text-sm leading-tight">
            {/* The group's frame clips the row square, so the stretched target is square too. */}
            <CardTarget onClick={onOpen} className="after:rounded-none focus-visible:after:ring-inset">
              {props.localizeName(planner.entry)}
            </CardTarget>
          </h3>
          <span className="truncate text-xs text-ink-dim tabular-nums">
            {complete
              ? t('card.sellsAt', { n: Math.round(planner.entry.recommendedSetExitPrice ?? 0) })
              : `${t('card.toFinish', { n: Math.round(planner.remainingInvestment ?? 0) })}${
                  planner.completionRoiPct === null ? '' : ` · ${Math.round(planner.completionRoiPct)}%`
                }`}
          </span>
        </div>
        <CardFigure
          label={t('opp.profit')}
          value={signedPlat(planner.completionProfit)}
          tone={profitNegative ? 'red' : 'green'}
          size="md"
        />
      </div>

      <div className="flex min-h-7 items-center gap-2">
        <span className="flex min-w-0 flex-1 items-center gap-x-2 text-xs text-ink-dim tabular-nums">
          {/* Plots `ownedPartsCount / totalPartsNeeded`: the value the column is bucketed on. */}
          <span className="h-1 w-12 shrink-0 overflow-hidden rounded-full bg-fill-hover" aria-hidden="true">
            <span
              className={cn('block h-full rounded-full', complete ? 'bg-accent-green' : 'bg-accent-blue')}
              style={{ width: `${pct}%` }}
            />
          </span>
          {/* The value share rides on the count's tooltip: beside Farm and Watch at a 280px
              column it could only show truncated. */}
          <span
            className="shrink-0"
            title={
              complete
                ? undefined
                : t('plan.valuePct', { pct: Math.round(planner.ownedValueRatio * 100) })
            }
          >
            <span className="font-semibold text-ink">{planner.ownedPartsCount}</span>/
            {planner.totalPartsNeeded}
          </span>
        </span>
        <CardRaised className="flex shrink-0 items-center gap-1.5">
          {complete ? (
            <SetSellAction planner={planner} props={props} />
          ) : (
            <>
              {farmable ? (
                <FarmChip
                  label={t('home.actFarm')}
                  title={t('opp.farmThisItemHint', { item: farmable.component.name })}
                  onClick={() => props.onFarmComponent(farmable.component)}
                  className="h-7"
                />
              ) : null}
              <Button
                variant="tinted"
                tone="primary"
                shape="pill"
                size="sm"
                className="px-3"
                disabled={watching}
                title={t('scan.addUnownedHint')}
                onClick={() => props.onWatchMissingSet(planner)}
              >
                {watching ? (
                  <>
                    <i className="ti ti-check" aria-hidden="true" />
                    {t('card.watching')}
                  </>
                ) : (
                  t('card.watch')
                )}
              </Button>
            </>
          )}
        </CardRaised>
      </div>
    </CardRow>
  );
}

/** A column's title, count and summed profit: over the column on the board, and atop its dialog. */
function ColumnHeading({
  id,
  entries,
  inDialog = false,
}: {
  id: PlannerColumnId;
  entries: PlannerSetEntry[];
  inDialog?: boolean;
}) {
  const { t } = useTranslation();
  const total = entries.reduce((sum, entry) => sum + (entry.completionProfit ?? 0), 0);
  const title = t(COLUMN_TITLE[id]);
  return (
    <>
      {inDialog ? (
        <DialogTitle className={COLUMN_TITLE_TONE[id]}>{title}</DialogTitle>
      ) : (
        <PanelTitle variant="section" className={COLUMN_TITLE_TONE[id]}>
          {title}
        </PanelTitle>
      )}
      <span className="text-sm text-ink-dim tabular-nums">{entries.length}</span>
      {entries.length > 0 ? (
        <span
          className={cn(
            'ml-auto text-sm font-semibold tabular-nums',
            total < 0 ? 'text-accent-red' : 'text-accent-green',
          )}
        >
          {signedPlat(total)}
        </span>
      ) : null}
    </>
  );
}

/** A column's rows in its grouped list. Complete's frame is green on the board and in the dialog. */
function PlannerGroup({
  id,
  entries,
  props,
  onOpen,
  footer,
}: {
  id: PlannerColumnId;
  entries: PlannerSetEntry[];
  props: SetPlannerProps;
  onOpen: (slug: string) => void;
  footer?: ReactNode;
}) {
  return (
    <Card variant="group" className={id === 'complete' ? 'border-accent-green/30' : undefined}>
      {entries.map((planner) => (
        <PlannerRow
          key={planner.entry.slug}
          planner={planner}
          props={props}
          onOpen={() => onOpen(planner.entry.slug)}
        />
      ))}
      {footer}
    </Card>
  );
}

function PlannerColumn({
  id,
  entries,
  props,
  onOpen,
  onShowAll,
}: {
  id: PlannerColumnId;
  entries: PlannerSetEntry[];
  props: SetPlannerProps;
  onOpen: (slug: string) => void;
  onShowAll: (id: PlannerColumnId) => void;
}) {
  const { t } = useTranslation();
  const hidden = entries.length - COLUMN_PREVIEW;

  return (
    <section className={COLUMN_CLASS} aria-label={t(COLUMN_TITLE[id])}>
      <header className="flex items-baseline gap-2 px-1">
        <ColumnHeading id={id} entries={entries} />
      </header>
      {entries.length === 0 ? (
        <p className="px-1 text-xs text-ink-faint">{t('plan.emptyColumn')}</p>
      ) : (
        <PlannerGroup
          id={id}
          entries={entries.slice(0, COLUMN_PREVIEW)}
          props={props}
          onOpen={onOpen}
          footer={
            hidden > 0 ? (
              <Button
                variant="ghost"
                className="h-10 w-full rounded-none border-t border-line-subtle text-accent-primary-soft hover:text-accent-primary-soft"
                onClick={() => onShowAll(id)}
              >
                {t('card.showMore', { n: hidden })}
              </Button>
            ) : null
          }
        />
      )}
    </section>
  );
}

/** The board's shape while the first load is out: four column grounds, card-height placeholders. */
function BoardSkeleton() {
  return (
    <div className="@container" aria-hidden="true">
      <div className={BOARD_GRID_CLASS}>
      {PLANNER_COLUMN_IDS.map((id) => (
        <div key={id} className={COLUMN_CLASS}>
          <div className="px-1">
            <Skeleton type="text" className="w-24" leafClassName="h-5" />
          </div>
          <div className="surface-raised flex flex-col overflow-hidden rounded-xl">
            {Array.from({ length: 3 }, (_, index) => (
              <div key={index} className="flex gap-3 px-3.5 pt-3">
                <Skeleton type="avatar" className="w-auto shrink-0" leafClassName="size-8 rounded-md" />
                <div className="flex min-w-0 flex-1 flex-col gap-2 border-b border-line-subtle pb-3">
                  <div className="flex items-start gap-2">
                    <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                      <Skeleton type="text" className="w-32" />
                      <Skeleton type="text" className="w-20" />
                    </div>
                    <Skeleton type="text" className="w-12 shrink-0" leafClassName="h-5" />
                  </div>
                  <Skeleton type="text" className="w-24" leafClassName="h-7" />
                </div>
              </div>
            ))}
          </div>
        </div>
      ))}
      </div>
    </div>
  );
}

export function SetPlanner(props: SetPlannerProps) {
  const { t } = useTranslation();
  const { gate, summary } = props;
  /** The set whose dialog is open. A dialog over the board, not a sub-view. */
  const [openSlug, setOpenSlug] = useState<string | null>(null);
  /** The column whose full list is open. `open` is apart from `id` so the list stays rendered
   *  while the dialog animates out. */
  const [allRows, setAllRows] = useState<{ id: PlannerColumnId; open: boolean } | null>(null);
  const columns = buildPlannerColumns(props.entries);
  const openPlanner = openSlug
    ? (props.entries.find((planner) => planner.entry.slug === openSlug) ?? null)
    : null;

  const renderGate = () => {
    switch (gate.kind) {
      case 'loading':
        return <BoardSkeleton />;
      case 'noScan':
        return (
          <EmptyState
            icon="ti-radar"
            title={t('opp.runArbitrageFirst')}
            detail={t('opp.arbitrageNeedScan')}
            action={
              <Button variant="secondary" size="sm" onClick={props.onOpenScanners}>
                {t('opp.openScanners')}
              </Button>
            }
          />
        );
      case 'noOwnedParts':
        return (
          <EmptyState
            icon="ti-box"
            title={t('opp.addOwnedParts')}
            detail={t('opp.ownedPartsDrawerDesc')}
          />
        );
      default:
        return null;
    }
  };

  const hasSummary = summary.profitableSetCount > 0;
  const targetKey = (part: SetPartState) =>
    `${openPlanner?.entry.slug ?? ''}:${part.component.slug}`;
  const watchParts = (parts: SetPartState[]) => {
    if (!openPlanner) return;
    for (const part of parts) {
      props.onAddToWatchlist(part.component, openPlanner.entry.slug, part.missing);
    }
  };

  const setDialog = (
    <SetDetailDialog
      entry={openPlanner?.entry ?? null}
      onClose={() => setOpenSlug(null)}
      ownedQuantity={(slug) =>
        openPlanner?.components.find((state) => state.component.slug === slug)?.ownedQuantity ?? 0
      }
      figures={
        openPlanner
          ? {
              costLabel: t('set.costToFinish'),
              cost: openPlanner.remainingInvestment,
              profitLabel: t('opp.profit'),
              profit: openPlanner.completionProfit,
              roi: openPlanner.completionRoiPct,
            }
          : null
      }
      pricedAt={props.pricedAt}
      targetFor={(part) => props.targetInputs[targetKey(part)] ?? props.defaultTargetFor(part.component)}
      onTargetChange={(part, value) => {
        if (openPlanner) props.onTargetChange(part.component, value, openPlanner.entry.slug);
      }}
      onWatch={(part) => watchParts([part])}
      isWatching={(part) => Boolean(props.recentlyAddedKeys[targetKey(part)])}
      onWatchAll={watchParts}
      onWatchMissing={watchParts}
      relicHints={props.ownedRelicHints}
      onFarm={(part) => props.onFarmComponent(part.component)}
      sellControl={
        openPlanner && isCompleteSet(openPlanner) ? (
          <SetSellAction planner={openPlanner} props={props} />
        ) : undefined
      }
    />
  );

  return (
    <div className="flex flex-col gap-4 p-4">
      {/* The headline. These four figures are the answer the page exists to give — what you are
          close to, what finishing costs, and what it returns — so they get `Stat`'s typographic
          jump rather than a line of meta text.
          Rendered for the whole `ready` state, zeros included: a strip that appears only once the
          numbers turn positive moves the board under the user's cursor the moment a scan lands. */}
      {gate.kind === 'ready' ? (
        <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
          <Stat
            label={t('opp.profitableSets')}
            value={String(summary.profitableSetCount)}
            icon="ti-target"
            tone={hasSummary ? 'neutral' : 'muted'}
          />
          <Stat
            label={t('opp.investment')}
            value={formatPlat(summary.expectedInvestment)}
            icon="ti-shopping-cart"
            tone={hasSummary ? 'neutral' : 'muted'}
          />
          <Stat
            label={t('mkt.exit')}
            value={formatPlat(summary.expectedValue)}
            icon="ti-tag"
            tone={hasSummary ? 'neutral' : 'muted'}
          />
          <Stat
            label={t('opp.profit')}
            // Whole platinum: a headline figure carrying `.0` reads as precision it does not have.
            value={`${summary.expectedProfit >= 0 ? '+' : ''}${formatPlat(summary.expectedProfit)}`}
            icon="ti-trending-up"
            tone={hasSummary ? 'positive' : 'muted'}
          />
        </div>
      ) : null}

      {props.errorMessage ? (
        <p role="alert" className="rounded-md border border-accent-red/25 bg-accent-red/8 px-2.5 py-2 text-xs text-accent-red">
          {props.errorMessage}
        </p>
      ) : null}

      {gate.kind !== 'ready' ? (
        renderGate()
      ) : (
        <div className="@container">
          <div className={BOARD_GRID_CLASS}>
            {PLANNER_COLUMN_IDS.map((id) => (
              <PlannerColumn
                key={id}
                id={id}
                entries={columns[id]}
                props={props}
                onOpen={setOpenSlug}
                onShowAll={(column) => setAllRows({ id: column, open: true })}
              />
            ))}
          </div>
        </div>
      )}

      {/* A whole column. The set dialog opens nested inside it, so closing a set returns to this
          list rather than to the board. */}
      <Dialog
        open={allRows?.open ?? false}
        onOpenChange={(next) => {
          if (!next) setAllRows((current) => (current ? { ...current, open: false } : null));
        }}
      >
        {allRows ? (
          <DialogContent className="max-w-[480px] gap-0 p-0">
            <header className="flex shrink-0 items-baseline gap-2 pt-5 pr-14 pb-3 pl-5">
              <ColumnHeading id={allRows.id} entries={columns[allRows.id]} inDialog />
            </header>
            <div className="min-h-0 overflow-y-auto px-4 pb-4">
              <PlannerGroup id={allRows.id} entries={columns[allRows.id]} props={props} onOpen={setOpenSlug} />
            </div>
            {allRows.open ? setDialog : null}
          </DialogContent>
        ) : null}
      </Dialog>

      {allRows?.open ? null : setDialog}
    </div>
  );
}
