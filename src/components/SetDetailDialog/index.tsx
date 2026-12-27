import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { Metric } from '@/components/ui/metric';
import { PanelWell } from '@/components/ui/panel';
import { cn } from '@/lib/utils';

import { FarmChip } from '../FarmActions';
import { ItemName } from '../ItemName';
import { ItemThumb } from '../ListRow';
import { ConfidenceText } from '../OpportunityCard';
import { useTranslation } from '../../i18n';
import { withSlot } from '../../i18n/slot';
import { formatElapsedTime } from '../../lib/dateTime';
import { tConfidence } from '../../lib/healthLabels';
import {
  relicHintsFor,
  setHoldings,
  setParts,
  type OwnedRelicHint,
  type SetPartState,
} from '../../lib/setCards';
import { resolveWfmAssetUrl } from '../../lib/wfmAssets';
import { useAppStore } from '../../stores/useAppStore';
import type { ArbitrageScannerSetEntry } from '../../types';

/**
 * One popup for a set, opened from a Scanners card and from a Set planner card (design pass
 * 2026-12, mock "Set detail dialog").
 *
 * It replaces two expanded bodies that answered the same question differently: Scanners'
 * component rows (`ScanItemRow`) and the planner's missing/owned groups. Header → four figures in a
 * well → one meta line with provenance → **To buy** (what you are short of, with the two ways to
 * get it: watch at a target, or farm it from relics you hold) → **Held** (compact) → footer verbs.
 *
 * The caller decides what the figures are (Scanners: buy-in / margin; planner: cost to finish /
 * profit) and owns the watchlist writes, so each surface keeps its own feedback keys and target
 * inputs; everything else — what you hold, what is missing, the value share — is computed here from
 * one rule (`lib/setCards`), so the two entry points can never disagree.
 */

export type SetDetailFigures = {
  costLabel: string;
  cost: number | null;
  profitLabel: string;
  profit: number | null;
  roi: number | null;
};

export type SetDetailDialogProps = {
  /** The set to show; `null` closes the dialog. */
  entry: ArbitrageScannerSetEntry | null;
  onClose: () => void;
  ownedQuantity: (slug: string) => number;
  figures: SetDetailFigures | null;
  /** When these prices were computed — the provenance rule. */
  pricedAt: string | null;

  targetFor: (part: SetPartState) => string;
  onTargetChange: (part: SetPartState, value: string) => void;
  onWatch: (part: SetPartState) => void;
  isWatching: (part: SetPartState) => boolean;
  onWatchAll: (parts: SetPartState[]) => void;
  onWatchMissing: (parts: SetPartState[]) => void;

  relicHints: Map<string, OwnedRelicHint[]>;
  /** Opens What to farm with the part searched. The dialog closes itself first. */
  onFarm: (part: SetPartState) => void;

  /** The planner's Sell now / Already listed / +N control, for a complete set. */
  sellControl?: React.ReactNode;
};

function plat(value: number | null): string {
  return value === null ? '—' : `${Math.round(value)}p`;
}

function signedPlat(value: number | null): string {
  return value === null ? '—' : `${value > 0 ? '+' : ''}${Math.round(value)}p`;
}

/** `2–4p` rather than `2p–4p`: one unit for one range. */
export function formatZone(low: number | null, high: number | null): string {
  if (low === null && high === null) return '—';
  if (low === null || high === null || Math.round(low) === Math.round(high)) {
    return plat(low ?? high);
  }
  return `${Math.round(low)}–${Math.round(high)}p`;
}

/** The set dialog's big figure: a mono micro-label over a 20px value. */
function Figure({
  label,
  value,
  tone,
}: {
  label: string;
  value: string;
  tone?: 'green' | 'red';
}) {
  return (
    <span className="flex min-w-0 flex-col gap-1">
      <span className="truncate font-mono text-xs text-ink-dim">
        {label}
      </span>
      <span
        className={cn(
          'font-mono text-xl leading-none font-bold tabular-nums',
          tone === 'green' ? 'text-accent-green' : tone === 'red' ? 'text-accent-red' : 'text-ink',
        )}
      >
        {value}
      </span>
    </span>
  );
}

/** Held count in colour, requirement quiet: the shortfall rule (`ELEMENTS.md` §7). */
export function HeldOfTotal({ held, total }: { held: number; total: number }) {
  return (
    <span className="font-mono tabular-nums">
      <span className={cn('font-bold', held > 0 ? 'text-accent-green' : 'text-ink-dim')}>{held}</span>
      <span className="text-ink-dim">/{total}</span>
    </span>
  );
}

