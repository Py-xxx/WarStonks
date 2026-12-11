import { useCallback, useEffect, useState } from 'react';
import { getPriceHistoryStatus, refreshPriceHistory } from '../../lib/tauriClient';
import { formatElapsedTime } from '../../lib/dateTime';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../../i18n';
import type { PriceHistoryStatus } from '../../types';

/**
 * Where the app's baseline prices come from, and how fresh they are.
 *
 * Lives on the Scanners page because that is the page about collecting market data, and both
 * its tabs — arbitrage and relic ROI — now fall back to this history for items no scan has
 * reached. It is also the only place relics.run is credited in the UI, which matters: the data
 * is theirs, republished, and attribution should not live only in a source comment.
 *
 * Ambient context, not a feature — the number worth reading at a glance is how many items are
 * priced. It was a full-width strip above the scanner; the design pass (2026-12) moved it into the
 * Popover on Scanners' freshness stamp, with its Refresh, because four stacked strips above the
 * results were a large part of why the page read as one flat surface.
 */
export function PriceHistoryFacts() {
  const { t } = useTranslation();
  const [status, setStatus] = useState<PriceHistoryStatus | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  const load = useCallback(async () => {
    try {
      setStatus(await getPriceHistoryStatus());
    } catch {
      // Not fatal, and not worth an error state: the bar simply does not render. The scanner
      // below it works regardless of whether history has been ingested.
      setStatus(null);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const handleRefresh = async () => {
    setRefreshing(true);
    try {
      await refreshPriceHistory();
      await load();
    } catch {
      // Same reasoning — a failed manual refresh leaves the previous numbers on screen.
    } finally {
      setRefreshing(false);
    }
  };

  if (!status) {
    return null;
  }

  // Nothing ingested yet is a real state on a fresh install: the background pass runs ~45s
  // after launch. Saying so beats showing "0 items", which reads as broken.
  const pending = status.itemCount === 0;

  return (
    <div className="flex flex-col gap-1.5">
      <span className="flex items-center gap-2">
        <span className="text-xs font-medium text-ink">
          {pending
            ? t('ph.pending')
            : t('ph.coverage', { items: status.itemCount.toLocaleString() })}
        </span>
        <Button
          variant="ghost"
          size="sm"
          className="ml-auto h-6 px-2 text-[11px]"
          onClick={() => void handleRefresh()}
          disabled={refreshing}
        >
          {refreshing ? t('common.refreshing') : t('common.refresh')}
        </Button>
      </span>

      {/* One freshness fact, not three. This read "33 days · to 2026-08-19 · checked 6h ago" —
          the span and the newest day are inputs to the number beside them, not descriptions of it,
          and the absolute date is the least useful form of "how old". "checked 6h ago" is the one
          that answers "can I trust this right now"; the rest moved to the hover title, so nothing
          is lost for anyone who wants it. Same reduction as Market's three timestamps. */}
      {!pending && status.lastIngestAt ? (
        <span
          className="font-mono text-[10px] tabular-nums text-ink-dim"
          title={[
            t('ph.days', { days: String(status.daysStored) }),
            status.newestDay ? t('ph.newest', { day: status.newestDay }) : null,
          ]
            .filter(Boolean)
            .join(' · ')}
        >
          {t('ph.checked', { time: formatElapsedTime(status.lastIngestAt) })}
        </span>
      ) : null}

      {/* The data is relics.run's, republished. Crediting it here rather than only in a code
          comment is the point of having this block at all. */}
      <span className="text-[10px] text-ink-faint" title={t('ph.sourceHelp')}>
        {t('ph.source')}
      </span>
    </div>
  );
}
