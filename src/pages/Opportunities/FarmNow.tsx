import { Button } from '@/components/ui/button';
import { Card, CardFigure, CardWell, CARD_GRID_CLASS, CardGridSkeleton } from '@/components/ui/card';
import { EmptyState } from '@/components/ui/empty-state';
import { Input } from '@/components/ui/input';
import { Metric } from '@/components/ui/metric';
import { Select } from '@/components/ui/select';
import { cn } from '@/lib/utils';

import { ItemThumb } from '../../components/ListRow';
import { FarmThisButton } from '../../components/FarmActions';
import { formatZone } from '../../components/SetDetailDialog';
import { useTranslation } from '../../i18n';
import type { TranslationKey } from '../../i18n/en';
import { formatElapsedTime } from '../../lib/dateTime';
import { FARM_PART_SORTS, type FarmPart, type FarmPartSort } from '../../lib/farmParts';
import { ODDS_TARGET } from '../../lib/relicDropOdds';
import { resolveWfmAssetUrl } from '../../lib/wfmAssets';
import { formatPlat, orderRelicLines, type FarmNowGate } from './farmNowModel';

/**
 * What to farm (design pass 2026-12, option A1): one card per part you are missing from a set you
 * have started, with the relics you hold that drop it, your odds of getting it from them, and the
 * price if you would rather buy it. A search widens it to any part a relic drops (2026-12-12); a
 * part you hold no relic for gets `FarmBuyCard`: the relics that drop it, Or buy, Watch.
 *
 * It starts from what you need. The page used to rank relics, in two modes behind a toggle held in
 * `useState` (a sub-view, against the navigation rule), and left you to work out which part each
 * relic was for. Ranking relics by platinum moved to Scanners → Relic ROI's "Owned only" switch.
 *
 * The page still owns the data (three caches in its state); the derivation is `lib/farmParts`.
 */

export type FarmNowSuggestion = { label: string; kind: 'set' | 'relic' | 'drop'; detail: string };

type NamedItem = { name: string; slug?: string | null };

export type FarmNowProps = {
  search: string;
  onSearchChange: (value: string) => void;
  suggestions: FarmNowSuggestion[];
  suggestOpen: boolean;
  onSuggestOpenChange: (open: boolean) => void;
  sort: FarmPartSort;
  onSortChange: (value: FarmPartSort) => void;

  ownedRelicTotal: number;
  lastScan: string | null;
  relicsRefreshing: boolean;
  onRunScan: () => void;

  gate: FarmNowGate;
  /** Something is typed: the list is every farmable part, not only your started sets. */
  searching: boolean;
  /** False when relic counts never loaded or failed: 0 held then means "not told". */
  relicCountsKnown: boolean;
  errorMessage: string | null;
  /** Missing parts a relic you hold drops, filtered and sorted. */
  parts: FarmPart[];
  /** Parts none of your relics drop. */
  buyOnly: FarmPart[];
  /** Missing parts before the search: tells "nothing missing" from "nothing matches". */
  missingTotal: number;
  activeFarmingRelicSlug: string | null;
  onFarmPart: (part: FarmPart) => void;
  onWatchPart: (part: FarmPart) => void;
  isWatching: (part: FarmPart) => boolean;

  onOpenScanners: () => void;
  onRetryRelics: () => void;
  onOpenOwnedRelics: () => void;
  onOpenInventory: () => void;

  localizeName: (item: NamedItem) => string;
};

const SORT_LABEL: Record<FarmPartSort, TranslationKey> = {
  closest: 'farm.sortClosest',
  odds: 'farm.sortOdds',
  profit: 'farm.sortProfit',
  plat: 'farm.sortPlat',
  ducats: 'farm.sortDucats',
};

/** The card's big figure follows the sort where the sort has a figure of its own; otherwise it
 *  is the set's profit, which is what finishing the set is for. */
function cardFigure(
  part: FarmPart,
  sort: FarmPartSort,
  t: ReturnType<typeof useTranslation>['t'],
): { label: string; value: string; tone: 'neutral' | 'green' | 'red' } {
  if (sort === 'ducats') {
    return {
      label: t('farm.ducatsPerRun'),
      value: part.ducatsPerRun === null ? '—' : part.ducatsPerRun.toFixed(1),
      tone: 'neutral',
    };
  }
  if (sort === 'plat') {
    return {
      label: t('farm.platPerRun'),
      // One decimal: a run is often worth under 1p, which whole platinum would show as 0p.
      value: part.platPerRun === null ? '—' : `${part.platPerRun.toFixed(1)}p`,
      tone: 'green',
    };
  }
  return {
    label: t('farm.setProfit'),
    value: signedPlat(part.set.profit),
    tone: part.set.profit !== null && part.set.profit < 0 ? 'red' : 'green',
  };
}

