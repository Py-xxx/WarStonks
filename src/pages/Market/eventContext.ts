/**
 * World events that touch the open item, for Market's heading badges (Overview and Charts).
 * Moved out of `index.tsx` (Charts redesign 2026-12) so both tabs draw the same heading.
 */
import type { TranslateFn } from '../../i18n';
import { useTranslation } from '../../i18n';
import { parseVaultTraderPayload } from '../../lib/worldState';
import { useAppStore } from '../../stores/useAppStore';
import type { ItemAnalysisResponse } from '../../types';

export function normalizeMatchValue(value: string | null | undefined): string | null {
  if (!value) {
    return null;
  }

  const normalized = value
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, ' ')
    .trim()
    .replace(/\s+/g, ' ');

  return normalized || null;
}

export function containsItemMatch(haystack: string | null | undefined, needles: string[]): boolean {
  const normalizedHaystack = normalizeMatchValue(haystack);
  if (!normalizedHaystack) {
    return false;
  }

  return needles.some((needle) => normalizedHaystack.includes(needle));
}

export interface EventContextEntry {
  label: string;
  impact: string;
}

export function buildEventContextEntries(
  t: TranslateFn,
  analysis: ItemAnalysisResponse | null,
  eventData: {
    alerts: ReturnType<typeof useAppStore.getState>['worldStateAlerts'];
    events: ReturnType<typeof useAppStore.getState>['worldStateEvents'];
    invasions: ReturnType<typeof useAppStore.getState>['worldStateInvasions'];
    syndicateMissions: ReturnType<typeof useAppStore.getState>['worldStateSyndicateMissions'];
    voidTrader: ReturnType<typeof useAppStore.getState>['worldStateVoidTrader'];
    flashSales: ReturnType<typeof useAppStore.getState>['worldStateFlashSales'];
    vaultTraderPayload: unknown;
  },
): EventContextEntry[] {
  if (!analysis) {
    return [];
  }

  const matchNeedles = [
    normalizeMatchValue(analysis.itemDetails.name),
    normalizeMatchValue(analysis.itemDetails.slug.replace(/_/g, ' ')),
  ].filter((value): value is string => Boolean(value));

  const entries: EventContextEntry[] = [];

  for (const alert of eventData.alerts) {
    const rewardItems = alert.mission?.reward?.items ?? [];
    if (rewardItems.some((item) => containsItemMatch(item, matchNeedles))) {
      entries.push({
        label: t('mkt.event.alertReward'),
        impact: t('mkev.alertImpact', { node: alert.mission?.node ?? t('mkt.unknownNode') }),
      });
    }
  }

  for (const event of eventData.events) {
    const rewardItems = event.rewards.flatMap((reward) => reward.items);
    if (rewardItems.some((item) => containsItemMatch(item, matchNeedles))) {
      entries.push({
        label: t('mkt.event.activeEvent'),
        impact: t('mkev.eventImpact', { event: event.description }),
      });
    }
  }

  for (const invasion of eventData.invasions) {
    const rewardItems = [
      ...(invasion.attacker.reward?.items ?? []),
      ...(invasion.defender.reward?.items ?? []),
    ];
    if (rewardItems.some((item) => containsItemMatch(item, matchNeedles))) {
      entries.push({
        label: t('mkt.event.invasionReward'),
        impact: t('mkev.invasionImpact', { node: invasion.node ?? t('mkt.unknownNode') }),
      });
    }
  }

  for (const mission of eventData.syndicateMissions) {
    const rewardItems = mission.jobs.flatMap((job) => job.rewardPool);
    if (rewardItems.some((item) => containsItemMatch(item, matchNeedles))) {
      entries.push({
        label: t('mkt.event.syndicateMission'),
        impact: t('mkev.syndicateImpact', { syndicate: mission.syndicate ?? t('mkt.syndicate') }),
      });
    }
  }

  if (
    eventData.voidTrader?.inventory.some((entry) =>
      containsItemMatch(entry.item, matchNeedles),
    )
  ) {
    entries.push({
      label: t('mkt.event.voidTrader'),
      impact: t('mkev.baroImpact'),
    });
  }

  if (
    eventData.flashSales.some((entry) =>
      containsItemMatch(entry.item, matchNeedles),
    )
  ) {
    entries.push({
      label: t('mkt.event.flashSale'),
      impact: t('mkev.flashImpact'),
    });
  }

  // Varzia doesn't sell the relics themselves as a searchable item — she sells the warframe/
  // weapon whose relics she's carrying that cycle (see `parseVaultTraderPayload`). This is
  // matched by SLUG, not fuzzy name matching like the other event sources above: her item's own
  // slug is the affected set bundle, but every one of that set's COMPONENT slugs is affected too
  // (e.g. selling "Titania Prime" puts titania_prime_set, titania_prime_blueprint,
  // titania_prime_neuroptics_blueprint, titania_prime_chassis_blueprint, and
  // titania_prime_systems_blueprint all in extra relic supply) — `affectedSlugs` already carries
  // that full expansion from the backend, which has the catalog's set_parts data to build it.
  const vaultTrader = parseVaultTraderPayload(eventData.vaultTraderPayload);
  if (
    vaultTrader?.active &&
    vaultTrader.tradeableItems.some((entry) => entry.affectedSlugs.includes(analysis.itemDetails.slug))
  ) {
    entries.push({
      label: t('mkt.event.vaultTrader'),
      impact: t('mkev.varziaImpact'),
    });
  }

  return entries;
}

/** The open item's event badges, from the worldstate already in the store. */
export function useItemEventContext(analysis: ItemAnalysisResponse | null): EventContextEntry[] {
  const { t } = useTranslation();
  const alerts = useAppStore((state) => state.worldStateAlerts);
  const events = useAppStore((state) => state.worldStateEvents);
  const invasions = useAppStore((state) => state.worldStateInvasions);
  const syndicateMissions = useAppStore((state) => state.worldStateSyndicateMissions);
  const voidTrader = useAppStore((state) => state.worldStateVoidTrader);
  const flashSales = useAppStore((state) => state.worldStateFlashSales);
  const vaultTraderPayload = useAppStore((state) => state.worldStateExtra['vault-trader'].payload);
  return buildEventContextEntries(t, analysis, {
    alerts,
    events,
    invasions,
    syndicateMissions,
    voidTrader,
    flashSales,
    vaultTraderPayload,
  });
}
