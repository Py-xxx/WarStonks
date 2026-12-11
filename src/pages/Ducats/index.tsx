import { useEffect, useMemo, useState } from 'react';

import { PageContent } from '../../components/PageContent';
import { PageHeading } from '../../components/PageHeading';
import { InfoHint } from '../../components/InfoHint';
import { DetailGroup, ItemThumb, ListRow, RowMetric } from '../../components/ListRow';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { EmptyState } from '@/components/ui/empty-state';
import { Metric, MetricGrid } from '@/components/ui/metric';
import { Panel, PanelHeader, PanelTitle } from '@/components/ui/panel';
import { Skeleton } from '@/components/ui/skeleton';
import { useProgressiveRows } from '../../hooks/useProgressiveRows';
import { useTranslation } from '../../i18n';
import {
  buildBuyDucatRows,
  buildOwnedDucatGroups,
  ownedDucatTotals,
  type BuyDucatRow,
  type DucatBand,
  type OwnedDucatGroup,
  type OwnedDucatLine,
  type OwnedKeepReason,
  type OwnedValueBasis,
} from '../../lib/ducats';
import { getDucatBoard, getSetPlannerStamp, syncOwnedItemsFromAlecaframe } from '../../lib/tauriClient';
import { resolveWfmAssetUrl } from '../../lib/wfmAssets';
import { useAppStore } from '../../stores/useAppStore';
import type { DucatBoard, DucatBoardPart, DucatBoardSet } from '../../types';

/**
 * Ducats: what to hand Baro from your inventory, and what to buy to hand him.
 *
 * One view, two columns, one yardstick (ducats per plat, counting each trade as 3p). Owned is one
 * row per set. The page only loads and renders; every number comes from `lib/ducats.ts`, and the
 * reasoning behind each lives there.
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

/** "Braton Prime Receiver" in "Braton Prime Set" → "Receiver". */
function shortPartName(set: DucatBoardSet, part: DucatBoardPart): string {
  const base = set.name.replace(/\s+Set$/i, '');
  return part.name.startsWith(`${base} `) ? part.name.slice(base.length + 1) : part.name;
}

