/**
 * Market › Overview's heading is the price check (redesign 2026-12): the item is the title, the
 * cheapest listing is the big number, Top bid and Sold 48h beside it. What moves the price sits
 * under the name as badges: each world event that touches the item, and a new-item warning.
 * Their detail is on hover and in Market health's risk row.
 *
 * These are slots for `PageHeading` (`leading`, `meta`, `actions`), not a second heading.
 */
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip';
import { ItemThumb } from '../../components/ListRow';
import { useTranslation } from '../../i18n';
import { translate } from '../../i18n';
import { openExternalUrl } from '../../lib/tauriClient';
import { useAppStore } from '../../stores/useAppStore';
import type { ItemAnalysisResponse, ItemDetailSummary, MarketAge } from '../../types';
import { PageHeading } from '../../components/PageHeading';
import { resolveLocalizedName } from '../../lib/itemNames';
import { resolveWfmAssetUrl } from '../../lib/wfmAssets';
import { useItemEventContext } from './eventContext';

export interface MarketEventEntry {
  label: string;
  impact: string;
}

async function openWiki(url: string) {
  try {
    await openExternalUrl(url);
  } catch (error) {
    console.error('Failed to open external link', error);
    const state = useAppStore.getState();
    state.pushToast(translate(state.language, 'mkt.err.openLink'), 'error');
  }
}

function formatPt(value: number | null | undefined): string {
  return value === null || value === undefined || Number.isNaN(value) ? '—' : `${Math.round(value)} pt`;
}

export function MarketItemArt({ src, name }: { src: string | null; name: string }) {
  return <ItemThumb src={src} fallback={(name || '?').slice(0, 1)} size="size-16" />;
}

/** Shown on the item's badge and in the risk row: `New item · 9 days`. */
export function newItemLabel(t: ReturnType<typeof useTranslation>['t'], age: MarketAge): string {
  return age.ageDays !== null ? t('mkt.newItemDays', { n: age.ageDays }) : t('mkt.newItem');
}

export function MarketItemMeta({
  details,
  stamp,
  refreshing,
  onRefresh,
  refreshLabel,
  events,
  marketAge,
}: {
  details: ItemDetailSummary | null;
  /** `Updated 4m ago`, with `· updating` while the live wave is out. */
  stamp: React.ReactNode;
  refreshing: boolean;
  onRefresh: () => void;
  refreshLabel: string;
  events: MarketEventEntry[];
  marketAge: MarketAge | null;
}) {
  const { t } = useTranslation();
  const facts: React.ReactNode[] = [];
  if (details?.vaulted) facts.push(<span key="vaulted">{t('scan.vaulted')}</span>);
  if (details?.ducats) facts.push(<span key="ducats">{t('evt.ducatsSuffix', { n: details.ducats })}</span>);
  if (details?.wikiLink) {
    facts.push(
      <Button
        key="wiki"
        variant="link"
        size="sm"
        static
        className="h-auto p-0 text-sm"
        onClick={() => {
          void openWiki(details.wikiLink as string);
        }}
      >
        {t('mkt.openWiki')}
      </Button>,
    );
  }
  facts.push(<span key="stamp">{stamp}</span>);

  return (
    <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
      {facts.map((fact, index) => (
        <span key={index} className="flex items-center gap-2">
          {index > 0 ? <span aria-hidden="true">·</span> : null}
          {fact}
        </span>
      ))}
      <Button
        variant="ghost"
        size="icon-sm"
        className="size-6 text-ink-dim hover:text-ink"
        disabled={refreshing}
        aria-label={refreshLabel}
        title={refreshLabel}
        onClick={onRefresh}
      >
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
          <path d="M20 11a8 8 0 1 0-2.3 5.7M20 4v7h-7" />
        </svg>
      </Button>
      {marketAge?.isNew ? (
        <Tooltip>
          <TooltipTrigger render={<span tabIndex={0} className="rounded-full focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring" />}>
            <Badge tone="amber">{newItemLabel(t, marketAge)}</Badge>
          </TooltipTrigger>
          <TooltipContent className="max-w-64">{t('mkt.newItemDetail')}</TooltipContent>
        </Tooltip>
      ) : null}
      {events.map((event) => (
        <Tooltip key={`${event.label}:${event.impact}`}>
          <TooltipTrigger render={<span tabIndex={0} className="rounded-full focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring" />}>
            <Badge tone="amber">{event.label}</Badge>
          </TooltipTrigger>
          <TooltipContent className="max-w-64">{event.impact}</TooltipContent>
        </Tooltip>
      ))}
    </div>
  );
}

