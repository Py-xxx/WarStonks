/**
 * Market › Overview's other ways in (redesign 2026-12), shown only when they apply:
 *
 * - **Set vs parts**, for a set: each part's cheapest listing against the set's, what you hold,
 *   and what finishing yours costs. Watch on a part you are missing.
 * - **Farm it instead**, for anything a relic drops: for a set, the parts you are missing; for
 *   anything else, the item. The relics you hold that drop it, at their best refinement, and runs
 *   for 80%. A part you hold no relics for says so and names the relic that drops it.
 *
 * The models are `lib/marketRoutes.ts`. Nothing here makes a request: the relic drop tables come
 * from the last relic scan, the same data What to farm uses.
 */
import { useEffect, useState } from 'react';
import { Button } from '@/components/ui/button';
import { Panel, PanelHeader, PanelTitle, PanelWell } from '@/components/ui/panel';
import { FarmThisButton } from '../../components/FarmActions';
import { ItemName } from '../../components/ItemName';
import { useTranslation } from '../../i18n';
import { ODDS_TARGET } from '../../lib/relicDropOdds';
import { buildFarmRoute, shortPartName, type FarmRoute, type SetVsParts } from '../../lib/marketRoutes';
import { getArbitrageScannerState } from '../../lib/tauriClient';
import { useAppStore } from '../../stores/useAppStore';
import type { ArbitrageScannerSetEntry, OwnedRelicEntry, RelicRoiEntry } from '../../types';

function formatPt(value: number | null | undefined): string {
  return value === null || value === undefined || Number.isNaN(value) ? '—' : `${Math.round(value)} pt`;
}

/**
 * The last relic scan (read once per visit to Market) and your relics, from the store as What to
 * farm reads them, so an import or a refresh while Market is open shows here. Both are local.
 */
export function useRelicData(): { sets: ArbitrageScannerSetEntry[]; relics: RelicRoiEntry[]; owned: OwnedRelicEntry[] } | null {
  const owned = useAppStore((s) => s.ownedRelics);
  const loadOwnedRelicsCache = useAppStore((s) => s.loadOwnedRelicsCache);
  const [scan, setScan] = useState<{ sets: ArbitrageScannerSetEntry[]; relics: RelicRoiEntry[] } | null>(null);
  useEffect(() => {
    let alive = true;
    void loadOwnedRelicsCache();
    getArbitrageScannerState()
      .then((state) => {
        if (alive) setScan({ sets: state?.latestScan?.results ?? [], relics: state?.latestScan?.relicRoiResults ?? [] });
      })
      .catch(() => {
        if (alive) setScan({ sets: [], relics: [] });
      });
    return () => {
      alive = false;
    };
  }, [loadOwnedRelicsCache]);
  return scan ? { ...scan, owned } : null;
}

export function useFarmRoute(
  item: { slug: string; name: string; imagePath: string | null } | null,
  ownedItems: ReadonlyMap<string, number> | null,
): FarmRoute | null {
  const relicData = useRelicData();
  if (!item || !relicData || relicData.relics.length === 0) return null;
  return buildFarmRoute({
    slug: item.slug,
    name: item.name,
    imagePath: item.imagePath,
    scanSets: relicData.sets,
    relics: relicData.relics,
    ownedRelics: relicData.owned,
    ownedBySlug: ownedItems,
  });
}