function ToBuyRow({
  part,
  props,
}: {
  part: SetPartState;
  props: SetDetailDialogProps;
}) {
  const { t } = useTranslation();
  const { component } = part;
  const hints = relicHintsFor(props.relicHints, component);
  const relicCount = hints.reduce((sum, hint) => sum + hint.totalCount, 0);
  const target = props.targetFor(part);
  const watching = props.isWatching(part);
  const needed = part.held + part.missing;

  return (
    <div className="flex flex-wrap items-center gap-3.5 rounded-lg border border-line-strong bg-bg-elevated p-3">
      <ItemThumb
        src={resolveWfmAssetUrl(component.imagePath, component.slug)}
        fallback={component.name.slice(0, 2)}
        size="size-10"
      />
      <div className="flex min-w-40 flex-1 flex-col gap-1.5">
        <span className="truncate text-sm font-semibold text-ink">
          {needed > 1 ? <span className="font-mono text-ink-dim">{needed}× </span> : null}
          <ItemName
            name={component.name}
            slug={component.slug}
            wfmId={component.itemKey ?? undefined}
            imagePath={component.imagePath}
          />
        </span>
        {relicCount > 0 ? (
          <FarmChip
            label={t('set.farmRelics', { n: relicCount })}
            title={t('opp.farmThisItemHint', { item: component.name })}
            onClick={() => {
              props.onClose();
              props.onFarm(part);
            }}
          />
        ) : null}
      </div>
      <Metric
        label={t('opp.buyZone')}
        value={formatZone(component.recommendedEntryLow, component.recommendedEntryHigh)}
      />
      <Metric label={t('set.held')} value={<HeldOfTotal held={part.held} total={needed} />} />
      <label className="flex flex-col gap-1">
        <span className="font-mono text-xs text-ink-dim">
          {t('wl.target')}
        </span>
        <Input
          type="number"
          min={1}
          step={1}
          className="h-7 w-16 text-right font-mono tabular-nums"
          value={target}
          onChange={(event) => props.onTargetChange(part, event.target.value)}
          aria-label={t('wl.targetPriceFor', { item: component.name })}
        />
      </label>
      <Button
        variant="outline"
        size="sm"
        className="self-end"
        disabled={watching || !component.itemKey || !target.trim()}
        onClick={() => props.onWatch(part)}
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
    </div>
  );
}

export function SetDetailDialog(props: SetDetailDialogProps) {
  const { entry } = props;
  return (
    <Dialog
      open={entry !== null}
      onOpenChange={(open) => {
        if (!open) props.onClose();
      }}
    >
      {/* Keyed on the set: a fresh dialog per set, so focus and scroll start at the top. */}
      {entry ? <SetDetailBody key={entry.slug} entry={entry} props={props} /> : null}
    </Dialog>
  );
}

