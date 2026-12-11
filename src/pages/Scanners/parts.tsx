/**
 * Scanners' cards and dialogs (design pass 2026-12, `.claude/design/design-pass-2026-12-cards.md`).
 *
 * Both tabs are card grids now: a card is a decision you can take in at a glance, with its rank,
 * the figure it is ranked on, and one action on its face. The detail that used to live in an
 * expanded row opens in a dialog — `SetDetailDialog` for a set (shared with the Set planner), the
 * relic dialog below for a relic.
 *
 * Retired with the rows: `ScanPill` (confidence is plain text on a card, the `OpportunityConfidence`
 * treatment — the pill existed only for the inline-in-a-row-title case), `ScanItemRow`, `ScanGroup`
 * and `ScanSummary` (whose "best margin / best ROI" were row 1's numbers, not the best).
 */
import { Button } from '@/components/ui/button';
import {
  Card,
  CardFigure,
  CardRaised,
  CardTarget,
  CardWell,
} from '@/components/ui/card';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { Metric } from '@/components/ui/metric';
import { cn } from '@/lib/utils';

import { FarmThisButton } from '../../components/FarmActions';
import { ItemName } from '../../components/ItemName';
import { ItemThumb } from '../../components/ListRow';
import { ConfidenceText } from '../../components/OpportunityCard';
import { formatZone } from '../../components/SetDetailDialog';
import { useTranslation } from '../../i18n';
import type { TranslationKey } from '../../i18n/en';
import { withSlot } from '../../i18n/slot';
import { tConfidence } from '../../lib/healthLabels';
import {
  relicSummaryAt,
  type ArbitrageSortKey,
  type RelicSortKey,
} from '../../lib/setCards';
import { resolveWfmAssetUrl } from '../../lib/wfmAssets';
import type {
  ArbitrageScannerSetEntry,
  OwnedRelicEntry,
  RelicRefinementChanceProfile,
  RelicRoiDropEntry,
  RelicRoiEntry,
} from '../../types';

/* ------------------------------------------------------------- formatting */

export function formatPlat(value: number | null): string {
  return value === null ? '—' : `${Math.round(value)}p`;
}

export function formatSignedPlat(value: number | null): string {
  return value === null ? '—' : `${value > 0 ? '+' : ''}${Math.round(value)}p`;
}

export function formatPlatPrecise(value: number | null): string {
  return value === null ? '—' : `${value.toFixed(2).replace(/\.?0+$/, '')}p`;
}

export function formatPercent(value: number | null): string {
  return value === null ? '—' : `${Math.round(value)}%`;
}

export function formatChance(value: number | null): string {
  if (value === null) return '—';
  const decimals = value >= 1 ? 2 : 3;
  return `${value.toFixed(decimals).replace(/\.?0+$/, '')}%`;
}

export type RelicRefinementKey = 'intact' | 'exceptional' | 'flawless' | 'radiant';
export const RELIC_REFINEMENT_KEYS: RelicRefinementKey[] = [
  'intact',
  'exceptional',
  'flawless',
  'radiant',
];
export const RELIC_REFINEMENT_LABEL_KEYS: Record<RelicRefinementKey, TranslationKey> = {
  intact: 'refine.intact',
  exceptional: 'refine.exceptional',
  flawless: 'refine.flawless',
  radiant: 'refine.radiant',
};

export function chanceForRefinement(
  profile: RelicRefinementChanceProfile,
  refinement: RelicRefinementKey,
): number | null {
  return profile[refinement] ?? null;
}

/** Chance × the middle of the optimal exit: what a drop adds to one run on average. */
export function dropExpectedValue(
  drop: RelicRoiDropEntry,
  refinement: RelicRefinementKey,
): number | null {
  const chance = chanceForRefinement(drop.chanceProfile, refinement);
  const exit =
    drop.recommendedExitLow !== null && drop.recommendedExitHigh !== null
      ? (drop.recommendedExitLow + drop.recommendedExitHigh) / 2
      : drop.recommendedExitPrice;
  return chance !== null && exit !== null ? (Math.max(0, chance) / 100) * exit : null;
}

/* ------------------------------------------------------------------ labels */

