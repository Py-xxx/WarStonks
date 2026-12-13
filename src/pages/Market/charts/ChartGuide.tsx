/**
 * The chart guide (design 2026-12-13, `.claude/design/chart-guide-2026-12.md`, canvas page "Chart
 * guide"): one `Dialog` that walks through every line, indicator, pane and preset on a sample chart
 * that really draws. The chart is the real `PriceChart`, fed by `lib/chartGuideData.ts`; each step
 * (`lib/chartGuide.ts`) sets what it draws and what it highlights.
 *
 * Only "Use this preset" touches your chart: it applies the preset to your real settings for good,
 * with a "Switched to …" toast whose Undo puts back exactly what you had (edited or not). Everything
 * else (the SMA switch, a zoom, a resized pane, a removed pane) happens on the sample and is gone on
 * the next step. The guide reopens on the step it was closed on, until the app restarts.
 *
 * Nothing animates on data: the sample never changes. Opened only from the ? next to Preset.
 */
import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type RefObject } from 'react';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogTitle } from '@/components/ui/dialog';
import { Switch } from '@/components/ui/switch';
import { useTranslation } from '../../../i18n';
import {
  GUIDE_CHAPTERS,
  GUIDE_MARKS,
  GUIDE_STEPS,
  chapterKey,
  guideHeights,
  guideResumeStep,
  rememberGuideStep,
  stepBodyKey,
  stepTitleKey,
  stepTryKey,
  type GuideStep,
} from '../../../lib/chartGuide';
import { GUIDE_BUCKET_MS, guideLevels, guideSample, guideThinSample } from '../../../lib/chartGuideData';
import { latest } from '../../../lib/chartIndicators';
import { computeIndicators, type EventMarker, type TradeMarker } from '../../../lib/chartModel';
import {
  BUILT_IN_PRESETS,
  LINE_KEYS,
  activePreset,
  applyPreset,
  defaultChartSettings,
  type ChartHeightKey,
  type ChartOverlayKey,
  type ChartSettings,
  type ChartStudy,
} from '../../../lib/chartSettings';
import type { ChartHighlight } from '../../../lib/chartView';
import { formatAxisDateTime } from '../../../lib/dateTime';
import { useAppStore } from '../../../stores/useAppStore';
import { LINE_META, OVERLAY_META } from './chartLabels';
import { presetName } from './ChartToolbar';
import { PriceChart, Swatch } from './PriceChart';

export function ChartGuide({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    // An outside click does not close it: a stray click would lose your place, and the Undo
    // toast sits outside the dialog. Esc and the close button still do.
    <Dialog open={open} onOpenChange={onOpenChange} disablePointerDismissal>
      <DialogContent className="max-h-[calc(100vh-32px)] w-[min(1200px,calc(100vw-48px))] max-w-none gap-4 overflow-y-auto">
        {open ? <GuideBody onClose={() => onOpenChange(false)} /> : null}
      </DialogContent>
    </Dialog>
  );
}

