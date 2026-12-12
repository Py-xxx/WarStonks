import { useEffect, useMemo, useState } from 'react';

import { PageContent } from '../../components/PageContent';
import { PageHeading } from '../../components/PageHeading';
import { InfoHint } from '../../components/InfoHint';
import { ItemThumb, ListRow } from '../../components/ListRow';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { EmptyState } from '@/components/ui/empty-state';
import { Panel, PanelHeader, PanelTitle } from '@/components/ui/panel';
import { Skeleton } from '@/components/ui/skeleton';
import { useProgressiveRows } from '../../hooks/useProgressiveRows';
import { useTranslation } from '../../i18n';
import type { TranslationKey } from '../../i18n/en';
import {
  buildBuyDucatRows,
  buildOwnedDucatGroups,
  buildRelicDucatRows,
  ownedDucatTotals,
  type BuyDucatRow,
  type DucatBand,
  type OwnedDucatGroup,
  type OwnedDucatLine,
  type OwnedKeepReason,
  type OwnedValueBasis,
  type RelicDucatRow,
} from '../../lib/ducats';
import { getDucatBoard, getSetPlannerStamp, syncOwnedItemsFromAlecaframe } from '../../lib/tauriClient';
import { resolveWfmAssetUrl } from '../../lib/wfmAssets';
import { useAppStore } from '../../stores/useAppStore';
import type { DucatBoard, DucatBoardPart, DucatBoardRelicRefinement, DucatBoardSet } from '../../types';

/**
 * Ducats: what to hand Baro from your inventory, what to buy to hand him, and which of your relics
 * crack into the most ducats.
 *
 * One view, three columns, one yardstick (ducats per plat, counting each trade as 3p). Owned is
 * one row per set with its parts always listed, each marked ducat or keep; Buy is one flat row per
 * item; Relics is a narrow list beside them (2026-12-12). The page only loads and renders; every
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
  const setInventorySubTab = useAppStore((s) => s.setInventorySubTab);
  const { status, board, reload } = useDucatBoard();

  const ownedGroups = useMemo(() => (board ? buildOwnedDucatGroups(board) : []), [board]);
  const buyRows = useMemo(() => (board ? buildBuyDucatRows(board) : []), [board]);
  const relicRows = useMemo(() => (board ? buildRelicDucatRows(board) : []), [board]);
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
  const loading = status === 'loading' && !board;

  return (
    <>
      <PageHeading page="ducats" aside={<InfoHint text={t('ducats.bandsHint')} />} />
      {/* Three columns from 1280px, the relic list narrow on the right. Below that each list would
          be too narrow to show a name beside its figures, so they stack, each with its own scroll. */}
      <PageContent className="grid min-h-0 grid-rows-3 gap-4 xl:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_minmax(0,14rem)] xl:grid-rows-1">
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
              (loading ? (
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
              (loading ? (
                <RowsSkeleton />
              ) : buyRows.length === 0 ? (
                <EmptyState icon="ti-coin" title={t('ducats.buyEmpty')} />
              ) : (
                <BuyList rows={buyRows} sets={board?.sets ?? []} />
              ))}
          </div>
        </Panel>

        <Panel className="min-h-0">
          <PanelHeader>
            <PanelTitle variant="heading">{t('ducats.relics')}</PanelTitle>
          </PanelHeader>
          <div className="min-h-0 flex-1 overflow-y-auto p-2">
            {error ??
              (loading ? (
                <RelicsSkeleton />
              ) : board?.relics == null ? (
                <EmptyState
                  icon="ti-diamond"
                  title={t('ducats.relicsUnknown')}
                  action={
                    <Button
                      variant="outline"
                      size="sm"
                      onClick={() => {
                        setInventorySubTab('owned-relics');
                        setActivePage('inventory');
                      }}
                    >
                      {t('opp.openOwnedRelics')}
                    </Button>
                  }
                />
              ) : relicRows.length === 0 ? (
                <EmptyState icon="ti-diamond" title={t('ducats.relicsEmpty')} />
              ) : (
                <RelicList rows={relicRows} />
              ))}
          </div>
        </Panel>
      </PageContent>
    </>
  );
}

/** Placeholder rows shaped like a compact row: thumb, name, right-hand figures. */
function RowsSkeleton() {
  return (
    <div className="flex flex-col gap-1.5" aria-hidden="true">
      {Array.from({ length: 10 }, (_, index) => (
        <div key={index} className="flex items-center gap-3 rounded-lg border border-line px-3 py-2">
          <Skeleton type="avatar" className="w-auto shrink-0" leafClassName="size-6 rounded-md" />
          <Skeleton type="text" className="w-40 shrink-0" />
          <span className="min-w-0 flex-1" />
          <Skeleton type="text" className="w-10 shrink-0" />
          <Skeleton type="text" className="w-10 shrink-0" />
        </div>
      ))}
    </div>
  );
}