export const ARBITRAGE_SORT_LABEL: Record<ArbitrageSortKey, TranslationKey> = {
  score: 'scan.score',
  margin: 'scan.margin',
  roi: 'scan.roi',
  liquidity: 'scan.liquidity',
};

export const RELIC_SORT_LABEL: Record<RelicSortKey, TranslationKey> = {
  score: 'scan.score',
  runValue: 'scan.runValue',
  liquidity: 'scan.liquidity',
};

/* ---------------------------------------------------------------- toolbar */

/** The search box at the head of the toolbar. Renders whatever the result count is: it used to
 *  live inside `results.length > 0`, so an empty search removed the box that caused it. */
export function ScanSearch({
  value,
  placeholder,
  onChange,
}: {
  value: string;
  placeholder: string;
  onChange: (value: string) => void;
}) {
  return (
    <span className="relative flex min-w-48 flex-[0_1_360px] items-center">
      <i
        className="ti ti-search pointer-events-none absolute left-2.5 text-sm text-ink-dim"
        aria-hidden="true"
      />
      <Input
        type="search"
        className="h-8 pl-8"
        value={value}
        placeholder={placeholder}
        aria-label={placeholder}
        onChange={(event) => onChange(event.target.value)}
      />
    </span>
  );
}

/** The result's position in the chosen sort. Top three in full ink; the rest recede. */
export function ScanRank({ index }: { index: number }) {
  return (
    <span
      className={cn(
        'grid h-5.5 min-w-[30px] shrink-0 place-items-center rounded-sm bg-bg-base px-1',
        'font-mono text-[11px] font-bold tabular-nums',
        index < 3 ? 'text-ink' : 'text-ink-dim',
      )}
    >
      #{index + 1}
    </span>
  );
}

/* --------------------------------------------------------- arbitrage card */

function arbitrageFigure(entry: ArbitrageScannerSetEntry, key: ArbitrageSortKey) {
  switch (key) {
    case 'margin':
      return {
        value: formatSignedPlat(entry.grossMargin),
        tone: (entry.grossMargin ?? 0) < 0 ? ('red' as const) : ('green' as const),
      };
    case 'roi':
      return {
        value: formatPercent(entry.roiPct),
        tone: (entry.roiPct ?? 0) < 0 ? ('red' as const) : ('green' as const),
      };
    case 'liquidity':
      return { value: `${Math.round(entry.liquidityScore)}%`, tone: 'neutral' as const };
    default:
      return { value: String(Math.round(entry.arbitrageScore)), tone: 'neutral' as const };
  }
}

