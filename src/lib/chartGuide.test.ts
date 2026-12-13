import assert from 'node:assert/strict';
import test from 'node:test';
import { en } from '../i18n/en.ts';
import {
  GUIDE_CHAPTERS,
  GUIDE_CHART_HEIGHT,
  GUIDE_STEPS,
  chapterKey,
  guideHeights,
  guideResumeStep,
  rememberGuideStep,
  stepBodyKey,
  stepTitleKey,
  stepTryKey,
} from './chartGuide.ts';
import { BUILT_IN_PRESETS, HEIGHT_LIMITS, MAX_PANES, studiesEqual } from './chartSettings.ts';
import { chartLayout } from './chartView.ts';

test('28 steps in 7 chapters, in chapter order, keys unique', () => {
  assert.equal(GUIDE_STEPS.length, 28);
  assert.equal(new Set(GUIDE_STEPS.map((entry) => entry.key)).size, GUIDE_STEPS.length);
  const order = GUIDE_STEPS.map((entry) => GUIDE_CHAPTERS.indexOf(entry.chapter));
  assert.deepEqual(order, [...order].sort((a, b) => a - b));
  assert.deepEqual([...new Set(GUIDE_STEPS.map((entry) => entry.chapter))], GUIDE_CHAPTERS);
});

test('every step and chapter has its English text', () => {
  const strings = en as Record<string, string>;
  for (const chapter of GUIDE_CHAPTERS) assert.ok(strings[chapterKey(chapter)], chapter);
  for (const entry of GUIDE_STEPS) {
    assert.ok(strings[stepTitleKey(entry.key)], `${entry.key} title`);
    assert.ok(strings[stepBodyKey(entry.key)], `${entry.key} body`);
    assert.equal(Boolean(strings[stepTryKey(entry.key)]), entry.tryIt !== null, `${entry.key} try line`);
    for (const highlight of entry.highlights) if (highlight.label) assert.ok(strings[highlight.label], highlight.label);
  }
});

test('a preset step draws exactly its built-in preset, and each built-in has a step', () => {
  for (const preset of BUILT_IN_PRESETS) {
    const entry = GUIDE_STEPS.find((candidate) => candidate.preset === preset.id);
    assert.ok(entry, preset.id);
    assert.ok(studiesEqual(entry.study, preset.study), preset.id);
  }
});

test('the sample chart is the same height on every step, inside the pane limits', () => {
  for (const entry of GUIDE_STEPS) {
    assert.ok(entry.study.panes.length <= MAX_PANES);
    const heights = guideHeights(entry, entry.study.panes);
    const layout = chartLayout(false, entry.study.panes, heights);
    assert.equal(layout.price + layout.panes.reduce((sum, pane) => sum + pane.height, 0), GUIDE_CHART_HEIGHT, entry.key);
    assert.ok(layout.price >= HEIGHT_LIMITS.price.min, `${entry.key} price ${layout.price}`);
    for (const pane of layout.panes) assert.ok(pane.height >= HEIGHT_LIMITS.pane.min, `${entry.key} ${pane.key}`);
  }
});

test('the guide reopens where it was closed, clamped to the steps', () => {
  rememberGuideStep(12);
  assert.equal(guideResumeStep(), 12);
  rememberGuideStep(99);
  assert.equal(guideResumeStep(), GUIDE_STEPS.length - 1);
  rememberGuideStep(0);
});
