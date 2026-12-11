import { useEffect, useMemo, useState } from 'react';

import { PageContent } from '../../components/PageContent';
import { PageHeading } from '../../components/PageHeading';
import { InfoHint } from '../../components/InfoHint';
import { ItemThumb, ListRow, RowMetric } from '../../components/ListRow';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { EmptyState } from '@/components/ui/empty-state';
import { Metric, MetricGrid } from '@/components/ui/metric';
import { Panel, PanelHeader, PanelTitle } from '@/components/ui/panel';
import { Skeleton } from '@/components/ui/skeleton';
import { useProgressiveRows } from '../../hooks/useProgressiveRows';
import { useTranslation } from '../../i18n';
import {
  breakSetLoss,
  buildBuyDucatRows,
  buildOwnedDucatRows,
  goodOwnedTotals,
  setShareEach,
  type BuyDucatRow,
  type DucatBand,
  type OwnedDucatRow,
  type OwnedValueBasis,
} from '../../lib/ducats';
import { getDucatBoard, getSetPlannerStamp, syncOwnedItemsFromAlecaframe } from '../../lib/tauriClient';
import { resolveWfmAssetUrl } from '../../lib/wfmAssets';
import { useAppStore } from '../../stores/useAppStore';
import type { DucatBoard, DucatBoardSet } from '../../types';

/**
 * Ducats: what to hand Baro from your inventory, and what to buy to hand him.
 *
 * One view, two columns, one yardstick (ducats per plat). The page only loads and renders; every
 * number comes from `lib/ducats.ts`, and the reasoning behind each lives there.
 */

/** Survives leaving the page, so coming back shows the last board at once instead of a skeleton. */
let cachedBoard: { key: string; board: DucatBoard } | null = null;

type LoadStatus = 'loading' | 'ready' | 'error';

const BAND_TONE: Record<DucatBand, 'green' | 'amber' | 'red'> = {
  good: 'green',
  fair: 'amber',
  poor: 'red',
};

function formatPlat(value: number | null): string {
  if (value === null) {
    return '—';
  }
  return value < 10 ? `${(Math.round(value * 10) / 10).toFixed(1)}p` : `${Math.round(value)}p`;
}

function formatRatio(value: number | null): string {
  return value === null ? '—' : (Math.round(value * 10) / 10).toFixed(1);
}

function formatCount(value: number | null): string {
  return value === null ? '—' : (Math.round(value * 10) / 10).toString();
}

function initials(name: string): string {
  return name
    .split(/\s+/)
    .slice(0, 2)
    .map((word) => word[0] ?? '')
    .join('')
    .toUpperCase();
}

function useDucatBoard(): { status: LoadStatus; board: DucatBoard | null; reload: () => void } {
  const inventoryEpoch = useAppStore((s) => s.inventoryEpoch);
  const catalogEpoch = useAppStore((s) => s.catalogEpoch);
  const [board, setBoard] = useState<DucatBoard | null>(() => cachedBoard?.board ?? null);
  const [status, setStatus] = useState<LoadStatus>(() => (cachedBoard ? 'ready' : 'loading'));
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let cancelled = false;
    const load = async () => {
      try {
        // Same order as the Set Planner: bring owned parts up to date from AlecaFrame first. A
        // null result means AlecaFrame is off and the manual inventory stands as entered.
        await syncOwnedItemsFromAlecaframe().catch((error) => {
          console.error('[ducats] AlecaFrame owned-item sync failed', error);
          return null;
        });
        const key = `${catalogEpoch}|${inventoryEpoch}|${await getSetPlannerStamp()}`;
        if (cancelled || (cachedBoard?.key === key && attempt === 0)) {
          if (!cancelled && cachedBoard) {
            setStatus('ready');
          }
          return;
        }
        const next = await getDucatBoard();
        if (cancelled) {
          return;
        }
        cachedBoard = { key, board: next };
        setBoard(next);
        setStatus('ready');
      } catch (error) {
        if (cancelled) {
          return;
        }
        console.error('[ducats] board load failed', error);
        // Keep a board already on screen; only an empty page turns into an error.
        setStatus((current) => (cachedBoard ? current : 'error'));
      }
    };
    void load();
    return () => {
      cancelled = true;
    };
  }, [inventoryEpoch, catalogEpoch, attempt]);

  return {
    status,
    board,
    reload: () => {
      setStatus('loading');
      setAttempt((value) => value + 1);
    },
  };
}