export function ArbitrageCard({
  entry,
  rank,
  sort,
  held,
  total,
  missingCount,
  watching,
  onOpen,
  onWatchMissing,
}: {
  entry: ArbitrageScannerSetEntry;
  rank: number;
  sort: ArbitrageSortKey;
  held: number;
  total: number;
  /** Parts short of the set requirement — what `Watch N` adds. */
  missingCount: number;
  watching: boolean;
  onOpen: () => void;
  onWatchMissing: () => void;
}) {
  const { t } = useTranslation();
  const figure = arbitrageFigure(entry, sort);
  // The well shows the three metrics the big figure is not.
  const others = (['score', 'margin', 'roi', 'liquidity'] as ArbitrageSortKey[]).filter(
    (key) => key !== sort,
  );

  return (
    <Card interactive>
      <div className="flex items-start gap-2.5">
        <ScanRank index={rank} />
        <ItemThumb
          src={resolveWfmAssetUrl(entry.imagePath, entry.slug)}
          fallback={entry.name.slice(0, 2)}
          size="size-10"
        />
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <h3 className="min-w-0 text-sm leading-tight">
            <CardTarget onClick={onOpen}>{entry.name}</CardTarget>
          </h3>
          <ConfidenceText
            level={entry.confidenceSummary.level}
            text={tConfidence(t, entry.confidenceSummary)}
            className="self-start"
          />
        </div>
        <CardFigure label={t(ARBITRAGE_SORT_LABEL[sort])} value={figure.value} tone={figure.tone} />
      </div>

      <CardWell>
        <div className="flex items-center gap-2.5 font-mono tabular-nums">
          <span className="text-[9px] tracking-[0.07em] text-ink-dim uppercase">
            {t('scan.buyIn')}
          </span>
          <span className="text-[15px] font-bold text-ink">{formatPlat(entry.basketEntryCost)}</span>
          <i className="ti ti-arrow-right text-sm text-ink-faint" aria-hidden="true" />
          <span className="text-[9px] tracking-[0.07em] text-ink-dim uppercase">
            {t('scan.sellAt')}
          </span>
          <span className="text-[15px] font-bold text-ink">
            {formatPlat(entry.recommendedSetExitPrice)}
          </span>
        </div>
        <div className="grid grid-cols-3 gap-2">
          {others.map((key) => {
            const other = arbitrageFigure(entry, key);
            return (
              <Metric
                key={key}
                label={t(ARBITRAGE_SORT_LABEL[key])}
                value={other.value}
                tone={other.tone === 'neutral' ? 'neutral' : other.tone}
              />
            );
          })}
        </div>
      </CardWell>

      <div className="mt-auto flex items-center gap-2 text-[11px] text-ink-dim">
        <span className="min-w-0 truncate">
          {withSlot(
            t('card.heldParts', { total }),
            'held',
            <span
              className={cn(
                'font-mono font-bold tabular-nums',
                held > 0 ? 'text-accent-green' : 'text-ink-dim',
              )}
            >
              {held}
            </span>,
          )}
        </span>
        <CardRaised className="ml-auto">
          <Button
            variant="outline"
            size="sm"
            disabled={missingCount === 0 || watching}
            title={missingCount === 0 ? t('scan.allOwned') : t('scan.addUnownedHint')}
            onClick={onWatchMissing}
          >
            {watching ? (
              <>
                <i className="ti ti-check" aria-hidden="true" />
                {t('card.watching')}
              </>
            ) : (
              <>
                <i className="ti ti-plus" aria-hidden="true" />
                {missingCount === 0 ? t('card.watch') : t('card.watchN', { n: missingCount })}
              </>
            )}
          </Button>
        </CardRaised>
      </div>
    </Card>
  );
}

/* ------------------------------------------------------------- relic card */

function relicFigure(entry: RelicRoiEntry, refinement: string, key: RelicSortKey) {
  const summary = relicSummaryAt(entry, refinement);
  switch (key) {
    case 'runValue':
      return { value: formatPlatPrecise(summary?.runValue ?? null), tone: 'green' as const };
    case 'liquidity':
      return { value: `${Math.round(summary?.liquidityScore ?? 0)}%`, tone: 'neutral' as const };
    default:
      return { value: String(Math.round(summary?.relicRoiScore ?? 0)), tone: 'neutral' as const };
  }
}

