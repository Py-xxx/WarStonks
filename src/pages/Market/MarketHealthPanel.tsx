/**
 * Market health (redesign 2026-12): will it sell, is the price moving, and can it be trusted.
 * One row each for Liquidity, Trend and Manipulation risk, a sentence and a status, with the
 * detail a click away. It replaced four panels of equal weight (Flip economics, Liquidity, Trend,
 * Manipulation risk) and Event context.
 *
 * Manipulation risk carries everything that can move the price from outside the order book:
 * the WFM-side signals, each world event that touches the item, and the new-item warning (a
 * launch price falls for weeks, so trends and margins overstate). Events and a new item are also
 * badges in the heading; here is where their detail lives.
 *
 * Three of the signals compare several looks at the order book. Until those have run
 * (`patternChecksRan`) they are "Not checked yet", never "Clear", and Low is not green.
 *
 * The rows share the panel's height, so it fills its row beside Price 24h without a gap.
 */
import { useState } from 'react';
import { Button } from '@/components/ui/button';
import { Metric, MetricGrid } from '@/components/ui/metric';
import { Panel, PanelHeader, PanelTitle, PanelWell } from '@/components/ui/panel';
import { Skeleton } from '@/components/ui/skeleton';
import { useTranslation } from '../../i18n';
import { tHealth, tSignalDetail, tTrendSummary } from '../../lib/healthLabels';
import { useAppStore } from '../../stores/useAppStore';
import { newItemLabel, type MarketEventEntry } from './MarketHeader';
import { getRiskTone, getTrendTone } from './posture';

const TONE_TEXT: Record<string, string> = {
  green: 'text-accent-green',
  red: 'text-accent-red',
  amber: 'text-accent-amber',
  blue: 'text-accent-blue',
  cyan: 'text-accent-blue',
  neutral: 'text-ink',
  muted: 'text-ink',
};

/** The signals that need several snapshots (`PATTERN_CHECK_SNAPSHOTS` in `signals.rs`). */
const PATTERN_SIGNALS = new Set(['liquidity_withdrawal', 'volatile_undercut_cycling', 'unstable_buy_pressure']);

function formatNumber(value: number | null | undefined, digits = 1): string {
  return value === null || value === undefined || Number.isNaN(value) ? '—' : value.toFixed(digits);
}

function HealthRow({
  title,
  detail,
  status,
  statusTone,
  expandLabel,
  children,
}: {
  title: string;
  detail: React.ReactNode;
  status: React.ReactNode;
  statusTone: string;
  expandLabel: string;
  children: React.ReactNode;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div className="flex flex-1 flex-col justify-center border-t border-line-subtle py-2.5 first:border-t-0">
      <div className="flex items-center gap-3">
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="text-sm font-medium text-ink">{title}</span>
          <span className="truncate text-xs text-ink-dim tabular-nums">{detail}</span>
        </div>
        <span className={`shrink-0 text-sm font-semibold tabular-nums ${TONE_TEXT[statusTone] ?? 'text-ink'}`}>
          {status}
        </span>
        <Button
          variant="ghost"
          size="icon-sm"
          className="text-ink-dim hover:text-ink"
          aria-expanded={open}
          aria-label={expandLabel}
          title={expandLabel}
          onClick={() => setOpen((value) => !value)}
        >
          <svg
            width="16"
            height="16"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            aria-hidden="true"
            className={`transition-transform duration-150 ${open ? 'rotate-90' : ''}`}
          >
            <path d="m9 6 6 6-6 6" />
          </svg>
        </Button>
      </div>
      {open ? <div className="mt-2.5 flex flex-col gap-2.5">{children}</div> : null}
    </div>
  );
}

function DetailLine({ label, text, tone }: { label: string; text: string; tone?: 'red' | 'amber' }) {
  return (
    <div className="flex min-w-0 flex-col gap-0.5 rounded-md bg-well px-3 py-2 shadow-well">
      <span
        className={`text-xs font-medium ${tone === 'red' ? 'text-accent-red' : tone === 'amber' ? 'text-accent-amber' : 'text-ink-dim'}`}
      >
        {label}
      </span>
      <p className="text-xs leading-relaxed text-ink-soft">{text}</p>
    </div>
  );
}