export function DucatsPage() {
  const { t } = useTranslation();
  const setActivePage = useAppStore((s) => s.setActivePage);
  const { status, board, reload } = useDucatBoard();

  const ownedRows = useMemo(() => (board ? buildOwnedDucatRows(board) : []), [board]);
  const buyRows = useMemo(() => (board ? buildBuyDucatRows(board) : []), [board]);
  const totals = useMemo(() => goodOwnedTotals(ownedRows), [ownedRows]);

  const error =
    status === 'error' ? (
      <EmptyState
        icon="ti-alert-triangle"
        title={t('ducats.loadError')}
        action={
          <Button variant="outline" size="sm" onClick={reload}>
            {t('common.retry')}
          </Button>
        }
      />
    ) : null;

  return (
    <>
      <PageHeading page="ducats" aside={<InfoHint text={t('ducats.bandsHint')} />} />
      {/* Side by side from 1280px; below that each list would be too narrow to show a name beside
          its figures, so they stack, each keeping half the height and its own scroll. */}
      <PageContent className="grid min-h-0 grid-rows-2 gap-4 xl:grid-cols-2 xl:grid-rows-1">
        <Panel className="min-h-0">
          <PanelHeader>
            <PanelTitle variant="heading">{t('ducats.owned')}</PanelTitle>
            {totals.ducats > 0 ? (
              <span className="truncate font-mono text-[11px] text-ink-dim tabular-nums">
                {t('ducats.goodTotal', {
                  ducats: totals.ducats.toLocaleString(),
                  plat: totals.plat.toLocaleString(),
                })}
              </span>
            ) : null}
          </PanelHeader>
          <div className="min-h-0 flex-1 overflow-y-auto p-2">
            {error ??
              (status === 'loading' && !board ? (
                <RowsSkeleton />
              ) : ownedRows.length === 0 ? (
                <EmptyState
                  icon="ti-coin"
                  title={t('ducats.ownedEmpty')}
                  action={
                    <Button variant="outline" size="sm" onClick={() => setActivePage('inventory')}>
                      {t('ducats.openInventory')}
                    </Button>
                  }
                />
              ) : (
                <OwnedList rows={ownedRows} />
              ))}
          </div>
        </Panel>

        <Panel className="min-h-0">
          <PanelHeader>
            <PanelTitle variant="heading">{t('ducats.buy')}</PanelTitle>
          </PanelHeader>
          <div className="min-h-0 flex-1 overflow-y-auto p-2">
            {error ??
              (status === 'loading' && !board ? (
                <RowsSkeleton />
              ) : buyRows.length === 0 ? (
                <EmptyState icon="ti-coin" title={t('ducats.buyEmpty')} />
              ) : (
                <BuyList rows={buyRows} sets={board?.sets ?? []} />
              ))}
          </div>
        </Panel>
      </PageContent>
    </>
  );
}

/** Placeholder rows shaped like a collapsed `ListRow`: thumb, name, three right-hand figures. */
function RowsSkeleton() {
  return (
    <div className="flex flex-col gap-1.5" aria-hidden="true">
      {Array.from({ length: 8 }, (_, index) => (
        <div key={index} className="flex items-center gap-3 rounded-lg border border-line px-3 py-2.5">
          <Skeleton type="avatar" className="w-auto shrink-0" leafClassName="size-8 rounded-md" />
          <Skeleton type="text" className="w-40 shrink-0" />
          <span className="min-w-0 flex-1" />
          <Skeleton type="text" className="w-12 shrink-0" />
          <Skeleton type="text" className="w-12 shrink-0" />
          <Skeleton type="text" className="w-12 shrink-0" />
        </div>
      ))}
    </div>
  );
}

function PriceSource({ live, children }: { live: boolean; children: React.ReactNode }) {
  const { t } = useTranslation();
  return <span title={live ? t('ducats.livePrice') : t('ducats.historyPrice')}>{children}</span>;
}

function OwnedList({ rows }: { rows: OwnedDucatRow[] }) {
  const { t } = useTranslation();
  const [openKey, setOpenKey] = useState<string | null>(null);
  const { visible, hasMore, sentinelRef } = useProgressiveRows(rows, 'owned');

  return (
    <div className="flex flex-col gap-1.5">
      {visible.map((row) => (
        <ListRow
          key={row.key}
          expanded={openKey === row.key}
          onToggle={() => setOpenKey((current) => (current === row.key ? null : row.key))}
          toggleLabel={t('ducats.toggleRow')}
          tone={row.band ? BAND_TONE[row.band] : undefined}
          head={
            <>
              <ItemThumb
                src={resolveWfmAssetUrl(row.part.imagePath, row.part.slug, row.part.name)}
                fallback={initials(row.part.name)}
                size="size-8"
              />
              <span className="flex min-w-24 flex-1 items-center gap-1.5">
                <span className="truncate text-xs font-medium text-ink">{row.part.name}</span>
                <Badge size="sm" tone="neutral">
                  ×{row.quantity}
                </Badge>
                {row.inFullSet ? (
                  <Badge size="sm" tone="purple" uppercase>
                    {t('ducats.inFullSet')}
                  </Badge>
                ) : null}
              </span>
              <RowMetric label={t('ducats.colDucats')} value={String(row.ducatsEach)} width="w-14" />
              <PriceSource live={row.part.livePrice}>
                <RowMetric label={t('ducats.colValue')} value={formatPlat(row.valueEach)} width="w-14" />
              </PriceSource>
              <RowMetric label={t('ducats.colRatio')} value={formatRatio(row.ratio)} width="w-16" />
            </>
          }
        >
          <OwnedDetail row={row} />
        </ListRow>
      ))}
      {hasMore ? <div ref={sentinelRef} className="h-px" /> : null}
    </div>
  );
}

