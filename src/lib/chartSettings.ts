/**
 * Market › Charts settings (redesign 2026-12): what the chart draws, saved once for every item,
 * and presets: built-in sets of indicators that work together, plus the user's own.
 *
 * Pure. The store persists the result under `CHART_SETTINGS_STORAGE_KEY` the way the watchlist
 * persists (`warstonks.<name>.v1` in localStorage), and reads it back through `parseChartSettings`,
 * which never throws: a corrupt or older value falls back to the defaults field by field.
 *
 * **What a preset holds:** the price lines, the levels, the indicators and the lower panes. Not
 * the chart type, the range or the markers: those are how you look and what you did, not a way of
 * reading the market, and switching preset must not hide your own trades. Pane heights are kept
 * here too (`heights`), outside presets: how tall you like RSI is not a way of reading the market.
 */

export type ChartDomainKey = '48h' | '7d' | '30d' | '90d';
export type ChartBucketKey = '1h' | '3h' | '6h' | '12h' | '24h' | '7d' | '14d';
export type ChartType = 'line' | 'area' | 'candles';
export type ChartLineKey = 'lowest' | 'median' | 'average' | 'weighted' | 'topBuy';
export type ChartLevelKey = 'buySell' | 'fairBand' | 'zones';
export type ChartOverlayKey = 'ema' | 'sma' | 'bollinger' | 'donchian' | 'vwap';
export type ChartPaneKey = 'volume' | 'rsi' | 'macd' | 'spread';
export type ChartMarkerKey = 'trades' | 'watch' | 'listing' | 'events';
export type ChartReadFrom = 'lowestSell' | 'medianSell' | 'weightedAvg';
/** A pane whose bottom edge can be dragged: the price pane or a lower one. */
export type ChartHeightKey = 'price' | ChartPaneKey;

export const CHART_SETTINGS_STORAGE_KEY = 'warstonks.chartSettings.v1';
/** The price pane keeps most of the height: at most this many lower panes at once. */
export const MAX_PANES = 3;

export const DOMAIN_KEYS: ChartDomainKey[] = ['48h', '7d', '30d', '90d'];
export const BUCKET_OPTIONS_BY_DOMAIN: Record<ChartDomainKey, ChartBucketKey[]> = {
  '48h': ['1h', '3h', '6h', '12h', '24h'],
  '7d': ['3h', '6h', '12h', '24h'],
  '30d': ['12h', '24h', '7d'],
  '90d': ['24h', '7d', '14d'],
};
/** The bucket each range opens on: the smallest it offers (user decision, 2026-12-20). */
export const DEFAULT_BUCKET_BY_DOMAIN: Record<ChartDomainKey, ChartBucketKey> = {
  '48h': '1h',
  '7d': '3h',
  '30d': '12h',
  '90d': '24h',
};

export const LINE_KEYS: ChartLineKey[] = ['lowest', 'median', 'average', 'weighted', 'topBuy'];
export const LEVEL_KEYS: ChartLevelKey[] = ['buySell', 'fairBand', 'zones'];
export const OVERLAY_KEYS: ChartOverlayKey[] = ['ema', 'sma', 'bollinger', 'donchian', 'vwap'];
export const PANE_KEYS: ChartPaneKey[] = ['volume', 'rsi', 'macd', 'spread'];
export const MARKER_KEYS: ChartMarkerKey[] = ['trades', 'watch', 'listing', 'events'];
export const HEIGHT_KEYS: ChartHeightKey[] = ['price', ...PANE_KEYS];
/** Drag limits, in px. The price pane keeps room for its levels; a lower pane for its label. */
export const HEIGHT_LIMITS: Record<'price' | 'pane', { min: number; max: number }> = {
  price: { min: 200, max: 560 },
  pane: { min: 56, max: 240 },
};
const CHART_TYPES: ChartType[] = ['line', 'area', 'candles'];
const READ_FROM: ChartReadFrom[] = ['lowestSell', 'medianSell', 'weightedAvg'];

/** Everything a preset sets. */
export interface ChartStudy {
  lines: Record<ChartLineKey, boolean>;
  levels: Record<ChartLevelKey, boolean>;
  overlays: Record<ChartOverlayKey, boolean>;
  /** In the order they stack under the price, at most `MAX_PANES`. */
  panes: ChartPaneKey[];
  /** The average line inside the Volume pane. */
  volumeAverage: boolean;
}