function RelicsSkeleton() {
  return (
    <div className="flex flex-col gap-2 px-1" aria-hidden="true">
      {Array.from({ length: 10 }, (_, index) => (
        <div key={index} className="flex items-center gap-2 py-1">
          <Skeleton type="avatar" className="w-auto shrink-0" leafClassName="size-6 rounded-md" />
          <Skeleton type="text" className="w-24 shrink-0" />
          <span className="min-w-0 flex-1" />
          <Skeleton type="text" className="w-10 shrink-0" />
        </div>
      ))}
    </div>
  );
}

/** Column labels over a list whose rows carry bare figures, so each row is not a stack of labels. */
function ColumnLabels({ labels }: { labels: string[] }) {
  return (
    // The extra pixel is the row's own border, so each label sits over its figures.
    <div className="flex items-center justify-end gap-3 pr-[calc(0.75rem+1px)] pb-1 font-mono text-xs text-ink-faint" aria-hidden="true">
      {labels.map((label) => (
        <span key={label} className="w-14 shrink-0 text-right">
          {label}
        </span>
      ))}
    </div>
  );
}

function Figure({ value, faint = false, title }: { value: string; faint?: boolean; title?: string }) {
  return (
    <span
      className={`w-14 shrink-0 text-right font-mono text-xs tabular-nums ${faint ? 'text-ink-faint' : 'text-ink'}`}
      title={title}
    >
      {value}
    </span>
  );
}

function PriceSource({ live, children }: { live: boolean; children: React.ReactNode }) {
  const { t } = useTranslation();
  return <span title={live ? t('ducats.livePrice') : t('ducats.historyPrice')}>{children}</span>;
}

