/**
 * Market › Charts' supporting surfaces (redesign 2026-12): the range strip over the chart, and
 * the two panels under it, "What the chart says" and "Order book over time".
 */
import { useMemo, useRef } from 'react';
import { Metric } from '@/components/ui/metric';
import { Panel, PanelHeader, PanelTitle } from '@/components/ui/panel';
import { SegmentedControl } from '@/components/ui/segmented';
import { Skeleton } from '@/components/ui/skeleton';
import { useTranslation } from '../../../i18n';
import type { TranslationKey } from '../../../i18n/en';
import { useElementWidth } from '../../../hooks/useElementWidth';
import {
  chartSignals,
  emaCross,
  lastReversal,
  lineRuns,
  priceDomain,
  rangeStability,
  spreadStats,
  trendReading,
  type ChartBucket,
  type ChartIndicators,
  type RangeSummary,
  type SignalChip,
} from '../../../lib/chartModel';
import { DOMAIN_KEYS, type ChartDomainKey, type ChartReadFrom } from '../../../lib/chartSettings';
import type { ItemAnalyticsResponse, OrderbookPressureSummary } from '../../../types';
import { MarketChip, SignalMeter, type MarketTone } from '../parts';
import { DOMAIN_SHORT } from './chartLabels';
import type { ChartPhase } from './PriceChart';

function fmtPct(value: number | null | undefined, digits = 1): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return '—';
  const sign = value > 0 ? '+' : value < 0 ? '−' : '';
  return `${sign}${Math.abs(value).toFixed(digits)}%`;
}

function fmtPt(value: number | null | undefined): string {
  return value === null || value === undefined || !Number.isFinite(value) ? '—' : `${Math.round(value)} pt`;
}

// ---------------------------------------------------------------------------------------------
// Range strip

export function RangeStrip({
  domain,
  onDomainChange,
  summary,
  phase,
  formatDate,
}: {
  domain: ChartDomainKey;
  onDomainChange: (domain: ChartDomainKey) => void;
  summary: RangeSummary | null;
  phase: ChartPhase;
  formatDate: (t: number) => string;
}) {
  const { t } = useTranslation();
  const ready = phase === 'ready' && summary !== null;
  const change = summary?.changePct ?? null;
  const stability = summary?.stability ?? null;
  const value = (node: React.ReactNode) => (ready ? node : <Skeleton className="h-5 w-16" />);
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-x-8 gap-y-3">
      <SegmentedControl<ChartDomainKey>
        aria-label={t('chart.range')}
        value={domain}
        onValueChange={onDomainChange}
        options={DOMAIN_KEYS.map((key) => ({ value: key, label: DOMAIN_SHORT[key] }))}
      />
      <Metric
        label={t('chart.change')}
        tone={change === null || Math.abs(change) < 0.05 ? 'neutral' : change > 0 ? 'green' : 'red'}
        value={value(fmtPct(change))}
      />
      <Metric
        label={summary?.high ? t('chart.highOn', { date: formatDate(summary.high.t) }) : t('chart.band.high')}
        value={value(fmtPt(summary?.high?.value))}
      />
      <Metric
        label={summary?.low ? t('chart.lowOn', { date: formatDate(summary.low.t) }) : t('chart.band.low')}
        value={value(fmtPt(summary?.low?.value))}
      />
      <div className="flex min-w-0 flex-col gap-1">
        <span className="text-xs text-ink-dim">{t('chart.nowInRange')}</span>
        {ready ? (
          <span className="flex h-6 items-center gap-2">
            <span className="relative h-1.5 w-20 rounded-full bg-fill" aria-hidden="true">
              {summary?.nowInRange !== null && summary?.nowInRange !== undefined ? (
                <span
                  className="absolute top-1/2 size-2.5 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-bg-surface bg-chart-lowest"
                  style={{ left: `${summary.nowInRange}%` }}
                />
              ) : null}
            </span>
            <span className="text-base font-semibold text-ink tabular-nums">
              {summary?.nowInRange !== null && summary?.nowInRange !== undefined ? `${Math.round(summary.nowInRange)}%` : '—'}
            </span>
          </span>
        ) : (
          <Skeleton className="h-5 w-24" />
        )}
      </div>
      <Metric label={t('chart.trades')} value={value(summary ? summary.trades.toLocaleString() : '—')} />
      <Metric
        label={t('mkt.volatility')}
        value={value(
          stability ? (
            <>
              {t(`chart.band.${stability.band}` as TranslationKey)}
              <span className="font-normal text-ink-dim"> · {stability.volatility.toFixed(1)}%</span>
            </>
          ) : (
            '—'
          ),
        )}
      />
    </div>
  );
}

