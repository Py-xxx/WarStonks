import { useEffect, useMemo, useRef, useState } from 'react';

import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { SegmentedControl } from '@/components/ui/segmented';
import { Switch } from '@/components/ui/switch';
import { tActive, useTranslation } from '../../i18n';
import { intlLocaleCode } from '../../lib/language';
import {
  buildShareCardContent,
  shareFlipCandidates,
  type ShareAmountMode,
} from '../../lib/shareCard';
import {
  copyShareCard,
  drawShareCard,
  loadShareCardFonts,
  shareCardBlob,
} from '../../lib/shareCardCanvas';
import { useAppStore } from '../../stores/useAppStore';
import type { PortfolioPnlSummary } from '../../types';

/**
 * Portfolio's Share button and its dialog (D15, user 2026-12-16): a picture of the period's profit
 * to paste in Discord. Profit only, never holdings; plat by default, % only on request; any of
 * the best flips can be left off. Nothing leaves the PC unless the player pastes it.
 *
 * The preview is the canvas that gets copied, so what the player sees is what they paste.
 */
export function ShareCardButton({
  summary,
  username,
}: {
  summary: PortfolioPnlSummary | null;
  username: string | null;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const ready = summary !== null && summary.closedTrades > 0;

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <Button variant="outline" size="sm" disabled={!ready} onClick={() => setOpen(true)}>
        <i className="ti ti-share" aria-hidden="true" />
        {t('share.open')}
      </Button>
      {open && summary ? <ShareCardDialog summary={summary} username={username} /> : null}
    </Dialog>
  );
}

function ShareCardDialog({ summary, username }: { summary: PortfolioPnlSummary; username: string | null }) {
  const { t } = useTranslation();
  const language = useAppStore((s) => s.language);
  const pushToast = useAppStore((s) => s.pushToast);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [mode, setMode] = useState<ShareAmountMode>('plat');
  const [showName, setShowName] = useState(true);
  const [hiddenItems, setHiddenItems] = useState<ReadonlySet<string>>(() => new Set());
  const [fontsReady, setFontsReady] = useState(false);
  const [copying, setCopying] = useState(false);
  const [copyError, setCopyError] = useState(false);

  const candidates = useMemo(() => shareFlipCandidates(summary.itemBreakdown), [summary.itemBreakdown]);
  const content = useMemo(() => {
    const dateLabel = new Date().toLocaleDateString(intlLocaleCode(language), {
      day: 'numeric',
      month: 'short',
      year: 'numeric',
    });
    return buildShareCardContent(summary, { mode, showName, hiddenItems }, tActive, username, dateLabel);
    // `language` re-runs this when the app language changes (`tActive` reads it).
  }, [summary, mode, showName, hiddenItems, username, language]);

  useEffect(() => {
    let cancelled = false;
    void loadShareCardFonts().then(() => {
      if (!cancelled) setFontsReady(true);
    });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (fontsReady && canvasRef.current) drawShareCard(canvasRef.current, content);
  }, [content, fontsReady]);

  const toggleItem = (label: string, shown: boolean) => {
    setHiddenItems((current) => {
      const next = new Set(current);
      if (shown) next.delete(label);
      else next.add(label);
      return next;
    });
  };

  const copy = async () => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    setCopying(true);
    setCopyError(false);
    try {
      // The blob is handed over as a promise so the write starts inside the click.
      await copyShareCard(shareCardBlob(canvas));
      pushToast(t('share.copied'), 'success');
    } catch {
      setCopyError(true);
    } finally {
      setCopying(false);
    }
  };

  return (
    <DialogContent className="max-w-[920px]">
      <DialogHeader>
        <DialogTitle>{t('share.title')}</DialogTitle>
      </DialogHeader>

      {/* `overflow-x-hidden`: a Switch's hit area reaches 8px past its track, which would otherwise
          give this scroll area a sideways scrollbar. */}
      <div className="grid min-h-0 gap-5 overflow-x-hidden overflow-y-auto md:grid-cols-[minmax(0,1fr)_240px]">
        <canvas
          ref={canvasRef}
          role="img"
          aria-label={t('share.preview')}
          className={`h-auto w-full self-start rounded-lg ${fontsReady ? '' : 'invisible'}`}
        />

        <div className="flex flex-col gap-5">
          <div className="flex flex-col gap-2">
            <span className="text-xs text-ink-dim">{t('share.amounts')}</span>
            <SegmentedControl
              aria-label={t('share.amounts')}
              value={mode}
              onValueChange={setMode}
              options={[
                { value: 'plat', label: t('share.amountsPlat') },
                { value: 'percent', label: t('share.amountsPercent') },
              ]}
            />
          </div>

          <label className="flex items-center justify-between gap-3 text-sm text-ink">
            {t('share.showName')}
            <Switch checked={showName} onCheckedChange={setShowName} aria-label={t('share.showName')} />
          </label>

          <div className="flex flex-col gap-2">
            <span className="text-xs text-ink-dim">{t('share.bestFlips')}</span>
            {candidates.length === 0 ? (
              <span className="text-sm text-ink-dim">{t('share.noFlips')}</span>
            ) : (
              <div className="flex flex-col gap-2.5">
                {candidates.map((row) => (
                  <label key={row.label} className="flex items-center justify-between gap-3 text-sm text-ink">
                    <span className="min-w-0 truncate">{row.label}</span>
                    <Switch
                      size="sm"
                      checked={!hiddenItems.has(row.label)}
                      onCheckedChange={(shown) => toggleItem(row.label, shown)}
                      aria-label={row.label}
                    />
                  </label>
                ))}
              </div>
            )}
          </div>
        </div>
      </div>

      <DialogFooter>
        {copyError ? <span className="mr-auto text-xs text-accent-red">{t('share.copyFailed')}</span> : null}
        <DialogClose render={<Button variant="outline" />}>{t('common.close')}</DialogClose>
        <Button onClick={() => void copy()} disabled={copying || !fontsReady}>
          <i className="ti ti-copy" aria-hidden="true" />
          {t('share.copy')}
        </Button>
      </DialogFooter>
    </DialogContent>
  );
}
