/**
 * The chart guide's steps (design 2026-12-13, `.claude/design/chart-guide-2026-12.md`): what each
 * step draws on the sample, what it highlights, and the preset it offers. Pure data, so a test can
 * check that preset steps draw exactly their preset and that every step has its strings.
 *
 * Text lives in `en.ts` under `chartGuide.*`; keys are built from the step's `key`.
 */
import type { TranslationKey } from '../i18n/en.ts';
import {
  BUILT_IN_PRESETS,
  LEVEL_KEYS,
  LINE_KEYS,
  OVERLAY_KEYS,
  type ChartLevelKey,
  type ChartLineKey,
  type ChartOverlayKey,
  type ChartPaneKey,
  type ChartStudy,
} from './chartSettings.ts';

/** Where each claim in the text sits on the main sample (`chartGuideData.test.ts` checks them). */
export const GUIDE_MARKS = {
  /** RSI over 70 on the climb. */
  overbought: { from: 11, to: 24 },
  /** The 9-bucket window on "What a moving average is", and its average. */
  window: { from: 19, to: 27, average: 58 },
  crossBelow: 33,
  crossAbove: 53,
  /** The thin stretch: few sales, wide spread. */
  thin: { from: 38, to: 46 },
  /** The bands pinch, narrowest at `to`. */
  squeeze: { from: 47, to: 51 },
  /** The breakout: the Donchian top steps up from `from`, on the tallest bars. */
  breakout: { from: 52, to: 55 },
} as const;

/** Price pane plus lower panes, px: the same on every step, so the text under it never moves. */
export const GUIDE_CHART_HEIGHT = 332;
/** A lower pane's height on the sample; two panes share 132. */
export const GUIDE_PANE_HEIGHT = 88;

export type GuideChapterKey = 'start' | 'price' | 'averages' | 'bands' | 'panes' | 'presets' | 'using';

export const GUIDE_CHAPTERS: GuideChapterKey[] = ['start', 'price', 'averages', 'bands', 'panes', 'presets', 'using'];

/** A highlight before it is drawn: a label key, and for a point the line it sits on. */
export type GuideHighlight =
  | { kind: 'span'; from: number; to: number; label: TranslationKey | null; labelAt?: 'top' | 'bottom' }
  | {
      kind: 'point';
      index: number;
      on: 'lowest' | 'sma' | 'emaFast' | 'donchianUpper';
      label: TranslationKey | null;
    };

export type GuideTryIt = 'smaSwitch' | 'zoom' | 'resize';

export interface GuideStep {
  key: string;
  chapter: GuideChapterKey;
  sample: 'main' | 'thin';
  study: ChartStudy;
  /** Lower pane heights; the price pane takes the rest of `GUIDE_CHART_HEIGHT`. */
  paneHeights: Partial<Record<ChartPaneKey, number>>;
  highlights: GuideHighlight[];
  /** A built-in preset this step offers with "Use this preset". */
  preset: string | null;
  tryIt: GuideTryIt | null;
  /** The ladder shows every level (Buy at, Sell at, Fair high, Fair low), not only Cheapest now. */
  allLevels: boolean;
  /** Sample trades and an event on the chart. */
  markers: boolean;
}

function draw(input: {
  lines: ChartLineKey[];
  levels?: ChartLevelKey[];
  overlays?: ChartOverlayKey[];
  panes?: ChartPaneKey[];
  volumeAverage?: boolean;
}): ChartStudy {
  const on = <K extends string>(keys: K[], list: K[]) => Object.fromEntries(keys.map((key) => [key, list.includes(key)])) as Record<K, boolean>;
  return {
    lines: on(LINE_KEYS, input.lines),
    levels: on(LEVEL_KEYS, input.levels ?? []),
    overlays: on(OVERLAY_KEYS, input.overlays ?? []),
    panes: input.panes ?? [],
    volumeAverage: input.volumeAverage ?? false,
  };
}