function OwnedList({ groups }: { groups: OwnedDucatGroup[] }) {
  const { t } = useTranslation();
  const { visible, hasMore, sentinelRef } = useProgressiveRows(groups, 'owned');

  return (
    <div className="flex flex-col gap-1.5">
      <ColumnLabels labels={[t('ducats.colDucats'), t('ducats.colRatio')]} />
      {visible.map((group) => (
        <ListRow
          key={group.key}
          tone={group.band ? BAND_TONE[group.band] : undefined}
          head={
            <>
              <ItemThumb
                src={resolveWfmAssetUrl(group.set.imagePath, group.set.slug, group.set.name)}
                fallback={initials(group.set.name)}
                size="size-6"
              />
              <span className="flex min-w-0 flex-1 items-center gap-1.5">
                <span className="truncate text-xs font-medium text-ink">{setTitle(group.set)}</span>
                {group.buildProgress !== null ? (
                  <Badge size="sm" tone="neutral">
                    {t('ducats.built', { pct: Math.round(group.buildProgress * 100) })}
                  </Badge>
                ) : null}
              </span>
              <span className="w-14 shrink-0 text-right font-mono text-sm font-bold text-ink tabular-nums">
                {group.ratio === null ? '—' : group.ducats.toLocaleString()}
              </span>
              <span className="w-14 shrink-0 text-right font-mono text-sm font-bold text-ink tabular-nums">
                {formatRatio(group.ratio)}
              </span>
            </>
          }
        >
          {group.lines.map((line) => (
            <OwnedLine key={line.key} set={group.set} line={line} />
          ))}
        </ListRow>
      ))}
      {hasMore ? <div ref={sentinelRef} className="h-px" /> : null}
    </div>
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

/**
 * One entry in a set: what it is and its two figures. Anything not to ducat carries a Keep badge
 * and its reason, with its figures dimmed, so what stays reads apart from what goes at a glance.
 */
function OwnedLine({ set, line }: { set: DucatBoardSet; line: OwnedDucatLine }) {
  const { t } = useTranslation();
  const name = line.part ? shortPartName(set, line.part) : t('ducats.wholeSet');
  const live = line.part ? line.part.livePrice : set.livePrice;
  const keep = line.action !== 'ducat';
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
  // What a copy would sell for, net of the trade, and which reading gave it: on the ratio, since
  // the worth column is gone.
  const worthTitle =
    line.basis === null || line.valueEach === null
      ? undefined
      : `${formatPlat(line.valueEach)} · ${t(BASIS_KEY[line.basis])} · ${live ? t('ducats.livePrice') : t('ducats.historyPrice')}`;
  return (
    <div className="flex min-h-6 items-center gap-3 text-xs">
      <ItemThumb
        src={
          line.part
            ? resolveWfmAssetUrl(line.part.imagePath, line.part.slug, line.part.name)
            : resolveWfmAssetUrl(set.imagePath, set.slug, set.name)
        }
        fallback={initials(line.part?.name ?? set.name)}
        size="size-5"
      />
      <span className="flex min-w-0 flex-1 items-center gap-1.5">
        <span className={`shrink-0 ${keep ? 'text-ink-dim' : 'text-ink-soft'}`}>
          {name}
          {line.quantity > 1 ? ` ×${line.quantity}` : ''}
        </span>
        {keep ? (
          <Badge size="sm" tone="blue" className="shrink-0">
            {t('ducats.groupKeep')}
          </Badge>
        ) : null}
        {reason ? (
          <span className="min-w-0 truncate text-ink-faint" title={reason}>
            {reason}
          </span>
        ) : null}
      </span>
      <Figure value={String(line.ducatsEach)} faint={keep} />
      <Figure value={formatRatio(line.ratio)} faint={keep} title={worthTitle} />
    </div>
  );
}

function BuyList({ rows, sets }: { rows: BuyDucatRow[]; sets: DucatBoardSet[] }) {
  const { t } = useTranslation();
  const { visible, hasMore, sentinelRef } = useProgressiveRows(rows, 'buy');
  const setsByKey = useMemo(() => new Map(sets.map((set) => [set.itemKey, set])), [sets]);
  const partsByKey = useMemo(() => {
    const map = new Map<string, DucatBoardPart>();
    for (const set of sets) {
      for (const part of set.parts) {
        if (!map.has(part.itemKey)) {
          map.set(part.itemKey, part);
        }
      }
    }
    return map;
  }, [sets]);

  return (
    <div className="flex flex-col gap-1.5">
      <ColumnLabels labels={[t('ducats.colDucats'), t('ducats.colPrice'), t('ducats.colRatio')]} />
      {visible.map((row) => {
        const live =
          row.kind === 'set'
            ? Boolean(setsByKey.get(row.itemKey)?.livePrice)
            : Boolean(partsByKey.get(row.itemKey)?.livePrice);
        return (
          <ListRow
            key={row.key}
            tone={BAND_TONE[row.band]}
            head={
              <>
                <ItemThumb
                  src={resolveWfmAssetUrl(row.imagePath, row.slug, row.name)}
                  fallback={initials(row.name)}
                  size="size-6"
                />
                <span className="flex min-w-0 flex-1 items-center gap-1.5">
                  <span className="truncate text-xs font-medium text-ink">{row.name}</span>
                  {row.kind === 'set' ? (
                    <Badge size="sm" tone="purple" className="shrink-0">
                      {t('ducats.setBadge')}
                    </Badge>
                  ) : null}
                </span>
                <Figure value={String(row.ducats)} />
                <PriceSource live={live}>
                  <Figure value={formatPlat(row.price)} />
                </PriceSource>
                <span className="w-14 shrink-0 text-right font-mono text-sm font-bold text-ink tabular-nums">
                  {formatRatio(row.ratio)}
                </span>
              </>
            }
          />
        );
      })}
      {hasMore ? <div ref={sentinelRef} className="h-px" /> : null}
    </div>
  );
}

const REFINEMENT_KEY = {
  intact: 'refine.intact',
  exceptional: 'refine.exceptional',
  flawless: 'refine.flawless',
  radiant: 'refine.radiant',
} as const satisfies Record<DucatBoardRelicRefinement['refinement'], TranslationKey>;

/** Your relics, one line per refinement held, by ducats a run from drops worth ducating. */
function RelicList({ rows }: { rows: RelicDucatRow[] }) {
  const { t } = useTranslation();
  const { visible, hasMore, sentinelRef } = useProgressiveRows(rows, 'relics');
  return (
    <div className="flex flex-col">
      <div className="flex justify-end px-1 pb-1 font-mono text-xs text-ink-faint" aria-hidden="true">
        {t('ducats.colPerRun')}
      </div>
      {visible.map((row) => (
        <div key={row.key} className="flex items-center gap-2 border-b border-line px-1 py-1.5 last:border-b-0">
          <ItemThumb
            src={resolveWfmAssetUrl(null, row.slug, `${row.name} Relic`)}
            fallback={initials(row.name)}
            size="size-6"
            chrome={false}
          />
          <span className="flex min-w-0 flex-1 flex-col">
            <span className="truncate text-xs font-medium text-ink">{row.name}</span>
            <span className="truncate text-xs text-ink-faint">
              {t(REFINEMENT_KEY[row.refinement])} ×{row.count}
            </span>
          </span>
          <span className="shrink-0 font-mono text-sm font-bold text-ink tabular-nums">
            {row.ducatsPerRun.toFixed(1)}
          </span>
        </div>
      ))}
      {hasMore ? <div ref={sentinelRef} className="h-px" /> : null}
    </div>
  );
}
