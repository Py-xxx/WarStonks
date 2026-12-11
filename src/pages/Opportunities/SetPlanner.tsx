import { useState } from 'react';

import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card, CardFigure, CardRaised, CardTarget } from '@/components/ui/card';
import { EmptyState } from '@/components/ui/empty-state';
import { Panel } from '@/components/ui/panel';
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
 * a compact `Card` whose name opens `SetDetailDialog`, which replaced the old accordion body: one
 * dialog answers "what am I short of, and how do I get it" for Scanners and the planner alike.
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

/** Tone dot: green is "done, sell it"; blue is progress; the long tail recedes. */
const COLUMN_DOT: Record<PlannerColumnId, string> = {
  complete: 'bg-accent-green',
  high: 'bg-accent-blue',
  mid: 'bg-accent-blue',
  low: 'bg-ink-faint',
};

/** Under 50% is the long tail: its top few, then `Show N more`. */
const LOW_COLUMN_PREVIEW = 4;

/** Column ground: one step below the cards (`bg-surface` under `bg-elevated`). The ~280px floor is
 *  what makes the board scroll sideways instead of squeezing names on a narrow window. */
const COLUMN_CLASS = 'min-w-[280px] flex-1 basis-0 gap-2 bg-bg-surface p-1';

function signedPlat(value: number | null): string {
  if (value === null) return '—';
  return `${value >= 0 ? '+' : ''}${formatPlat(value)}`;
}

function isCompleteSet(planner: PlannerSetEntry): boolean {
  return planner.totalPartsNeeded > 0 && planner.ownedPartsCount >= planner.totalPartsNeeded;
}

const SELL_BUTTON_CLASS =
  'h-7 border-accent-green/40 bg-accent-green/15 text-[11px] font-semibold text-accent-green tabular-nums hover:bg-accent-green/25';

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
        variant="secondary"
        size="sm"
        disabled={props.addingSlug !== null}
        onClick={() => props.onAddToListing(planner, state)}
        title={t('opp.addToListingHint', {
          price: state.order.yourPrice,
          from: state.order.quantity,
          to: state.order.quantity + state.count,
        })}
        className={SELL_BUTTON_CLASS}
      >
        <i className="ti ti-tag" aria-hidden="true" />
        {saving ? t('common.saving') : t('opp.addToListing', { n: state.count })}
      </Button>
    );
  }

  return (
    <Button
      variant="secondary"
      size="sm"
      onClick={() => props.onSellSet(planner)}
      title={t('opp.sellNowHint', { item: planner.entry.name })}
      className={SELL_BUTTON_CLASS}
    >
      <i className="ti ti-tag" aria-hidden="true" />
      {t('opp.sellNow')}
    </Button>
  );
}

function PlannerCard({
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
    <Card
      interactive
      className={cn(
        'gap-2.5 p-3',
        complete ? 'border-accent-green/45 hover:border-accent-green/60' : null,
      )}
    >
      <div className="flex items-center gap-2.5">
        <ItemThumb
          src={resolveWfmAssetUrl(planner.entry.imagePath, planner.entry.slug)}
          fallback={planner.entry.name.slice(0, 2)}
          size="size-8"
        />
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <h3 className="min-w-0 text-[13px] leading-tight">
            <CardTarget onClick={onOpen}>{props.localizeName(planner.entry)}</CardTarget>
          </h3>
          <span className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-0.5 font-mono text-[11px] text-ink-dim tabular-nums">
            {/* Plots `ownedPartsCount / totalPartsNeeded`: the value the column is bucketed on. */}
            <span className="h-[3px] w-14 shrink-0 overflow-hidden rounded-full bg-bg-base" aria-hidden="true">
              <span
                className={cn('block h-full rounded-full', complete ? 'bg-accent-green' : 'bg-accent-blue')}
                style={{ width: `${pct}%` }}
              />
            </span>
            <span className="shrink-0">
              <span className="font-bold text-ink">{planner.ownedPartsCount}</span>/
              {planner.totalPartsNeeded}
            </span>
            {complete ? null : (
              <span>
                · {t('plan.valuePct', { pct: Math.round(planner.ownedValueRatio * 100) })}
              </span>
            )}
          </span>
        </div>
        <CardFigure
          label={t('opp.profit')}
          value={signedPlat(planner.completionProfit)}
          tone={profitNegative ? 'red' : 'green'}
          size="md"
        />
      </div>

      <div className="flex min-h-6 items-center gap-2">
        <span className="min-w-0 flex-1 font-mono text-[11px] text-ink-dim tabular-nums">
          {complete
            ? t('card.sellsAt', { n: Math.round(planner.entry.recommendedSetExitPrice ?? 0) })
            : `${t('card.toFinish', { n: Math.round(planner.remainingInvestment ?? 0) })}${
                planner.completionRoiPct === null ? '' : ` · ${Math.round(planner.completionRoiPct)}%`
              }`}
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
                />
              ) : null}
              <Button
                variant="outline"
                size="sm"
                className="h-7"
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
    </Card>
  );
}

