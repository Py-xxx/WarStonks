import { useEffect, useMemo, useState } from 'react';

import { ItemThumb } from '../../components/ListRow';
import { PageContent } from '../../components/PageContent';
import { PageHeading } from '../../components/PageHeading';
import { Button } from '@/components/ui/button';
import { EmptyState } from '@/components/ui/empty-state';
import { Panel, PanelHeader, PanelTitle } from '@/components/ui/panel';
import { Skeleton } from '@/components/ui/skeleton';
import { useLocalizedName } from '../../hooks/useLocalizedName';
import { useTranslation } from '../../i18n';
import type { TranslationKey } from '../../i18n/en';
import {
  DEFAULT_ARCANE_SORT,
  nextArcaneSort,
  sortArcanes,
  vosforPerPlat,
  type ArcaneSortKey,
} from '../../lib/arcanePrices';
import { formatElapsedTime, formatShortLocalDateTime } from '../../lib/dateTime';
import { formatPlatinumValue } from '../../lib/portfolioFormat';
import { getArcanePrices } from '../../lib/tauriClient';
import { resolveWfmAssetUrl } from '../../lib/wfmAssets';
import { selectAlecaframeInventoryAvailable, useAppStore } from '../../stores/useAppStore';
import type { ArcanePriceList } from '../../types';
import { OwnedArcanes } from './OwnedArcanes';

/** The last list read, so returning to the tab shows it while it is read again. */
let lastLoadedList: ArcanePriceList | null = null;

const COLUMNS: { key: ArcaneSortKey; label: TranslationKey; width?: string }[] = [
  { key: 'name', label: 'wl.item' },
  { key: 'price', label: 'mkt.strip.buyAt', width: 'w-18' },
  { key: 'soldWeek', label: 'scan.soldWeek', width: 'w-18' },
  { key: 'vosfor', label: 'scan.vosfor', width: 'w-18' },
  { key: 'vosforPerPlat', label: 'scan.vosforPerPlat', width: 'w-22' },
];

/**
 * Every rank 5 arcane with what buying one usually costs and the Vosfor it dissolves into,
 * cheapest first until a column label is clicked.
 *
 * With AlecaFrame on, the arcanes you hold stand beside it, split into what to dissolve and sell.
 *
 * A plain price list on purpose (user, 2026-12-27). Names are not links: Market opens an arcane at
 * rank 0, whose price would contradict the one beside the name here.
 */
