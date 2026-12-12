/**
 * Market › Overview's two actions, done in place (redesign 2026-12): Watch and Sell open a small
 * dialog on Market instead of sending you to Watchlist or Trades.
 *
 * - **Watch** adds the item at a target price, or edits the watch you have (Remove is there too).
 *   It goes through `addExplicitItemToWatchlist`, the same path every Watch in the app takes, so
 *   the linked buy order and tracking behave as they do elsewhere.
 * - **Sell** lists it on Warframe.Market, or edits the listing you already have, with the same
 *   order commands Trades uses. Trades' full listing form (item picker, variants, batch size,
 *   the analysis column) stays on Trades; this is the one-item, one-price case. Subtyped and
 *   bulk items take the item's defaults, as an untouched picker does on Trades.
 */
import { useEffect, useState } from 'react';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { useTranslation } from '../../i18n';
import { createWfmSellOrder, updateWfmSellOrder } from '../../lib/tauriClient';
import { tradeOverviewCache } from '../../lib/tradeCache';
import { formatTradesErrorMessage } from '../../lib/tradesErrorHandling';
import { useAppStore } from '../../stores/useAppStore';
import type { TradeSellOrder, WatchlistItem, WfmAutocompleteItem } from '../../types';

function parseWhole(value: string): number | null {
  const parsed = Number.parseInt(value, 10);
  return Number.isInteger(parsed) && parsed > 0 && String(parsed) === value.trim() ? parsed : null;
}

function Field({
  id,
  label,
  value,
  onChange,
  onEnter,
  autoFocus,
}: {
  id: string;
  label: string;
  value: string;
  onChange: (value: string) => void;
  onEnter: () => void;
  autoFocus?: boolean;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-1.5">
      <label htmlFor={id} className="text-xs text-ink-dim">
        {label}
      </label>
      <Input
        id={id}
        autoFocus={autoFocus}
        className="tabular-nums"
        type="number"
        min={1}
        step={1}
        value={value}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === 'Enter') onEnter();
        }}
      />
    </div>
  );
}