function GuideBody({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const [index, setIndexState] = useState(guideResumeStep);
  const setIndex = (next: number) => {
    const clamped = Math.max(0, Math.min(GUIDE_STEPS.length - 1, next));
    rememberGuideStep(clamped);
    setIndexState(clamped);
  };
  const step = GUIDE_STEPS[index];
  // The guide's own root, never replaced by a step change: focus comes back here whenever it would
  // otherwise fall to the body, outside the dialog, and stop ← / → working. That happens after Use
  // this preset (its button becomes the disabled "Using …"), after the toast's Undo, and whenever a
  // step change replaces the focused element (the old step's heading, a rail row of a closed chapter).
  const rootRef = useRef<HTMLDivElement>(null);
  // Only on a step change: the dialog places focus itself when it opens (and StrictMode's second
  // effect run sees the same step, so it moves nothing).
  const shownStep = useRef(index);
  useEffect(() => {
    if (shownStep.current === index) return;
    shownStep.current = index;
    const root = rootRef.current;
    if (root && !root.contains(document.activeElement)) root.focus({ preventScroll: true });
  }, [index]);
  const last = index === GUIDE_STEPS.length - 1;

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    const target = event.target instanceof Element ? event.target : null;
    // Arrow keys belong to a pane edge, a switch, a field or a menu first.
    if (target?.closest('[role="separator"],[role="switch"],[role="menu"],[role="listbox"],input,textarea')) return;
    event.preventDefault();
    setIndex(index + (event.key === 'ArrowRight' ? 1 : -1));
  }

  return (
    <div ref={rootRef} tabIndex={-1} className="flex min-h-0 flex-col gap-4 outline-none" onKeyDown={onKeyDown}>
      <div className="flex h-7 items-center gap-2.5 pr-10">
        <DialogTitle>{t('chartGuide.open')}</DialogTitle>
        <span className="text-xs text-ink-dim tabular-nums">{t('chartGuide.stepOf', { n: index + 1, total: GUIDE_STEPS.length })}</span>
      </div>

      <div className="flex min-h-0 gap-5">
        <GuideRail index={index} onPick={setIndex} />
        {/* Keyed by step: the sample's own switches, zoom and pane sizes start fresh on each step. */}
        <GuideStepView key={step.key} step={step} focusRef={rootRef} />
      </div>

      <div className="flex shrink-0 justify-end gap-2">
        <Button variant="outline" shape="pill" disabled={index === 0} onClick={() => setIndex(index - 1)}>
          <i className="ti ti-arrow-left text-sm" aria-hidden="true" />
          {t('chartGuide.back')}
        </Button>
        <Button shape="pill" onClick={() => (last ? onClose() : setIndex(index + 1))}>
          {last ? t('chartGuide.done') : t('chartGuide.next')}
          {last ? null : <i className="ti ti-arrow-right text-sm" aria-hidden="true" />}
        </Button>
      </div>
    </div>
  );
}

/** The chapters down the side; only the current one is open. A chapter jumps to its first step. */
function GuideRail({ index, onPick }: { index: number; onPick: (index: number) => void }) {
  const { t } = useTranslation();
  const current = GUIDE_STEPS[index].chapter;
  return (
    <nav aria-label={t('chartGuide.steps')} className="flex w-60 shrink-0 flex-col gap-0.5 overflow-y-auto border-r border-line pr-3">
      {GUIDE_CHAPTERS.map((chapter) => {
        const first = GUIDE_STEPS.findIndex((entry) => entry.chapter === chapter);
        const count = GUIDE_STEPS.filter((entry) => entry.chapter === chapter).length;
        const isOpen = chapter === current;
        return (
          <div key={chapter} className="flex flex-col gap-0.5">
            <Button
              variant="ghost"
              size="sm"
              static
              aria-expanded={isOpen}
              className={`h-7.5 w-full justify-start gap-2 px-2 text-sm ${isOpen ? 'font-semibold text-ink' : 'font-medium text-ink-soft'}`}
              onClick={() => onPick(first)}
            >
              <span className="min-w-0 truncate">{t(chapterKey(chapter))}</span>
              <span className="ml-auto text-2xs text-ink-faint tabular-nums">{count}</span>
              <i className={`ti ${isOpen ? 'ti-chevron-down' : 'ti-chevron-right'} text-xs text-ink-dim`} aria-hidden="true" />
            </Button>
            {isOpen
              ? GUIDE_STEPS.map((entry, position) =>
                  entry.chapter === chapter ? (
                    <Button
                      key={entry.key}
                      variant="ghost"
                      size="sm"
                      static
                      aria-current={position === index ? 'step' : undefined}
                      className={`h-auto min-h-7 w-full justify-start py-1 pr-2 pl-5 text-left text-sm font-normal whitespace-normal ${
                        position === index ? 'bg-fill-hover font-medium text-ink' : position < index ? 'text-ink-soft' : 'text-ink-dim'
                      }`}
                      onClick={() => onPick(position)}
                    >
                      {t(stepTitleKey(entry.key))}
                    </Button>
                  ) : null,
                )
              : null}
          </div>
        );
      })}
    </nav>
  );
}

const MAIN = guideSample();
const THIN = guideThinSample();
const MAIN_INDICATORS = computeIndicators(MAIN.warmup, MAIN.visible);
const THIN_INDICATORS = computeIndicators(THIN.warmup, THIN.visible);