/** Cheapest now as the page's one big figure, with its 24h move; Top bid and Sold 48h beside. */
export function MarketPriceCluster({
  cheapest,
  change24h,
  topBid,
  sold48h,
}: {
  cheapest: number | null;
  /** Points moved over the 24h chart; null without a series. */
  change24h: number | null;
  topBid: number | null;
  sold48h: number | null;
}) {
  const { t } = useTranslation();
  return (
    <div className="flex items-end gap-7">
      <div className="flex flex-col items-end gap-0.5">
        <div className="flex items-baseline gap-1.5 tabular-nums">
          {change24h !== null && change24h !== 0 ? (
            <span className={`text-sm font-semibold ${change24h > 0 ? 'text-accent-green' : 'text-accent-red'}`}>
              {t('mkt.changeToday', { n: `${change24h > 0 ? '+' : ''}${Math.round(change24h)}` })}
            </span>
          ) : null}
          <span className="text-3xl leading-none font-bold tracking-tight text-ink">
            {cheapest !== null ? Math.round(cheapest) : '—'}
          </span>
          <span className="text-base font-semibold text-ink-dim">pt</span>
        </div>
        <span className="text-xs text-ink-dim">{t('mkt.strip.cheapestNow')}</span>
      </div>
      <div className="flex flex-col items-end gap-0.5 border-l border-line pl-7">
        <span className="text-xl leading-tight font-semibold text-ink tabular-nums">{formatPt(topBid)}</span>
        <span className="text-xs text-ink-dim">{t('mkt.strip.topBid')}</span>
      </div>
      <div className="flex flex-col items-end gap-0.5">
        <span className="text-xl leading-tight font-semibold text-ink tabular-nums">
          {sold48h !== null ? Math.round(sold48h) : '—'}
        </span>
        <span className="text-xs text-ink-dim">{t('mkt.strip.sold48h')}</span>
      </div>
    </div>
  );
}

/**
 * The item heading Overview and Charts share: art, the item as the title, the meta line (facts,
 * provenance stamp, refresh, event badges) and the price cluster. Charts' stamp and refresh are
 * its own analytics'; the price figures are the same live ones Overview shows.
 */
export function MarketItemHeading({
  details,
  analysis,
  stamp,
  refreshing,
  onRefresh,
  refreshLabel,
}: {
  details: ItemDetailSummary | null;
  analysis: ItemAnalysisResponse | null;
  stamp: React.ReactNode;
  refreshing: boolean;
  onRefresh: () => void;
  refreshLabel: string;
}) {
  const selectedItem = useAppStore((state) => state.quickView.selectedItem);
  const itemNameMap = useAppStore((state) => state.itemNameMap);
  const sellOrders = useAppStore((state) => state.quickView.sellOrders);
  const sparklinePoints = useAppStore((state) => state.quickView.sparklinePoints);
  const events = useItemEventContext(analysis);
  if (!selectedItem) return null;
  const name = resolveLocalizedName(itemNameMap, selectedItem);
  const cheapest = sellOrders.length > 0 ? Math.min(...sellOrders.map((order) => order.platinum)) : null;
  const change24h =
    sparklinePoints.length > 1 ? sparklinePoints[sparklinePoints.length - 1] - sparklinePoints[0] : null;
  return (
    <PageHeading
      title={name}
      leading={
        <MarketItemArt
          src={resolveWfmAssetUrl(details?.imagePath ?? selectedItem.imagePath, selectedItem.slug) ?? null}
          name={name}
        />
      }
      meta={
        <MarketItemMeta
          details={details}
          stamp={stamp}
          refreshing={refreshing}
          onRefresh={onRefresh}
          refreshLabel={refreshLabel}
          events={events}
          marketAge={analysis?.marketAge ?? null}
        />
      }
      actions={
        <MarketPriceCluster
          cheapest={cheapest}
          change24h={change24h}
          topBid={analysis?.headline.topBid ?? null}
          sold48h={analysis?.headline.sold48h ?? null}
        />
      }
    />
  );
}