export function ArcanePrices() {
  const { t } = useTranslation();
  const localizedName = useLocalizedName();
  const catalogEpoch = useAppStore((s) => s.catalogEpoch);
  const showsOwned = useAppStore(selectAlecaframeInventoryAvailable);
  const [list, setList] = useState(lastLoadedList);
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [sort, setSort] = useState(DEFAULT_ARCANE_SORT);
  const arcanes = useMemo(
    () => (list ? sortArcanes(list.arcanes, sort, localizedName) : null),
    [list, sort, localizedName],
  );

  useEffect(() => {
    let cancelled = false;
    getArcanePrices()
      .then((next) => {
        lastLoadedList = next;
        if (!cancelled) {
          setList(next);
          setFailed(false);
        }
      })
      .catch((error) => {
        console.error('[scanners] arcane prices failed to load', error);
        if (!cancelled) {
          setFailed(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [catalogEpoch, attempt]);

  return (
    <>
      <PageHeading
        page="scanners"
        meta={
          list ? (
            <>
              {t('scan.arcaneCount', { n: list.arcanes.length })}
              {list.through ? (
                <span title={formatShortLocalDateTime(list.through)}>
                  {' · '}
                  {t('opp.pricesElapsed', { time: formatElapsedTime(list.through) })}
                </span>
              ) : null}
            </>
          ) : failed ? null : (
            <Skeleton type="text" className="w-48 py-[3px]" />
          )
        }
      />
      {/* Side by side where a name still fits next to its figures, otherwise one above the other,
          each with its own scroll. */}
      <PageContent
        className={
          showsOwned
            ? 'grid min-h-0 grid-rows-2 gap-4 xl:grid-cols-[minmax(0,1fr)_minmax(0,1.15fr)] xl:grid-rows-1'
            : 'flex min-h-0 flex-col'
        }
      >
        {showsOwned ? <OwnedArcanes /> : null}
        {/* A list already on screen stays when a later read fails. */}
        {failed && !list ? (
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
        ) : (
          // Held to a reading width, so a name stays near its price on a wide window.
          // The table scrolls inside the panel so its column labels stay in view; `border-separate`
          // because collapsed borders do not travel with a sticky header.
          <Panel className={showsOwned ? 'min-h-0' : 'min-h-0 w-full max-w-3xl'}>
            {showsOwned ? (
              <PanelHeader>
                <PanelTitle variant="heading">{t('scan.allArcanes')}</PanelTitle>
              </PanelHeader>
            ) : null}
            <div className="min-h-0 overflow-y-auto px-3 pb-1">
              <table className="w-full table-fixed border-separate border-spacing-0">
                <thead className="sticky top-0 z-(--z-raised) bg-bg-elevated">
                  <tr className="[&>th]:border-b [&>th]:border-line-subtle [&>th]:px-2.5 [&>th]:py-1 [&>th]:align-bottom [&>th]:text-xs">
                    {COLUMNS.map(({ key, label, width }) => {
                      const active = sort.key === key;
                      return (
                        <th
                          key={key}
                          className={width ? `${width} text-right` : 'text-left'}
                          aria-sort={active ? (sort.descending ? 'descending' : 'ascending') : undefined}
                        >
                          <Button
                            variant="ghost"
                            size="sm"
                            static
                            onClick={() => setSort((current) => nextArcaneSort(current, key))}
                            // Pulled out by its own padding, so the label lines up with its column.
                            // Long labels wrap, which leaves the width to the names.
                            className={`-mx-1.5 h-auto max-w-[calc(100%+12px)] shrink gap-1 px-1.5 py-1 leading-tight font-semibold whitespace-normal ${width ? 'text-right' : 'text-left'} ${active ? 'text-ink' : ''}`}
                          >
                            {t(label)}
                            {active ? (
                              <i
                                className={`ti ${sort.descending ? 'ti-chevron-down' : 'ti-chevron-up'}`}
                                aria-hidden="true"
                              />
                            ) : null}
                          </Button>
                        </th>
                      );
                    })}
                  </tr>
                </thead>
                <tbody className="[&>tr>td]:border-b [&>tr>td]:border-line-subtle [&>tr>td]:px-2.5 [&>tr>td]:py-1.5 [&>tr:last-child>td]:border-b-0">
                  {arcanes
                    ? arcanes.map((arcane) => {
                        const name = localizedName(arcane);
                        const ratio = vosforPerPlat(arcane);
                        return (
                          <tr key={arcane.itemKey}>
                            <td>
                              <div className="flex min-w-0 items-center gap-2.5">
                                <ItemThumb
                                  src={resolveWfmAssetUrl(arcane.imagePath, arcane.slug)}
                                  fallback={name.charAt(0)}
                                  size="size-7"
                                />
                                <span className="truncate text-sm text-ink">{name}</span>
                              </div>
                            </td>
                            <td className="text-right font-mono text-sm font-bold text-ink tabular-nums">
                              {formatPlatinumValue(arcane.price)}
                            </td>
                            <td className="text-right font-mono text-xs text-ink-dim tabular-nums">
                              {arcane.soldWeek?.toLocaleString() ?? '—'}
                            </td>
                            <td className="text-right font-mono text-sm text-ink tabular-nums">
                              {arcane.vosfor?.toLocaleString() ?? '—'}
                            </td>
                            <td className="text-right font-mono text-sm text-ink tabular-nums">
                              {ratio?.toLocaleString(undefined, {
                                minimumFractionDigits: 1,
                                maximumFractionDigits: 1,
                              }) ?? '—'}
                            </td>
                          </tr>
                        );
                      })
                    : Array.from({ length: 12 }, (_, index) => (
                        <tr key={index} aria-hidden="true">
                          <td>
                            <div className="flex items-center gap-2.5">
                              <Skeleton type="avatar" className="w-auto shrink-0" leafClassName="size-7 rounded-md" />
                              <Skeleton type="text" className="w-40" />
                            </div>
                          </td>
                          <td>
                            <Skeleton type="text" className="ml-auto w-10" />
                          </td>
                          <td>
                            <Skeleton type="text" className="ml-auto w-8" />
                          </td>
                          <td>
                            <Skeleton type="text" className="ml-auto w-10" />
                          </td>
                          <td>
                            <Skeleton type="text" className="ml-auto w-8" />
                          </td>
                        </tr>
                      ))}
                </tbody>
              </table>
            </div>
          </Panel>
        )}
      </PageContent>
    </>
  );
}
