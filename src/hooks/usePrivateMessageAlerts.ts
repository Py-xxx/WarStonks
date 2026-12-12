import { useEffect, useRef } from 'react';
import {
  isTauriRuntime,
  pollEeLogEvents,
  recordEeLogTrades,
  recordEeLogTradesToLog,
  sendPrivateMessageDiscordNotification,
} from '../lib/tauriClient';
import { fireAlertNotification, loadNotificationSettings } from '../lib/notifications';
import { tActive } from '../i18n';
import { useAppStore } from '../stores/useAppStore';

/**
 * How often to drain Warframe's `EE.log`. The log is written as events happen, so this
 * interval is the detection latency (was 1000 ms). A quiet poll is one `stat`; the file is
 * opened (shared read/write, no lock) only when it grew, and only the new bytes are read.
 * The DM decision window follows real quiet time in the backend, so polling faster cannot
 * misread a tab the user opened as an incoming DM.
 */
const POLL_INTERVAL_MS = 250;

/**
 * Notifies when someone opens a DM with the user in-game.
 *
 * Unlike the other alert hooks this one polls rather than subscribing: the backend has no
 * event to push, because it only learns about a message by reading the game's log. That
 * read is what `poll_ee_log_events` does, and the tailer's own offset state makes repeat
 * calls cheap and idempotent.
 *
 * Two limits are inherent to the source and should not be papered over in the UI copy:
 * the game logs that a conversation *tab opened*, never the message text, and a follow-up
 * message on an already-open tab produces no new event at all.
 */
export function usePrivateMessageAlerts(): void {
  // Survives re-renders so a slow poll can't overlap itself.
  const inFlight = useRef(false);

  useEffect(() => {
    if (!isTauriRuntime()) {
      return;
    }

    let cancelled = false;
    // Trades detected before the app started are history the user has already seen — the
    // backend uses this to decide what may notify, not what may be recorded.
    const sessionStartedAt = new Date().toISOString();

    const drain = async () => {
      if (inFlight.current) {
        return;
      }
      inFlight.current = true;
      try {
        const events = await pollEeLogEvents();
        if (cancelled || events.length === 0) {
          return;
        }
        // Read settings per batch rather than per mount, so toggling the setting takes
        // effect immediately instead of on the next reload.
        const trades = events.filter((event) => event.kind === 'trade');
        if (trades.length > 0) {
          // EE.log is the trade-log source. The shadow store is NOT just a debug aid: the
          // AlecaFrame inventory and platinum overlay (`inventory_overlay.rs`) replays it on top
          // of the snapshot until AlecaFrame syncs again. The trade log feeds the set planner.
          const username = useAppStore.getState().tradeAccount?.name ?? '';
          const logged = recordEeLogTradesToLog(username, trades, sessionStartedAt).catch(
            (error) => {
              // A detected trade that fails to persist is lost for good — EE.log is truncated on
              // the next game launch — so this is the one failure here worth shouting about.
              console.error('[trades] failed to record detected trade', error);
            },
          );
          const archived = recordEeLogTrades(trades).catch((error) => {
            // Without this row, inventory and platinum ignore the trade until AlecaFrame syncs.
            console.error('[trades] failed to record detected trade for the inventory', error);
          });
          // Once both are written, inventory, platinum and the planner can include the trade.
          void Promise.all([logged, archived]).then(() => {
            useAppStore.getState().noteTradeDetected();
          });
        }

        const settings = loadNotificationSettings();
        for (const event of events) {
          if (event.kind !== 'directMessage') {
            continue;
          }
          const body = tActive('notif.privateMessage.body', { user: event.user });

          // Desktop is gated locally; Discord is gated in the backend against the saved
          // webhook settings, so it is dispatched unconditionally and no-ops when off.
          fireAlertNotification(
            settings,
            'privateMessage',
            tActive('notif.event.privateMessage.label'),
            body,
          );
          void sendPrivateMessageDiscordNotification({
            user: event.user,
            labels: { body, footer: tActive('discord.privateMessage.footer') },
          }).catch(() => undefined);
        }
      } catch {
        // The game not running, or the log rotating mid-read, are ordinary states here.
        // Failing loudly every second would be noise, not signal.
      } finally {
        inFlight.current = false;
      }
    };

    void drain();
    const timer = window.setInterval(() => void drain(), POLL_INTERVAL_MS);

    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, []);
}
