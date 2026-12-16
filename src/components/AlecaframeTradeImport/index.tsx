/**
 * "Import from AlecaFrame" on the Portfolio trade log.
 *
 * AlecaFrame keeps trade history on its server, read with the player's public link, so this is
 * a button plus a dialog holding that one field. The link the last successful import used comes
 * back from settings (`tradeImportLink`), so a re-import is Import → Import.
 *
 * Only shown while AlecaFrame is turned on in Settings. De-duplication happens in the backend
 * (`trades::append_trade_entries_counted`); this only reports what it did.
 */
import { useState } from 'react';

import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { useTranslation } from '../../i18n';
import type { TranslateFn } from '../../i18n/translate';
import { importAlecaframeTradeLog } from '../../lib/tauriClient';
import { useAppStore } from '../../stores/useAppStore';
import type { DetectedTradeOutcome } from '../../types';

/** One line for either import: what was added, what was already there, what needs a look. */
export function formatTradeImportSummary(
  outcome: DetectedTradeOutcome,
  t: TranslateFn,
): string {
  const summary = t('pf.importSummary', {
    added: String(outcome.added),
    skipped: String(outcome.alreadyInLog ?? 0),
  });
  const needsALook = outcome.needsALook ?? 0;
  return needsALook > 0
    ? `${summary}. ${t('pf.importNeedsALook', { count: String(needsALook) })}`
    : summary;
}

function errorText(error: unknown): string {
  if (error instanceof Error && error.message.trim()) {
    return error.message;
  }
  return typeof error === 'string' && error.trim() ? error.trim() : String(error);
}

interface AlecaframeTradeImportProps {
  username: string | null;
  /** The page is loading or running the other import. */
  disabled: boolean;
  /** Called after a successful import, to reload the log and show the summary. */
  onImported: (outcome: DetectedTradeOutcome) => Promise<void> | void;
}

export function AlecaframeTradeImport({ username, disabled, onImported }: AlecaframeTradeImportProps) {
  const { t } = useTranslation();
  const enabled = useAppStore((state) => state.appSettings.alecaframe.enabled);
  const savedLink = useAppStore((state) => state.appSettings.alecaframe.tradeImportLink ?? '');
  const loadAppSettings = useAppStore((state) => state.loadAppSettings);

  const [open, setOpen] = useState(false);
  const [link, setLink] = useState('');
  const [importing, setImporting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (!enabled) {
    return null;
  }

  const openDialog = () => {
    setLink(savedLink);
    setError(null);
    setOpen(true);
  };

  const canImport = Boolean(username) && link.trim().length > 0 && !importing;

  const runImport = async () => {
    if (!username || !canImport) {
      return;
    }
    setImporting(true);
    setError(null);
    try {
      const outcome = await importAlecaframeTradeLog(username, link.trim());
      setOpen(false);
      // The backend saved the link; pick it up for next time.
      void loadAppSettings();
      await onImported(outcome);
    } catch (importError) {
      setError(errorText(importError));
    } finally {
      setImporting(false);
    }
  };

  return (
    <>
      <Button
        variant="outline"
        size="sm"
        onClick={openDialog}
        disabled={disabled || importing || !username}
        title={t('pf.importFromAlecaHint')}
      >
        {importing ? t('pf.importing') : t('pf.importFromAleca')}
      </Button>

      {/* Outside clicks may close it, except mid-import: closing would hide the result. */}
      <Dialog open={open} onOpenChange={(next) => !next && !importing && setOpen(false)}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>{t('pf.importFromAleca')}</DialogTitle>
          </DialogHeader>

          <div className="flex min-w-0 flex-col gap-1.5">
            <label className="font-mono text-xs text-ink-dim" htmlFor="alecaframe-import-link">
              {t('pf.alecaLink')}
            </label>
            <Input
              id="alecaframe-import-link"
              type="url"
              autoFocus
              spellCheck={false}
              placeholder="https://stats.alecaframe.com/…"
              value={link}
              onChange={(event) => setLink(event.target.value)}
              disabled={importing}
              onKeyDown={(event) => {
                if (event.key === 'Enter') void runImport();
              }}
            />
            <span className="text-2xs text-ink-dim">{t('pf.alecaLinkHelp')}</span>
          </div>

          {error ? (
            <p role="alert" className="text-xs leading-relaxed text-accent-red">
              {error}
            </p>
          ) : null}

          <DialogFooter>
            <Button variant="ghost" size="sm" onClick={() => setOpen(false)} disabled={importing}>
              {t('common.cancel')}
            </Button>
            <Button size="sm" onClick={() => void runImport()} disabled={!canImport}>
              {importing ? t('pf.importing') : t('pf.import')}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