function presetStudy(id: string): ChartStudy {
  const preset = BUILT_IN_PRESETS.find((entry) => entry.id === id);
  if (!preset) throw new Error(`No built-in preset ${id}`);
  return preset.study;
}

/** Pane heights for a study: one pane at the default, two sharing 132 px. */
function heightsFor(panes: ChartPaneKey[], override: Partial<Record<ChartPaneKey, number>> = {}): Partial<Record<ChartPaneKey, number>> {
  const each = panes.length > 1 ? Math.floor((GUIDE_PANE_HEIGHT * 3) / 2 / panes.length) : GUIDE_PANE_HEIGHT;
  return Object.fromEntries(panes.map((pane) => [pane, override[pane] ?? each]));
}

function step(input: Partial<GuideStep> & Pick<GuideStep, 'key' | 'chapter' | 'study'>): GuideStep {
  return {
    sample: 'main',
    highlights: [],
    preset: null,
    tryIt: null,
    allLevels: false,
    markers: false,
    ...input,
    paneHeights: heightsFor(input.study.panes, input.paneHeights),
  };
}

const M = GUIDE_MARKS;
const cheapest = ['lowest'] as ChartLineKey[];

export const GUIDE_STEPS: GuideStep[] = [
  step({ key: 'intro', chapter: 'start', study: presetStudy('clean') }),

  step({ key: 'lowest', chapter: 'price', study: draw({ lines: cheapest }), highlights: [{ kind: 'point', index: 71, on: 'lowest', label: null }] }),
  step({ key: 'median', chapter: 'price', study: draw({ lines: ['lowest', 'median'] }) }),
  step({ key: 'average', chapter: 'price', study: draw({ lines: ['median', 'average', 'weighted'] }) }),
  step({ key: 'topBuy', chapter: 'price', study: draw({ lines: ['lowest', 'topBuy'] }) }),
  step({
    key: 'gap',
    chapter: 'price',
    study: draw({ lines: ['lowest', 'topBuy'], panes: ['volume'] }),
    highlights: [{ kind: 'span', from: M.thin.from, to: M.thin.to, label: 'chartGuide.mark.gap' }],
  }),
  step({ key: 'levels', chapter: 'price', study: draw({ lines: cheapest, levels: ['buySell', 'fairBand'] }), allLevels: true }),

  step({
    key: 'movingAverage',
    chapter: 'averages',
    study: draw({ lines: ['median'], overlays: ['sma'] }),
    highlights: [
      { kind: 'span', from: M.window.from, to: M.window.to, label: 'chartGuide.mark.window' },
      { kind: 'point', index: M.window.to, on: 'sma', label: null },
    ],
    tryIt: 'smaSwitch',
  }),
  step({ key: 'sma', chapter: 'averages', study: draw({ lines: cheapest, overlays: ['sma'] }) }),
  step({ key: 'ema', chapter: 'averages', study: draw({ lines: cheapest, overlays: ['ema'] }) }),
  step({
    key: 'cross',
    chapter: 'averages',
    study: draw({ lines: cheapest, overlays: ['ema'] }),
    highlights: [
      { kind: 'point', index: M.crossBelow, on: 'emaFast', label: 'chartGuide.mark.crossBelow' },
      { kind: 'point', index: M.crossAbove, on: 'emaFast', label: 'chartGuide.mark.crossAbove' },
    ],
  }),

  step({ key: 'bollinger', chapter: 'bands', study: draw({ lines: cheapest, overlays: ['bollinger'] }) }),
  step({
    key: 'squeeze',
    chapter: 'bands',
    study: draw({ lines: cheapest, overlays: ['bollinger'] }),
    highlights: [{ kind: 'span', from: M.squeeze.from, to: M.squeeze.to, label: 'chartGuide.mark.squeeze' }],
  }),
  step({
    key: 'donchian',
    chapter: 'bands',
    study: draw({ lines: cheapest, overlays: ['donchian'] }),
    highlights: [{ kind: 'point', index: M.breakout.from, on: 'donchianUpper', label: null }],
    tryIt: 'zoom',
  }),
  step({ key: 'vwap', chapter: 'bands', study: draw({ lines: cheapest, overlays: ['vwap'] }) }),

  step({ key: 'volume', chapter: 'panes', study: draw({ lines: cheapest, panes: ['volume'], volumeAverage: true }) }),
  step({
    key: 'rsi',
    chapter: 'panes',
    study: draw({ lines: cheapest, panes: ['rsi'] }),
    paneHeights: { rsi: 132 },
    highlights: [{ kind: 'span', from: M.overbought.from, to: M.overbought.to, label: 'chartGuide.mark.overbought', labelAt: 'bottom' }],
  }),
  step({ key: 'macd', chapter: 'panes', study: draw({ lines: cheapest, panes: ['macd'] }) }),
  step({
    key: 'spread',
    chapter: 'panes',
    study: draw({ lines: ['lowest', 'topBuy'], panes: ['spread'] }),
    highlights: [{ kind: 'span', from: M.thin.from, to: M.thin.to, label: 'chartGuide.mark.gap' }],
  }),
  step({ key: 'trust', chapter: 'panes', sample: 'thin', study: draw({ lines: cheapest, panes: ['volume', 'rsi'] }) }),

  step({ key: 'clean', chapter: 'presets', study: presetStudy('clean'), preset: 'clean' }),
  step({ key: 'trend', chapter: 'presets', study: presetStudy('trend'), preset: 'trend' }),
  step({ key: 'meanReversion', chapter: 'presets', study: presetStudy('meanReversion'), preset: 'meanReversion' }),
  step({
    key: 'breakout',
    chapter: 'presets',
    study: presetStudy('breakout'),
    preset: 'breakout',
    highlights: [
      { kind: 'span', from: M.breakout.from, to: M.breakout.to, label: 'chartGuide.mark.breakout' },
      { kind: 'point', index: M.breakout.from, on: 'donchianUpper', label: null },
    ],
  }),
  step({ key: 'liquidity', chapter: 'presets', study: presetStudy('liquidity'), preset: 'liquidity' }),

  step({ key: 'zoom', chapter: 'using', study: presetStudy('clean'), tryIt: 'zoom' }),
  step({ key: 'resize', chapter: 'using', study: draw({ lines: cheapest, panes: ['rsi'] }), tryIt: 'resize' }),
  step({ key: 'markers', chapter: 'using', study: presetStudy('clean'), markers: true }),
];