export function RelicCard({
  entry,
  rank,
  sort,
  refinement,
  owned,
  onOpen,
}: {
  entry: RelicRoiEntry;
  rank: number;
  sort: RelicSortKey;
  refinement: RelicRefinementKey;
  /** `null` while the owned-relic cache is not loaded — say nothing rather than "none owned". */
  owned: number | null;
  onOpen: () => void;
}) {
  const { t } = useTranslation();
  const figure = relicFigure(entry, refinement, sort);
  const secondKey: RelicSortKey = sort === 'runValue' ? 'liquidity' : 'runValue';
  const second = relicFigure(entry, refinement, secondKey);
  const topDrops = [...entry.drops]
    .map((drop) => ({ drop, ev: dropExpectedValue(drop, refinement) }))
    .sort((left, right) => (right.ev ?? -1) - (left.ev ?? -1))
    .slice(0, 3);

  return (
    <Card interactive>
      <div className="flex items-start gap-2.5">
        <ScanRank index={rank} />
        {/* Relic art draws no thumbnail chrome (`ELEMENTS.md` §7). */}
        <ItemThumb
          src={resolveWfmAssetUrl(entry.imagePath, entry.slug, entry.name)}
          fallback={entry.name.slice(0, 2)}
          size="size-10"
          chrome={false}
        />
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <h3 className="min-w-0 text-sm leading-tight">
            <CardTarget onClick={onOpen}>{entry.name}</CardTarget>
          </h3>
          {/* Facts, not warnings: vaulted status is plain text, never amber. */}
          <span className="truncate text-[11px] text-ink-dim">
            {entry.isUnvaulted ? t('scan.unvaulted') : t('scan.vaulted')}
            {owned !== null ? (
              <>
                {' · '}
                {owned > 0 ? t('card.youOwn', { n: owned }) : t('card.noneOwned')}
              </>
            ) : null}
          </span>
        </div>
        <CardFigure label={t(RELIC_SORT_LABEL[sort])} value={figure.value} tone={figure.tone} />
      </div>

      <CardWell className="gap-1.5">
        {topDrops.map(({ drop }) => (
          <div
            key={drop.slug}
            className="grid grid-cols-[minmax(0,1fr)_56px_48px] items-baseline gap-2 text-xs"
          >
            <span className="truncate text-ink-soft">{drop.name}</span>
            <span className="text-right font-mono text-ink-dim tabular-nums">
              {formatChance(chanceForRefinement(drop.chanceProfile, refinement))}
            </span>
            <span className="text-right font-mono font-bold text-ink tabular-nums">
              {formatPlat(drop.recommendedExitPrice)}
            </span>
          </div>
        ))}
      </CardWell>

      <div className="mt-auto flex gap-4 font-mono text-[11px] text-ink-dim tabular-nums">
        <span>
          {t(RELIC_SORT_LABEL[secondKey])} <span className="text-ink">{second.value}</span>
        </span>
        <span>{t('scan.dropCount', { n: entry.dropCount })}</span>
      </div>
    </Card>
  );
}

/* ----------------------------------------------------------- relic dialog */

/**
 * A relic's detail: what each refinement is worth and how many you hold of each, every drop at
 * the selected refinement, and Farm — which starts a farming session on this relic, as Farm Now's
 * button does.
 */
