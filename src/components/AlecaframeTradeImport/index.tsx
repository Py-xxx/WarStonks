/**
 * The Portfolio trade log's two imports: a button each, opening the same small dialog.
 *
 * AlecaFrame keeps trade history on its server, read with the player's public link, so its dialog
 * also holds that field. The link the last successful import used comes back from settings
 * (`tradeImportLink`), so a re-import is Import → Import. Only shown while AlecaFrame is turned
 * on in Settings.
 *
 * De-duplication and "Mark open buys as kept" happen in the backend
 * (`trades::apply_detected_trade_entries`); this only reports what it did.
 */
import { useState, type ReactNode } from 'react';

import { SettingRow } from '../Settings/parts';

import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { useTranslation } from '../../i18n';
import type { TranslateFn } from '../../i18n/translate';
import { importAlecaframeTradeLog, importWfmTradeLog } from '../../lib/tauriClient';
import { useAppStore } from '../../stores/useAppStore';
import type { DetectedTradeOutcome } from '../../types';

/** One line for either import: added, already there, marked as kept, needs a look. */
export function formatTradeImportSummary(
  outcome: DetectedTradeOutcome,
  t: TranslateFn,
): string {
  const parts = [
    t('pf.importSummary', {
      added: String(outcome.added),
      skipped: String(outcome.alreadyInLog ?? 0),
    }),
  ];
  if (outcome.markedKept != null) {
    parts.push(t('pf.importMarkedKept', { count: String(outcome.markedKept) }));
  }
  if ((outcome.needsALook ?? 0) > 0) {
    parts.push(t('pf.importNeedsALook', { count: String(outcome.needsALook) }));
  }
  return parts.join('. ');
}

function errorText(error: unknown): string {
  if (error instanceof Error && error.message.trim()) {
    return error.message;
  }
  return typeof error === 'string' && error.trim() ? error.trim() : String(error);
}

interface TradeImportProps {
  username: string | null;
  /** The page is loading. */
  disabled: boolean;
  /** Called after a successful import, to reload the log and show the summary. */
  onImported: (outcome: DetectedTradeOutcome) => Promise<void> | void;
}

/** The button and dialog both imports share. */
function TradeImport({
  id,
  label,
  hint,
  username,
  disabled,
  ready = true,
  onOpen,
  runImport,
  onImported,
  children,
}: TradeImportProps & {
  id: string;
  label: string;
  hint: string;
  /** The import's own fields are filled in. */
  ready?: boolean;
  onOpen?: () => void;
  runImport: (username: string, markOpenKept: boolean) => Promise<DetectedTradeOutcome>;
  /** The import's own fields, above the switch. */
  children?: (form: { importing: boolean; submit: () => void }) => ReactNode;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [markOpenKept, setMarkOpenKept] = useState(false);
  const [importing, setImporting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const openDialog = () => {
    onOpen?.();
    setMarkOpenKept(false);
    setError(null);
    setOpen(true);
  };

  const canImport = Boolean(username) && ready && !importing;

  const submit = async () => {
    if (!username || !canImport) {
      return;
    }
    setImporting(true);
    setError(null);
    try {
      const outcome = await runImport(username, markOpenKept);
      setOpen(false);
      await onImported(outcome);
    } catch (importError) {
      setError(errorText(importError));
    } finally {
      setImporting(false);
    }
  };

  const switchId = `${id}-mark-kept`;

  return (
    <>
      <Button
        variant="outline"
        size="sm"
        onClick={openDialog}
        disabled={disabled || importing || !username}
        title={hint}
      >
        {importing ? t('pf.importing') : label}
      </Button>

      {/* Outside clicks may close it, except mid-import: closing would hide the result. */}
      <Dialog open={open} onOpenChange={(next) => !next && !importing && setOpen(false)}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>{label}</DialogTitle>
          </DialogHeader>

          {children?.({ importing, submit: () => void submit() })}

          <SettingRow
            label={t('pf.importMarkKept')}
            help={t('pf.importMarkKeptHelp')}
            htmlFor={switchId}
            control={
              <Switch
                id={switchId}
                tone="positive"
                checked={markOpenKept}
                disabled={importing}
                aria-label={t('pf.importMarkKept')}
                onCheckedChange={setMarkOpenKept}
              />
            }
          />

          {error ? (
            <p role="alert" className="text-xs leading-relaxed text-accent-red">
              {error}
            </p>
          ) : null}

          <DialogFooter>
            <Button variant="ghost" size="sm" onClick={() => setOpen(false)} disabled={importing}>
              {t('common.cancel')}
            </Button>
            <Button size="sm" onClick={() => void submit()} disabled={!canImport}>
              {importing ? t('pf.importing') : t('pf.import')}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}

/** Manual backfill for trades made while WarStonks was closed: the game clears its log on every
 *  launch, so live detection can never recover those. */
export function WfmTradeImport(props: TradeImportProps) {
  const { t } = useTranslation();
  return (
    <TradeImport
      {...props}
      id="wfm-import"
      label={t('pf.importFromWfm')}
      hint={t('pf.importFromWfmHint')}
      runImport={importWfmTradeLog}
    />
  );
}

export function AlecaframeTradeImport(props: TradeImportProps) {
  const { t } = useTranslation();
  const enabled = useAppStore((state) => state.appSettings.alecaframe.enabled);
  const savedLink = useAppStore((state) => state.appSettings.alecaframe.tradeImportLink ?? '');
  const loadAppSettings = useAppStore((state) => state.loadAppSettings);
  const [link, setLink] = useState('');

  if (!enabled) {
    return null;
  }

  return (
    <TradeImport
      {...props}
      id="alecaframe-import"
      label={t('pf.importFromAleca')}
      hint={t('pf.importFromAlecaHint')}
      ready={link.trim().length > 0}
      onOpen={() => setLink(savedLink)}
      runImport={async (username, markOpenKept) => {
        const outcome = await importAlecaframeTradeLog(username, link.trim(), markOpenKept);
        // The backend saved the link; pick it up for next time.
        void loadAppSettings();
        return outcome;
      }}
    >
      {({ importing, submit }) => (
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
              if (event.key === 'Enter') submit();
            }}
          />
          <span className="text-2xs text-ink-dim">{t('pf.alecaLinkHelp')}</span>
        </div>
      )}
    </TradeImport>
  );
}