// ---------------------------------------------------------------------------------------------
// What the chart says

const SIGNAL_TONE: Record<SignalChip['tone'], MarketTone> = {
  positive: 'green',
  negative: 'red',
  warning: 'amber',
  neutral: 'neutral',
};

const READ_FROM_LINE: Record<ChartReadFrom, keyof Pick<ChartBucket, 'lowest' | 'median' | 'weighted'>> = {
  lowestSell: 'lowest',
  medianSell: 'median',
  weightedAvg: 'weighted',
};

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex h-9 items-center gap-3 border-b border-line-subtle text-sm last:border-b-0">
      <span className="w-20 shrink-0 text-ink-dim">{label}</span>
      <span className="min-w-0 truncate text-ink tabular-nums">{children}</span>
    </div>
  );
}

export function ChartReadingPanel({
  analytics,
  buckets,
  indicators,
  readFrom,
  onReadFromChange,
  phase,
  formatDate,
}: {
  analytics: ItemAnalyticsResponse | null;
  buckets: ChartBucket[];
  indicators: ChartIndicators;
  readFrom: ChartReadFrom;
  onReadFromChange: (value: ChartReadFrom) => void;
  phase: ChartPhase;
  formatDate: (t: number) => string;
}) {
  const { t } = useTranslation();
  const metrics = analytics?.trendQualityBreakdown.tabs[readFrom] ?? analytics?.trendQualityBreakdown.tabs.lowestSell ?? null;
  const line = useMemo(() => buckets.map((bucket) => bucket[READ_FROM_LINE[readFrom]]), [buckets, readFrom]);
  const trend = metrics ? trendReading(metrics.slope3h, metrics.slope6h) : null;
  const cross = emaCross(indicators.emaFast.value, indicators.emaSlow.value, buckets);
  const reversal = lastReversal(line, buckets);
  const chips = chartSignals(buckets, indicators);
  const stability = rangeStability(line);
  const ready = phase === 'ready';
  const trendTone = trend === 'rising' || trend === 'recovering' ? 'text-accent-green' : trend === 'falling' || trend === 'cooling' ? 'text-accent-red' : 'text-ink';

  const crossText = cross
    ? cross.crossedAt !== null
      ? t(cross.side === 'up' ? 'chart.cross.crossedUp' : 'chart.cross.crossedDown', { date: formatDate(cross.crossedAt) })
      : t(cross.side === 'up' ? 'chart.cross.over' : 'chart.cross.under', { gap: `${Math.abs(cross.gap).toFixed(1)} pt` })
    : '—';
  const reversalText = reversal
    ? t(reversal.direction === 'up' ? 'chart.reversal.up' : 'chart.reversal.down', { date: formatDate(reversal.t) })
    : t('chart.reversal.none');

  return (
    <Panel className="min-w-0">
      <PanelHeader>
        <PanelTitle variant="heading">{t('chart.reading.title')}</PanelTitle>
        <div className="ml-auto flex items-center gap-2">
          <span className="text-xs text-ink-dim">{t('chart.reading.readFrom')}</span>
          <SegmentedControl<ChartReadFrom>
            aria-label={t('chart.reading.readFrom')}
            value={readFrom}
            onValueChange={onReadFromChange}
            options={[
              { value: 'lowestSell', label: t('chart.line.lowestShort') },
              { value: 'medianSell', label: t('chart.line.medianShort') },
              { value: 'weightedAvg', label: t('chart.line.weighted') },
            ]}
          />
        </div>
      </PanelHeader>
      <div className="grid min-w-0 grid-cols-[minmax(0,1fr)_minmax(0,14rem)] gap-6 p-4 pt-1">
        <div className="flex min-w-0 flex-col gap-3">
          <div className="flex items-baseline gap-3">
            <span className="text-xs text-ink-dim">{t('chart.reading.trend')}</span>
            {ready ? (
              <>
                <span className={`text-xl font-semibold tracking-tight ${trendTone}`}>
                  {trend ? t(`chart.trend.${trend}` as TranslationKey) : '—'}
                </span>
                {metrics ? (
                  <span className="text-sm text-ink-dim tabular-nums">{t('chart.reading.confidence', { n: Math.round(metrics.confidence) })}</span>
                ) : null}
              </>
            ) : (
              <Skeleton className="h-6 w-32" />
            )}
          </div>
          <div className="grid grid-cols-3 rounded-md bg-well px-3 py-2 shadow-well">
            {(['slope1h', 'slope3h', 'slope6h'] as const).map((key, index) => {
              const slope = metrics?.[key] ?? null;
              return (
                <div key={key} className="flex flex-col gap-0.5">
                  <span className="text-xs text-ink-dim">{['1h', '3h', '6h'][index]}</span>
                  <span
                    className={`text-sm font-semibold tabular-nums ${
                      slope === null || Math.abs(slope) < 0.05 ? 'text-ink' : slope > 0 ? 'text-accent-green' : 'text-accent-red'
                    }`}
                  >
                    {ready ? fmtPct(slope, 2) : '—'}
                  </span>
                </div>
              );
            })}
          </div>
          <div className="flex flex-col">
            <Row label={t('chart.cross')}>{ready ? crossText : '—'}</Row>
            <Row label={t('chart.reversal')}>{ready ? reversalText : '—'}</Row>
          </div>
          {ready && chips.length ? (
            <div className="flex flex-wrap gap-1.5">
              {chips.map((chip) => (
                <MarketChip key={chip.key} tone={SIGNAL_TONE[chip.tone]}>
                  {t(`chart.signal.${chip.key}` as TranslationKey)}
                </MarketChip>
              ))}
            </div>
          ) : null}
        </div>
        <div className="flex min-w-0 flex-col gap-3 border-l border-line-subtle pl-6">
          <div className="flex items-baseline gap-3">
            <span className="text-xs text-ink-dim">{t('mkt.stability')}</span>
            {ready ? (
              <span className="text-xl font-semibold tracking-tight text-ink">
                {stability ? t(`chart.steadiness.${stability.band}` as TranslationKey) : '—'}
              </span>
            ) : (
              <Skeleton className="h-6 w-20" />
            )}
          </div>
          <SignalMeter
            label={t('mkt.stability')}
            value={stability ? `${Math.round(stability.stability)}` : '—'}
            fill={stability ? stability.stability / 100 : 0}
            tone="green"
          />
          <SignalMeter
            label={t('mkt.volatility')}
            value={stability ? `${stability.volatility.toFixed(1)}%` : '—'}
            fill={stability ? stability.volatility / 10 : 0}
            tone="amber"
          />
          <SignalMeter
            label={t('mkt.noise')}
            value={stability ? `${Math.round(stability.noise)}` : '—'}
            fill={stability ? stability.noise / 100 : 0}
            tone="blue"
          />
        </div>
      </div>
    </Panel>
  );
}

