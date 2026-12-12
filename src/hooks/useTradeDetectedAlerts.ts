import { useEffect } from 'react';
import { subscribeToTradeDetected, subscribeToWatchlistBought, isTauriRuntime } from '../lib/tauriClient';
import { fireAlertNotification, loadNotificationSettings } from '../lib/notifications';
import { tActive } from '../i18n';
import { useAppStore } from '../stores/useAppStore';

// Fires a desktop / sound notification when the backend detects a completed trade, and passes
// detected purchases to the watchlist. The backend
// already handles the Discord webhook and emits `wfm-trade-detected`; this is the local alert,
// gated on the tradeDetected event. Mounted once on the AppShell so it works on any page.
export function useTradeDetectedAlerts(): void {
  useEffect(() => {
    if (!isTauriRuntime()) {
      return;
    }
    let dispose: (() => void) | undefined;
    let cancelled = false;
    void subscribeToTradeDetected((trade) => {
      // Open Trades and the trade log refresh on every detected trade, whether or not the
      // alert itself is switched on.
      useAppStore.getState().noteTradeActivity();
      const settings = loadNotificationSettings();
      if (!settings.events.tradeDetected) {
        return;
      }
      const kind = trade.orderType.toLowerCase() === 'buy'
        ? tActive('trades.detected.buy')
        : tActive('trades.detected.sell');
      fireAlertNotification(
        settings,
        'tradeDetected',
        tActive('trades.detected.title', { kind }),
        tActive('trades.detected.body', {
          item: trade.itemName ?? tActive('trades.detected.items', { count: String(trade.itemCount) }),
          plat: String(trade.totalPlatinum),
        }),
      );
    }).then((unlisten) => {
      if (cancelled) {
        unlisten();
      } else {
        dispose = unlisten;
      }
    });
    return () => {
      cancelled = true;
      dispose?.();
    };
  }, []);

  // A purchase takes its units off the watchlist. Separate from the alert above: it arrives later
  // (after the buy order is settled), and it applies whether or not alerts are on.
  useEffect(() => {
    if (!isTauriRuntime()) {
      return;
    }
    let dispose: (() => void) | undefined;
    let cancelled = false;
    void subscribeToWatchlistBought((items) => {
      useAppStore.getState().applyDetectedWatchlistBuys(items);
    }).then((unlisten) => {
      if (cancelled) {
        unlisten();
      } else {
        dispose = unlisten;
      }
    });
    return () => {
      cancelled = true;
      dispose?.();
    };
  }, []);
}
