import test from 'node:test';
import assert from 'node:assert/strict';
import {
  BUCKET_OPTIONS_BY_DOMAIN,
  BUILT_IN_PRESETS,
  DEFAULT_BUCKET_BY_DOMAIN,
  DOMAIN_KEYS,
  MAX_PANES,
  activePreset,
  applyPreset,
  defaultChartSettings,
  deleteCustomPreset,
  describeStudy,
  parseChartSettings,
  renameCustomPreset,
  saveCustomPreset,
  serializeChartSettings,
  setChartHeight,
  setDomain,
  togglePane,
} from './chartSettings.ts';

test('defaults: Area, 30 days, the Clean preset with Volume, every marker on', () => {
  const settings = defaultChartSettings();
  assert.equal(settings.type, 'area');
  assert.equal(settings.domain, '30d');
  assert.deepEqual(settings.study.panes, ['volume']);
  assert.deepEqual(activePreset(settings), { preset: BUILT_IN_PRESETS[0], edited: false });
  assert.ok(Object.values(settings.markers).every(Boolean));
});

test('a stored value round-trips', () => {
  const saved = saveCustomPreset(applyPreset(defaultChartSettings(), 'trend'), 'Flip check');
  assert.deepEqual(parseChartSettings(serializeChartSettings(saved)), saved);
});

test('parse never throws and repairs field by field', () => {
  assert.deepEqual(parseChartSettings('not json'), defaultChartSettings());
  assert.deepEqual(parseChartSettings(null), defaultChartSettings());
  const repaired = parseChartSettings(
    JSON.stringify({
      domain: '48h',
      bucket: '14d', // not allowed on 48h
      type: 'pie',
      study: { panes: ['rsi', 'rsi', 'macd', 'volume', 'spread', 'nope'], lines: { median: true } },
      presetId: 'gone',
      custom: [{ id: 'custom-1', name: '  A ' }, { id: 'custom-2', name: 'a' }, { name: 'no id' }],
    }),
  );
  assert.equal(repaired.domain, '48h');
  assert.equal(repaired.bucket, '1h');
  assert.equal(repaired.type, 'area');
  assert.deepEqual(repaired.study.panes, ['rsi', 'macd', 'volume']);
  assert.equal(repaired.study.lines.median, true);
  assert.equal(repaired.study.lines.lowest, true);
  assert.equal(repaired.presetId, null);
  assert.deepEqual(repaired.custom.map((preset) => preset.name), ['A']);
});

test('switching range starts on its smallest bucket', () => {
  for (const domain of DOMAIN_KEYS) {
    assert.equal(DEFAULT_BUCKET_BY_DOMAIN[domain], BUCKET_OPTIONS_BY_DOMAIN[domain][0]);
  }
  // 24h is allowed on every range, and still must not carry over.
  const settings = { ...defaultChartSettings(), domain: '90d' as const, bucket: '24h' as const };
  assert.equal(setDomain(settings, '48h').bucket, '1h');
  assert.equal(setDomain(settings, '7d').bucket, '3h');
  assert.equal(setDomain(settings, '30d').bucket, '12h');
  assert.equal(setDomain({ ...settings, domain: '48h' }, '90d').bucket, '24h');
  // Re-picking the range you're on keeps your own choice.
  assert.equal(setDomain({ ...settings, bucket: '7d' }, '90d').bucket, '7d');
});

test('a fourth pane is refused', () => {
  let settings = defaultChartSettings();
  settings = togglePane(settings, 'rsi', true).settings;
  settings = togglePane(settings, 'macd', true).settings;
  assert.equal(settings.study.panes.length, MAX_PANES);
  const refused = togglePane(settings, 'spread', true);
  assert.equal(refused.blocked, true);
  assert.equal(refused.settings, settings);
  assert.deepEqual(togglePane(settings, 'rsi', false).settings.study.panes, ['volume', 'macd']);
});