// ---------------------------------------------------------------------------------------------
// Order book over time

const BOOK_HEIGHT = 112;

export function OrderBookPanel({
  buckets,
  pressure,
  phase,
  rangeLabel,
  formatDate,
}: {
  buckets: ChartBucket[];
  pressure: OrderbookPressureSummary | null;
  phase: ChartPhase;
  rangeLabel: string;
  formatDate: (t: number) => string;
}) {
  const { t } = useTranslation();
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const width = useElementWidth(wrapRef);
  const stats = useMemo(() => spreadStats(buckets), [buckets]);
  const sells = buckets.map((bucket) => bucket.lowest);
  const buys = buckets.map((bucket) => bucket.topBuy);
  const domain = priceDomain([...sells, ...buys]);
  const hasBuys = buys.some((value) => value !== null);
  const tMin = buckets[0]?.t ?? 0;
  const tMax = buckets[buckets.length - 1]?.t ?? 1;
  const x = (index: number) => (buckets.length > 1 ? 4 + ((buckets[index].t - tMin) / Math.max(1, tMax - tMin)) * (width - 8) : width / 2);
  const y = (value: number) => (domain ? 6 + ((domain.max - value) / (domain.max - domain.min)) * (BOOK_HEIGHT - 12) : 0);
  const path = (values: Array<number | null>) =>
    lineRuns(values)
      .runs.map((run) => run.map((index, step) => `${step ? 'L' : 'M'}${x(index).toFixed(1)} ${y(values[index] as number).toFixed(1)}`).join(' '))
      .join(' ');
  const spreadArea = (() => {
    const top: string[] = [];
    const bottom: string[] = [];
    buckets.forEach((bucket, index) => {
      if (bucket.lowest !== null && bucket.topBuy !== null && bucket.topBuy <= bucket.lowest) {
        top.push(`${x(index).toFixed(1)},${y(bucket.lowest).toFixed(1)}`);
        bottom.unshift(`${x(index).toFixed(1)},${y(bucket.topBuy).toFixed(1)}`);
      }
    });
    return [...top, ...bottom].join(' ');
  })();
  const ready = phase === 'ready';

  return (
    <Panel className="min-w-0">
      <PanelHeader>
        <PanelTitle variant="heading">{t('chart.book.title')}</PanelTitle>
        <span className="ml-auto flex items-center gap-3 text-xs text-ink-dim">
          <span className="flex items-center gap-1.5">
            <span className="w-3 border-t-2 border-chart-lowest" aria-hidden="true" />
            {t('chart.line.lowestShort')}
          </span>
          <span className="flex items-center gap-1.5">
            <span className="w-3 border-t-2 border-chart-top-buy" aria-hidden="true" />
            {t('chart.line.topBuy')}
          </span>
        </span>
      </PanelHeader>
      <div className="flex min-w-0 flex-col gap-4 p-4 pt-1">
        <div ref={wrapRef} className="min-w-0" style={{ height: BOOK_HEIGHT }}>
          {!ready ? (
            <Skeleton className="size-full" />
          ) : !hasBuys || !domain || width === 0 ? (
            <div className="grid h-full place-items-center text-sm text-ink-dim">{t('chart.book.empty')}</div>
          ) : (
            <svg width={width} height={BOOK_HEIGHT} role="img" aria-label={t('chart.aria.book', { range: rangeLabel })}>
              <polygon points={spreadArea} fill="var(--color-fill)" />
              <path d={path(buys)} fill="none" stroke="var(--color-chart-top-buy)" strokeWidth={1.5} />
              <path d={path(sells)} fill="none" stroke="var(--color-chart-lowest)" strokeWidth={1.5} />
            </svg>
          )}
        </div>
        <div className="grid grid-cols-3 gap-x-6 gap-y-3">
          <Metric
            label={t('chart.book.spreadNow')}
            value={
              stats.now ? (
                <>
                  {Math.round(stats.now.points)} pt<span className="font-normal text-ink-dim"> · {stats.now.pct.toFixed(0)}%</span>
                </>
              ) : (
                '—'
              )
            }
          />
          <Metric label={t('chart.book.rangeMedian')} value={stats.median !== null ? `${Math.round(stats.median)} pt` : '—'} />
          <Metric
            label={stats.tightest ? t('chart.book.tightest', { date: formatDate(stats.tightest.t) }) : t('chart.book.rangeMedian')}
            value={stats.tightest ? `${Math.round(stats.tightest.points)} pt` : '—'}
          />
          <Metric label={t('mkt.entryDepth')} value={pressure ? pressure.entryDepth.toLocaleString() : '—'} />
          <Metric label={t('mkt.exitDepth')} value={pressure ? pressure.exitDepth.toLocaleString() : '—'} />
        </div>
      </div>
    </Panel>
  );
}