/** The heights the sample chart is drawn at: panes as set, the price pane fills the rest. */
export function guideHeights(stepEntry: GuideStep, panes: ChartPaneKey[]): Partial<Record<'price' | ChartPaneKey, number>> {
  const heights: Partial<Record<'price' | ChartPaneKey, number>> = {};
  let used = 0;
  for (const pane of panes) {
    const height = stepEntry.paneHeights[pane] ?? GUIDE_PANE_HEIGHT;
    heights[pane] = height;
    used += height;
  }
  heights.price = GUIDE_CHART_HEIGHT - used;
  return heights;
}

export const stepTitleKey = (key: string) => `chartGuide.step.${key}.title` as TranslationKey;
export const stepBodyKey = (key: string) => `chartGuide.step.${key}.body` as TranslationKey;
export const stepTryKey = (key: string) => `chartGuide.step.${key}.try` as TranslationKey;
export const chapterKey = (chapter: GuideChapterKey) => `chartGuide.chapter.${chapter}` as TranslationKey;

/** The step the guide opens on: where it was closed, for as long as the app runs. Not stored. */
let resumeAt = 0;
export function guideResumeStep(): number {
  return resumeAt;
}
export function rememberGuideStep(index: number): void {
  resumeAt = Math.max(0, Math.min(GUIDE_STEPS.length - 1, index));
}