export function SetVsPartsPanel({ model, setName }: { model: SetVsParts; setName: string }) {
  const { t } = useTranslation();
  const addExplicitItemToWatchlist = useAppStore((s) => s.addExplicitItemToWatchlist);
  const analysis = useAppStore((s) => s.selectedMarketAnalysis);
  const components = analysis?.supplyContext.components ?? [];

  return (
    <Panel className="h-full gap-0">
      <PanelHeader className="items-start">
        <div className="flex min-w-0 flex-col gap-0.5">
          <PanelTitle variant="heading">{t('mkt.setVsParts')}</PanelTitle>
          <span className="text-xs text-ink-dim tabular-nums">
            {t('mkt.setVsPartsMeta', { set: formatPt(model.setPrice), parts: formatPt(model.partsTotal) })}
          </span>
        </div>
        {model.toFinish !== null && (model.missingCount ?? 0) > 0 ? (
          <div className="ml-auto flex flex-col items-end gap-0.5">
            <span className="text-xl leading-tight font-bold text-accent-green tabular-nums">{formatPt(model.toFinish)}</span>
            <span className="text-xs text-ink-dim">{t('mkt.toFinishYours')}</span>
          </div>
        ) : model.missingCount === 0 ? (
          <span className="ml-auto text-sm font-medium text-accent-green">{t('mkt.setComplete')}</span>
        ) : null}
      </PanelHeader>
      <div className="flex flex-1 flex-col px-4 pb-3" role="table" aria-label={t('mkt.setVsParts')}>
        <div
          role="row"
          className="grid h-7 grid-cols-[minmax(0,1fr)_4rem_5rem_5.5rem] items-center gap-3 text-xs text-ink-dim"
        >
          <span role="columnheader">{t('mkt.part')}</span>
          <span role="columnheader" className="text-right">{t('mkt.you.owned')}</span>
          <span role="columnheader" className="text-right">{t('mkt.cheapest')}</span>
          <span role="columnheader" className="sr-only">{t('health.watch')}</span>
        </div>
        {model.parts.map((part) => {
          const component = components.find((entry) => entry.slug === part.slug);
          const missing = (part.missing ?? 0) > 0;
          return (
            <div
              role="row"
              key={part.slug}
              className="grid h-10 grid-cols-[minmax(0,1fr)_4rem_5rem_5.5rem] items-center gap-3 border-t border-line-subtle text-sm"
            >
              <span role="cell" className="min-w-0 truncate">
                <ItemName name={part.name} slug={part.slug} wfmId={component?.itemKey ?? null} imagePath={part.imagePath} className="text-ink">
                  {shortPartName(part.name, setName)}
                  {part.quantityInSet > 1 ? ` ×${part.quantityInSet}` : ''}
                </ItemName>
              </span>
              <span
                role="cell"
                className={`text-right tabular-nums ${part.owned === null ? 'text-ink-dim' : missing ? 'text-ink-dim' : 'text-accent-green'}`}
              >
                {part.owned === null ? '—' : part.owned}
              </span>
              <span role="cell" className={`text-right tabular-nums ${missing ? 'font-semibold text-ink' : 'text-ink-dim'}`}>
                {formatPt(part.cheapest)}
              </span>
              <span role="cell" className="flex justify-end">
                {missing && component?.itemKey && part.buyAt !== null ? (
                  <Button
                    variant="outline"
                    size="sm"
                    shape="pill"
                    static
                    onClick={() =>
                      addExplicitItemToWatchlist(
                        {
                          itemId: 0,
                          wfmId: component.itemKey,
                          name: part.name,
                          slug: part.slug,
                          maxRank: null,
                          itemFamily: null,
                          imagePath: part.imagePath,
                          bulkTradable: false,
                        },
                        component.variantKey,
                        component.variantLabel,
                        Math.round(part.buyAt as number),
                        part.missing ?? 1,
                      )
                    }
                  >
                    {t('health.watch')}
                  </Button>
                ) : null}
              </span>
            </div>
          );
        })}
      </div>
    </Panel>
  );
}

const REFINEMENT_KEYS = {
  intact: 'refine.intact',
  exceptional: 'refine.exceptional',
  flawless: 'refine.flawless',
  radiant: 'refine.radiant',
} as const;