function OwnedDetail({ row }: { row: OwnedDucatRow }) {
  const { t } = useTranslation();
  const readings: Array<{ basis: OwnedValueBasis; label: string; value: number | null }> = [
    { basis: 'alone', label: t('ducats.basisAlone'), value: row.part.sellPrice },
    { basis: 'setShare', label: t('ducats.basisSetShare'), value: setShareEach(row.set, row.part) },
  ];
  if (row.inFullSet) {
    readings.push({
      basis: 'breaksSet',
      label: t('ducats.basisBreaksSet'),
      value: breakSetLoss(row.set, row.part),
    });
  }
  return (
    <div className="flex flex-col gap-3">
      <span className="text-[11px] text-ink-dim">{row.set.name}</span>
      <MetricGrid columns={3}>
        {readings.map((reading) => (
          <Metric
            key={reading.basis}
            label={reading.label}
            value={formatPlat(reading.value)}
            className={reading.basis === row.basis ? '' : 'opacity-60'}
            hint={
              reading.basis === row.basis ? (
                <span className="text-ink-soft">· {t('ducats.basisUsed')}</span>
              ) : null
            }
          />
        ))}
      </MetricGrid>
    </div>
  );
}

function BuyList({ rows, sets }: { rows: BuyDucatRow[]; sets: DucatBoardSet[] }) {
  const { t } = useTranslation();
  const [openKey, setOpenKey] = useState<string | null>(null);
  const { visible, hasMore, sentinelRef } = useProgressiveRows(rows, 'buy');
  const setsByKey = useMemo(() => new Map(sets.map((set) => [set.itemKey, set])), [sets]);
  const setOfPart = useMemo(() => {
    const map = new Map<string, DucatBoardSet>();
    for (const set of sets) {
      for (const part of set.parts) {
        if (!map.has(part.itemKey)) {
          map.set(part.itemKey, set);
        }
      }
    }
    return map;
  }, [sets]);

  return (
    <div className="flex flex-col gap-1.5">
      {visible.map((row) => {
        const set = row.kind === 'set' ? setsByKey.get(row.itemKey) : setOfPart.get(row.itemKey);
        const part = row.kind === 'part' ? set?.parts.find((p) => p.itemKey === row.itemKey) : undefined;
        const live = row.kind === 'set' ? Boolean(set?.livePrice) : Boolean(part?.livePrice);
        return (
          <ListRow
            key={row.key}
            expanded={openKey === row.key}
            onToggle={() => setOpenKey((current) => (current === row.key ? null : row.key))}
            toggleLabel={t('ducats.toggleRow')}
            tone={BAND_TONE[row.band]}
            head={
              <>
                <ItemThumb
                  src={resolveWfmAssetUrl(row.imagePath, row.slug, row.name)}
                  fallback={initials(row.name)}
                  size="size-8"
                />
                <span className="flex min-w-24 flex-1 items-center gap-1.5">
                  <span className="truncate text-xs font-medium text-ink">{row.name}</span>
                  {row.kind === 'set' ? (
                    <Badge size="sm" tone="purple" uppercase>
                      {t('ducats.setBadge')}
                    </Badge>
                  ) : null}
                </span>
                <RowMetric label={t('ducats.colDucats')} value={String(row.ducats)} width="w-14" />
                <PriceSource live={live}>
                  <RowMetric label={t('ducats.colPrice')} value={formatPlat(row.price)} width="w-14" />
                </PriceSource>
                <RowMetric label={t('ducats.colPerDay')} value={formatCount(row.tradesPerDay)} width="w-14" />
                <RowMetric label={t('ducats.colRatio')} value={formatRatio(row.ratio)} width="w-16" />
              </>
            }
          >
            {row.kind === 'set' && set ? (
              <SetParts set={set} />
            ) : (
              <div className="flex flex-col gap-3">
                {set ? <span className="text-[11px] text-ink-dim">{set.name}</span> : null}
                <MetricGrid columns={3}>
                  <Metric label={t('ducats.sellsFor')} value={formatPlat(part?.sellPrice ?? null)} />
                </MetricGrid>
              </div>
            )}
          </ListRow>
        );
      })}
      {hasMore ? <div ref={sentinelRef} className="h-px" /> : null}
    </div>
  );
}

function SetParts({ set }: { set: DucatBoardSet }) {
  const { t } = useTranslation();
  return (
    <div className="flex flex-col gap-1.5">
      <span className="font-mono text-[9px] tracking-[0.07em] text-ink-faint uppercase">
        {t('ducats.parts')}
      </span>
      {set.parts.map((part) => (
        <div key={part.itemKey} className="flex items-center gap-2 text-[11px]">
          <ItemThumb
            src={resolveWfmAssetUrl(part.imagePath, part.slug, part.name)}
            fallback={initials(part.name)}
            size="size-6"
          />
          <span className="min-w-0 flex-1 truncate text-ink-soft">
            {part.name}
            {part.quantityInSet > 1 ? ` ×${part.quantityInSet}` : ''}
          </span>
          <span className="font-mono text-ink tabular-nums">
            {(part.ducats ?? 0) * part.quantityInSet}
          </span>
        </div>
      ))}
    </div>
  );
}
