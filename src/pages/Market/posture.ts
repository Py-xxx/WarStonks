/**
 * Tone helpers shared by `index.tsx` and `DashboardPanels`.
 *
 * This file used to hold the trade posture (`buildAnalysisHeroState`) too. The layout pass
 * (2026-12, `.claude/design/layout-pass-2026-12.md` §3) folded the posture's three vetoes into the
 * Rust action card, which is now the one verdict, and deleted the posture.
 */
import { confidenceTone } from '../../lib/healthLabels';
import type { MarketConfidenceSummary } from '../../types';

export type PanelTone = 'neutral' | 'blue' | 'green' | 'amber' | 'red';


export function clampNumber(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

export function toUnitInterval(value: number | null | undefined, fallback = 0): number {
  if (value === null || value === undefined || Number.isNaN(value)) {
    return fallback;
  }
  return clampNumber(value > 1 ? value / 100 : value, 0, 1);
}

export function ratioToUnitInterval(value: number | null | undefined): number {
  if (value === null || value === undefined || Number.isNaN(value) || value <= 0) {
    return 0;
  }
  return clampNumber(value / (value + 1), 0, 1);
}

export function getRiskTone(riskLevel: string | null | undefined): PanelTone {
  const normalized = riskLevel?.toLowerCase() ?? '';
  if (normalized.includes('high') || normalized.includes('critical')) {
    return 'red';
  }
  if (normalized.includes('medium') || normalized.includes('moderate') || normalized.includes('elevated')) {
    return 'amber';
  }
  if (normalized.includes('low')) {
    return 'green';
  }
  return 'neutral';
}

export function getTrendTone(direction: string | null | undefined): PanelTone {
  const normalized = direction?.toLowerCase() ?? '';
  // The backend's directions are "Rising" / "Falling" / "Flat" (`market_observatory.rs`); those
  // two fell through to blue before the layout pass.
  if (normalized.includes('up') || normalized.includes('ris') || normalized.includes('bull')) {
    return 'green';
  }
  if (normalized.includes('down') || normalized.includes('fall') || normalized.includes('bear')) {
    return 'red';
  }
  if (normalized.includes('flat') || normalized.includes('side')) {
    return 'amber';
  }
  return 'blue';
}

export function getConfidenceTone(confidence: MarketConfidenceSummary | null | undefined): PanelTone {
  return confidenceTone(confidence);
}