function SetDetailBody({
  entry,
  props,
}: {
  entry: ArbitrageScannerSetEntry;
  props: SetDetailDialogProps;
}) {
  const { t } = useTranslation();
  const openItemInQuickView = useAppStore((state) => state.openItemInQuickView);

  const parts = setParts(entry.components, props.ownedQuantity);
  const holdings = setHoldings(parts);
  const toBuy = parts.filter((part) => part.missing > 0);
  const held = parts.filter((part) => part.missing === 0);
  const pct = holdings.total > 0 ? Math.round((holdings.held / holdings.total) * 100) : 0;
  const figures = props.figures;
  // The sales are often newer than the scan that found the set.
  const pricedAt = entry.pricedAt ?? props.pricedAt;

  return (
    <DialogContent className="max-w-[720px] gap-0 p-0">
      <header className="flex items-center gap-3.5 px-5 pt-[18px] pb-3.5 pr-12">
        <ItemThumb
          src={resolveWfmAssetUrl(entry.imagePath, entry.slug)}
          fallback={entry.name.slice(0, 2)}
          size="size-13"
        />
        <div className="flex min-w-0 flex-1 flex-col gap-1.5">
          <DialogTitle className="text-base">{entry.name}</DialogTitle>
          <DialogDescription className="flex items-center gap-2.5 text-xs text-ink-dim">
            <span
              className="h-1 w-36 shrink-0 overflow-hidden rounded-full bg-line-strong"
              aria-hidden="true"
            >
              <span
                className={cn(
                  'block h-full rounded-full',
                  pct >= 100 ? 'bg-accent-green' : 'bg-accent-blue',
                )}
                style={{ width: `${pct}%` }}
              />
            </span>
            <span className="tabular-nums">
              {withSlot(
                t('set.partsHeld', { total: holdings.total }),
                'held',
                <span className="font-mono font-bold text-ink">{holdings.held}</span>,
              )}
              {' · '}
              {t('set.valueHeld', { pct: Math.round(holdings.valueRatio * 100) })}
            </span>
          </DialogDescription>
        </div>
      </header>

      <div className="flex min-h-0 flex-col overflow-y-auto">
        {figures ? (
          <PanelWell className="mx-5 grid grid-cols-4 gap-3 rounded-lg px-4 py-3.5">
            <Figure label={figures.costLabel} value={plat(figures.cost)} />
            <Figure label={t('set.sellsAt')} value={plat(entry.recommendedSetExitPrice)} />
            <Figure
              label={figures.profitLabel}
              value={signedPlat(figures.profit)}
              tone={figures.profit === null ? undefined : figures.profit >= 0 ? 'green' : 'red'}
            />
            <Figure
              label={t('scan.roi')}
              value={figures.roi === null ? '—' : `${Math.round(figures.roi)}%`}
              tone={figures.roi === null ? undefined : figures.roi >= 0 ? 'green' : 'red'}
            />
          </PanelWell>
        ) : null}

        {/* One meta line: the facts that qualify the figures, and how old they are. */}
        <div className="flex flex-wrap items-center gap-x-5 gap-y-1 px-5 pt-2.5 pb-1 font-mono text-xs text-ink-dim tabular-nums">
          <span>
            {t('scan.exitZone')}{' '}
            <span className="text-ink">{formatZone(entry.setExitLow, entry.setExitHigh)}</span>
          </span>
          <span>
            {t('scan.liquidity')}{' '}
            <span className="text-ink">{Math.round(entry.liquidityScore)}%</span>
          </span>
          <ConfidenceText
            level={entry.confidenceSummary.level}
            text={tConfidence(t, entry.confidenceSummary)}
            className="text-xs"
          />
          {pricedAt ? (
            <span className="ml-auto">
              {t('set.pricedAgo', { time: formatElapsedTime(pricedAt) })}
            </span>
          ) : null}
        </div>

        {toBuy.length > 0 ? (
          <section className="flex flex-col gap-2 px-5 pt-4">
            <h3 className="text-xs font-semibold text-ink-soft">
              {t('set.toBuy')}{' '}
              <span className="font-mono text-ink-dim tabular-nums">{toBuy.length}</span>
            </h3>
            {toBuy.map((part) => (
              <ToBuyRow key={part.component.slug} part={part} props={props} />
            ))}
          </section>
        ) : null}

        {held.length > 0 ? (
          <section className="flex flex-col gap-2 px-5 pt-4">
            <h3 className="text-xs font-semibold text-ink-soft">
              {t('set.held')}{' '}
              <span className="font-mono text-ink-dim tabular-nums">{held.length}</span>
            </h3>
            <div className="grid grid-cols-2 gap-1.5">
              {held.map((part) => (
                <div
                  key={part.component.slug}
                  className="flex min-w-0 items-center gap-2.5 rounded-md bg-bg-panel px-2.5 py-2"
                >
                  <ItemThumb
                    src={resolveWfmAssetUrl(part.component.imagePath, part.component.slug)}
                    fallback={part.component.name.slice(0, 2)}
                    size="size-7"
                  />
                  <span className="min-w-0 flex-1 truncate text-xs text-ink-soft">
                    <ItemName
                      name={part.component.name}
                      slug={part.component.slug}
                      wfmId={part.component.itemKey ?? undefined}
                      imagePath={part.component.imagePath}
                    />
                  </span>
                  <span className="text-xs">
                    <HeldOfTotal held={part.held} total={part.held + part.missing} />
                  </span>
                </div>
              ))}
            </div>
          </section>
        ) : null}
      </div>

      <footer className="mt-2 flex flex-wrap items-center gap-2 p-5">
        <Button
          variant="ghost"
          size="default"
          onClick={() => {
            props.onClose();
            void openItemInQuickView({ name: entry.name, slug: entry.slug }, 'market');
          }}
        >
          {t('set.openInMarket')}
        </Button>
        <span className="flex-1" />
        {props.sellControl}
        <Button variant="outline" onClick={() => props.onWatchAll(parts)}>
          {t('scan.addAll')}
          <span className="font-mono text-ink-dim tabular-nums">{parts.length}</span>
        </Button>
        <Button
          variant="secondary"
          className="border-line-strong font-semibold"
          disabled={toBuy.length === 0}
          title={toBuy.length === 0 ? t('scan.allOwned') : t('scan.addUnownedHint')}
          onClick={() => props.onWatchMissing(toBuy)}
        >
          {t('scan.addUnowned')}
          <span className="font-mono text-ink-dim tabular-nums">{toBuy.length}</span>
        </Button>
      </footer>
    </DialogContent>
  );
}
