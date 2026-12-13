/**
 * Market › Charts' chart-card toolbar (redesign 2026-12): bucket, chart type, the Lines /
 * Indicators / Markers menus and the preset menu with its save and rename dialog.
 *
 * Every switch writes `chartSettings` through `onChange`, which persists it. Menus are the `Menu`
 * primitive (checkbox rows stay open so several can be flipped in one visit).
 */
import { useState, type FormEvent } from 'react';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import {
  Menu,
  MenuCheckboxItem,
  MenuContent,
  MenuGroup,
  MenuItem,
  MenuLabel,
  MenuSeparator,
  MenuTrigger,
} from '@/components/ui/menu';
import { SegmentedControl } from '@/components/ui/segmented';
import { Select } from '@/components/ui/select';
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip';
import { useTranslation } from '../../../i18n';
import type { TranslationKey } from '../../../i18n/en';
import {
  BUCKET_OPTIONS_BY_DOMAIN,
  BUILT_IN_PRESETS,
  LEVEL_KEYS,
  LINE_KEYS,
  MARKER_KEYS,
  MAX_PANES,
  OVERLAY_KEYS,
  PANE_KEYS,
  activePreset,
  applyPreset,
  customPresetNamed,
  deleteCustomPreset,
  describeStudy,
  renameCustomPreset,
  saveCustomPreset,
  togglePane,
  type ChartBucketKey,
  type ChartLevelKey,
  type ChartLineKey,
  type ChartMarkerKey,
  type ChartOverlayKey,
  type ChartPaneKey,
  type ChartPreset,
  type ChartSettings,
  type ChartStudy,
  type ChartType,
} from '../../../lib/chartSettings';
import { LINE_META, MARKER_META, OVERLAY_META, PANE_META } from './chartLabels';

type Translate = ReturnType<typeof useTranslation>['t'];

const LEVEL_LABEL: Record<ChartLevelKey, TranslationKey> = {
  buySell: 'chart.level.buySell',
  fairBand: 'chart.level.fairBand',
  zones: 'chart.level.zones',
};

/** Why an indicator cannot draw yet, or null when it can. */
export type IndicatorShortfall = { have: number; need: number } | null;

export interface ChartToolbarFacts {
  /** Today's figure per price line, shown on the right of its row. */
  lineValues: Record<ChartLineKey, number | null>;
  overlayShortfall: Record<ChartOverlayKey, IndicatorShortfall>;
  paneShortfall: Record<ChartPaneKey, IndicatorShortfall>;
  tradesInRange: number;
  watchPrice: number | null;
  listingPrice: number | null;
  eventsInRange: number;
}

export function presetName(preset: ChartPreset, t: Translate): string {
  return preset.builtIn ? t(`chart.preset.${preset.id}` as TranslationKey) : preset.name;
}

/** "Cheapest, EMA 9 · 21, MACD 12 · 26 · 9": what a preset draws, for its menu row. */
function studySummary(value: ChartStudy, t: Translate): string {
  return describeStudy(value)
    .filter((part) => !(part.kind === 'level' && part.key === 'buySell'))
    .map((part) => {
      if (part.kind === 'line') return t(LINE_META[part.key].short);
      if (part.kind === 'level') return t(LEVEL_LABEL[part.key]);
      if (part.kind === 'overlay') return t(OVERLAY_META[part.key].label);
      return t(PANE_META[part.key].label) + (part.withAverage ? ` + ${t('chart.pane.volumeAverage').toLocaleLowerCase()}` : '');
    })
    .join(', ');
}

function countOn(record: Record<string, boolean>): number {
  return Object.values(record).filter(Boolean).length;
}

function MenuButton({ label, count }: { label: string; count: number }) {
  return (
    <MenuTrigger
      render={
        <Button variant="ghost" size="sm" className="h-7 gap-1.5 px-2.5 text-ink-soft data-popup-open:bg-fill-hover data-popup-open:text-ink" />
      }
    >
      {label}
      {count > 0 ? (
        <span className="rounded-full bg-fill px-1.5 text-2xs leading-4 font-semibold text-ink-soft tabular-nums">{count}</span>
      ) : null}
      <i className="ti ti-chevron-down text-xs text-ink-dim" aria-hidden="true" />
    </MenuTrigger>
  );
}

