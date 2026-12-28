import { useEffect, useMemo, useState } from 'react';

import { packImages } from '../../assets/packImages';
import { walletIcons } from '../../assets/wallet';
import { ItemThumb } from '../../components/ListRow';
import { PageContent } from '../../components/PageContent';
import { PageHeading } from '../../components/PageHeading';
import { Button } from '@/components/ui/button';
import { Card, CardFigure } from '@/components/ui/card';
import { EmptyState } from '@/components/ui/empty-state';
import { Metric, MetricGrid } from '@/components/ui/metric';
import { PanelTitle, PanelWell } from '@/components/ui/panel';
import { SegmentedControl } from '@/components/ui/segmented';
import { Skeleton } from '@/components/ui/skeleton';
import { Switch } from '@/components/ui/switch';
import { cn } from '@/lib/utils';
import { useLocalizedName } from '../../hooks/useLocalizedName';
import { useTranslation } from '../../i18n';
import type { TranslationKey } from '../../i18n/en';
import { formatElapsedTime, formatShortLocalDateTime } from '../../lib/dateTime';
import { formatPlatinumValue, formatSignedPlatinumValue } from '../../lib/portfolioFormat';
import { getArcanePacks } from '../../lib/tauriClient';
import {
  PACK_VOSFOR,
  drawPacks,
  planPurchase,
  rankReached,
  spreadProfits,
  valuePack,
  type BuyPlan,
  type BuyRow,
  type DropResult,
  type DropUse,
  type PackResult,
} from '../../lib/vosforPacks';
import { resolveWfmAssetUrl } from '../../lib/wfmAssets';
import { useAppStore } from '../../stores/useAppStore';
import type { ArcanePackBoard, PackArcane } from '../../types';

/** The last board read and the choices made on it, so returning to the tab picks up where it was. */
let lastLoadedBoard: ArcanePackBoard | null = null;
let lastChoices: Choices = { packs: 100, skipLegendary: false, sellExtras: true, selected: null };

interface Choices {
  packs: number;
  skipLegendary: boolean;
  sellExtras: boolean;
  /** Pack id; `null` follows the best one. */
  selected: string | null;
}

const PACK_COUNTS = [50, 100, 250, 500];

/** The shelf's length when fewer are bought: the rest are the next best. Four on a narrow window. */
const SHELF_LENGTH = 6;
const SHELF_LENGTH_NARROW = 4;

const DROP_GROUPS: { use: DropUse; label: TranslationKey }[] = [
  { use: 'rankUp', label: 'packs.rankUpSell' },
  { use: 'sellUnranked', label: 'packs.sellUnranked' },
  { use: 'reinvest', label: 'packs.reinvest' },
];

const wholePlat = (value: number) => formatPlatinumValue(Math.round(value) || 0);
const signedPlat = (value: number) => formatSignedPlatinumValue(Math.round(value) || 0);
const toneOf = (value: number) => (Math.round(value) < 0 ? 'red' : 'green');
const count = (value: number) => Math.round(value).toLocaleString();
/** `25.2M`, `912K`: nobody trades by the single credit. */
const shortCount = (value: number) =>
  value.toLocaleString(undefined, { notation: 'compact', maximumFractionDigits: 1 });
/** Never a flat 0% or 100%: the runs are a sample, not every way it can go. */
const winShareText = (share: number) =>
  share > 0.99 ? '>99%' : share < 0.01 ? '<1%' : `${Math.round(share * 100)}%`;

/**
 * Loid's packs, ranked by what they pay back: buy arcanes, dissolve them, open packs, then rank up
 * and sell what drops or put it into more packs. Every rule is in `lib/vosforPacks.ts`.
 */