const SUGGESTION_TAG: Record<FarmNowSuggestion['kind'], { label: TranslationKey; className: string }> = {
  set: { label: 'farm.set', className: 'bg-fill text-ink-soft' },
  relic: { label: 'opp.relic', className: 'bg-accent-blue/15 text-accent-blue' },
  drop: { label: 'opp.drop', className: 'bg-accent-purple/15 text-accent-purple' },
};

const REFINEMENT_LABEL: Record<string, TranslationKey> = {
  intact: 'refine.intact',
  exceptional: 'refine.exceptional',
  flawless: 'refine.flawless',
  radiant: 'refine.radiant',
};

/** Up to three relic lines per card; the odds already count every relic you hold. */
const RELIC_LINES = 3;

function signedPlat(value: number | null): string {
  if (value === null) return '—';
  return `${value >= 0 ? '+' : ''}${formatPlat(value)}`;
}

function formatOdds(value: number): string {
  const pct = value * 100;
  return `${pct >= 99.5 && pct < 100 ? '>99' : Math.round(pct)}%`;
}

/** Good odds read green, middling neutral, poor amber (a warning, not a loss). */
function oddsTone(value: number | null): 'green' | 'neutral' | 'amber' {
  if (value === null) return 'neutral';
  if (value >= 0.7) return 'green';
  return value >= 0.5 ? 'neutral' : 'amber';
}

function SetLine({ part, localizeName }: { part: FarmPart; localizeName: (item: NamedItem) => string }) {
  return (
    <span className="truncate text-xs text-ink-dim">
      {localizeName({ name: part.set.name, slug: part.set.slug })}{' '}
      <span className="font-mono text-ink-soft tabular-nums">
        {part.set.held}/{part.set.total}
      </span>
    </span>
  );
}

function PartHeader({
  part,
  figure,
  localizeName,
}: {
  part: FarmPart;
  figure: ReturnType<typeof cardFigure>;
  localizeName: (item: NamedItem) => string;
}) {
  const { component } = part;
  return (
    <div className="flex items-start gap-2.5">
      <ItemThumb
        src={resolveWfmAssetUrl(component.imagePath, component.slug)}
        fallback={component.name.slice(0, 2)}
        size="size-10"
      />
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <h3 className="min-w-0 truncate text-sm leading-tight font-semibold text-ink">
          {localizeName(component)}
        </h3>
        <SetLine part={part} localizeName={localizeName} />
      </div>
      <CardFigure label={figure.label} value={figure.value} tone={figure.tone} size="md" />
    </div>
  );
}

function WatchButton({
  part,
  watching,
  onWatch,
}: {
  part: FarmPart;
  watching: boolean;
  onWatch: () => void;
}) {
  const { t } = useTranslation();
  return (
    <Button variant="outline" disabled={watching || !part.component.itemKey} onClick={onWatch}>
      {watching ? (
        <>
          <i className="ti ti-check" aria-hidden="true" />
          {t('card.watching')}
        </>
      ) : (
        t('card.watch')
      )}
    </Button>
  );
}