/** Sample trades and a Baro visit, for the markers step. */
const SAMPLE_TRADES: TradeMarker[] = [
  { t: MAIN.visible[29].t, price: MAIN.visible[29].lowest as number, side: 'buy', quantity: 1 },
  { t: MAIN.visible[58].t, price: (MAIN.visible[58].lowest as number) + 2, side: 'sell', quantity: 1 },
];
const SAMPLE_EVENTS: EventMarker[] = [
  { kind: 'baro', from: MAIN.visible[40].t, to: MAIN.visible[48].t, start: MAIN.visible[40].t, instant: false },
];

function GuideStepView({ step, focusRef }: { step: GuideStep; focusRef: RefObject<HTMLDivElement | null> }) {
  const { t } = useTranslation();
  const chartSettings = useAppStore((state) => state.chartSettings);
  const updateChartSettings = useAppStore((state) => state.updateChartSettings);
  const pushToast = useAppStore((state) => state.pushToast);
  // The sample's own state, gone on the next step.
  const [study, setStudy] = useState<ChartStudy>(step.study);
  const [resized, setResized] = useState<Partial<Record<ChartHeightKey, number>>>({});

  const sample = step.sample === 'thin' ? THIN : MAIN;
  const indicators = step.sample === 'thin' ? THIN_INDICATORS : MAIN_INDICATORS;
  const buckets = sample.visible;

  const settings: ChartSettings = useMemo(
    () => ({
      ...defaultChartSettings(),
      type: 'line',
      study,
      markers: { trades: step.markers, events: step.markers, watch: false, listing: false },
      heights: { ...guideHeights(step, study.panes), ...resized },
    }),
    [step, study, resized],
  );

  const highlights: ChartHighlight[] = step.highlights.map((mark) => {
    const label = mark.label ? t(mark.label, { value: GUIDE_MARKS.window.average }) : null;
    if (mark.kind === 'span') return { kind: 'span', from: mark.from, to: mark.to, label, labelAt: mark.labelAt ?? 'top' };
    const value =
      mark.on === 'lowest'
        ? buckets[mark.index].lowest
        : mark.on === 'sma'
          ? buckets[mark.index].sma
          : mark.on === 'emaFast'
            ? (indicators.emaFast.value?.[mark.index] ?? null)
            : (indicators.donchian.value?.upper[mark.index] ?? null);
    return { kind: 'point', index: mark.index, value: value ?? 0, label };
  });

  const formatHover = (time: number) => {
    const parts = formatAxisDateTime(new Date(time).toISOString());
    return `${parts.date} · ${parts.time}`;
  };
  const formatTick = (time: number, spanMs: number) => {
    const parts = formatAxisDateTime(new Date(time).toISOString());
    return spanMs < 4 * 86_400_000 ? `${parts.date} ${parts.time}` : parts.date;
  };

  const legend = () => (
    <>
      {LINE_KEYS.filter((key) => study.lines[key]).map((key) => {
        const value = latest(buckets.map((bucket) => bucket[key]));
        return (
          <span key={key} className="flex items-center gap-1.5 text-xs text-ink-dim">
            <Swatch color={LINE_META[key].color} />
            {t(LINE_META[key].short)}
            <b className="font-semibold text-ink tabular-nums">{value !== null ? Math.round(value) : '—'}</b>
          </span>
        );
      })}
      {(Object.keys(study.overlays) as ChartOverlayKey[])
        .filter((key) => study.overlays[key])
        .map((key) => {
          const value =
            key === 'ema'
              ? indicators.emaFast.value && latest(indicators.emaFast.value)
              : key === 'sma'
                ? latest(buckets.map((bucket) => bucket.sma))
                : key === 'vwap'
                  ? indicators.vwap.value && latest(indicators.vwap.value)
                  : key === 'bollinger'
                    ? indicators.bollinger.value && latest(indicators.bollinger.value.middle)
                    : indicators.donchian.value && latest(indicators.donchian.value.middle);
          return (
            <span key={key} className="flex items-center gap-1.5 text-xs text-ink-dim">
              <Swatch color={OVERLAY_META[key].color} style={OVERLAY_META[key].dashed ? 'dashed' : 'solid'} />
              {t(OVERLAY_META[key].short)}
              <b className="font-semibold text-ink tabular-nums">{value !== null && value !== undefined ? Math.round(value) : '—'}</b>
            </span>
          );
        })}
      <span className="ml-auto text-xs text-ink-dim">{t('chartGuide.sample')}</span>
    </>
  );

  return (
    <div className="flex min-w-0 flex-1 flex-col gap-4">
      <div className="min-w-0 rounded-md bg-well px-3 pt-2.5 pb-1 shadow-well">
        <PriceChart
          buckets={buckets}
          indicators={indicators}
          settings={settings}
          bucketMs={GUIDE_BUCKET_MS}
          levels={guideLevels(sample, step.allLevels)}
          levelHints={{}}
          trades={step.markers ? SAMPLE_TRADES : []}
          events={step.markers ? SAMPLE_EVENTS : []}
          phase="ready"
          ariaLabel={t('chartGuide.sample')}
          formatTick={formatTick}
          formatHover={formatHover}
          onRemovePane={(pane) => setStudy((current) => ({ ...current, panes: current.panes.filter((entry) => entry !== pane) }))}
          onShowLonger={null}
          legend={legend}
          hasHistory
          onHeightChange={(key, px) =>
            setResized((current) => {
              const next = { ...current };
              if (px === null) delete next[key];
              else next[key] = px;
              return next;
            })
          }
          viewKey={`guide:${step.key}`}
          highlights={highlights}
        />
      </div>

      {/* Held at four lines of text plus a control row, so Back and Next never move. */}
      <div className="flex min-h-47 flex-col gap-3">
        <div className="flex max-w-165 flex-col gap-1.5">
          <span className="text-xs text-ink-dim">{t(chapterKey(step.chapter))}</span>
          <h3 className="text-lg leading-6 font-semibold text-ink">{t(stepTitleKey(step.key))}</h3>
          <p className="text-base leading-[22px] text-ink-soft">{t(stepBodyKey(step.key))}</p>
        </div>
        {step.tryIt ? (
          <div className="flex items-center gap-2.5 text-sm">
            <span className="text-xs text-ink-dim">{t('chartGuide.tryIt')}</span>
            {step.tryIt === 'smaSwitch' ? (
              <label className="flex items-center gap-2 text-ink-soft">
                <Switch
                  size="sm"
                  checked={study.overlays.sma}
                  onCheckedChange={(checked) => setStudy((current) => ({ ...current, overlays: { ...current.overlays, sma: checked } }))}
                />
                {t('chart.overlay.sma')}
              </label>
            ) : (
              <span className="text-ink-soft">{t(stepTryKey(step.key))}</span>
            )}
          </div>
        ) : null}
        {step.preset ? (
          <PresetRow
            presetId={step.preset}
            settings={chartSettings}
            onUse={() => {
              const before = { study: chartSettings.study, presetId: chartSettings.presetId };
              const preset = BUILT_IN_PRESETS.find((entry) => entry.id === step.preset);
              updateChartSettings((current) => applyPreset(current, step.preset as string));
              pushToast(t('chartGuide.switched', { name: preset ? presetName(preset, t) : '' }), 'info', {
                label: t('chartGuide.undo'),
                run: () => {
                  updateChartSettings((current) => ({ ...current, study: before.study, presetId: before.presetId }));
                  focusRef.current?.focus({ preventScroll: true });
                },
              });
              // The button turns into the disabled "Using …", which cannot hold focus.
              focusRef.current?.focus({ preventScroll: true });
            }}
          />
        ) : null}
      </div>
    </div>
  );
}

/** "Use this preset", and what your real chart is on now. */
function PresetRow({ presetId, settings, onUse }: { presetId: string; settings: ChartSettings; onUse: () => void }) {
  const { t } = useTranslation();
  const { preset, edited } = activePreset(settings);
  const target = BUILT_IN_PRESETS.find((entry) => entry.id === presetId);
  const using = preset?.id === presetId && !edited;
  return (
    <div className="flex items-center gap-3">
      {using && target ? (
        <Button variant="outline" shape="pill" disabled className="text-accent-primary-soft">
          <i className="ti ti-check text-sm" aria-hidden="true" />
          {t('chartGuide.usingPreset', { name: presetName(target, t) })}
        </Button>
      ) : (
        <Button variant="tinted" tone="primary" shape="pill" onClick={onUse}>
          {t('chartGuide.usePreset')}
        </Button>
      )}
      <span className="text-xs text-ink-dim">
        {t('chartGuide.yourChart', { name: preset ? presetName(preset, t) : t('chart.presetNone') })}
        {edited ? <span className="text-ink-faint"> · {t('chart.edited')}</span> : null}
      </span>
    </div>
  );
}