function Shortfall({ value, t }: { value: IndicatorShortfall; t: Translate }) {
  if (!value) return null;
  return <span className="text-accent-amber">{t('chart.notEnough')}</span>;
}

type NameDialog = { mode: 'save' } | { mode: 'rename'; preset: ChartPreset } | null;

export function ChartToolbar({
  settings,
  onChange,
  facts,
  onPresetDeleted,
  onOpenGuide,
}: {
  settings: ChartSettings;
  onChange: (update: (current: ChartSettings) => ChartSettings) => void;
  facts: ChartToolbarFacts;
  onPresetDeleted: () => void;
  /** Opens the chart guide (`ChartGuide.tsx`): the ? right after Preset. */
  onOpenGuide: () => void;
}) {
  const { t } = useTranslation();
  const { study } = settings;
  const { preset, edited } = activePreset(settings);
  const [dialog, setDialog] = useState<NameDialog>(null);
  const [name, setName] = useState('');

  const setStudy = (patch: (value: ChartStudy) => ChartStudy) =>
    onChange((current) => ({ ...current, study: patch(current.study) }));

  const lineCount = countOn(study.lines) + countOn(study.levels);
  const indicatorCount = countOn(study.overlays) + study.panes.length;
  const markerCount = countOn(settings.markers);

  const openDialog = (next: NameDialog) => {
    setName(next?.mode === 'rename' ? next.preset.name : '');
    setDialog(next);
  };

  const clash = name.trim() ? customPresetNamed(settings, name) : null;
  const renaming = dialog?.mode === 'rename' ? dialog.preset : null;
  const renameBlocked = renaming !== null && clash !== null && clash.id !== renaming.id;

  function submit(event: FormEvent) {
    event.preventDefault();
    if (!name.trim() || renameBlocked) return;
    if (renaming) onChange((current) => renameCustomPreset(current, renaming.id, name));
    else onChange((current) => saveCustomPreset(current, name));
    setDialog(null);
  }

  return (
    <div className="flex w-full min-w-0 flex-wrap items-center gap-2">
      <Select<ChartBucketKey>
        className="h-7 w-32"
        aria-label={t('chart.bucket')}
        value={settings.bucket}
        onValueChange={(bucket) => onChange((current) => ({ ...current, bucket }))}
        options={BUCKET_OPTIONS_BY_DOMAIN[settings.domain].map((bucket) => ({
          value: bucket,
          label: t('chart.bucketOption', { bucket }),
        }))}
      />
      <SegmentedControl<ChartType>
        aria-label={t('chart.type')}
        value={settings.type}
        onValueChange={(type) => onChange((current) => ({ ...current, type }))}
        options={[
          { value: 'line', label: t('chart.type.line') },
          { value: 'area', label: t('chart.type.area') },
          { value: 'candles', label: t('chart.type.candles') },
        ]}
      />
      <span className="mx-1 h-5 w-px bg-line" aria-hidden="true" />

      <Menu>
        <MenuButton label={t('chart.lines')} count={lineCount} />
        <MenuContent className="w-64">
          <MenuGroup>
            <MenuLabel>{t('chart.section.prices')}</MenuLabel>
            {LINE_KEYS.map((key) => (
              <MenuCheckboxItem
                key={key}
                checked={study.lines[key]}
                onCheckedChange={(on) => setStudy((value) => ({ ...value, lines: { ...value.lines, [key]: on } }))}
                aside={facts.lineValues[key] !== null ? `${Math.round(facts.lineValues[key] as number)} pt` : null}
              >
                <span className="w-3 shrink-0 border-t-2" style={{ borderColor: LINE_META[key].color }} aria-hidden="true" />
                {t(LINE_META[key].label)}
              </MenuCheckboxItem>
            ))}
          </MenuGroup>
          <MenuSeparator />
          <MenuGroup>
            <MenuLabel>{t('chart.section.levels')}</MenuLabel>
            {LEVEL_KEYS.map((key) => (
              <MenuCheckboxItem
                key={key}
                checked={study.levels[key]}
                onCheckedChange={(on) => setStudy((value) => ({ ...value, levels: { ...value.levels, [key]: on } }))}
              >
                {t(LEVEL_LABEL[key])}
              </MenuCheckboxItem>
            ))}
          </MenuGroup>
        </MenuContent>
      </Menu>

      <Menu>
        <MenuButton label={t('chart.indicators')} count={indicatorCount} />
        <MenuContent className="w-72">
          <MenuGroup>
            <MenuLabel>{t('chart.section.onPrice')}</MenuLabel>
            {OVERLAY_KEYS.map((key) => (
              <MenuCheckboxItem
                key={key}
                checked={study.overlays[key]}
                onCheckedChange={(on) => setStudy((value) => ({ ...value, overlays: { ...value.overlays, [key]: on } }))}
                aside={key === 'sma' ? t('chart.overlay.smaSource') : <Shortfall value={facts.overlayShortfall[key]} t={t} />}
              >
                <span
                  className="w-3 shrink-0 border-t-2"
                  style={{ borderColor: OVERLAY_META[key].color, borderTopStyle: OVERLAY_META[key].dashed ? 'dashed' : 'solid' }}
                  aria-hidden="true"
                />
                {t(OVERLAY_META[key].label)}
              </MenuCheckboxItem>
            ))}
          </MenuGroup>
          <MenuSeparator />
          <MenuGroup>
            <MenuLabel aside={t('chart.panesCount', { n: study.panes.length, max: MAX_PANES })}>{t('chart.section.panes')}</MenuLabel>
            {PANE_KEYS.map((key: ChartPaneKey) => {
              const on = study.panes.includes(key);
              const full = !on && study.panes.length >= MAX_PANES;
              return (
                <div key={key}>
                  <MenuCheckboxItem
                    checked={on}
                    disabled={full}
                    onCheckedChange={(next) => onChange((current) => togglePane(current, key, next).settings)}
                    aside={full ? t('chart.atMost', { n: MAX_PANES }) : <Shortfall value={facts.paneShortfall[key]} t={t} />}
                  >
                    {t(PANE_META[key].label)}
                  </MenuCheckboxItem>
                  {key === 'volume' && on ? (
                    <MenuCheckboxItem
                      className="pl-8"
                      checked={study.volumeAverage}
                      onCheckedChange={(next) => setStudy((value) => ({ ...value, volumeAverage: next }))}
                    >
                      {t('chart.pane.volumeAverage')}
                    </MenuCheckboxItem>
                  ) : null}
                </div>
              );
            })}
          </MenuGroup>
        </MenuContent>
      </Menu>

      <Menu>
        <MenuButton label={t('chart.markers')} count={markerCount} />
        <MenuContent className="w-64">
          {MARKER_KEYS.map((key: ChartMarkerKey) => {
            const aside =
              key === 'trades'
                ? t('chart.inRange', { n: facts.tradesInRange })
                : key === 'events'
                  ? t('chart.inRange', { n: facts.eventsInRange })
                  : key === 'watch'
                    ? facts.watchPrice !== null ? `${Math.round(facts.watchPrice)} pt` : '—'
                    : facts.listingPrice !== null ? `${Math.round(facts.listingPrice)} pt` : '—';
            return (
              <MenuCheckboxItem
                key={key}
                checked={settings.markers[key]}
                onCheckedChange={(on) => onChange((current) => ({ ...current, markers: { ...current.markers, [key]: on } }))}
                aside={aside}
              >
                {t(MARKER_META[key].label)}
              </MenuCheckboxItem>
            );
          })}
        </MenuContent>
      </Menu>

      <Menu>
        <MenuTrigger
          render={<Button variant="ghost" size="sm" className="ml-auto h-7 gap-1.5 px-2.5 text-ink-soft data-popup-open:bg-fill-hover" />}
        >
          <span className="text-ink-dim">{t('chart.preset')}</span>
          <span className="font-medium text-ink">{preset ? presetName(preset, t) : t('chart.presetNone')}</span>
          {edited ? <span className="text-ink-dim">· {t('chart.edited')}</span> : null}
          <i className="ti ti-chevron-down text-xs text-ink-dim" aria-hidden="true" />
        </MenuTrigger>
        <MenuContent align="end" className="w-80">
          <MenuGroup>
            <MenuLabel>{t('chart.presets.builtIn')}</MenuLabel>
            {BUILT_IN_PRESETS.map((entry) => (
              <MenuItem
                key={entry.id}
                className="py-1"
                onClick={() => onChange((current) => applyPreset(current, entry.id))}
                icon={settings.presetId === entry.id ? <i className="ti ti-check text-sm text-ink" aria-hidden="true" /> : null}
              >
                <span className="flex min-w-0 flex-col">
                  <span>{presetName(entry, t)}</span>
                  <span className="truncate text-xs text-ink-dim">{studySummary(entry.study, t)}</span>
                </span>
              </MenuItem>
            ))}
          </MenuGroup>
          {settings.custom.length > 0 ? (
            <>
              <MenuSeparator />
              <MenuGroup>
                <MenuLabel>{t('chart.presets.yours')}</MenuLabel>
                {settings.custom.map((entry) => (
                  <div key={entry.id} className="flex items-center gap-0.5">
                    <MenuItem
                      className="min-w-0 flex-1 py-1"
                      onClick={() => onChange((current) => applyPreset(current, entry.id))}
                      icon={settings.presetId === entry.id ? <i className="ti ti-check text-sm text-ink" aria-hidden="true" /> : null}
                    >
                      <span className="flex min-w-0 flex-col">
                        <span className="truncate">{entry.name}</span>
                        <span className="truncate text-xs text-ink-dim">{studySummary(entry.study, t)}</span>
                      </span>
                    </MenuItem>
                    <MenuItem
                      className="w-7.5 shrink-0 justify-center px-0 [&>span:first-child]:hidden"
                      aria-label={t('chart.presets.rename', { name: entry.name })}
                      title={t('chart.presets.rename', { name: entry.name })}
                      onClick={() => openDialog({ mode: 'rename', preset: entry })}
                    >
                      <i className="ti ti-pencil text-sm text-ink-dim" aria-hidden="true" />
                    </MenuItem>
                    <MenuItem
                      className="w-7.5 shrink-0 justify-center px-0 [&>span:first-child]:hidden"
                      aria-label={t('chart.presets.delete', { name: entry.name })}
                      title={t('chart.presets.delete', { name: entry.name })}
                      onClick={() => {
                        onChange((current) => deleteCustomPreset(current, entry.id));
                        onPresetDeleted();
                      }}
                    >
                      <i className="ti ti-trash text-sm text-ink-dim" aria-hidden="true" />
                    </MenuItem>
                  </div>
                ))}
              </MenuGroup>
            </>
          ) : null}
          <MenuSeparator />
          <MenuItem icon={<i className="ti ti-plus" aria-hidden="true" />} onClick={() => openDialog({ mode: 'save' })}>
            {t('chart.presets.saveAs')}
          </MenuItem>
          {preset && edited ? (
            <MenuItem icon={<i className="ti ti-arrow-back-up" aria-hidden="true" />} onClick={() => onChange((current) => applyPreset(current, preset.id))}>
              {t('chart.presets.reset', { name: presetName(preset, t) })}
            </MenuItem>
          ) : null}
        </MenuContent>
      </Menu>

      <Tooltip>
        <TooltipTrigger
          render={
            <Button variant="ghost" size="icon-sm" className="text-ink-dim" aria-label={t('chartGuide.open')} onClick={onOpenGuide}>
              <i className="ti ti-help-circle text-base" aria-hidden="true" />
            </Button>
          }
        />
        <TooltipContent>{t('chartGuide.open')}</TooltipContent>
      </Tooltip>

      <Dialog open={dialog !== null} onOpenChange={(open) => (open ? null : setDialog(null))}>
        <DialogContent className="max-w-sm">
          <form onSubmit={submit} className="flex flex-col gap-4">
            <DialogHeader>
              <DialogTitle>{t(renaming ? 'chart.save.renameTitle' : 'chart.save.title')}</DialogTitle>
            </DialogHeader>
            <label className="flex flex-col gap-1.5">
              <span className="text-xs font-medium text-ink-dim">{t('chart.save.name')}</span>
              <Input autoFocus value={name} maxLength={40} onChange={(event) => setName(event.target.value)} />
              {renameBlocked && clash ? (
                <span className="text-xs text-accent-amber">{t('chart.save.taken', { name: clash.name })}</span>
              ) : !renaming && clash ? (
                <span className="text-xs text-accent-amber">{t('chart.save.replaces', { name: clash.name })}</span>
              ) : null}
            </label>
            <DialogFooter>
              <Button type="button" variant="ghost" onClick={() => setDialog(null)}>
                {t('common.cancel')}
              </Button>
              <Button type="submit" disabled={!name.trim() || renameBlocked}>
                {renaming ? t('chart.save.rename') : clash ? t('chart.save.replace') : t('common.save')}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}