test('changing a toggle after a preset marks it edited; the same set again clears it', () => {
  const trend = applyPreset(defaultChartSettings(), 'trend');
  assert.equal(activePreset(trend).edited, false);
  const edited = { ...trend, study: { ...trend.study, lines: { ...trend.study.lines, median: true } } };
  assert.equal(activePreset(edited).edited, true);
  // Chart type and markers are not part of a preset.
  const restyled = { ...trend, type: 'candles' as const, markers: { ...trend.markers, events: false } };
  assert.equal(activePreset(restyled).edited, false);
  // Panes compare as a set: the order they were turned on in does not matter.
  const reordered = { ...trend, study: { ...trend.study, panes: [...trend.study.panes].reverse() } };
  assert.equal(activePreset(reordered).edited, false);
});

test('your presets: save picks it, the same name replaces it, built-ins are never touched', () => {
  const base = applyPreset(defaultChartSettings(), 'meanReversion');
  const first = saveCustomPreset(base, 'Flip check');
  assert.equal(first.custom.length, 1);
  assert.equal(first.presetId, 'custom-1');
  const changed = saveCustomPreset(applyPreset(first, 'breakout'), 'flip check');
  assert.equal(changed.custom.length, 1);
  assert.equal(changed.custom[0].id, 'custom-1');
  assert.deepEqual(changed.custom[0].study.overlays.donchian, true);
  assert.equal(BUILT_IN_PRESETS.find((preset) => preset.id === 'breakout')?.study.lines.median, false);
  const second = saveCustomPreset(changed, 'Dip');
  assert.equal(second.custom[1].id, 'custom-2');
});

test('rename refuses a clash; delete keeps the chart and forgets the name', () => {
  let settings = saveCustomPreset(defaultChartSettings(), 'One');
  settings = saveCustomPreset(settings, 'Two');
  assert.equal(renameCustomPreset(settings, 'custom-2', 'one'), settings);
  assert.equal(renameCustomPreset(settings, 'custom-2', '  '), settings);
  assert.equal(renameCustomPreset(settings, 'custom-2', 'Three').custom[1].name, 'Three');
  const study = settings.study;
  const deleted = deleteCustomPreset(settings, 'custom-2');
  assert.equal(deleted.presetId, null);
  assert.equal(deleted.study, study);
  assert.deepEqual(deleted.custom.map((preset) => preset.id), ['custom-1']);
});

test('a preset is described in menu order', () => {
  const breakout = BUILT_IN_PRESETS.find((preset) => preset.id === 'breakout');
  assert.ok(breakout);
  assert.deepEqual(describeStudy(breakout.study), [
    { kind: 'line', key: 'lowest' },
    { kind: 'level', key: 'buySell' },
    { kind: 'overlay', key: 'donchian' },
    { kind: 'pane', key: 'volume', withAverage: true },
  ]);
});

test('pane heights: kept outside presets, clamped, forgotten with null', () => {
  const base = defaultChartSettings();
  assert.deepEqual(base.heights, {});
  const tall = setChartHeight(base, 'rsi', 180);
  assert.equal(tall.heights.rsi, 180);
  // Not part of the study: the preset is not "edited".
  assert.equal(activePreset(tall).edited, false);
  // Applying a preset keeps your heights.
  assert.equal(applyPreset(tall, 'trend').heights.rsi, 180);
  assert.equal(setChartHeight(base, 'price', 9000).heights.price, 560);
  assert.equal(setChartHeight(base, 'volume', 3).heights.volume, 56);
  assert.deepEqual(setChartHeight(tall, 'rsi', null).heights, {});
  // No change, same object: the store skips the write.
  assert.equal(setChartHeight(tall, 'rsi', 180), tall);
  assert.equal(setChartHeight(base, 'rsi', null), base);
});

test('pane heights round-trip and are repaired on read', () => {
  const saved = setChartHeight(setChartHeight(defaultChartSettings(), 'price', 420), 'macd', 140);
  assert.deepEqual(parseChartSettings(serializeChartSettings(saved)).heights, { price: 420, macd: 140 });
  const repaired = parseChartSettings(JSON.stringify({ heights: { price: 'tall', rsi: 1000, chart: 5, volume: 90.4 } }));
  assert.deepEqual(repaired.heights, { rsi: 240, volume: 90 });
  assert.deepEqual(parseChartSettings(JSON.stringify({ heights: [1, 2] })).heights, {});
});
