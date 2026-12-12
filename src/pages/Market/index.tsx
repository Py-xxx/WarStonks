import { Fragment, useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import {
  getWfmAutocompleteItems,
  getItemDetailSummary,
} from '../../lib/tauriClient';
import { formatShortLocalDate, formatShortLocalDateTime } from '../../lib/dateTime';
import { formatMarketErrorMessage } from '../../lib/marketErrorHandling';
import { resolveRelicAssetUrl, resolveWfmAssetUrl } from '../../lib/wfmAssets';
import { splitStatHighlightRange } from '../../lib/statHighlight';
import { Button } from '@/components/ui/button';
import { getConfidenceTone } from './posture';
import { EmptyState } from '@/components/ui/empty-state';
import { Metric, MetricGrid } from '@/components/ui/metric';
import { ItemThumb } from '../../components/ListRow';
import { MarketStatus } from './parts';

import { Skeleton } from '@/components/ui/skeleton';
import { Panel, PanelHeader, PanelTitle } from '@/components/ui/panel';
import { InfoHint } from '../../components/InfoHint';
import { PageContent } from '../../components/PageContent';
import { PageHeading } from '../../components/PageHeading';
import { tActive, useTranslation } from '../../i18n';
import type { TranslateFn } from '../../i18n';
import { resolveLocalizedName } from '../../lib/itemNames';
import { parseWarframeMarkupLines, splitWarframeMarkupLines } from '../../lib/warframeMarkup';
import { normalizeMatchValue, useItemEventContext } from './eventContext';
import {
  tConfidence,
} from '../../lib/healthLabels';
import type { TranslationKey } from '../../i18n/en';
import { useAppStore } from '../../stores/useAppStore';
import { PricePanel, SellersPanel } from './DashboardPanels';
import { DecisionCard } from './DecisionCard';
import { MarketHealthPanel } from './MarketHealthPanel';
import { MarketItemHeading } from './MarketHeader';
import { ChartsTab } from './charts/ChartsTab';
import { FarmInsteadPanel, SetVsPartsPanel, useFarmRoute } from './RoutePanels';
import { useOwnedItems } from './useOwnedItems';
import { buildSetVsParts } from '../../lib/marketRoutes';
import {
  bestBlockLabels,
  buildLocalTimeOfDayGrid,
  localWeekday,
  strongestBlock,
  type LocalTimeOfDayCell,
} from '../../lib/timeOfDayLocal';
import { ErrorBoundary } from '../../components/ErrorBoundary';
import type {
  ItemAnalysisResponse,
  ItemDetailSummary,
  MarketConfidenceSummary,
  WfmAutocompleteItem,
} from '../../types';

const RefreshIcon = () => (
  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d="M20 12a8 8 0 1 1-2.34-5.66M20 4v5h-5" />
  </svg>
);




function renderStatHighlightLine(line: string): ReactNode {
  // Render Warframe's own color markup (e.g. `<DT_FIRE_COLOR>Heat</DT_FIRE_COLOR>`) as colored
  // text instead of leaking the raw tag onto the screen — see lib/warframeMarkup.
  const renderSegments = (text: string, keyPrefix: string): ReactNode =>
    parseWarframeMarkupLines(text)[0]?.map((segment, index) =>
      segment.color ? (
        <span key={`${keyPrefix}-${index}`} style={{ color: segment.color }}>
          {segment.text}
        </span>
      ) : (
        <span key={`${keyPrefix}-${index}`} className="text-ink-dim">
          {segment.text}
        </span>
      ),
    ) ?? null;

  // Splitting and, crucially, the spacing rules live in `lib/statHighlight` — pinned by
  // `statHighlight.test.ts`, because both the markup parser and the range regex eat separators
  // and that was invisible until these fragments stopped being flex items.
  const parts = splitStatHighlightRange(line);
  if (!parts) {
    return renderSegments(line, 'plain');
  }

  return (
    <>
      {parts.label ? renderSegments(parts.label, 'label') : null}
      {parts.spaceBefore ? ' ' : null}
      <span className="font-semibold text-accent-blue">{parts.value}</span>
      {parts.spaceAfter ? ' ' : null}
      {parts.suffix ? renderSegments(parts.suffix, 'suffix') : null}
    </>
  );
}










function formatNumber(value: number | null | undefined, digits = 1): string {
  if (value === null || value === undefined || Number.isNaN(value)) {
    return '—';
  }

  return Number.isInteger(value) ? `${value}` : value.toFixed(digits);
}

function formatPercent(value: number | null | undefined): string {
  const rendered = formatNumber(value, 1);
  return rendered === '—' ? rendered : `${rendered}%`;
}

function formatDropChancePercent(value: number | null | undefined): string {
  if (value === null || value === undefined || Number.isNaN(value)) {
    return '—';
  }

  if (value === 0) {
    return '<0.01%';
  }

  const percentValue = Math.abs(value) <= 1 ? value * 100 : value;
  const absValue = Math.abs(percentValue);
  let digits = 1;
  if (absValue < 0.01) {
    digits = 4;
  } else if (absValue < 0.1) {
    digits = 3;
  } else if (absValue < 1) {
    digits = 2;
  }

  return `${formatNumber(percentValue, digits)}%`;
}

const WEEKDAY_LABEL_KEYS: TranslationKey[] = [
  'mkt.weekdayMon',
  'mkt.weekdayTue',
  'mkt.weekdayWed',
  'mkt.weekdayThu',
  'mkt.weekdayFri',
  'mkt.weekdaySat',
  'mkt.weekdaySun',
];

/** `10:00–12:00`, not `10–12`. A bare number pair reads as a range of anything — the colon is
 *  what makes it read as a clock. */
interface TimeOfDayDisplayRow {
  weekday: number;
  label: string;
  isToday: boolean;
  cells: LocalTimeOfDayCell[];
}

interface TimeOfDayDisplayModel {
  rows: TimeOfDayDisplayRow[];
  columnLabels: string[];
  todayBestLabels: string[];
  strongestWindowLabel: string | null;
}

/**
 * The 7 (Mon–Sun) × 12 (two-hour blocks) heatmap in the user's **local** time, folded from the
 * backend's UTC hour-of-week cells (`timeOfDayLocal.ts`). It was UTC on screen until the layout
 * pass (§4); the cell title still gives the UTC block. Today, best windows and strongest window
 * are worked out here too, so every label on the panel is in the same time zone as the grid.
 */
function buildTimeOfDayDisplayModel(
  summary: ItemAnalysisResponse['timeOfDayLiquidity'] | null | undefined,
): TimeOfDayDisplayModel {
  const now = new Date();
  const grid = buildLocalTimeOfDayGrid(summary?.hourOfWeek ?? [], -now.getTimezoneOffset());
  const todayWeekday = summary ? localWeekday(now) : -1;
  const strongest = strongestBlock(grid);
  return {
    rows: grid.map((cells, weekday) => ({
      weekday,
      label: tActive(WEEKDAY_LABEL_KEYS[weekday]),
      isToday: weekday === todayWeekday,
      cells,
    })),
    columnLabels: grid[0].map((cell) => cell.label),
    todayBestLabels: todayWeekday >= 0 ? bestBlockLabels(grid[todayWeekday]) : [],
    strongestWindowLabel: strongest
      ? `${tActive(WEEKDAY_LABEL_KEYS[strongest.weekday])} ${strongest.label}`
      : null,
  };
}

function formatRelativeTimestamp(value: string | null | undefined): string {
  if (!value) {
    return '—';
  }
  return formatShortLocalDateTime(value);
}

function formatDateCompact(value: string | null | undefined): string {
  if (!value) {
    return '—';
  }
  return formatShortLocalDate(value);
}

function formatNullableBoolean(value: boolean | null | undefined, t: TranslateFn): string {
  if (value === null || value === undefined) {
    return '—';
  }

  return value ? t('mkt.yes') : t('mkt.no');
}

function formatStatPercent(value: number | null | undefined, digits = 1): string {
  if (value === null || value === undefined || Number.isNaN(value)) {
    return '—';
  }

  return `${formatNumber(value, digits)}%`;
}

function formatMultiplier(value: number | null | undefined): string {
  if (value === null || value === undefined || Number.isNaN(value)) {
    return '—';
  }

  return `${formatNumber(value, 1)}x`;
}

function formatDurationSeconds(value: number | null | undefined): string {
  if (value === null || value === undefined || Number.isNaN(value)) {
    return '—';
  }

  if (value < 60) {
    return `${formatNumber(value, 0)}s`;
  }

  const hours = Math.floor(value / 3600);
  const minutes = Math.floor((value % 3600) / 60);

  if (hours > 0) {
    return `${hours}h ${minutes}m`;
  }

  return `${minutes}m`;
}

interface ItemDetailField {
  label: string;
  value: string;
}

interface ItemDetailSection {
  title: string;
  fields: ItemDetailField[];
}

type ItemDetailKind =
  | 'mod'
  | 'arcane'
  | 'weapon'
  | 'warframe'
  | 'relic'
  | 'set'
  | 'component'
  | 'resource'
  | 'generic';

function hasMeaningfulDetail(value: string | null | undefined): value is string {
  return Boolean(value && value !== '—');
}

function pushDetailField(fields: ItemDetailField[], label: string, value: string) {
  if (hasMeaningfulDetail(value)) {
    fields.push({ label, value });
  }
}

function classifyItemDetail(detail: ItemDetailSummary | null): ItemDetailKind {
  if (!detail) {
    return 'generic';
  }

  const tags = new Set(detail.tags.map((tag) => tag.toLowerCase()));
  const family = detail.itemFamily?.toLowerCase() ?? '';
  const category = detail.category?.toLowerCase() ?? '';
  const type = detail.itemType?.toLowerCase() ?? '';
  const productCategory = detail.productCategory?.toLowerCase() ?? '';

  if (tags.has('arcane') || family.includes('arcane') || category.includes('arcane') || type.includes('arcane')) {
    return 'arcane';
  }
  if (tags.has('mod') || family.includes('mod') || category.includes('mod') || type.includes('mod')) {
    return 'mod';
  }
  if (family.includes('relic') || type.includes('relic') || category.includes('relic') || detail.relicTier || detail.relicCode) {
    return 'relic';
  }
  if (tags.has('set') || family.includes('set') || detail.name.endsWith(' Set')) {
    return 'set';
  }
  if (family.includes('warframe') || category.includes('warframe') || tags.has('warframe')) {
    return 'warframe';
  }
  if (
    family.includes('weapon')
    || category.includes('weapon')
    || productCategory.includes('weapon')
    || detail.totalDamage !== null
    || detail.criticalChance !== null
  ) {
    return tags.has('component') ? 'component' : 'weapon';
  }
  if (tags.has('component') || family.includes('component') || productCategory.includes('component')) {
    return 'component';
  }
  if (family.includes('resource') || category.includes('resource') || productCategory.includes('resource')) {
    return 'resource';
  }

  return 'generic';
}

function buildItemDetailSections(detail: ItemDetailSummary | null, t: TranslateFn): ItemDetailSection[] {
  if (!detail) {
    return [];
  }

  const detailKind = classifyItemDetail(detail);
  const sections: ItemDetailSection[] = [];
  const overviewFields: ItemDetailField[] = [];

  pushDetailField(overviewFields, t('mkt.field.category'), detail.category ?? '—');
  pushDetailField(overviewFields, t('mkt.field.rarity'), detail.rarity ?? '—');
  pushDetailField(overviewFields, t('mkt.field.prime'), formatNullableBoolean(detail.prime, t));
  pushDetailField(overviewFields, t('mkt.field.vaulted'), formatNullableBoolean(detail.vaulted, t));
  if (overviewFields.length > 0) {
    sections.push({ title: t('mkt.section.overview'), fields: overviewFields });
  }

  if (detailKind === 'mod' || detailKind === 'arcane') {
    const upgradeFields: ItemDetailField[] = [];
    pushDetailField(upgradeFields, t('mkt.field.compatibility'), detail.compatName ?? '—');
    pushDetailField(upgradeFields, t('mkt.field.polarity'), detail.polarity ?? '—');
    pushDetailField(upgradeFields, t('mkt.field.stancePolarity'), detail.stancePolarity ?? '—');
    pushDetailField(upgradeFields, t('mkt.field.modSet'), detail.modSet ?? '—');
    pushDetailField(upgradeFields, t('mkt.field.baseDrain'), formatNumber(detail.baseDrain, 0));
    pushDetailField(upgradeFields, t('mkt.field.fusionLimit'), formatNumber(detail.fusionLimit, 0));
    pushDetailField(upgradeFields, t('mkt.field.maxRank'), formatNumber(detail.maxRank, 0));
    pushDetailField(upgradeFields, t('mkt.field.mastery'), formatNumber(detail.masteryReq, 0));
    if (upgradeFields.length > 0) {
      sections.push({ title: detailKind === 'arcane' ? t('mkt.section.arcaneProfile') : t('mkt.section.modProfile'), fields: upgradeFields });
    }
  }

  if (detailKind === 'weapon' || detailKind === 'component') {
    const combatFields: ItemDetailField[] = [];
    pushDetailField(combatFields, t('mkt.field.totalDamage'), formatNumber(detail.totalDamage, 1));
    pushDetailField(combatFields, t('mkt.field.critChance'), formatStatPercent(detail.criticalChance));
    pushDetailField(combatFields, t('mkt.field.critMult'), formatMultiplier(detail.criticalMultiplier));
    pushDetailField(combatFields, t('mkt.field.statusChance'), formatStatPercent(detail.statusChance));
    pushDetailField(combatFields, t('mkt.field.fireRate'), formatNumber(detail.fireRate, 2));
    pushDetailField(combatFields, t('mkt.field.reload'), detail.reloadTime !== null ? `${formatNumber(detail.reloadTime, 2)}s` : '—');
    pushDetailField(combatFields, t('mkt.field.magazine'), formatNumber(detail.magazineSize, 0));
    pushDetailField(combatFields, t('mkt.field.multishot'), formatNumber(detail.multishot, 0));
    pushDetailField(combatFields, t('mkt.field.disposition'), formatNumber(detail.disposition, 0));
    pushDetailField(combatFields, t('mkt.field.range'), formatNumber(detail.range, 1));
    if (combatFields.length > 0) {
      sections.push({ title: detailKind === 'component' ? t('mkt.section.componentCombat') : t('mkt.section.combatStats'), fields: combatFields });
    }

    const handlingFields: ItemDetailField[] = [];
    pushDetailField(handlingFields, t('mkt.field.trigger'), detail.trigger ?? '—');
    pushDetailField(handlingFields, t('mkt.field.fieldNoise'), detail.noise ?? '—');
    pushDetailField(handlingFields, t('mkt.field.followThrough'), formatNumber(detail.followThrough, 2));
    pushDetailField(handlingFields, t('mkt.field.blockingAngle'), formatNumber(detail.blockingAngle, 0));
    pushDetailField(handlingFields, t('mkt.field.comboDuration'), formatNumber(detail.comboDuration, 1));
    pushDetailField(handlingFields, t('mkt.field.heavyAttack'), formatNumber(detail.heavyAttackDamage, 0));
    pushDetailField(handlingFields, t('mkt.field.slamAttack'), formatNumber(detail.slamAttack, 0));
    pushDetailField(handlingFields, t('mkt.field.heavySlam'), formatNumber(detail.heavySlamAttack, 0));
    pushDetailField(handlingFields, t('mkt.field.windUp'), detail.windUp !== null ? `${formatNumber(detail.windUp, 2)}s` : '—');
    if (handlingFields.length > 0) {
      sections.push({ title: t('mkt.section.handling'), fields: handlingFields });
    }
  }

  if (detailKind === 'warframe') {
    const baseStatFields: ItemDetailField[] = [];
    pushDetailField(baseStatFields, t('mkt.field.health'), formatNumber(detail.health, 0));
    pushDetailField(baseStatFields, t('mkt.field.shield'), formatNumber(detail.shield, 0));
    pushDetailField(baseStatFields, t('mkt.field.armor'), formatNumber(detail.armor, 0));
    pushDetailField(baseStatFields, t('mkt.field.sprintSpeed'), formatNumber(detail.sprintSpeed, 2));
    pushDetailField(baseStatFields, t('mkt.field.power'), formatNumber(detail.power, 0));
    pushDetailField(baseStatFields, t('mkt.field.stamina'), formatNumber(detail.stamina, 0));
    pushDetailField(baseStatFields, t('mkt.field.mastery'), formatNumber(detail.masteryReq, 0));
    if (baseStatFields.length > 0) {
      sections.push({ title: t('mkt.section.baseStats'), fields: baseStatFields });
    }

    const kitFields: ItemDetailField[] = [];
    pushDetailField(kitFields, t('mkt.field.abilities'), detail.abilityNames.length > 0 ? detail.abilityNames.join(', ') : '—');
    pushDetailField(kitFields, t('mkt.field.polarities'), detail.polarities.length > 0 ? detail.polarities.join(', ') : '—');
    if (kitFields.length > 0) {
      sections.push({ title: t('mkt.section.kit'), fields: kitFields });
    }
  }

  if (detailKind === 'relic') {
    const relicFields: ItemDetailField[] = [];
    pushDetailField(relicFields, t('mkt.field.tier'), detail.relicTier ?? '—');
    pushDetailField(relicFields, t('mkt.field.code'), detail.relicCode ?? '—');
    pushDetailField(relicFields, t('mkt.field.release'), formatDateCompact(detail.releaseDate));
    pushDetailField(relicFields, t('mkt.field.estVault'), formatDateCompact(detail.estimatedVaultDate));
    pushDetailField(relicFields, t('mkt.field.vaultDate'), formatDateCompact(detail.vaultDate));
    pushDetailField(relicFields, t('mkt.field.itemCount'), formatNumber(detail.itemCount, 0));
    if (relicFields.length > 0) {
      sections.push({ title: t('mkt.section.relicProfile'), fields: relicFields });
    }
  }

  if (detailKind === 'set') {
    const setFields: ItemDetailField[] = [];
    pushDetailField(setFields, t('mkt.field.itemCount'), formatNumber(detail.itemCount, 0));
    pushDetailField(setFields, t('mkt.field.release'), formatDateCompact(detail.releaseDate));
    pushDetailField(setFields, t('mkt.field.estVault'), formatDateCompact(detail.estimatedVaultDate));
    pushDetailField(setFields, t('mkt.field.vaultDate'), formatDateCompact(detail.vaultDate));
    pushDetailField(setFields, t('mkt.field.ducats'), formatNumber(detail.ducats, 0));
    if (setFields.length > 0) {
      sections.push({ title: t('mkt.section.setProfile'), fields: setFields });
    }
  }

  if (detailKind === 'component' || detailKind === 'resource' || detailKind === 'generic') {
    const profileFields: ItemDetailField[] = [];
    pushDetailField(profileFields, t('mkt.field.productCategory'), detail.productCategory ?? '—');
    pushDetailField(profileFields, t('mkt.field.parents'), detail.parentNames.length > 0 ? detail.parentNames.join(', ') : '—');
    pushDetailField(profileFields, t('mkt.field.buildPrice'), formatNumber(detail.buildPrice, 0));
    pushDetailField(profileFields, t('mkt.field.buildQty'), formatNumber(detail.buildQuantity, 0));
    pushDetailField(profileFields, t('mkt.field.buildTime'), formatDurationSeconds(detail.buildTime));
    pushDetailField(profileFields, t('mkt.field.skipBuild'), formatNumber(detail.skipBuildTimePrice, 0));
    pushDetailField(profileFields, t('mkt.field.marketCost'), formatNumber(detail.marketCost, 0));
    pushDetailField(profileFields, t('mkt.field.ducats'), formatNumber(detail.ducats, 0));
    if (profileFields.length > 0) {
      sections.push({ title: detailKind === 'component' ? t('mkt.section.componentProfile') : t('mkt.section.itemProfile'), fields: profileFields });
    }
  }

  if (detail.attackNames.length > 0 && (detailKind === 'weapon' || detailKind === 'component')) {
    sections.push({
      title: t('mkt.section.attackModes'),
      fields: detail.attackNames.map((name, index) => ({
        label: `${index + 1}`,
        value: name,
      })),
    });
  }

  return sections;
}

interface DisplayDropSource {
  key: string;
  location: string;
  rarity: string | null;
  chance: number | null;
  sourceType: string | null;
  imagePath: string | null;
  isRelic: boolean;
}

function normalizeRelicLocation(value: string | null | undefined): string | null {
  if (!value) {
    return null;
  }

  const relicMatch = value.match(/\b(lith|meso|neo|axi)\s+([a-z0-9]+)\b/i);
  if (!relicMatch) {
    return null;
  }

  const tier = relicMatch[1].charAt(0).toUpperCase() + relicMatch[1].slice(1).toLowerCase();
  const code = relicMatch[2].toUpperCase();
  return `${tier} ${code} Relic`;
}

function isRelicDropSource(location: string | null | undefined, sourceType: string | null | undefined): boolean {
  const normalizedType = normalizeMatchValue(sourceType);
  if (normalizedType?.includes('relic')) {
    return true;
  }
  return normalizeRelicLocation(location) !== null;
}

function buildDisplayDropSources(
  dropSources: Array<{
    location: string;
    chance: number | null;
    rarity: string | null;
    sourceType: string | null;
  }>,
  autocompleteItems: WfmAutocompleteItem[],
): DisplayDropSource[] {
  const relicImageByName = new Map<string, string | null>();
  autocompleteItems.forEach((item) => {
    // Category detection has to read the ENGLISH name — `item.name` is localized, so matching
    // " relic" against it silently classifies nothing once the app is in another language.
    if (!(item.nameEn ?? item.name).toLowerCase().includes(' relic')) {
      return;
    }

    const normalizedName = normalizeMatchValue(item.name);
    if (!normalizedName || relicImageByName.has(normalizedName)) {
      return;
    }

    relicImageByName.set(normalizedName, item.imagePath);
  });

  const uniqueRelics = new Map<string, DisplayDropSource>();
  const otherSources: DisplayDropSource[] = [];

  dropSources.forEach((source) => {
    if (!isRelicDropSource(source.location, source.sourceType)) {
      otherSources.push({
        key: `${source.location}-${source.sourceType ?? 'none'}`,
        location: source.location,
        rarity: source.rarity,
        chance: source.chance,
        sourceType: source.sourceType,
        imagePath: null,
        isRelic: false,
      });
      return;
    }

    const normalizedRelicName = normalizeRelicLocation(source.location);
    if (!normalizedRelicName) {
      return;
    }

    const existing = uniqueRelics.get(normalizedRelicName);
    if (existing) {
      if (!existing.rarity && source.rarity) {
        existing.rarity = source.rarity;
      }
      return;
    }

    uniqueRelics.set(normalizedRelicName, {
      key: normalizedRelicName,
      location: normalizedRelicName,
      rarity: source.rarity,
      chance: source.chance,
      sourceType: 'relic',
      imagePath: relicImageByName.get(normalizeMatchValue(normalizedRelicName) ?? '') ?? null,
      isRelic: true,
    });
  });

  return [...uniqueRelics.values(), ...otherSources];
}

function ConfidenceBadge({
  confidence,
}: {
  confidence: MarketConfidenceSummary | null | undefined;
}) {
  const { t } = useTranslation();
  if (!confidence) {
    return null;
  }

  return (
    <MarketStatus tone={getConfidenceTone(confidence)}>
      {tConfidence(t, confidence)}
    </MarketStatus>
  );
}

function ConfidenceNote({
  confidence,
}: {
  confidence: MarketConfidenceSummary | null | undefined;
}) {
  if (!confidence?.isDegraded || confidence.reasons.length === 0) {
    return null;
  }

  return (
    <p className="text-2xs leading-relaxed text-ink-dim">{confidence.reasons.join(' · ')}</p>
  );
}

function EmptyAnalyticsState({
  title,
  body,
  actionLabel = null,
  onAction = null,
}: {
  title?: string;
  body: string;
  actionLabel?: string | null;
  onAction?: (() => void) | null;
}) {
  const { t } = useTranslation();
  const resolvedTitle = title ?? t('mkt.emptyReady');

  return (
    <EmptyState
      icon="ti-search"
      title={resolvedTitle}
      detail={body}
      action={
        actionLabel && onAction ? (
          <Button variant="outline" size="sm" onClick={onAction}>
            {actionLabel}
          </Button>
        ) : null
      }
    />
  );
}

function MarketInlineNotice({
  tone,
  message,
}: {
  tone: 'warning' | 'error';
  message: string;
}) {
  return (
    <p
      role="alert"
      className={`flex items-start gap-2 rounded-md border px-2.5 py-2 text-xs leading-relaxed ${
 tone === 'warning'
 ? 'border-accent-amber/25 bg-accent-amber/8 text-accent-amber'
 : 'border-accent-red/25 bg-accent-red/8 text-accent-red'
 }`}
    >
      <i className="ti ti-alert-triangle mt-px shrink-0 text-sm" aria-hidden="true" />
      <span className="min-w-0 flex-1">{message}</span>
    </p>
  );
}

/**
 * What a panel is currently able to show.
 *
 * `idle`   — nothing selected. The panel's shape is drawn but inert, so the page reads as a real
 *            interface waiting for input rather than one empty sentence where the UI should be.
 * `loading`— selected, data not in yet. Same shape, now pulsing.
 * `ready`  — data present.
 *
 * The three share one skeleton shape on purpose: idle and loading differ only by the pulse, so
 * nothing moves or resizes as a panel walks through the states. That is the whole point — the
 * page must not reflow while it fills in.
 */
type PanelPhase = 'idle' | 'loading' | 'ready';

/**
 * Panel contents for the current phase.
 *
 * Replaces `PanelOverlay`, which put a **spinner** over the panel — the interface-polish skill's
 * rule 5 is skeletons, not spinners, precisely because the content's shape is known here.
 * Errors still take over the body, because a failed panel has nothing to show.
 */
function PanelBody({
  phase,
  skeleton,
  errorMessage,
  children,
}: {
  phase: PanelPhase;
  /** Skeleton composition string matching this panel's real layout. */
  skeleton: string;
  errorMessage?: string | null;
  children: ReactNode;
}) {
  if (errorMessage) {
    return <p className="text-xs text-accent-red">{errorMessage}</p>;
  }
  if (phase === 'ready') {
    return <>{children}</>;
  }
  return (
    <Skeleton
      type={skeleton}
      // Idle is the same shape holding still. `animate-none` also means an unselected page is
      // not sitting there pulsing at the user with nothing loading.
      leafClassName={phase === 'idle' ? 'animate-none opacity-25' : undefined}
    />
  );
}

function AnalyticsPanel({
  title,
  info,
  children,
  phase = 'ready',
  skeleton = 'text@4',
  errorMessage = null,
  className = '',
  headerAside = null,
}: {
  title: string;
  info?: string;
  children: ReactNode;
  phase?: PanelPhase;
  /** Skeleton composition matching this panel's real body. Defaults to a metric grid. */
  skeleton?: string;
  errorMessage?: string | null;
  className?: string;
  headerAside?: ReactNode;
}) {

  return (
    // Panel primitive, not `.card market-panel`. The accent used to paint a coloured top edge on
    // every panel; with 14 of them on screen that was decoration spending the accent palette,
    // which ELEMENTS.md §3 reserves for meaning. The eyebrow already says what the panel is.
    <Panel className={`gap-0 ${className}`.trim()}>
      <PanelHeader className="min-h-0 gap-2 border-b-0 px-4 pt-4 pb-0">
        {/* No eyebrow. Every panel used to carry a second label above its title — "Observatory
            Tape", "Analytics Carryover", "Execution Model" — category words that sound meaningful
            and say nothing the title does not. A section heading is the noun, with nothing above
            or below it. */}
        <div className="flex min-w-0 flex-col gap-0.5">
          {/* Panel titles are Inter 13/600 in full-strength ink, not the mono micro-label the
              primitive defaults to. That treatment is right for a dense sub-label but reads as a
              caption when it is the only heading a panel has. */}
          <PanelTitle variant="heading" className="flex items-center gap-1.5">
            <span className="truncate">{title}</span>
            {info ? <InfoHint text={info} /> : null}
          </PanelTitle>
        </div>
        {/* Suppressed while idle: a status badge with nothing selected asserts something about
            nothing — "0 matches" and "low confidence" were being claimed about an empty page. */}
        {headerAside && phase !== 'idle' ? (
          <div className="ml-auto shrink-0">{headerAside}</div>
        ) : null}
      </PanelHeader>
      {/* Generous padding is the point — see ELEMENTS.md §5c. The metrics inside no longer carry
          their own borders, so the panel's own space is what separates them. */}
      <div className="relative flex min-h-20 flex-1 flex-col gap-4 p-4">
        <PanelBody phase={phase} skeleton={skeleton} errorMessage={errorMessage}>
          {children}
        </PanelBody>
      </div>
    </Panel>
  );
}

function AnalysisTab() {
  const { t } = useTranslation();
  const pageContentRef = useRef<HTMLDivElement | null>(null);
  const selectedItem = useAppStore((state) => state.quickView.selectedItem);
  const itemNameMap = useAppStore((state) => state.itemNameMap);
  const marketVariants = useAppStore((state) => state.marketVariants);
  const marketVariantsError = useAppStore((state) => state.marketVariantsError);
  const loadQuickViewItem = useAppStore((state) => state.loadQuickViewItem);
  const selectedMarketVariantKey = useAppStore((state) => state.selectedMarketVariantKey);
  const analysis = useAppStore((state) => state.selectedMarketAnalysis);
  const analysisLoading = useAppStore((state) => state.selectedMarketAnalysisLoading);
  const analysisError = useAppStore((state) => state.selectedMarketAnalysisError);
  const analysisFromCache = useAppStore((state) => state.selectedMarketAnalysisFromCache);
  /** Same three-phase rule as Analytics — see `analyticsPhase`. */
  const analysisPhase: PanelPhase = !selectedItem ? 'idle' : analysis ? 'ready' : 'loading';
  /**
   * Wave 1 of the two-wave load (see `market-inventory.md` §2) returns a **complete** analysis —
   * nothing is missing. It is built from the last stored snapshot with no live sell orders, so
   * the numbers are real but pre-network.
   *
   * That is why no panel waits for wave 2: skeletoning over figures we already hold would be
   * hiding data, which rule 5 forbids. What the page owes the user instead is provenance — this
   * is a trading tool, and an unmarked stale exit price is the dangerous case. The flag existed
   * in the store from the day the two waves were built and nothing had ever read it.
   */
  const showingCachedFigures = analysisPhase === 'ready' && analysisFromCache;
  /** Only the figures the live wave actually recomputes carry the marker. `sell_orders` is empty
   *  on the cached build, and it feeds `exitPrice` — which `netMargin` and `efficiencyScore` are
   *  derived from. Entry and gross margin come from the statistics model, so they do not move. */
  const cachedFigureHint = showingCachedFigures ? (
    /* `MarketStatus`, not a fourth treatment: this page's status labels are already plain
       coloured sentence-case text, and amber is what `confidenceTone` spends on "uncertain, act with
       care" — which is exactly what a pre-network price is. */
    <MarketStatus tone="amber">{t('mkt.fresh.cachedFigure')}</MarketStatus>
  ) : undefined;
  const loadSelectedMarketAnalysis = useAppStore((state) => state.loadSelectedMarketAnalysis);
  const [itemDetails, setItemDetails] = useState<ItemDetailSummary | null>(null);
  const [, setItemDetailsLoading] = useState(false);
  const [itemDetailsError, setItemDetailsError] = useState<string | null>(null);
  const [autocompleteItems, setAutocompleteItems] = useState<WfmAutocompleteItem[]>([]);
  const catalogEpoch = useAppStore((state) => state.catalogEpoch);

  useEffect(() => {
    let isMounted = true;
    void getWfmAutocompleteItems(useAppStore.getState().language)
      .then((items) => {
        if (!isMounted) {
          return;
        }
        setAutocompleteItems(items);
      })
      .catch((error) => {
        console.error('Failed to load WFM autocomplete items for relic images', error);
      });

    return () => {
      isMounted = false;
    };
  }, [catalogEpoch]);

  useEffect(() => {
    pageContentRef.current?.scrollTo({ top: 0, left: 0, behavior: 'auto' });
  }, [selectedItem?.itemId, selectedMarketVariantKey]);

  useEffect(() => {
    if (!selectedItem || !selectedMarketVariantKey || !selectedItem.wfmId) {
      setItemDetails(null);
      setItemDetailsLoading(false);
      setItemDetailsError(null);
      return;
    }

    let isMounted = true;
    setItemDetails(null);
    setItemDetailsLoading(true);
    setItemDetailsError(null);

    void getItemDetailSummary(selectedItem.wfmId, selectedItem.slug)
      .then((response) => {
        if (!isMounted) {
          return;
        }
        setItemDetails(response);
        setItemDetailsLoading(false);
        setItemDetailsError(null);
      })
      .catch((error) => {
        if (!isMounted) {
          return;
        }
        setItemDetails(null);
        setItemDetailsLoading(false);
        setItemDetailsError(formatMarketErrorMessage('market-item-details-load', error));
      });

    void loadSelectedMarketAnalysis()
      .then((response) => {
        if (!isMounted) {
          return;
        }
        if (!response) {
          return;
        }
        if (!itemDetails) {
          setItemDetails(response.itemDetails);
          setItemDetailsLoading(false);
          setItemDetailsError(null);
        }
      })
      .catch(() => {
        if (!isMounted) {
          return;
        }
        // Reveal the panels anyway so they don't hang forever on "Building…"; the analysis
        // error state surfaces the failure to the user.
      });

    return () => {
      isMounted = false;
    };
  }, [selectedItem, selectedMarketVariantKey, loadSelectedMarketAnalysis]);


  /* Local reads for the redesign's route panels: owned items (planner inventory) and the last
     relic scan. Neither makes a request. */
  const ownedItems = useOwnedItems();
  const routeItem = selectedItem
    ? {
        slug: selectedItem.slug,
        name: resolveLocalizedName(itemNameMap, selectedItem),
        imagePath: selectedItem.imagePath ?? null,
      }
    : null;
  const farmRoute = useFarmRoute(analysis ? routeItem : null, ownedItems);
  const quickSellOrders = useAppStore((state) => state.quickView.sellOrders);
  const setVsParts = buildSetVsParts(
    analysis?.supplyContext,
    ownedItems,
    quickSellOrders.length > 0 ? Math.min(...quickSellOrders.map((order) => order.platinum)) : null,
  );

  // See the note in AnalyticsTab: panels render as idle shells rather than being replaced.

  // While variants load we fall through to the real analysis layout below; it is
  // null-safe and every panel shows its own loading overlay until revealed, so the
  // loading view matches the loaded view exactly (panels present, content pending).

  /* The provenance stamp lives in the page heading's meta (it was a row of its own above Quick
     View). One extra word only while wave 2 is still out: the stamp says how old the numbers are,
     and what it cannot say on its own is that they are about to change. */
  const headerDetails = itemDetails ?? analysis?.itemDetails ?? null;
  const headerName = selectedItem ? resolveLocalizedName(itemNameMap, selectedItem) : null;
  const eventContextEntries = useItemEventContext(analysis);
  /* With an item open the heading is the item and its price (redesign 2026-12): the sidebar
     already says Market. The provenance stamp, refresh and the badges for what moves the price
     sit in the meta line. */
  const refreshButton = (
    <Button
      variant="ghost"
      size="icon-sm"
      className="text-ink-dim hover:text-ink"
      disabled={analysisLoading || !selectedItem}
      aria-label={t('market.refreshAnalysis')}
      title={t('market.refreshAnalysis')}
      onClick={() => {
        void loadSelectedMarketAnalysis({ force: true });
      }}
    >
      <RefreshIcon />
    </Button>
  );
  const heading = selectedItem ? (
    <MarketItemHeading
      details={headerDetails}
      analysis={analysis}
      stamp={
        <>
          {t('mkt.fresh.computed')} {formatRelativeTimestamp(analysis?.computedAt ?? null)}
          {showingCachedFigures && analysisLoading ? ` · ${t('mkt.fresh.updating')}` : ''}
        </>
      }
      refreshing={analysisLoading}
      onRefresh={() => {
        void loadSelectedMarketAnalysis({ force: true });
      }}
      refreshLabel={t('market.refreshAnalysis')}
    />
  ) : (
    <PageHeading page="market" actions={refreshButton} />
  );

  if (marketVariantsError && marketVariants.length === 0 && !selectedMarketVariantKey) {
    return (
      <>
      {heading}
      <PageContent>
        <EmptyAnalyticsState
          title={t('a11y.analysisFailed')}
          body={marketVariantsError}
          actionLabel={t('common.retry')}
          onAction={() => {
            if (selectedItem) {
              void loadQuickViewItem(selectedItem);
            }
          }}
        />
      </PageContent>
      </>
    );
  }

  if (marketVariants.length > 1 && !selectedMarketVariantKey) {
    return (
      <>
      {heading}
      <PageContent>
        <EmptyAnalyticsState body={t('mkb.pickRankAnalysis')} />
        {marketVariantsError ? <MarketInlineNotice tone="error" message={marketVariantsError} /> : null}
      </PageContent>
      </>
    );
  }

  // No early-return while the analysis is being built — the layout below renders with
  // pending content and per-panel loading overlays so it matches the loaded version.

  const effectiveItemDetails = itemDetails ?? analysis?.itemDetails ?? null;
  const itemDetailSections = buildItemDetailSections(effectiveItemDetails, t);
  // The three hero meters these fed are gone — each duplicated a panel below. Note the risk
  // meter in particular was a HARDCODED fill (0.92 / 0.58 / 0.18) derived from a tone, not a
  // measurement: a bar that looked like data and plotted nothing. See ELEMENTS.md on decoration.
  const timeOfDayDisplay = buildTimeOfDayDisplayModel(analysis?.timeOfDayLiquidity);
  const displayDropSources = buildDisplayDropSources(
    analysis?.supplyContext.dropSources ?? [],
    autocompleteItems,
  );
  const analysisDegradedMessage = analysisError && analysis ? analysisError : null;
  const itemDetailsDegradedMessage =
    itemDetailsError && effectiveItemDetails ? itemDetailsError : null;

  return (
    <>
    {heading}
    <PageContent ref={pageContentRef} stack gap={5}>
      {analysisError && !analysis && !analysisLoading ? (
        <EmptyAnalyticsState
          title={t('a11y.analysisFailed')}
          body={analysisError}
          actionLabel={t('common.retry')}
          onAction={() => {
            void loadSelectedMarketAnalysis({ force: true });
          }}
        />
      ) : null}
      {/* Always rendered. This used to be gated on `analysis || analysisLoading ||
          marketVariantsLoading`, so with nothing selected the whole page collapsed to one
          sentence. Every panel below is null-safe and draws itself as an inert shell in `idle`,
          which is what lets the interface stay visible while it waits for a selection. */}
      <>
      {analysisDegradedMessage ? (
        <MarketInlineNotice tone="warning" message={analysisDegradedMessage} />
      ) : null}
      {itemDetailsDegradedMessage ? (
        <MarketInlineNotice tone="warning" message={itemDetailsDegradedMessage} />
      ) : null}
      {/* One grid in reading order (redesign 2026-12): Sellers, Decision, Price 24h, Market
          health, Set vs parts, Farm it instead. Two tracks at 1280 (7:5), three from 1800px
          (`min-[112.5rem]`, rem so it sorts after `xl`). Rows stretch, and every panel has a part
          that takes the slack (the sellers list, pinned actions, the chart, the health rows), so
          a row is never a short panel beside a tall one. A route panel that does not apply gives
          its track to its partner; with neither, Best times moves up beside Market health. */}
      <div className="grid grid-cols-1 gap-5 xl:grid-cols-[minmax(0,7fr)_minmax(0,5fr)] min-[112.5rem]:grid-cols-[minmax(0,5fr)_minmax(0,4fr)_minmax(0,5fr)]">
        <ErrorBoundary label="Sellers">
          <SellersPanel />
        </ErrorBoundary>
        <ErrorBoundary label="Decision">
          <DecisionCard cachedFigureHint={cachedFigureHint} ownedItems={ownedItems} />
        </ErrorBoundary>
        <ErrorBoundary label="Price 24h">
          <PricePanel />
        </ErrorBoundary>
        <ErrorBoundary label="Market health">
          <MarketHealthPanel events={eventContextEntries} />
        </ErrorBoundary>
        {setVsParts ? (
          <div className={`min-w-0 ${farmRoute ? '' : 'xl:col-span-2'}`}>
            <ErrorBoundary label="Set vs parts">
              <SetVsPartsPanel model={setVsParts} setName={headerName ?? selectedItem?.name ?? ''} />
            </ErrorBoundary>
          </div>
        ) : null}
        {farmRoute ? (
          <div className={`min-w-0 ${setVsParts ? '' : 'xl:col-span-2'}`}>
            <ErrorBoundary label="Farm it instead">
              <FarmInsteadPanel route={farmRoute} itemName={headerName ?? selectedItem?.name ?? ''} />
            </ErrorBoundary>
          </div>
        ) : null}
        <div
          className={`min-w-0 xl:col-span-full ${
            setVsParts || farmRoute ? '' : 'min-[112.5rem]:col-span-2'
          }`}
        >
          <AnalyticsPanel
            className="h-full"
            title={t('a11y.timeOfDayLiquidity')}
            info={t('mki.timeOfDay')}
            phase={analysisPhase}
            errorMessage={analysisError}
              headerAside={
                <div className="flex items-center gap-2">
                  {/* Nothing rather than "Building…": with no trades seen today there is no best
                      window yet, and the grid can take a week to fill. */}
                  {timeOfDayDisplay.todayBestLabels[0] ? (
                    <MarketStatus tone="blue">{timeOfDayDisplay.todayBestLabels[0]}</MarketStatus>
                  ) : null}
                  <ConfidenceBadge confidence={analysis?.timeOfDayLiquidity.confidenceSummary} />
                </div>
              }
            >
            <MetricGrid columns={3}>
                <Metric label={t('mkt.bestWindowsToday')} value={timeOfDayDisplay.todayBestLabels.length > 0
                    ? timeOfDayDisplay.todayBestLabels.join(' · ')
                    : '—'} />
                <Metric label={t('mkt.strongestAllDays')} value={timeOfDayDisplay.strongestWindowLabel ?? '—'} />
              </MetricGrid>
            <div className="grid gap-[3px]">
              <div className="grid items-center gap-[3px] [grid-template-columns:34px_repeat(12,minmax(0,1fr))]">
                <span aria-hidden="true" />
                {timeOfDayDisplay.columnLabels.map((label, index) => (
                  <span key={label} className="text-center font-mono text-2xs text-ink-dim">
                    {/* Axis ticks show the hour the block starts — "10", "12" — while the cell
                        tooltip carries the full `10:00–12:00`. */}
                    {index % 2 === 0 ? label.slice(0, 2) : ''}
                  </span>
                ))}
              </div>
              {timeOfDayDisplay.rows.map((row) => (
                <div
                  key={row.weekday}
                  className={`grid items-center gap-[3px] [grid-template-columns:34px_repeat(12,minmax(0,1fr))] ${
                    row.isToday
                      ? '[&>span]:font-semibold [&>span]:text-ink [&>div>div]:shadow-[inset_0_-2px_0_color-mix(in_srgb,var(--color-accent-green)_40%,transparent)]'
                      : ''
                  }`}
                >
                  <span className="truncate font-mono text-2xs text-ink-dim">{row.label}</span>
                  {/* `display: contents` so the cells become direct grid children of the row and
                      line up with the header ticks. */}
                  <div className="contents">
                    {row.cells.map((cell) => (
                      <div
                        key={cell.blockIndex}
                        // The heat is an inline `backgroundColor`, not a CSS variable feeding a
                        // gradient: it plots `heatScore` directly, so alpha scales with the real
                        // number and a cold cell cannot look warm. Cells with no samples get a
                        // flat faint fill instead, so "no data" never reads as "zero activity".
                        className={`min-h-4 rounded-sm ${
                          cell.sampleCount > 0
                            ? 'ring-1 ring-inset ring-white/[0.04]'
                            : 'bg-white/[0.03]'
                        }`}
                        style={
                          cell.sampleCount > 0
                            ? {
                                backgroundColor: `color-mix(in srgb, var(--color-accent-green) ${Math.round(
                                  (cell.heatScore ?? 0) * 100,
                                )}%, var(--color-bg-base))`,
                              }
                            : undefined
                        }
                        title={[
                          t('mkt.tod.cellTitle', {
                            local: `${row.label} ${cell.label}`,
                            utc: `${tActive(WEEKDAY_LABEL_KEYS[cell.utcWeekday])} ${cell.utcLabel}`,
                          }),
                          `${t('mkt.heat')} ${formatPercent((cell.heatScore ?? 0) * 100)}`,
                          `${t('mkt.liquidity')} ${formatPercent(cell.avgLiquidityScore)}`,
                          `${t('mkt.volume')} ${formatNumber(cell.avgHourlyVolume, 0)}`,
                          cell.sampleCount > 0 ? `${t('mkt.samples')} ${cell.sampleCount}` : t('mkt.tod.noTrades'),
                        ].join('\n')}
                      />
                    ))}
                  </div>
                </div>
              ))}
            </div>
            {/* The empty swatch's key: an empty cell means nothing seen yet, never zero trades.
                The hourly history fills over about a week of statistics fetches. */}
            <div className="flex items-center gap-1.5 text-2xs text-ink-dim">
              <span className="size-3 rounded-sm bg-white/[0.03]" aria-hidden="true" />
              {t('mkt.tod.noTrades')}
            </div>
            <ConfidenceNote confidence={analysis?.timeOfDayLiquidity.confidenceSummary} />
          </AnalyticsPanel>
        </div>
      </div>

      {/* Reference, not a decision, last: where a part drops (every source; Farm it instead above
          shows only the relics you hold), then the item's own details. */}
      <div className={`grid grid-cols-1 items-start gap-5 ${displayDropSources.length > 0 ? 'xl:grid-cols-2' : ''}`}>
      {analysis?.supplyContext.mode === 'drop-sources' && displayDropSources.length > 0 ? (
        <AnalyticsPanel
          title={t('mkt.dropSources')}
          info={t('mki.supply')}
          phase={analysisPhase}
          errorMessage={analysisError}
        >
              <div className="flex flex-col gap-1.5">
                {displayDropSources.map((source) => {
                  // Relic sources carry the relic's name in `location`; era art replaces WFM's.
                  const imageUrl = source.isRelic
                    ? resolveRelicAssetUrl({ name: source.location }) ?? resolveWfmAssetUrl(source.imagePath)
                    : resolveWfmAssetUrl(source.imagePath);
                  return (
                    <div
                      key={source.key}
                      className="flex items-center gap-2.5 rounded-md border border-line bg-bg-base px-2.5 py-2"
                    >
                      {/* `chrome={false}` for relics: their art is a shaped icon on transparency,
                          so a thumbnail box reads as a chip drawn over a picture
                          (`ELEMENTS.md` §7). Non-relic drop icons keep the box. */}
                      <ItemThumb
                        src={imageUrl ?? null}
                        fallback={source.location.slice(0, 2)}
                        size="size-9"
                        chrome={!source.isRelic}
                      />
                      <span className="min-w-0 flex-1 truncate text-xs text-ink">
                        {source.location}
                      </span>
                      {/* Was four prefixed sentences per card — "Chance: 11.06%", "Rarity: Rare",
                          "Type: Mission". The prefix repeated on every line of every card; as
                          columns the label is said once at the top and the values line up. */}
                      {!source.isRelic ? (
                        <Metric
                          label={t('mkt.chance')}
                          value={formatDropChancePercent(source.chance)}
                          className="w-16 shrink-0"
                        />
                      ) : null}
                      <Metric
                        label={t('mkt.rarity')}
                        value={source.rarity ?? '—'}
                        className="w-20 shrink-0"
                      />
                      {!source.isRelic ? (
                        <Metric
                          label={t('mkt.sourceType')}
                          value={source.sourceType ?? '—'}
                          className="w-24 shrink-0"
                        />
                      ) : null}
                    </div>
                  );
                })}
              </div>
        </AnalyticsPanel>
      ) : null}
<AnalyticsPanel
                title={t('a11y.itemDetails')}
                info={t('mki.reference')}
                phase={
                  !selectedItem ? 'idle' : effectiveItemDetails ? 'ready' : 'loading'
                }
                errorMessage={effectiveItemDetails ? null : itemDetailsError}
                headerAside={
                  effectiveItemDetails?.category ? (
                    <div className="flex items-center gap-2">
                      <MarketStatus>{effectiveItemDetails.category}</MarketStatus>
                    </div>
                  ) : null
                }
              >
                {/* Art, name and the wiki link are the page heading's now. */}
                {effectiveItemDetails?.description ? (
                  <div className="flex flex-col gap-1.5">
                    <span className="font-mono text-xs text-ink-dim">{t('mkt.description')}</span>
                    {/* Flowing text, NOT one block per source line. Warframe's description text
                        comes out of the game's own localization data hard-wrapped for the in-game
                        UI, so honouring every source break rendered a paragraph as a stack of
                        short ragged lines. Stat highlights below are the opposite case — their
                        breaks are real — which is why only this one flows. */}
                    <p className="text-xs leading-relaxed text-ink-soft">
                      {parseWarframeMarkupLines(effectiveItemDetails.description).map((line, lineIndex) => (
                        <Fragment key={lineIndex}>
                          {lineIndex > 0 ? ' ' : null}
                          {line.map((segment, segmentIndex) =>
                            segment.color ? (
                              <span key={segmentIndex} style={{ color: segment.color }}>
                                {segment.text}
                              </span>
                            ) : (
                              <span key={segmentIndex}>{segment.text}</span>
                            ),
                          )}
                        </Fragment>
                      ))}
                    </p>
                  </div>
                ) : null}
                {(effectiveItemDetails?.statHighlights.length ?? 0) > 0 ? (
                  <div className="flex flex-col gap-1.5">
                    <span className="font-mono text-xs text-ink-dim">{effectiveItemDetails?.rankScaleLabel ?? t('mkt.rankScaling')}</span>
                    <div className="flex flex-col gap-1.5">
                      {(effectiveItemDetails?.statHighlights ?? []).map((line) => (
                        <div key={line} className="flex flex-col gap-0.5 rounded-sm bg-bg-base px-2 py-1.5 text-xs text-ink-soft">
                          {/* Flowing text, not a flex row. `renderStatHighlightLine` returns up
                              to three inline fragments — label, the blue changed range, suffix —
                              and the suffix splits again on colour markup. Under
                              `flex justify-between` every one of those became a flex item spread
                              across the panel, so "Gain 1 → 6% weapon Critical Chance for 10s…"
                              rendered as four columns of ragged text. The treatment was built for
                              a two-part `label … value` stat row and silently breaks on anything
                              with more parts, which is most arcanes. */}
                          {splitWarframeMarkupLines(line).map((segment, segmentIndex) => (
                            <p key={`${line}-${segmentIndex}`} className="leading-relaxed tabular-nums">
                              {renderStatHighlightLine(segment)}
                            </p>
                          ))}
                        </div>
                      ))}
                    </div>
                  </div>
                ) : null}
                <div className="flex flex-col gap-3">
                  {itemDetailSections.map((section) => (
                    <div key={section.title} className="flex flex-col gap-1.5">
                      <span className="font-mono text-xs text-ink-dim">{section.title}</span>
                      <div className="grid grid-cols-2 gap-x-4 gap-y-1.5">
                        {section.fields.map((field) => (
                          <div
                            key={`${section.title}-${field.label}-${field.value}`}
                            className="flex min-w-0 flex-col gap-0.5"
                          >
                            <span className="font-mono text-xs text-ink-dim">{field.label}</span>
                            <span className="truncate font-mono text-xs tabular-nums text-ink">
                              {field.value}
                            </span>
                          </div>
                        ))}
                      </div>
                    </div>
                  ))}
                </div>
              </AnalyticsPanel>
      </div>
      </>
    </PageContent>
    </>
  );
}



export function MarketPage() {
  const marketSubTab = useAppStore((s) => s.marketSubTab);

  // NOTE: this used to reset the sub-tab to 'analysis' on every mount. That is incompatible with
  // sidebar-driven navigation — picking "Market › Analytics" mounts this page, which would snap
  // straight back to Analysis. The sidebar owns the selection now.

  return (
    <>

      {/* Quick View lives INSIDE the Summary tab, beside Item details — not here. Rendering it
          at page level put it above both sub-views, but Charts is about price history over time
          and has nothing to say about who is selling right now.

          Analysis Preview is gone. It showed entry, exit, net margin, liquidity, risk, trend and
          trade posture — every one of which the Summary panels render in full, further down the
          same page. It was a preview of the page it sat on: that made sense on Home, where it
          linked here, and is pure duplication now that it lives here. */}
      {marketSubTab === 'analytics' ? <ChartsTab /> : <AnalysisTab />}
    </>
  );
}