function FarmPartCard({
  part,
  sort,
  farming,
  watching,
  onFarm,
  onWatch,
  localizeName,
}: {
  part: FarmPart;
  sort: FarmPartSort;
  farming: boolean;
  watching: boolean;
  onFarm: () => void;
  onWatch: () => void;
  localizeName: (item: NamedItem) => string;
}) {
  const { t } = useTranslation();
  const { component } = part;
  return (
    <Card>
      <PartHeader part={part} figure={cardFigure(part, sort, t)} localizeName={localizeName} />

      <CardWell className="gap-1.5">
        {/* One row per refinement you hold (user, 2026-12-12): 1 Exceptional + 17 Intact read as
            "×18 Exceptional" when the total sat beside the best refinement. */}
        {orderRelicLines(part.relics, sort).slice(0, RELIC_LINES).flatMap((line) =>
          line.held.map((held, index) => (
            <div
              key={`${line.relic.slug}:${held.refinement}`}
              className="grid grid-cols-[1fr_76px_40px_48px] items-baseline gap-2 font-mono text-xs tabular-nums"
            >
              <span className="truncate text-ink">{index === 0 ? line.label : ''}</span>
              {/* Plain text: the refinement is a fact about the run, not a status to colour. */}
              <span className="truncate text-ink-soft">{t(REFINEMENT_LABEL[held.refinement])}</span>
              <span className="text-right text-ink-dim">×{held.count}</span>
              <span className="text-right text-ink">{Math.round(held.chance * 100) / 100}%</span>
            </div>
          )),
        )}
      </CardWell>

      <div className="grid grid-cols-3 gap-2">
        <Metric
          label={t('farm.yourOdds')}
          title={t('farm.yourOddsHint')}
          value={part.atLeastOne === null ? '—' : formatOdds(part.atLeastOne)}
          tone={oddsTone(part.atLeastOne)}
        />
        <Metric
          label={t('farm.runsFor', { pct: Math.round(ODDS_TARGET * 100) })}
          value={part.runsForTarget === null ? '—' : `~${part.runsForTarget}`}
        />
        <Metric
          label={t('farm.orBuy')}
          value={formatZone(component.recommendedEntryLow, component.recommendedEntryHigh)}
        />
      </div>

      <div className="mt-auto flex items-center gap-2">
        <FarmThisButton
          active={farming}
          onClick={onFarm}
          label={farming ? t('farm.nowFarming') : t('home.actFarm')}
          className="flex-1"
        />
        <WatchButton part={part} watching={watching} onWatch={onWatch} />
      </div>
    </Card>
  );
}

/** `2–10%`: the part's chance from Intact to Radiant, which is what refining buys you. */
function formatChanceRange(intact: number | null, radiant: number | null): string {
  const low = intact === null ? null : Math.round(intact);
  const high = radiant === null ? null : Math.round(radiant);
  if (low === null && high === null) return '—';
  if (low === null || high === null || low === high) return `${low ?? high}%`;
  return `${low}–${high}%`;
}

/**
 * A part you hold no relic for (user, 2026-12-12): the relics that drop it, unvaulted first, with
 * their status and chance range, then the price to buy it and Watch. No Farm: there is nothing to
 * farm with. Vaulted relics stay listed (you may trade for one); when every relic is, the line
 * under them says so.
 */
function FarmBuyCard({
  part,
  watching,
  onWatch,
  relicCountsKnown,
  localizeName,
}: {
  part: FarmPart;
  watching: boolean;
  onWatch: () => void;
  relicCountsKnown: boolean;
  localizeName: (item: NamedItem) => string;
}) {
  const { t } = useTranslation();
  const { component } = part;
  const allVaulted = part.dropsFrom.length > 0 && part.dropsFrom.every((line) => !line.isUnvaulted);
  return (
    <Card>
      {/* The per-run sorts have no figure without relics: these cards keep the set's profit. */}
      <PartHeader part={part} figure={cardFigure(part, 'closest', t)} localizeName={localizeName} />

      <CardWell className="gap-1.5">
        {part.dropsFrom.slice(0, RELIC_LINES).map((line) => (
          <div
            key={line.slug}
            className="grid grid-cols-[1fr_76px_56px] items-baseline gap-2 font-mono text-xs tabular-nums"
          >
            <span className="truncate text-ink">{line.label}</span>
            {/* Plain text: vaulted is a fact about the relic, not a warning. */}
            <span className="truncate text-ink-soft">
              {t(line.isUnvaulted ? 'scan.unvaulted' : 'scan.vaulted')}
            </span>
            <span className="text-right text-ink">
              {formatChanceRange(line.chanceIntact, line.chanceRadiant)}
            </span>
          </div>
        ))}
        {relicCountsKnown ? (
          <span className="text-xs text-ink-dim">
            {t(allVaulted ? 'farm.ownNoneVaulted' : 'farm.ownNone')}
          </span>
        ) : null}
      </CardWell>

      <div className="mt-auto flex items-end gap-2">
        <Metric
          className="flex-1"
          label={t('farm.orBuy')}
          value={formatZone(component.recommendedEntryLow, component.recommendedEntryHigh)}
        />
        <WatchButton part={part} watching={watching} onWatch={onWatch} />
      </div>
    </Card>
  );
}

function SectionTitle({ title, count }: { title: string; count: number }) {
  return (
    <h2 className="flex items-baseline gap-2 text-sm font-semibold text-ink">
      {title}
      <span className="font-mono text-xs font-medium text-ink-dim tabular-nums">{count}</span>
    </h2>
  );
}