export function RelicDetailDialog({
  entry,
  refinement,
  owned,
  farming,
  onFarm,
  onClose,
}: {
  entry: RelicRoiEntry | null;
  refinement: RelicRefinementKey;
  owned: OwnedRelicEntry | null;
  /** This relic is the farming session's current one. */
  farming: boolean;
  onFarm: () => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  return (
    <Dialog
      open={entry !== null}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      {entry ? (
        <DialogContent key={entry.slug} className="max-w-[640px] gap-0 p-0">
          <header className="flex items-center gap-3.5 px-5 pt-[18px] pr-12 pb-3.5">
            <ItemThumb
              src={resolveWfmAssetUrl(entry.imagePath, entry.slug, entry.name)}
              fallback={entry.name.slice(0, 2)}
              size="size-13"
              chrome={false}
            />
            <div className="flex min-w-0 flex-1 flex-col gap-1">
              <DialogTitle className="text-base">
                <ItemName
                  name={entry.name}
                  slug={entry.slug}
                  wfmId={entry.relicItemId}
                  imagePath={entry.imagePath}
                />
              </DialogTitle>
              <DialogDescription className="text-xs">
                {entry.isUnvaulted ? t('scan.unvaulted') : t('scan.vaulted')}
                {owned ? (
                  <>
                    {' · '}
                    {owned.counts.total > 0
                      ? t('card.youOwn', { n: owned.counts.total })
                      : t('card.noneOwned')}
                  </>
                ) : null}
              </DialogDescription>
            </div>
          </header>

          <div className="flex min-h-0 flex-col gap-4 overflow-y-auto px-5">
            {/* Refinements as columns you compare across: run value and what you hold of each. */}
            <table className="w-full table-fixed border-separate border-spacing-0 rounded-lg bg-bg-base font-mono text-xs tabular-nums">
              <thead>
                <tr className="text-[9px] tracking-[0.07em] text-ink-dim uppercase">
                  <th className="px-3 pt-2.5 pb-1.5 text-left font-normal">
                    {t('scan.refinement')}
                  </th>
                  {RELIC_REFINEMENT_KEYS.map((key) => (
                    <th
                      key={key}
                      className={cn(
                        'px-3 pt-2.5 pb-1.5 text-right font-normal',
                        key === refinement && 'text-ink',
                      )}
                    >
                      {t(RELIC_REFINEMENT_LABEL_KEYS[key])}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                <tr>
                  <td className="px-3 py-1.5 font-sans text-[11px] text-ink-dim">
                    {t('scan.runValue')}
                  </td>
                  {RELIC_REFINEMENT_KEYS.map((key) => (
                    <td
                      key={key}
                      className={cn(
                        'px-3 py-1.5 text-right',
                        key === refinement ? 'font-bold text-accent-green' : 'text-ink-soft',
                      )}
                    >
                      {formatPlatPrecise(relicSummaryAt(entry, key)?.runValue ?? null)}
                    </td>
                  ))}
                </tr>
                {owned ? (
                  <tr>
                    <td className="px-3 pt-1.5 pb-2.5 font-sans text-[11px] text-ink-dim">
                      {t('scan.ownedCol')}
                    </td>
                    {RELIC_REFINEMENT_KEYS.map((key) => {
                      const count = owned.counts[key] ?? 0;
                      return (
                        <td
                          key={key}
                          className={cn(
                            'px-3 pt-1.5 pb-2.5 text-right',
                            count > 0 ? 'font-bold text-accent-green' : 'text-ink-faint',
                          )}
                        >
                          ×{count}
                        </td>
                      );
                    })}
                  </tr>
                ) : null}
              </tbody>
            </table>

            <section className="flex flex-col gap-1.5">
              <h3 className="text-xs font-semibold text-ink-soft">
                {t('scan.primeRewards')}{' '}
                <span className="font-mono text-ink-dim tabular-nums">{entry.drops.length}</span>
              </h3>
              <div className="grid grid-cols-[minmax(0,1fr)_64px_88px_56px] gap-x-3 px-2 font-mono text-[9px] tracking-[0.07em] text-ink-dim uppercase">
                <span />
                <span className="text-right">{t('scan.chance')}</span>
                <span className="text-right">{t('scan.optimalExit')}</span>
                <span className="text-right">{t('scan.ev')}</span>
              </div>
              {[...entry.drops]
                .sort(
                  (left, right) =>
                    (dropExpectedValue(right, refinement) ?? -1) -
                    (dropExpectedValue(left, refinement) ?? -1),
                )
                .map((drop) => (
                  <div
                    key={drop.slug}
                    className="grid grid-cols-[minmax(0,1fr)_64px_88px_56px] items-center gap-x-3 rounded-md bg-bg-panel px-2 py-1.5 text-xs"
                  >
                    <span className="flex min-w-0 items-center gap-2">
                      <ItemThumb
                        src={resolveWfmAssetUrl(drop.imagePath, drop.slug)}
                        fallback={drop.name.slice(0, 1)}
                        size="size-7"
                      />
                      <span className="min-w-0 truncate text-ink-soft">
                        <ItemName
                          name={drop.name}
                          slug={drop.slug}
                          wfmId={drop.itemKey ?? undefined}
                          imagePath={drop.imagePath}
                        />
                      </span>
                      {drop.rarity ? (
                        <span className="shrink-0 text-[10px] text-ink-dim">{drop.rarity}</span>
                      ) : null}
                    </span>
                    <span className="text-right font-mono text-ink-dim tabular-nums">
                      {formatChance(chanceForRefinement(drop.chanceProfile, refinement))}
                    </span>
                    <span className="text-right font-mono text-ink tabular-nums">
                      {formatZone(drop.recommendedExitLow, drop.recommendedExitHigh)}
                    </span>
                    <span className="text-right font-mono font-bold text-ink tabular-nums">
                      {formatPlat(dropExpectedValue(drop, refinement))}
                    </span>
                  </div>
                ))}
            </section>
          </div>

          <footer className="flex items-center gap-2 p-5">
            <span className="font-mono text-[11px] text-ink-dim">
              {t('scan.ratesApplied', { label: t(RELIC_REFINEMENT_LABEL_KEYS[refinement]) })}
            </span>
            <span className="flex-1" />
            <FarmThisButton
              active={farming}
              label={farming ? t('farm.nowFarming') : t('home.actFarm')}
              onClick={() => {
                onFarm();
                onClose();
              }}
            />
          </footer>
        </DialogContent>
      ) : null}
    </Dialog>
  );
}

