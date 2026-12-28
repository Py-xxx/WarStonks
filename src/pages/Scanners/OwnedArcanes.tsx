import { useEffect, useMemo, useState } from 'react';

import { ItemThumb, ListRow } from '../../components/ListRow';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { EmptyState } from '@/components/ui/empty-state';
import { Panel, PanelHeader, PanelTitle } from '@/components/ui/panel';
import { Skeleton } from '@/components/ui/skeleton';
import { useLocalizedName } from '../../hooks/useLocalizedName';
import { useTranslation } from '../../i18n';
import { ownedArcanes, type OwnedArcane } from '../../lib/arcaneDissolve';
import { formatPlatinumValue } from '../../lib/portfolioFormat';
import { PACK_VOSFOR } from '../../lib/vosforPacks';
import { resolveWfmAssetUrl } from '../../lib/wfmAssets';
import { useAppStore } from '../../stores/useAppStore';
import { SwitchLabel } from './SwitchLabel';
import { useArcanePackBoard } from './useArcanePackBoard';

/** AlecaFrame rewrites its file after a mission; the inventory tabs look as often. */
const REFRESH_INTERVAL_MS = 15_000;

/** On to begin with: a ranked arcane is usually one in use, and dissolving cannot be undone. */
let lastHideRanked = true;

/**
 * The arcanes you hold, split into what to dissolve and what to sell. Only shown while AlecaFrame
 * is on: nothing else knows which arcanes you own. The rules are in `lib/arcaneDissolve.ts`.
 */
export function OwnedArcanes() {
  const { t } = useTranslation();
  const inventory = useAppStore((s) => s.alecaInventory);
  const inventoryError = useAppStore((s) => s.alecaInventoryError);
  const loadInventory = useAppStore((s) => s.loadAlecaInventory);
  const inventoryEpoch = useAppStore((s) => s.inventoryEpoch);
  const { board, failed, retry } = useArcanePackBoard();
  const [hideRanked, setHideRanked] = useState(lastHideRanked);

  useEffect(() => {
    void loadInventory();
    const timer = window.setInterval(() => void loadInventory(), REFRESH_INTERVAL_MS);
    return () => window.clearInterval(timer);
  }, [loadInventory, inventoryEpoch]);

  const owned = useMemo(
    () => (inventory && board ? ownedArcanes(inventory.items, board.arcanes) : null),
    [inventory, board],
  );
  const shown = owned?.filter((row) => !hideRanked || row.rank === 0) ?? [];
  const dissolve = shown.filter((row) => row.dissolve);
  const sell = shown.filter((row) => !row.dissolve);
  const vosfor = dissolve.reduce((sum, row) => sum + row.vosfor, 0);
  const error = inventory ? null : inventoryError;

  return (
    <Panel className="min-h-0">
      <PanelHeader>
        <PanelTitle variant="heading">{t('scan.yourArcanes')}</PanelTitle>
        <div className="flex shrink-0 items-center text-sm">
          <SwitchLabel
            label={t('scan.hideRanked')}
            checked={hideRanked}
            onChange={(next) => {
              lastHideRanked = next;
              setHideRanked(next);
            }}
          />
        </div>
      </PanelHeader>
      <div className="min-h-0 flex-1 overflow-y-auto p-2">
        {error || (failed && !board) ? (
          <EmptyState
            icon="ti-alert-triangle"
            title={error ?? t('scan.arcanesLoadError')}
            action={
              <Button
                variant="outline"
                size="sm"
                onClick={() => {
                  void loadInventory();
                  retry();
                }}
              >
                {t('common.retry')}
              </Button>
            }
          />
        ) : !owned ? (
          <OwnedSkeleton />
        ) : shown.length === 0 ? (
          <EmptyState icon="ti-diamond" title={t(owned.length > 0 ? 'scan.onlyRanked' : 'scan.noArcanes')} />
        ) : (
          <div className="flex flex-col gap-4">
            {dissolve.length > 0 ? (
              <section className="flex flex-col gap-1.5">
                <GroupHeader
                  title={t('scan.dissolve')}
                  detail={t('scan.vosforPacks', {
                    vosfor: vosfor.toLocaleString(),
                    packs: Math.floor(vosfor / PACK_VOSFOR).toLocaleString(),
                  })}
                  columns={[t('scan.vosfor'), t('scan.perPlat')]}
                />
                {dissolve.map((row) => (
                  <OwnedRow
                    key={row.key}
                    row={row}
                    detail={t('scan.priceAtMax', { price: formatPlatinumValue(row.arcane.sell) })}
                    figures={[
                      row.vosfor.toLocaleString(),
                      row.vosforPerPlat?.toLocaleString(undefined, {
                        minimumFractionDigits: 1,
                        maximumFractionDigits: 1,
                      }) ?? '—',
                    ]}
                  />
                ))}
              </section>
            ) : null}
            {sell.length > 0 ? (
              <section className="flex flex-col gap-1.5">
                <GroupHeader title={t('scan.sell')} columns={[t('scan.maxRank'), t('scan.perWeek')]} />
                {sell.map((row) => (
                  <OwnedRow
                    key={row.key}
                    row={row}
                    detail={
                      row.missing > 0
                        ? t('scan.moreForMax', { n: row.missing })
                        : row.spare > 0
                          ? t('scan.sellAndKeep', { n: row.full.toLocaleString(), left: row.spare })
                          : t('scan.sellAtMax', { n: row.full.toLocaleString() })
                    }
                    figures={[formatPlatinumValue(row.arcane.sell), row.arcane.soldWeek.toLocaleString()]}
                  />
                ))}
              </section>
            ) : null}
          </div>
        )}
      </div>
    </Panel>
  );
}