function setTitle(set: DucatBoardSet): string {
  return set.name.replace(/\s+Set$/i, '');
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

  const ownedGroups = useMemo(() => (board ? buildOwnedDucatGroups(board) : []), [board]);
  const buyRows = useMemo(() => (board ? buildBuyDucatRows(board) : []), [board]);
  const totals = useMemo(() => ownedDucatTotals(ownedGroups), [ownedGroups]);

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
              <span className="truncate font-mono text-xs text-ink-dim tabular-nums">
                {t('ducats.ducatTotal', {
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
              ) : ownedGroups.length === 0 ? (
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
                <OwnedList groups={ownedGroups} />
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

function OwnedList({ groups }: { groups: OwnedDucatGroup[] }) {
  const { t } = useTranslation();
  const [openKey, setOpenKey] = useState<string | null>(null);
  const { visible, hasMore, sentinelRef } = useProgressiveRows(groups, 'owned');

  return (
    <div className="flex flex-col gap-1.5">
      {visible.map((group) => {
        // Copies outside the whole-set line, per part: a part kept for a build and its spares
        // read as one entry.
        const copies = new Map<string, { part: DucatBoardPart; quantity: number }>();
        for (const line of group.lines) {
          if (line.part) {
            const entry = copies.get(line.part.itemKey) ?? { part: line.part, quantity: 0 };
            entry.quantity += line.quantity;
            copies.set(line.part.itemKey, entry);
          }
        }
        const held = [...copies.values()].map(
          ({ part, quantity }) => `${shortPartName(group.set, part)}${quantity > 1 ? ` ×${quantity}` : ''}`,
        );
        const hasWhole = group.lines.some((line) => line.kind === 'wholeSet');
        return (
          <ListRow
            key={group.key}
            expanded={openKey === group.key}
            onToggle={() => setOpenKey((current) => (current === group.key ? null : group.key))}
            toggleLabel={t('ducats.toggleRow')}
            tone={group.band ? BAND_TONE[group.band] : undefined}
            head={
              <>
                <ItemThumb
                  src={resolveWfmAssetUrl(group.set.imagePath, group.set.slug, group.set.name)}
                  fallback={initials(group.set.name)}
                  size="size-8"
                />
                <span className="flex min-w-24 flex-1 items-center gap-1.5">
                  <span className="shrink-0 truncate text-xs font-medium text-ink">{setTitle(group.set)}</span>
                  {group.buildProgress !== null ? (
                    <Badge size="sm" tone="neutral">
                      {t('ducats.built', { pct: Math.round(group.buildProgress * 100) })}
                    </Badge>
                  ) : null}
                  <span className="min-w-0 truncate text-xs text-ink-dim">
                    {hasWhole ? [t('ducats.wholeSet'), ...held].join(' · ') : held.join(' · ')}
                  </span>
                </span>
                <RowMetric
                  label={t('ducats.colDucats')}
                  value={group.ratio === null ? '—' : group.ducats.toLocaleString()}
                  width="w-14"
                />
                <RowMetric
                  label={t('ducats.colValue')}
                  value={group.ratio === null ? '—' : formatPlat(group.plat)}
                  width="w-14"
                />
                <RowMetric label={t('ducats.colRatio')} value={formatRatio(group.ratio)} width="w-16" />
              </>
            }
          >
            <OwnedDetail group={group} />
          </ListRow>
        );
      })}
      {hasMore ? <div ref={sentinelRef} className="h-px" /> : null}
    </div>
  );
}

function OwnedDetail({ group }: { group: OwnedDucatGroup }) {
  const { t } = useTranslation();
  const offered = group.lines.filter((line) => line.action === 'ducat');
  const kept = group.lines.filter((line) => line.action !== 'ducat');
  return (
    <>
      {offered.length > 0 ? (
        <DetailGroup label={t('ducats.groupDucat')} tone="primary">
          {offered.map((line) => (
            <OwnedLine key={line.key} set={group.set} line={line} />
          ))}
        </DetailGroup>
      ) : null}
      {kept.length > 0 ? (
        <DetailGroup label={t('ducats.groupKeep')} tone="muted">
          {kept.map((line) => (
            <OwnedLine key={line.key} set={group.set} line={line} />
          ))}
        </DetailGroup>
      ) : null}
    </>
  );
}

const KEEP_REASON_KEY = {
  building: 'ducats.keepBuilding',
  worthMore: 'ducats.keepWorthMore',
  sellsAsSet: 'ducats.keepSellsAsSet',
} as const satisfies Record<OwnedKeepReason, string>;

const BASIS_KEY = {
  alone: 'ducats.basisAlone',
  setShare: 'ducats.basisSetShare',
  wholeSet: 'ducats.basisWholeSet',
} as const satisfies Record<OwnedValueBasis, string>;

/** One entry in a set's detail: what it is, why it is kept if it is, and its three figures. */
function OwnedLine({ set, line }: { set: DucatBoardSet; line: OwnedDucatLine }) {
  const { t } = useTranslation();
  const name = line.part ? shortPartName(set, line.part) : t('ducats.wholeSet');
  const live = line.part ? line.part.livePrice : set.livePrice;
  let reason: string | null = null;
  if (line.action === 'unpriced') {
    reason = t('ducats.unpriced');
  } else if (line.keepReason) {
    reason = t(KEEP_REASON_KEY[line.keepReason]);
    if (line.keepReason === 'building' && line.part) {
      const relics =
        line.part.relicCopies === null
          ? t('ducats.relicsUnknown')
          : t('ducats.relicCopies', { count: formatCount(line.part.relicCopies) });
      reason = `${reason} · ${relics}`;
    }
  }
  const worthTitle =
    line.basis === null
      ? undefined
      : `${t(BASIS_KEY[line.basis])} · ${live ? t('ducats.livePrice') : t('ducats.historyPrice')}`;
  // gap-3 and pr-8 put the three figures under the head's Ducats / Worth / Per plat: the head
  // spaces its metrics by 12px and ends a chevron (32px) short of the row's edge.
  return (
    <div className="flex items-center gap-3 pr-8 text-xs">
      <ItemThumb
        src={
          line.part
            ? resolveWfmAssetUrl(line.part.imagePath, line.part.slug, line.part.name)
            : resolveWfmAssetUrl(set.imagePath, set.slug, set.name)
        }
        fallback={initials(line.part?.name ?? set.name)}
        size="size-6"
      />
      <span className="flex min-w-0 flex-1 items-baseline gap-1.5">
        <span className="shrink-0 text-ink-soft">
          {name}
          {line.quantity > 1 ? ` ×${line.quantity}` : ''}
        </span>
        {reason ? <span className="min-w-0 truncate text-ink-faint">{reason}</span> : null}
      </span>
      <span className="w-14 shrink-0 text-right font-mono text-ink tabular-nums">{line.ducatsEach}</span>
      <span className="w-14 shrink-0 text-right font-mono text-ink tabular-nums" title={worthTitle}>
        {formatPlat(line.valueEach)}
      </span>
      <span className="w-16 shrink-0 text-right font-mono text-ink tabular-nums">{formatRatio(line.ratio)}</span>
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
                    <Badge size="sm" tone="purple">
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
              <div className="flex flex-col gap-3">
                <MetricGrid columns={3}>
                  <Metric label={t('ducats.plainRatio')} value={formatRatio(row.plainRatio)} />
                </MetricGrid>
                <SetParts set={set} />
              </div>
            ) : (
              <div className="flex flex-col gap-3">
                {set ? <span className="text-xs text-ink-dim">{set.name}</span> : null}
                <MetricGrid columns={3}>
                  <Metric label={t('ducats.sellsFor')} value={formatPlat(part?.sellPrice ?? null)} />
                  <Metric label={t('ducats.plainRatio')} value={formatRatio(row.plainRatio)} />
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
      <span className="font-mono text-xs text-ink-faint">
        {t('ducats.parts')}
      </span>
      {set.parts.map((part) => (
        <div key={part.itemKey} className="flex items-center gap-2 text-xs">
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