export interface ChartPreset {
  id: string;
  /** Empty for built-ins: their name is a translation (`chart.preset.<id>`). */
  name: string;
  builtIn: boolean;
  study: ChartStudy;
}

export interface ChartSettings {
  domain: ChartDomainKey;
  bucket: ChartBucketKey;
  type: ChartType;
  readFrom: ChartReadFrom;
  markers: Record<ChartMarkerKey, boolean>;
  study: ChartStudy;
  /** The preset last picked; `null` once it is deleted. Edited = `study` differs from it. */
  presetId: string | null;
  custom: ChartPreset[];
  /** Heights you dragged a pane to. A pane missing here is at its default (`chartView.ts`). */
  heights: Partial<Record<ChartHeightKey, number>>;
}

function record<K extends string>(keys: K[], on: K[]): Record<K, boolean> {
  return Object.fromEntries(keys.map((key) => [key, on.includes(key)])) as Record<K, boolean>;
}

function study(input: {
  lines: ChartLineKey[];
  levels?: ChartLevelKey[];
  overlays?: ChartOverlayKey[];
  panes?: ChartPaneKey[];
  volumeAverage?: boolean;
}): ChartStudy {
  return {
    lines: record(LINE_KEYS, input.lines),
    levels: record(LEVEL_KEYS, input.levels ?? ['buySell']),
    overlays: record(OVERLAY_KEYS, input.overlays ?? []),
    panes: input.panes ?? [],
    volumeAverage: input.volumeAverage ?? false,
  };
}

export const BUILT_IN_PRESETS: ChartPreset[] = [
  { id: 'clean', name: '', builtIn: true, study: study({ lines: ['lowest'], panes: ['volume'] }) },
  {
    id: 'trend',
    name: '',
    builtIn: true,
    study: study({ lines: ['lowest'], overlays: ['ema', 'sma'], panes: ['macd'] }),
  },
  {
    id: 'meanReversion',
    name: '',
    builtIn: true,
    study: study({ lines: ['lowest'], overlays: ['bollinger', 'vwap'], panes: ['rsi'] }),
  },
  {
    id: 'breakout',
    name: '',
    builtIn: true,
    study: study({ lines: ['lowest'], overlays: ['donchian'], panes: ['volume'], volumeAverage: true }),
  },
  {
    id: 'liquidity',
    name: '',
    builtIn: true,
    study: study({ lines: ['lowest', 'topBuy'], panes: ['spread', 'volume'] }),
  },
];

export function defaultChartSettings(): ChartSettings {
  return {
    domain: '30d',
    bucket: DEFAULT_BUCKET_BY_DOMAIN['30d'],
    type: 'area',
    readFrom: 'lowestSell',
    markers: record(MARKER_KEYS, MARKER_KEYS),
    study: cloneStudy(BUILT_IN_PRESETS[0].study),
    presetId: 'clean',
    custom: [],
    heights: {},
  };
}

/** A height kept inside its pane's drag limits, in whole px. */
export function clampChartHeight(key: ChartHeightKey, px: number): number {
  const limits = HEIGHT_LIMITS[key === 'price' ? 'price' : 'pane'];
  return Math.round(Math.min(limits.max, Math.max(limits.min, px)));
}

/** Sets a pane's height (clamped), or forgets it with `null` so the pane is at its default again. */
export function setChartHeight(settings: ChartSettings, key: ChartHeightKey, px: number | null): ChartSettings {
  const heights = { ...settings.heights };
  if (px === null || !Number.isFinite(px)) {
    if (!(key in heights)) return settings;
    delete heights[key];
  } else {
    const next = clampChartHeight(key, px);
    if (heights[key] === next) return settings;
    heights[key] = next;
  }
  return { ...settings, heights };
}

function parseHeights(raw: unknown): Partial<Record<ChartHeightKey, number>> {
  const source = isRecord(raw) ? raw : {};
  const out: Partial<Record<ChartHeightKey, number>> = {};
  for (const key of HEIGHT_KEYS) {
    const value = source[key];
    if (typeof value === 'number' && Number.isFinite(value)) out[key] = clampChartHeight(key, value);
  }
  return out;
}