function GroupHeader({ title, detail, columns }: { title: string; detail?: string; columns: string[] }) {
  return (
    // The extra pixel is the row's own border, so each label sits over its figures.
    <div className="flex items-baseline gap-3 px-[calc(0.75rem+1px)] pt-1">
      <h3 className="shrink-0 text-sm font-semibold text-ink">{title}</h3>
      <span className="min-w-0 flex-1 truncate text-xs text-ink-dim tabular-nums">{detail}</span>
      {columns.map((column) => (
        <span key={column} className="w-17 shrink-0 text-right text-xs whitespace-nowrap text-ink-dim">
          {column}
        </span>
      ))}
    </div>
  );
}

/** One stack: what it is, what to do with it, and the two figures behind that. */
function OwnedRow({ row, detail, figures }: { row: OwnedArcane; detail: string; figures: [string, string] }) {
  const { t } = useTranslation();
  const name = useLocalizedName()(row.arcane);
  return (
    <ListRow
      tone={row.dissolve ? 'green' : undefined}
      head={
        <>
          <ItemThumb
            src={resolveWfmAssetUrl(row.arcane.imagePath, row.arcane.slug)}
            fallback={name.charAt(0)}
            size="size-9"
            chrome={false}
          />
          <div className="flex min-w-0 flex-1 flex-col">
            <span className="flex min-w-0 items-center gap-1.5 text-sm">
              <span className="truncate font-semibold text-ink" title={name}>
                {name}
              </span>
              <span className="shrink-0 text-ink-dim tabular-nums">×{row.count.toLocaleString()}</span>
              {row.rank > 0 ? (
                <Badge size="sm" tone="neutral" className="shrink-0">
                  {t('watchlist.rankLabel', { n: row.rank })}
                </Badge>
              ) : null}
            </span>
            <span className="truncate text-xs text-ink-dim tabular-nums" title={detail}>
              {detail}
            </span>
          </div>
          <span className="w-17 shrink-0 text-right text-sm font-semibold text-ink tabular-nums">{figures[0]}</span>
          <span className="w-17 shrink-0 text-right text-sm text-ink-soft tabular-nums">{figures[1]}</span>
        </>
      }
    />
  );
}

function OwnedSkeleton() {
  return (
    <div className="flex flex-col gap-1.5" aria-hidden="true">
      {Array.from({ length: 10 }, (_, index) => (
        <ListRow
          key={index}
          head={
            <>
              <Skeleton type="avatar" className="w-auto shrink-0" leafClassName="size-9 rounded-md" />
              <Skeleton type="text" className="w-40" />
              <span className="min-w-0 flex-1" />
              <Skeleton type="text" className="w-10 shrink-0" />
              <Skeleton type="text" className="w-10 shrink-0" />
            </>
          }
        />
      ))}
    </div>
  );
}