export function WatchDialog({
  open,
  onOpenChange,
  item,
  name,
  variantKey,
  variantLabel,
  watched,
  suggestedPrice,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  item: WfmAutocompleteItem;
  name: string;
  variantKey: string;
  variantLabel: string;
  watched: WatchlistItem | undefined;
  /** The verdict's Buy at: the target a new watch starts from. */
  suggestedPrice: number | null;
}) {
  const { t } = useTranslation();
  const addExplicitItemToWatchlist = useAppStore((s) => s.addExplicitItemToWatchlist);
  const removeWatchlistItem = useAppStore((s) => s.removeWatchlistItem);
  const [price, setPrice] = useState('');
  const [quantity, setQuantity] = useState('1');
  const [error, setError] = useState<string | null>(null);

  // Fill the form each time it opens, from the watch you have or the verdict's Buy at.
  useEffect(() => {
    if (!open) return;
    const start = watched?.targetPrice ?? suggestedPrice;
    setPrice(start != null ? String(Math.round(start)) : '');
    setQuantity(String(watched?.quantity ?? 1));
    setError(null);
  }, [open, watched, suggestedPrice]);

  const submit = () => {
    const target = parseWhole(price);
    const count = parseWhole(quantity);
    if (target === null) {
      setError(t('trades.priceWholeNumber'));
      return;
    }
    if (count === null) {
      setError(t('trades.quantityWholeNumber'));
      return;
    }
    addExplicitItemToWatchlist(item, variantKey, variantLabel, target, count);
    onOpenChange(false);
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-sm">
        <DialogHeader>
          <DialogTitle>{watched ? t('mkt.editWatch') : t('health.watch')}</DialogTitle>
          <DialogDescription>{name}</DialogDescription>
        </DialogHeader>
        <div className="grid grid-cols-2 gap-3">
          <Field id="market-watch-price" label={t('mkt.targetPrice')} value={price} onChange={setPrice} onEnter={submit} autoFocus />
          <Field id="market-watch-quantity" label={t('trades.modal.quantity')} value={quantity} onChange={setQuantity} onEnter={submit} />
        </div>
        {error ? <p className="text-xs text-accent-red">{error}</p> : null}
        <DialogFooter>
          {watched ? (
            <Button
              variant="ghost"
              size="sm"
              className="mr-auto text-accent-red hover:text-accent-red"
              onClick={() => {
                removeWatchlistItem(watched.id);
                onOpenChange(false);
              }}
            >
              {t('trades.row.remove')}
            </Button>
          ) : null}
          <Button variant="ghost" size="sm" onClick={() => onOpenChange(false)}>
            {t('common.cancel')}
          </Button>
          <Button size="sm" onClick={submit}>
            {watched ? t('common.save') : t('health.watch')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export function SellDialog({
  open,
  onOpenChange,
  item,
  name,
  rank,
  listing,
  suggestedPrice,
  ownedQuantity,
  onDone,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  item: WfmAutocompleteItem;
  name: string;
  rank: number | null;
  /** Your listing for this item and rank, when you have one: the dialog edits it. */
  listing: TradeSellOrder | null;
  /** The verdict's Sell at. */
  suggestedPrice: number | null;
  ownedQuantity: number | null;
  /** After a successful write, so the caller can re-read the overview cache. */
  onDone: () => void;
}) {
  const { t } = useTranslation();
  const sellerMode = useAppStore((s) => s.sellerMode);
  const pushToast = useAppStore((s) => s.pushToast);
  const [price, setPrice] = useState('');
  const [quantity, setQuantity] = useState('1');
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    const start = listing?.yourPrice ?? suggestedPrice;
    setPrice(start != null ? String(Math.round(start)) : '');
    setQuantity(String(listing?.quantity ?? (ownedQuantity && ownedQuantity > 0 ? ownedQuantity : 1)));
    setError(null);
    setSubmitting(false);
  }, [open, listing, suggestedPrice, ownedQuantity]);

  const submit = async () => {
    if (submitting) return;
    const listPrice = parseWhole(price);
    const count = parseWhole(quantity);
    if (!item.wfmId) {
      setError(t('trades.marketIdUnavailable'));
      return;
    }
    if (listPrice === null) {
      setError(t('trades.priceWholeNumber'));
      return;
    }
    if (count === null) {
      setError(t('trades.quantityWholeNumber'));
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      const overview = listing
        ? await updateWfmSellOrder(
            {
              orderId: listing.orderId,
              price: listPrice,
              quantity: count,
              rank: listing.rank,
              visible: listing.visible,
              wfmId: item.wfmId,
              perTrade: listing.bulkTradable ? listing.perTrade : null,
            },
            sellerMode,
          )
        : await createWfmSellOrder(
            { wfmId: item.wfmId, price: listPrice, quantity: count, rank, visible: true },
            sellerMode,
          );
      tradeOverviewCache.set(sellerMode, overview);
      pushToast(listing ? t('mkt.toastListingUpdated') : t('mkt.toastListed'), 'success');
      onDone();
      onOpenChange(false);
    } catch (failure) {
      setError(formatTradesErrorMessage('trade-action', failure));
      setSubmitting(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={(next) => !submitting && onOpenChange(next)}>
      <DialogContent className="max-w-sm">
        <DialogHeader>
          <DialogTitle>{listing ? t('mkt.editListing') : t('home.actSell')}</DialogTitle>
          <DialogDescription>{name}</DialogDescription>
        </DialogHeader>
        <div className="grid grid-cols-2 gap-3">
          <Field id="market-sell-price" label={t('trades.modal.price')} value={price} onChange={setPrice} onEnter={() => void submit()} autoFocus />
          <Field id="market-sell-quantity" label={t('trades.modal.quantity')} value={quantity} onChange={setQuantity} onEnter={() => void submit()} />
        </div>
        {error ? <p className="text-xs text-accent-red">{error}</p> : null}
        <DialogFooter>
          <Button variant="ghost" size="sm" disabled={submitting} onClick={() => onOpenChange(false)}>
            {t('common.cancel')}
          </Button>
          <Button size="sm" disabled={submitting} onClick={() => void submit()}>
            {listing ? t('common.save') : t('mkt.listAction')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