export function FarmNow(props: FarmNowProps) {
  const { t } = useTranslation();
  const { gate } = props;

  /** Every gate resolves to the same shape: a medallion, a line, and the one place that fixes it. */
  const renderGate = () => {
    switch (gate.kind) {
      case 'loading':
      case 'relicsLoading':
        return <CardGridSkeleton />;
      case 'noScan':
        return (
          <EmptyState
            icon="ti-radar"
            title={t('opp.runRelicScanFirst')}
            detail={t('opp.relicRoiNeedScan')}
            action={
              <Button variant="secondary" size="sm" onClick={props.onOpenScanners}>
                {t('opp.openScanners')}
              </Button>
            }
          />
        );
      case 'relicsError':
        return (
          <EmptyState
            icon="ti-alert-triangle"
            title={gate.message}
            detail={t('opp.relicsNeedAlecaframe')}
            action={
              <Button variant="secondary" size="sm" onClick={props.onRetryRelics}>
                {t('opp.retry')}
              </Button>
            }
          />
        );
      case 'needsRelicLoad':
        return (
          <EmptyState
            icon="ti-diamond"
            title={t('opp.loadRelicFirst')}
            detail={t('opp.ownedRelicsProfitHint')}
            action={
              <Button variant="secondary" size="sm" onClick={props.onOpenOwnedRelics}>
                {t('opp.openOwnedRelics')}
              </Button>
            }
          />
        );
      case 'noOwnedRelics':
        return (
          <EmptyState
            icon="ti-diamond"
            title={t('opp.noOwnedRelicsDetected')}
            detail={t('opp.relicsAlecaframeEmpty')}
          />
        );
      case 'noInventory':
        return (
          <EmptyState
            icon="ti-box"
            title={t('farm.noOwnedParts')}
            detail={t('opp.setPlannerInventoryHint')}
            action={
              <Button variant="secondary" size="sm" onClick={props.onOpenInventory}>
                {t('opp.openSetPlanner')}
              </Button>
            }
          />
        );
      default:
        return null;
    }
  };

  const renderParts = () => {
    // "Nothing missing" is a fact about your started sets; a search is about any part.
    if (!props.searching && props.missingTotal === 0) {
      return <EmptyState icon="ti-circle-check" tone="positive" title={t('farm.nothingMissing')} />;
    }
    if (props.parts.length === 0 && props.buyOnly.length === 0) {
      return <EmptyState icon="ti-search-off" title={t('farm.noPartsMatch')} />;
    }
    return (
      <>
        {props.parts.length > 0 ? (
          <section className="flex flex-col gap-2.5">
            <SectionTitle title={t('farm.fromYourRelics')} count={props.parts.length} />
            <div className={CARD_GRID_CLASS}>
              {props.parts.map((part) => (
                <FarmPartCard
                  key={part.component.slug}
                  part={part}
                  sort={props.sort}
                  farming={part.relics.some((line) => line.relic.slug === props.activeFarmingRelicSlug)}
                  watching={props.isWatching(part)}
                  onFarm={() => props.onFarmPart(part)}
                  onWatch={() => props.onWatchPart(part)}
                  localizeName={props.localizeName}
                />
              ))}
            </div>
          </section>
        ) : null}
        {props.buyOnly.length > 0 ? (
          <section className="flex flex-col gap-2.5">
            <SectionTitle
              title={t(props.relicCountsKnown ? 'farm.noRelicsOwned' : 'farm.relicCountsUnavailable')}
              count={props.buyOnly.length}
            />
            <div className={CARD_GRID_CLASS}>
              {props.buyOnly.map((part) => (
                <FarmBuyCard
                  key={part.component.slug}
                  part={part}
                  watching={props.isWatching(part)}
                  onWatch={() => props.onWatchPart(part)}
                  relicCountsKnown={props.relicCountsKnown}
                  localizeName={props.localizeName}
                />
              ))}
            </div>
          </section>
        ) : null}
      </>
    );
  };

  return (
    <div className="flex flex-col gap-4 p-4">
      {/* Toolbar: search → sort → freshness on the right. No panel around it (ELEMENTS §6). The
          controls render whatever the result count is, so a search with no match can be undone. */}
      <div className="flex flex-wrap items-center gap-3">
          <div className="relative flex min-w-48 flex-[0_1_360px]">
            <i
              className="ti ti-search pointer-events-none absolute top-1/2 left-2 -translate-y-1/2 text-sm text-ink-faint"
              aria-hidden="true"
            />
            <Input
              type="search"
              role="combobox"
              aria-expanded={props.suggestOpen && props.suggestions.length > 0}
              aria-autocomplete="list"
              className="h-8 pl-7"
              placeholder={t('farm.searchParts')}
              value={props.search}
              spellCheck={false}
              onChange={(event) => {
                props.onSearchChange(event.target.value);
                props.onSuggestOpenChange(true);
              }}
              onFocus={() => props.onSuggestOpenChange(true)}
              // Delayed so a suggestion click lands before the list unmounts.
              onBlur={() => window.setTimeout(() => props.onSuggestOpenChange(false), 120)}
              onKeyDown={(event) => {
                if (event.key === 'Escape') props.onSuggestOpenChange(false);
              }}
            />
            {props.search ? (
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={t('opp.clear')}
                onClick={() => {
                  props.onSearchChange('');
                  props.onSuggestOpenChange(false);
                }}
                className="absolute top-1/2 right-0.5 size-6 -translate-y-1/2 text-ink-faint"
              >
                <i className="ti ti-x" aria-hidden="true" />
              </Button>
            ) : null}

            {/* Kept as a hand-rolled listbox rather than a Popover, like TopBar's search: this is
                a combobox, and a Popover is the wrong role for one. It is anchored to a
                position:relative parent, not measured — no collision math to get wrong. */}
            {props.suggestOpen && props.suggestions.length > 0 ? (
              <div
                role="listbox"
                className="absolute top-full right-0 left-0 z-(--z-dropdown) mt-1 overflow-hidden rounded-md border border-white/12 bg-bg-overlay shadow-float"
              >
                {props.suggestions.map((suggestion) => (
                  <Button
                    key={`${suggestion.kind}-${suggestion.label}`}
                    role="option"
                    aria-selected={false}
                    variant="ghost"
                    size="sm"
                    static
                    className="h-8 w-full justify-start gap-2 rounded-none px-2 text-xs"
                    onMouseDown={(event) => event.preventDefault()}
                    onClick={() => {
                      props.onSearchChange(suggestion.label);
                      props.onSuggestOpenChange(false);
                    }}
                  >
                    <span
                      className={cn(
                        'shrink-0 rounded px-1 py-px font-mono text-2xs font-semibold',
                        SUGGESTION_TAG[suggestion.kind].className,
                      )}
                    >
                      {t(SUGGESTION_TAG[suggestion.kind].label)}
                    </span>
                    <span className="min-w-0 flex-1 truncate text-left">{suggestion.label}</span>
                    {suggestion.detail ? (
                      <span className="shrink-0 font-mono text-2xs text-ink-faint tabular-nums">
                        {suggestion.detail}
                      </span>
                    ) : null}
                  </Button>
                ))}
              </div>
            ) : null}
          </div>

          <label className="flex shrink-0 items-center gap-1.5">
            <span className="font-mono text-xs text-ink-dim">
              {t('card.sort')}
            </span>
            <Select
              className="w-40"
              value={props.sort}
              aria-label={t('card.sort')}
              onValueChange={props.onSortChange}
              options={FARM_PART_SORTS.map((key) => ({ value: key, label: t(SORT_LABEL[key]) }))}
            />
          </label>

          <span className="ml-auto flex items-center gap-3">
            {/* The relic inventory refreshing is its own fact, shown only while it happens. */}
            {props.relicsRefreshing ? (
              <span className="font-mono text-2xs text-ink-dim">{t('opp.refreshingRelics')}</span>
            ) : null}
            <span className="font-mono text-2xs text-ink-dim tabular-nums">
              {t('opp.youOwnRelics', { n: props.ownedRelicTotal })} ·{' '}
              {props.lastScan
                ? t('opp.lastScanElapsed', { time: formatElapsedTime(props.lastScan) })
                : t('opp.noScanData')}
            </span>
            <Button variant="outline" size="sm" onClick={props.onRunScan}>
              <i className="ti ti-refresh" aria-hidden="true" />
              {t('opp.runScan')}
            </Button>
          </span>
      </div>

      {props.errorMessage ? (
        <p
          role="alert"
          className={cn(
            'rounded-md border border-accent-red/25 bg-accent-red/8 px-2.5 py-2 text-xs text-accent-red',
          )}
        >
          {props.errorMessage}
        </p>
      ) : null}

      {gate.kind !== 'ready' ? renderGate() : renderParts()}
    </div>
  );
}