export function VosforPacks() {
  const { t } = useTranslation();
  const catalogEpoch = useAppStore((s) => s.catalogEpoch);
  const [board, setBoard] = useState(lastLoadedBoard);
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [choices, setChoices] = useState(lastChoices);

  useEffect(() => {
    let cancelled = false;
    getArcanePacks()
      .then((next) => {
        lastLoadedBoard = next;
        if (!cancelled) {
          setBoard(next);
          setFailed(false);
        }
      })
      .catch((error) => {
        console.error('[scanners] arcane packs failed to load', error);
        if (!cancelled) {
          setFailed(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [catalogEpoch, attempt]);

  const choose = (change: Partial<Choices>) => {
    // From the latest, not this render's: two quick changes must both count.
    lastChoices = { ...lastChoices, ...change };
    setChoices(lastChoices);
  };

  const plan = useMemo(
    () => (board ? planPurchase(board.arcanes, choices.packs, choices.skipLegendary) : null),
    [board, choices.packs, choices.skipLegendary],
  );
  const openedPacks = plan?.packs ?? 0;
  const draws = useMemo(
    () => (board && openedPacks > 0 ? board.packs.map((pack) => drawPacks(pack, openedPacks)) : null),
    [board, openedPacks],
  );
  const results = useMemo(() => {
    if (!board || !plan || !draws) {
      return null;
    }
    const arcanes = new Map(board.arcanes.map((arcane) => [arcane.slug, arcane]));
    return board.packs
      .map((pack, index) => valuePack(pack, arcanes, draws[index], plan, choices.sellExtras))
      .sort((a, b) => b.profit - a.profit);
  }, [board, plan, draws, choices.sellExtras]);
  const selected = results?.find((result) => result.id === choices.selected) ?? results?.[0];

  return (
    <>
      <PageHeading
        page="scanners"
        meta={
          board ? (
            board.through ? (
              <span title={formatShortLocalDateTime(board.through)}>
                {t('opp.pricesElapsed', { time: formatElapsedTime(board.through) })}
              </span>
            ) : null
          ) : failed ? null : (
            <Skeleton type="text" className="w-28 py-[3px]" />
          )
        }
        actions={
          <>
            <span className="text-sm text-ink-dim">{t('packs.toOpen')}</span>
            <SegmentedControl
              aria-label={t('packs.toOpen')}
              value={String(choices.packs)}
              onValueChange={(value) => choose({ packs: Number(value) })}
              options={PACK_COUNTS.map((value) => ({ value: String(value), label: String(value) }))}
              itemClassName="min-w-12 tabular-nums"
            />
          </>
        }
      />
      <PageContent>
        {/* A board already on screen stays when a later read fails. */}
        {failed && !board ? (
          <EmptyState
            icon="ti-alert-triangle"
            title={t('scan.arcanesLoadError')}
            action={
              <Button
                variant="outline"
                size="sm"
                onClick={() => {
                  setFailed(false);
                  setAttempt((value) => value + 1);
                }}
              >
                {t('common.retry')}
              </Button>
            }
          />
        ) : !board ? (
          <PacksSkeleton />
        ) : (
          <div className="@container max-w-[1180px]">
            <div className="flex flex-col gap-6">
              <section className="flex flex-col gap-3">
                <SectionHeader title={t('packs.buy')}>
                  {plan ? <PlanSummary plan={plan} wanted={choices.packs} /> : null}
                  <SwitchLabel
                    label={t('packs.skipLegendaryTax')}
                    checked={choices.skipLegendary}
                    onChange={(skipLegendary) => choose({ skipLegendary })}
                  />
                </SectionHeader>
                {plan ? <BuyShelf rows={plan.rows} /> : <EmptyState icon="ti-chart-off" title={t('packs.noSales')} />}
              </section>
              {plan && results && selected ? (
                <section className="flex flex-col gap-3">
                  <SectionHeader title={t('packs.packs')}>
                    <SwitchLabel
                      label={t('packs.sellExtras')}
                      checked={choices.sellExtras}
                      onChange={(sellExtras) => choose({ sellExtras })}
                    />
                  </SectionHeader>
                  <div className="grid grid-cols-[222px_minmax(0,1fr)] items-start gap-4 @4xl:grid-cols-[292px_minmax(0,1fr)] @4xl:gap-5">
                    <PackRail
                      results={results}
                      selected={selected.id}
                      onSelect={(id) => choose({ selected: id })}
                    />
                    <div className="flex min-w-0 flex-col gap-5">
                      <PackHero result={selected} plan={plan} sellExtras={choices.sellExtras} />
                      {DROP_GROUPS.map(({ use, label }) => (
                        <DropGroup
                          key={use}
                          use={use}
                          title={t(label)}
                          drops={selected.drops.filter((drop) => drop.use === use)}
                        />
                      ))}
                    </div>
                  </div>
                </section>
              ) : null}
            </div>
          </div>
        )}
      </PageContent>
    </>
  );
}

function SectionHeader({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <div className="flex min-h-6 flex-wrap items-center gap-x-4 gap-y-1">
      <PanelTitle variant="section">{title}</PanelTitle>
      <div className="ml-auto flex flex-wrap items-center gap-x-4 gap-y-1 text-sm text-ink-dim tabular-nums">
        {children}
      </div>
    </div>
  );
}

function SwitchLabel({
  label,
  checked,
  onChange,
}: {
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <label className="flex cursor-pointer items-center gap-2 text-ink-soft">
      {label}
      <Switch checked={checked} aria-label={label} onCheckedChange={onChange} />
    </label>
  );
}

function PlanSummary({ plan, wanted }: { plan: BuyPlan; wanted: number }) {
  const { t } = useTranslation();
  return (
    <>
      {plan.packs < wanted ? (
        <span className="text-accent-amber">{t('packs.enoughFor', { n: count(plan.packs) })}</span>
      ) : null}
      <span>
        <b className="font-semibold text-ink">{wholePlat(plan.cost)}</b>{' '}
        {t('packs.forVosfor', { n: count(plan.vosfor) })}
      </span>
      <span>
        <b className="font-semibold text-ink">{shortCount(plan.tax)}</b> {t('packs.tradeTax')}
      </span>
    </>
  );
}

function ArcaneArt({ arcane, name, size }: { arcane: PackArcane; name: string; size: string }) {
  return (
    <ItemThumb
      src={resolveWfmAssetUrl(arcane.imagePath, arcane.slug)}
      fallback={name.charAt(0)}
      size={size}
      chrome={false}
    />
  );
}

/** Best Vosfor per platinum first. The ones to buy are raised and carry their count. */
function BuyShelf({ rows }: { rows: BuyRow[] }) {
  const { t } = useTranslation();
  const localizedName = useLocalizedName();
  const bought = rows.filter((row) => row.count > 0);
  const shelf = [...bought, ...rows.filter((row) => row.count === 0)].slice(
    0,
    Math.max(SHELF_LENGTH, bought.length),
  );
  return (
    <div className="grid grid-cols-4 gap-3 @4xl:grid-cols-6">
      {shelf.map((row, index) => {
        const name = localizedName(row.arcane);
        const legendary = row.arcane.rarity === 'legendary';
        return (
          <Card
            key={row.arcane.itemKey}
            className={cn(
              'gap-1 p-3',
              row.count === 0 && 'border-line bg-none shadow-none',
              row.count === 0 && index >= SHELF_LENGTH_NARROW && 'hidden @4xl:flex',
            )}
          >
            {row.count > 0 ? (
              <span className="absolute top-2.5 left-2.5 rounded-full bg-primary px-2 py-0.5 text-xs font-bold text-primary-foreground tabular-nums">
                {count(row.count)}×
              </span>
            ) : null}
            <div className="grid place-items-center pb-1">
              <ArcaneArt arcane={row.arcane} name={name} size="size-20" />
            </div>
            <span className="truncate text-sm font-semibold tracking-tight text-ink" title={name}>
              {name}
            </span>
            <div className="flex flex-wrap items-baseline justify-between gap-x-2 tabular-nums">
              <span className="text-lg font-semibold text-ink">{formatPlatinumValue(row.cost)}</span>
              <span className="text-xs text-ink-dim">{t('packs.vosfor', { n: count(row.vosfor) })}</span>
            </div>
            <span className="text-xs text-ink-dim tabular-nums">
              {t('packs.perPlat', {
                n: (row.vosfor / row.cost).toLocaleString(undefined, {
                  minimumFractionDigits: 1,
                  maximumFractionDigits: 1,
                }),
              })}
            </span>
            <span
              className={cn(
                'flex items-center gap-1.5 text-xs tabular-nums',
                legendary ? 'text-accent-amber' : 'text-ink-dim',
              )}
            >
              <img src={walletIcons.credits} alt="" className="h-3.5" />
              {t('packs.tax', { n: shortCount(row.tax) })}
            </span>
          </Card>
        );
      })}
    </div>
  );
}

function PackRail({
  results,
  selected,
  onSelect,
}: {
  results: PackResult[];
  selected: string;
  onSelect: (id: string) => void;
}) {
  const { t } = useTranslation();
  return (
    <Card variant="group" className="sticky top-0 gap-0.5 p-1.5">
      {results.map((result) => {
        const active = result.id === selected;
        return (
          <Button
            key={result.id}
            variant="ghost"
            static
            aria-pressed={active}
            onClick={() => onSelect(result.id)}
            className={cn(
              'h-auto w-full justify-start gap-3 p-1.5 pr-3 text-left',
              active && 'border-primary/70 bg-fill-hover hover:bg-fill-hover',
            )}
          >
            <img
              src={packImages[result.id]}
              alt=""
              className="h-9 w-10 shrink-0 rounded-sm object-cover @4xl:h-11 @4xl:w-13"
            />
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="text-base leading-tight font-semibold break-words whitespace-normal text-ink">
                {t(`packs.name.${result.id}` as TranslationKey)}
              </span>
              <span className="hidden truncate text-xs font-normal text-ink-dim tabular-nums @4xl:block">
                {t('packs.runsProfit', { n: winShareText(result.winShare) })}
              </span>
            </span>
            <span
              className={cn(
                'text-md font-semibold tabular-nums',
                toneOf(result.profit) === 'red' ? 'text-accent-red' : 'text-accent-green',
              )}
            >
              {signedPlat(result.profit)}
            </span>
          </Button>
        );
      })}
    </Card>
  );
}

function PackHero({ result, plan, sellExtras }: { result: PackResult; plan: BuyPlan; sellExtras: boolean }) {
  const { t } = useTranslation();
  return (
    <Card className="gap-0 overflow-hidden p-0 @4xl:flex-row">
      {/* The pack's own scene, faded into the card. */}
      <img
        src={packImages[result.id]}
        alt=""
        className="h-24 w-full object-cover object-[center_38%] [mask-image:linear-gradient(to_bottom,black_40%,transparent)] @4xl:h-auto @4xl:min-h-68 @4xl:w-60 @4xl:shrink-0 @4xl:object-center @4xl:[mask-image:linear-gradient(to_right,black_55%,transparent)]"
      />
      <div className="flex min-w-0 flex-1 flex-col gap-3 p-4 pt-2 @4xl:pt-4 @4xl:pl-3">
        <div className="flex items-start justify-between gap-3">
          <div className="flex min-w-0 flex-col gap-0.5">
            <h3 className="truncate text-xl font-semibold tracking-tight text-ink">
              {t(`packs.name.${result.id}` as TranslationKey)}
            </h3>
            <span className="text-xs text-ink-dim tabular-nums">
              {t('packs.runsProfit', { n: winShareText(result.winShare) })}
            </span>
          </div>
          <CardFigure
            label={t('packs.averageFor', { n: count(plan.packs) })}
            value={signedPlat(result.profit)}
            tone={toneOf(result.profit)}
          />
        </div>
        <ProfitSpreadChart profits={result.profits} />
        <PanelWell>
          <MetricGrid variant="rows">
            <Metric label={t('packs.vosforCost')} value={wholePlat(plan.cost)} />
            <Metric label={t('packs.fullRankSales')} value={wholePlat(result.sales)} />
            <Metric
              label={t('packs.extraSales')}
              value={sellExtras ? wholePlat(result.extraSales) : '—'}
            />
            <Metric
              label={t('packs.extraTrades')}
              value={sellExtras ? count(result.extraTrades) : '—'}
            />
            <Metric
              label={t('packs.leftoverVosfor')}
              value={t('packs.packCount', { n: count(result.leftoverVosfor / PACK_VOSFOR) })}
            />
            <Metric label={t('bal.credits')} value={shortCount(result.credits)} />
          </MetricGrid>
        </PanelWell>
      </div>
    </Card>
  );
}

/** How the runs end, losses to the left of 0 in red. Drawn from every simulated run. */
function ProfitSpreadChart({ profits }: { profits: Float64Array }) {
  const { t } = useTranslation();
  const { low, high, bars } = useMemo(() => spreadProfits(profits), [profits]);
  const tallest = Math.max(1, ...bars.map((bar) => bar.count));
  const zeroAt = (-low / (high - low)) * 100;
  return (
    <div
      role="img"
      aria-label={t('packs.spread', { low: signedPlat(low), high: signedPlat(high) })}
      className="flex flex-col gap-1"
    >
      <div className="flex h-19 items-end gap-0.5 border-b border-line-hover">
        {bars.map((bar, index) => (
          <span
            key={index}
            className={cn('flex-1 rounded-t-[2px]', bar.loss ? 'bg-accent-red/85' : 'bg-accent-green/85')}
            style={{ height: `${(bar.count / tallest) * 100}%` }}
          />
        ))}
      </div>
      <div className="relative flex justify-between text-2xs text-ink-dim tabular-nums">
        <span>{signedPlat(low)}</span>
        {/* Only where it stays clear of the labels at either end. */}
        {zeroAt > 15 && zeroAt < 85 ? (
          <span className="absolute -translate-x-1/2" style={{ left: `${zeroAt}%` }}>
            {signedPlat(0)}
          </span>
        ) : null}
        <span>{signedPlat(high)}</span>
      </div>
    </div>
  );
}

function DropGroup({ use, title, drops }: { use: DropUse; title: string; drops: DropResult[] }) {
  const { t } = useTranslation();
  if (drops.length === 0) {
    return null;
  }
  return (
    <section className="flex flex-col gap-2.5">
      <div className="flex items-baseline gap-2.5">
        <PanelTitle variant="heading">{title}</PanelTitle>
        <span className="text-xs text-ink-dim tabular-nums">{t('packs.arcaneCount', { n: drops.length })}</span>
      </div>
      {use === 'rankUp' ? (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(132px,1fr))] gap-3 @4xl:grid-cols-[repeat(auto-fill,minmax(166px,1fr))]">
          {drops.map((drop) => (
            <RankUpTile key={drop.arcane.itemKey} drop={drop} />
          ))}
        </div>
      ) : (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(212px,1fr))] gap-2">
          {drops.map((drop) => (
            <SmallDrop key={drop.arcane.itemKey} drop={drop} />
          ))}
        </div>
      )}
    </section>
  );
}

function RankUpTile({ drop: { arcane, chance, copies } }: { drop: DropResult }) {
  const { t } = useTranslation();
  const name = useLocalizedName()(arcane);
  return (
    <Card className="gap-1 p-3">
      <span className="text-xs text-ink-dim tabular-nums">
        {t('packs.drop', {
          n: chance.toLocaleString(undefined, { style: 'percent', maximumFractionDigits: 1 }),
        })}
      </span>
      <div className="grid place-items-center">
        <ArcaneArt arcane={arcane} name={name} size="size-16" />
      </div>
      <span className="truncate text-sm font-semibold text-ink" title={name}>
        {name}
      </span>
      <div className="flex flex-wrap items-baseline justify-between gap-x-2 tabular-nums">
        <span className="text-lg font-semibold text-ink">{formatPlatinumValue(arcane.sell)}</span>
        <span className="text-xs text-ink-dim">{t('packs.perWeek', { n: count(arcane.soldWeek) })}</span>
      </div>
      <RankPips copies={Math.round(copies)} arcane={arcane} />
    </Card>
  );
}

/** Warframe's rank diamonds, filled to the rank the average number of copies makes. */
function RankPips({ copies, arcane }: { copies: number; arcane: PackArcane }) {
  const { t } = useTranslation();
  const reached = rankReached(copies, arcane.maxRank);
  const label = t('packs.copies', { n: count(copies), needed: arcane.copies });
  return (
    <div className="flex items-center gap-1.5 pt-1 text-xs text-ink-dim tabular-nums" title={label}>
      {Array.from({ length: arcane.maxRank }, (_, index) => (
        <i
          key={index}
          aria-hidden="true"
          className={cn('size-2 rotate-45 rounded-[1.5px]', index < reached ? 'bg-ink' : 'bg-fill-hover')}
        />
      ))}
      <span className="ml-auto" aria-label={label}>
        {count(copies)} / {arcane.copies}
      </span>
    </div>
  );
}

/** A drop not worth ranking up: what is done with it instead, or why it goes back. */
function SmallDrop({ drop: { arcane, use, vosforWorth } }: { drop: DropResult }) {
  const { t } = useTranslation();
  const name = useLocalizedName()(arcane);
  const full = arcane.sell ?? 0;
  return (
    <div className="flex min-w-0 items-center gap-2.5 rounded-md border border-line px-2.5 py-2">
      <ArcaneArt arcane={arcane} name={name} size="size-9" />
      <div className="flex min-w-0 flex-col">
        <span className="truncate text-sm font-semibold text-ink" title={name}>
          {name}
        </span>
        <span className="truncate text-xs text-ink-dim tabular-nums">
          {use === 'sellUnranked'
            ? t('packs.unrankedPrice', { n: formatPlatinumValue(arcane.unrankedSell) })
            : full > vosforWorth || full === 0
              ? t('packs.soldInWeek', { n: count(arcane.soldWeek) })
              : t('packs.vosforWorth', { n: wholePlat(vosforWorth) })}
        </span>
      </div>
    </div>
  );
}

function PacksSkeleton() {
  return (
    <div className="@container max-w-[1180px]" aria-hidden="true">
      <div className="flex flex-col gap-6">
        <div className="flex flex-col gap-3">
          <Skeleton type="text" className="w-24" leafClassName="h-6" />
          <div className="grid grid-cols-4 gap-3 @4xl:grid-cols-6">
            {Array.from({ length: SHELF_LENGTH }, (_, index) => (
              <Card key={index} className={cn('p-3', index >= SHELF_LENGTH_NARROW && 'hidden @4xl:flex')}>
                <Skeleton type="image" leafClassName="h-20" />
                <Skeleton type="text" className="w-3/4" />
                <Skeleton type="text" leafClassName="h-12" />
              </Card>
            ))}
          </div>
        </div>
        <div className="flex flex-col gap-3">
          <Skeleton type="text" className="w-24" leafClassName="h-6" />
          <div className="grid grid-cols-[222px_minmax(0,1fr)] items-start gap-4 @4xl:grid-cols-[292px_minmax(0,1fr)] @4xl:gap-5">
            <Card variant="group" className="gap-3 p-3">
              {Array.from({ length: 10 }, (_, index) => (
                <Skeleton key={index} type="text" leafClassName="h-10 rounded-md" />
              ))}
            </Card>
            <Card>
              <Skeleton type="text" className="w-40" leafClassName="h-7" />
              <Skeleton type="image" leafClassName="h-24" />
              <Skeleton type="image" leafClassName="h-28" />
            </Card>
          </div>
        </div>
      </div>
    </div>
  );
}