function cloneStudy(value: ChartStudy): ChartStudy {
  return {
    lines: { ...value.lines },
    levels: { ...value.levels },
    overlays: { ...value.overlays },
    panes: [...value.panes],
    volumeAverage: value.volumeAverage,
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function parseFlags<K extends string>(keys: K[], raw: unknown, fallback: Record<K, boolean>): Record<K, boolean> {
  const source = isRecord(raw) ? raw : {};
  return Object.fromEntries(
    keys.map((key) => [key, typeof source[key] === 'boolean' ? (source[key] as boolean) : fallback[key]]),
  ) as Record<K, boolean>;
}

function parsePanes(raw: unknown, fallback: ChartPaneKey[]): ChartPaneKey[] {
  if (!Array.isArray(raw)) return [...fallback];
  const out: ChartPaneKey[] = [];
  for (const value of raw) {
    if (PANE_KEYS.includes(value as ChartPaneKey) && !out.includes(value as ChartPaneKey)) {
      out.push(value as ChartPaneKey);
    }
  }
  return out.slice(0, MAX_PANES);
}

function parseStudy(raw: unknown, fallback: ChartStudy): ChartStudy {
  const source = isRecord(raw) ? raw : {};
  return {
    lines: parseFlags(LINE_KEYS, source.lines, fallback.lines),
    levels: parseFlags(LEVEL_KEYS, source.levels, fallback.levels),
    overlays: parseFlags(OVERLAY_KEYS, source.overlays, fallback.overlays),
    panes: parsePanes(source.panes, fallback.panes),
    volumeAverage: typeof source.volumeAverage === 'boolean' ? source.volumeAverage : fallback.volumeAverage,
  };
}

function pick<T extends string>(options: T[], raw: unknown, fallback: T): T {
  return options.includes(raw as T) ? (raw as T) : fallback;
}

/** Reads a stored value. Never throws; anything it cannot use falls back to the default. */
export function parseChartSettings(raw: string | null | undefined): ChartSettings {
  const defaults = defaultChartSettings();
  if (!raw) return defaults;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return defaults;
  }
  if (!isRecord(parsed)) return defaults;

  const domain = pick(DOMAIN_KEYS, parsed.domain, defaults.domain);
  const bucket = BUCKET_OPTIONS_BY_DOMAIN[domain].includes(parsed.bucket as ChartBucketKey)
    ? (parsed.bucket as ChartBucketKey)
    : DEFAULT_BUCKET_BY_DOMAIN[domain];

  const custom: ChartPreset[] = [];
  if (Array.isArray(parsed.custom)) {
    for (const entry of parsed.custom) {
      if (!isRecord(entry) || typeof entry.id !== 'string' || typeof entry.name !== 'string') continue;
      const name = entry.name.trim();
      if (!name || custom.some((preset) => preset.id === entry.id || sameName(preset.name, name))) continue;
      custom.push({ id: entry.id, name, builtIn: false, study: parseStudy(entry.study, defaults.study) });
    }
  }

  const presetId =
    typeof parsed.presetId === 'string' && findPreset(custom, parsed.presetId) ? parsed.presetId : null;

  return {
    domain,
    bucket,
    type: pick(CHART_TYPES, parsed.type, defaults.type),
    readFrom: pick(READ_FROM, parsed.readFrom, defaults.readFrom),
    markers: parseFlags(MARKER_KEYS, parsed.markers, defaults.markers),
    study: parseStudy(parsed.study, defaults.study),
    presetId,
    custom,
    heights: parseHeights(parsed.heights),
  };
}

export function serializeChartSettings(settings: ChartSettings): string {
  return JSON.stringify(settings);
}

export function findPreset(custom: ChartPreset[], id: string | null): ChartPreset | null {
  if (!id) return null;
  return BUILT_IN_PRESETS.find((preset) => preset.id === id) ?? custom.find((preset) => preset.id === id) ?? null;
}

export function studiesEqual(left: ChartStudy, right: ChartStudy): boolean {
  return (
    LINE_KEYS.every((key) => left.lines[key] === right.lines[key]) &&
    LEVEL_KEYS.every((key) => left.levels[key] === right.levels[key]) &&
    OVERLAY_KEYS.every((key) => left.overlays[key] === right.overlays[key]) &&
    left.panes.length === right.panes.length &&
    left.panes.every((pane) => right.panes.includes(pane)) &&
    left.volumeAverage === right.volumeAverage
  );
}

/** The preset last picked and whether the chart has moved away from it ("Trend · edited"). */
export function activePreset(settings: ChartSettings): { preset: ChartPreset | null; edited: boolean } {
  const preset = findPreset(settings.custom, settings.presetId);
  return { preset, edited: preset ? !studiesEqual(preset.study, settings.study) : false };
}

export function applyPreset(settings: ChartSettings, id: string): ChartSettings {
  const preset = findPreset(settings.custom, id);
  if (!preset) return settings;
  return { ...settings, study: cloneStudy(preset.study), presetId: preset.id };
}

/**
 * Switching range always starts on that range's smallest bucket, so going from 90d to 48h doesn't
 * leave you on two 24h buckets. Picking the range you're already on keeps the bucket you chose.
 */
export function setDomain(settings: ChartSettings, domain: ChartDomainKey): ChartSettings {
  if (domain === settings.domain) return settings;
  return { ...settings, domain, bucket: DEFAULT_BUCKET_BY_DOMAIN[domain] };
}

/**
 * Turns a lower pane on or off. Turning a fourth on is refused (`blocked`): the menu greys the
 * rest out at three, and this is the rule it reads.
 */
export function togglePane(
  settings: ChartSettings,
  pane: ChartPaneKey,
  on: boolean,
): { settings: ChartSettings; blocked: boolean } {
  const panes = settings.study.panes.filter((entry) => entry !== pane);
  if (on) {
    if (panes.length >= MAX_PANES) return { settings, blocked: true };
    panes.push(pane);
  }
  return { settings: { ...settings, study: { ...settings.study, panes } }, blocked: false };
}

function sameName(left: string, right: string): boolean {
  return left.trim().toLocaleLowerCase() === right.trim().toLocaleLowerCase();
}

/** Your preset already called `name`, if any. Built-ins never clash: they are a separate list. */
export function customPresetNamed(settings: ChartSettings, name: string): ChartPreset | null {
  return settings.custom.find((preset) => sameName(preset.name, name)) ?? null;
}

function nextCustomId(custom: ChartPreset[]): string {
  const highest = custom.reduce((max, preset) => {
    const match = /^custom-(\d+)$/.exec(preset.id);
    return match ? Math.max(max, Number(match[1])) : max;
  }, 0);
  return `custom-${highest + 1}`;
}

/**
 * Saves the current study as your preset `name` and picks it. A preset of yours with the same
 * name is replaced in place (the dialog asks first); built-ins are never touched.
 */
export function saveCustomPreset(settings: ChartSettings, name: string): ChartSettings {
  const trimmed = name.trim();
  if (!trimmed) return settings;
  const existing = customPresetNamed(settings, trimmed);
  const preset: ChartPreset = {
    id: existing?.id ?? nextCustomId(settings.custom),
    name: trimmed,
    builtIn: false,
    study: cloneStudy(settings.study),
  };
  const custom = existing
    ? settings.custom.map((entry) => (entry.id === existing.id ? preset : entry))
    : [...settings.custom, preset];
  return { ...settings, custom, presetId: preset.id };
}

/** Renames your preset. Refused (unchanged) when the name is empty or another of yours has it. */
export function renameCustomPreset(settings: ChartSettings, id: string, name: string): ChartSettings {
  const trimmed = name.trim();
  const clash = customPresetNamed(settings, trimmed);
  if (!trimmed || (clash && clash.id !== id)) return settings;
  return {
    ...settings,
    custom: settings.custom.map((preset) => (preset.id === id ? { ...preset, name: trimmed } : preset)),
  };
}

/** Deletes your preset. The chart keeps what it draws; it just stops naming a preset. */
export function deleteCustomPreset(settings: ChartSettings, id: string): ChartSettings {
  return {
    ...settings,
    custom: settings.custom.filter((preset) => preset.id !== id),
    presetId: settings.presetId === id ? null : settings.presetId,
  };
}

/**
 * What a preset draws, in menu order, as keys the UI names: "Cheapest, Buy at · Sell at, Volume".
 */
export type StudyPart =
  | { kind: 'line'; key: ChartLineKey }
  | { kind: 'level'; key: ChartLevelKey }
  | { kind: 'overlay'; key: ChartOverlayKey }
  | { kind: 'pane'; key: ChartPaneKey; withAverage: boolean };

export function describeStudy(value: ChartStudy): StudyPart[] {
  const parts: StudyPart[] = [];
  LINE_KEYS.forEach((key) => value.lines[key] && parts.push({ kind: 'line', key }));
  LEVEL_KEYS.forEach((key) => value.levels[key] && parts.push({ kind: 'level', key }));
  OVERLAY_KEYS.forEach((key) => value.overlays[key] && parts.push({ kind: 'overlay', key }));
  value.panes.forEach((key) =>
    parts.push({ kind: 'pane', key, withAverage: key === 'volume' && value.volumeAverage }),
  );
  return parts;
}