export function MarketHealthPanel({ events }: { events: MarketEventEntry[] }) {
  const { t } = useTranslation();
  const selectedItem = useAppStore((s) => s.quickView.selectedItem);
  const analysis = useAppStore((s) => s.selectedMarketAnalysis);
  const loading = Boolean(selectedItem) && !analysis;

  const liquidity = analysis?.liquidityDetail ?? null;
  const trend = analysis?.trend ?? null;
  const risk = analysis?.manipulationRisk ?? null;
  const age = analysis?.marketAge ?? null;
  const sold = analysis?.headline.sold48h ?? null;
  const signals = risk?.signals ?? [];
  const activeSignals = signals.filter((signal) => signal.active);
  const uncheckedSignals = risk?.patternChecksRan
    ? []
    : signals.filter((signal) => !signal.active && PATTERN_SIGNALS.has(signal.key));
  const clearSignals = signals.filter((signal) => !signal.active && !uncheckedSignals.includes(signal));

  const liquidityDetail = [
    sold !== null ? t('mkt.health.sold48h', { n: Math.round(sold) }) : null,
    liquidity ? t('mkt.health.nearFloor', { n: liquidity.sellersWithinTwoPt }) : null,
  ]
    .filter(Boolean)
    .join(' · ');

  const riskExtras = events.length + (age?.isNew ? 1 : 0);
  const riskDetail = [
    risk ? t('mkt.health.signals', { n: risk.activeSignals, total: signals.length - uncheckedSignals.length }) : null,
    uncheckedSignals.length > 0 ? t('mkt.health.notChecked', { n: uncheckedSignals.length }) : null,
    age?.isNew ? newItemLabel(t, age) : null,
    events.length > 0 ? t('mkt.health.events', { n: events.length }) : null,
  ]
    .filter(Boolean)
    .join(' · ');
  // A new item, or an event that touches it, moves the price from outside the order book: at
  // least amber, whatever the order book signals say.
  const riskTone =
    risk?.riskLevel === 'High'
      ? 'red'
      : riskExtras > 0
        ? 'amber'
        : risk?.riskLevel === 'Low' && uncheckedSignals.length > 0
          ? 'neutral'
          : getRiskTone(risk?.riskLevel);

  return (
    <Panel className="h-full gap-0">
      <PanelHeader>
        <PanelTitle variant="heading">{t('mkt.health.title')}</PanelTitle>
      </PanelHeader>
      <div className="flex min-h-0 flex-1 flex-col px-4 pb-2">
        {loading ? (
          <Skeleton type="text@3" className="py-2" leafClassName="h-10" />
        ) : !analysis ? (
          <div className="min-h-32 flex-1" />
        ) : (
          <>
            <HealthRow
              title={t('mkt.liquidity')}
              detail={liquidityDetail || '—'}
              status={`${tHealth(t, analysis.headline.liquidityLabel)} · ${Math.round(analysis.headline.liquidityScore ?? 0)}`}
              statusTone="neutral"
              expandLabel={t('mkt.health.showLiquidity')}
            >
              <PanelWell className="p-0">
                <MetricGrid variant="rows">
                  <Metric label={t('mkt.state')} value={tHealth(t, liquidity?.state) || '—'} />
                  <Metric label={t('mkt.demandRatio')} value={formatNumber(liquidity?.demandRatio, 2)} />
                  <Metric label={t('mkt.undercutVelocity')} value={formatNumber(liquidity?.undercutVelocity, 1)} />
                  <Metric
                    label={t('mkt.qtyWeightedDemand')}
                    value={liquidity?.quantityWeightedDemand != null ? `${Math.round(liquidity.quantityWeightedDemand)}%` : '—'}
                  />
                </MetricGrid>
              </PanelWell>
            </HealthRow>

            <HealthRow
              title={t('ov.trend')}
              detail={trend ? tTrendSummary(t, trend) : '—'}
              status={
                trend
                  ? trend.confidence != null
                    ? `${tHealth(t, trend.direction)} · ${Math.round(trend.confidence)}%`
                    : tHealth(t, trend.direction)
                  : '—'
              }
              statusTone={getTrendTone(trend?.direction)}
              expandLabel={t('mkt.health.showTrend')}
            >
              <p className="text-xs leading-relaxed text-ink-soft">{trend ? tTrendSummary(t, trend) : '—'}</p>
              {(trend?.confidenceSummary.reasons ?? []).length > 0 ? (
                <ul className="flex list-disc flex-col gap-1 pl-4 text-xs text-ink-dim">
                  {trend!.confidenceSummary.reasons.map((reason) => (
                    <li key={reason}>{tHealth(t, reason)}</li>
                  ))}
                </ul>
              ) : null}
            </HealthRow>

            <HealthRow
              title={t('mkt.health.manipulation')}
              detail={riskDetail || '—'}
              status={tHealth(t, risk?.riskLevel) || '—'}
              statusTone={riskTone}
              expandLabel={t('mkt.health.showRisk')}
            >
              {age?.isNew ? <DetailLine label={newItemLabel(t, age)} text={t('mkt.newItemDetail')} tone="amber" /> : null}
              {events.map((event) => (
                <DetailLine key={`${event.label}:${event.impact}`} label={event.label} text={event.impact} tone="amber" />
              ))}
              {activeSignals.map((signal) => (
                <DetailLine key={signal.key} label={tHealth(t, signal.label)} text={tSignalDetail(t, signal.detail)} tone="red" />
              ))}
              {clearSignals.length > 0 ? (
                <p className="text-xs text-ink-dim">
                  {t('mkt.health.clear', { list: clearSignals.map((signal) => tHealth(t, signal.label)).join(', ') })}
                </p>
              ) : null}
              {uncheckedSignals.length > 0 ? (
                <p className="text-xs text-ink-dim">
                  {t('mkt.health.notCheckedList', {
                    list: uncheckedSignals.map((signal) => tHealth(t, signal.label)).join(', '),
                  })}
                </p>
              ) : null}
            </HealthRow>
          </>
        )}
      </div>
    </Panel>
  );
}