export function FarmInsteadPanel({ route, itemName }: { route: FarmRoute; itemName: string }) {
  const { t } = useTranslation();
  const farmingSession = useAppStore((s) => s.farmingSession);
  const startFarmingForItem = useAppStore((s) => s.startFarmingForItem);
  const openFarmNow = useAppStore((s) => s.openFarmNow);
  const parts = route.parts.slice(0, 3);
  const farmable = route.parts.filter((part) => part.relics.length > 0);
  const single = route.kind === 'part' ? route.parts[0] : null;
  const subtitle =
    route.kind === 'set'
      ? t('mkt.farmMissingParts', { list: route.parts.map((part) => shortPartName(part.component.name, itemName)).join(', ') })
      : farmable.length > 0
        ? t('mkt.farmFromYourRelics')
        : t('mkt.farmNoRelics');

  return (
    <Panel className="h-full gap-0">
      <PanelHeader className="items-start">
        <div className="flex min-w-0 flex-col gap-0.5">
          <PanelTitle variant="heading">{t('mkt.farmInstead')}</PanelTitle>
          <span className="truncate text-xs text-ink-dim">{subtitle}</span>
        </div>
        {single?.runsForTarget != null ? (
          <div className="ml-auto flex flex-col items-end gap-0.5">
            <span className="text-xl leading-tight font-bold text-ink tabular-nums">
              {t('mkt.runsValue', { n: single.runsForTarget })}
            </span>
            <span className="text-xs text-ink-dim">{t('mkt.runsFor', { pct: Math.round(ODDS_TARGET * 100) })}</span>
          </div>
        ) : null}
      </PanelHeader>
      <div className="flex flex-1 flex-col gap-3 px-4 pb-4">
        <PanelWell className="px-3 py-0">
          {parts.map((part) => {
            const best = part.relics[0];
            const fallback = part.dropsFrom[0];
            // For a set, the part leads and the relic is the second line; for one item, the relic
            // is the whole row.
            const title =
              route.kind === 'set'
                ? shortPartName(part.component.name, itemName)
                : best
                  ? `${best.label} ×${best.count}`
                  : fallback.label;
            const detail = best
              ? [route.kind === 'set' ? `${best.label} ×${best.count}` : null, t(REFINEMENT_KEYS[best.refinement as keyof typeof REFINEMENT_KEYS] ?? 'refine.intact')]
                  .filter(Boolean)
                  .join(' · ')
              : [route.kind === 'set' ? fallback.label : null, fallback.isUnvaulted ? t('mkt.noneOwned') : t('mkt.noneOwnedVaulted')]
                  .filter(Boolean)
                  .join(' · ');
            return (
              <div
                key={part.component.slug}
                className="flex min-h-12 items-center gap-3 border-t border-line-subtle py-2 text-sm first:border-t-0"
              >
                <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                  <span className="truncate font-medium text-ink">{title}</span>
                  <span className="truncate text-xs text-ink-dim">{detail}</span>
                </div>
                {best ? <span className="w-12 shrink-0 text-right tabular-nums">{Math.round(best.chance)}%</span> : null}
                {best && route.kind === 'set' ? (
                  <FarmThisButton
                    size="sm"
                    active={farmingSession?.targetDropSlug === part.component.slug}
                    label={t('mkt.farm')}
                    onClick={() => void startFarmingForItem(part.component.slug, part.component.name)}
                  />
                ) : null}
              </div>
            );
          })}
        </PanelWell>
        <div className="mt-auto flex items-center gap-2">
          {single?.atLeastOne != null ? (
            <>
              <span className="text-xs text-ink-dim">{t('mkt.yourOdds')}</span>
              <span className="text-sm font-semibold text-ink tabular-nums">{Math.round(single.atLeastOne * 100)}%</span>
            </>
          ) : null}
          <Button variant="ghost" size="sm" className="ml-auto" onClick={() => openFarmNow(itemName)}>
            {t('opp.tabWhatToFarmNow')}
          </Button>
          {single && single.relics.length > 0 ? (
            <FarmThisButton
              active={farmingSession?.targetDropSlug === single.component.slug}
              label={t('mkt.farm')}
              onClick={() => void startFarmingForItem(single.component.slug, single.component.name)}
            />
          ) : null}
        </div>
      </div>
    </Panel>
  );
}