function PlannerColumn({
  id,
  entries,
  props,
  onOpen,
}: {
  id: PlannerColumnId;
  entries: PlannerSetEntry[];
  props: SetPlannerProps;
  onOpen: (slug: string) => void;
}) {
  const { t } = useTranslation();
  // Local, not navigation: it only reveals more of the same column.
  const [expanded, setExpanded] = useState(false);
  const limited = id === 'low' && !expanded && entries.length > LOW_COLUMN_PREVIEW;
  const visible = limited ? entries.slice(0, LOW_COLUMN_PREVIEW) : entries;
  const total = entries.reduce((sum, entry) => sum + (entry.completionProfit ?? 0), 0);

  return (
    <Panel className={COLUMN_CLASS} aria-label={t(COLUMN_TITLE[id])}>
      <header className="flex items-baseline gap-2 px-2.5 pt-2 pb-1">
        <span className={cn('size-2 shrink-0 self-center rounded-full', COLUMN_DOT[id])} aria-hidden="true" />
        <h2 className="text-[13px] font-semibold text-ink">{t(COLUMN_TITLE[id])}</h2>
        <span className="font-mono text-[11px] text-ink-dim tabular-nums">{entries.length}</span>
        {entries.length > 0 ? (
          <span
            className={cn(
              'ml-auto font-mono text-[11px] tabular-nums',
              total < 0 ? 'text-accent-red' : 'text-accent-green',
            )}
          >
            {signedPlat(total)}
          </span>
        ) : null}
      </header>
      {visible.length === 0 ? (
        <p className="px-2.5 pb-2 text-[11px] text-ink-faint">{t('plan.emptyColumn')}</p>
      ) : (
        visible.map((planner) => (
          <PlannerCard
            key={planner.entry.slug}
            planner={planner}
            props={props}
            onOpen={() => onOpen(planner.entry.slug)}
          />
        ))
      )}
      {limited ? (
        <Button variant="ghost" size="sm" className="text-ink-dim" onClick={() => setExpanded(true)}>
          {t('card.showMore', { n: entries.length - LOW_COLUMN_PREVIEW })}
        </Button>
      ) : null}
    </Panel>
  );
}

/** The board's shape while the first load is out: four column grounds, card-height placeholders. */
function BoardSkeleton() {
  return (
    <div className="flex items-start gap-3 overflow-x-auto" aria-hidden="true">
      {PLANNER_COLUMN_IDS.map((id) => (
        <Panel key={id} className={COLUMN_CLASS}>
          <div className="px-2.5 pt-2 pb-1">
            <Skeleton type="text" className="w-24" />
          </div>
          {Array.from({ length: 3 }, (_, index) => (
            <div
              key={index}
              className="flex items-center gap-2.5 rounded-lg border border-line-strong bg-bg-elevated p-3 shadow-card"
            >
              <Skeleton type="avatar" className="w-auto shrink-0" leafClassName="size-8 rounded-md" />
              <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                <Skeleton type="text" className="w-32" />
                <Skeleton type="text" className="w-20" />
              </div>
              <Skeleton type="text" className="w-12 shrink-0" leafClassName="h-5" />
            </div>
          ))}
        </Panel>
      ))}
    </div>
  );
}

export function SetPlanner(props: SetPlannerProps) {
  const { t } = useTranslation();
  const { gate, summary } = props;
  /** The set whose dialog is open. A dialog over the board, not a sub-view. */
  const [openSlug, setOpenSlug] = useState<string | null>(null);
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
        <p role="alert" className="rounded-md border border-accent-red/25 bg-accent-red/8 px-2.5 py-2 text-[11px] text-accent-red">
          {props.errorMessage}
        </p>
      ) : null}

      {gate.kind !== 'ready' ? (
        renderGate()
      ) : (
        // Below 4 × 280px + gaps the board scrolls sideways rather than wrapping or squeezing.
        <div className="flex items-start gap-3 overflow-x-auto pb-1">
          {PLANNER_COLUMN_IDS.map((id) => (
            <PlannerColumn key={id} id={id} entries={columns[id]} props={props} onOpen={setOpenSlug} />
          ))}
        </div>
      )}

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
    </div>
  );
}
