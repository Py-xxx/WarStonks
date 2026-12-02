import { tActive, USER_MSG_MARK } from '../i18n/active.ts';
import { formatShortLocalDateTime } from './dateTime.ts';

export type EventsErrorContext =
  | 'events-active-events'
  | 'events-alerts'
  | 'events-sortie'
  | 'events-arbitration'
  | 'events-archon-hunt'
  | 'events-fissures'
  | 'events-market-news'
  | 'events-invasions'
  | 'events-syndicate-missions'
  | 'events-void-trader';

function toRawErrorMessage(error: unknown): string {
  if (error instanceof Error) {
    return error.message;
  }

  return String(error ?? '').trim();
}

function getEventsSubject(context: EventsErrorContext): string {
  switch (context) {
    case 'events-active-events':
      return tActive('err.ev.sub.events');
    case 'events-alerts':
      return tActive('err.ev.sub.alerts');
    case 'events-sortie':
      return tActive('err.ev.sub.sortie');
    case 'events-arbitration':
      return tActive('err.ev.sub.arbitration');
    case 'events-archon-hunt':
      return tActive('err.ev.sub.archon');
    case 'events-fissures':
      return tActive('err.ev.sub.fissures');
    case 'events-market-news':
      return tActive('err.ev.sub.marketNews');
    case 'events-invasions':
      return tActive('err.ev.sub.invasions');
    case 'events-syndicate-missions':
      return tActive('err.ev.sub.syndicate');
    case 'events-void-trader':
      return tActive('err.ev.sub.voidTrader');
    default:
      return tActive('err.ev.sub.default');
  }
}

function buildInitialEventsMessage(context: EventsErrorContext): string {
  return tActive('err.ev.load', { subject: getEventsSubject(context) });
}

function buildDegradedEventsMessage(context: EventsErrorContext, lastAvailableAt: string | null): string {
  const formattedTimestamp = lastAvailableAt ? formatShortLocalDateTime(lastAvailableAt) : null;

  return formattedTimestamp
    ? tActive('err.ev.refreshAt', { subject: getEventsSubject(context), time: formattedTimestamp })
    : tActive('err.ev.refresh', { subject: getEventsSubject(context) });
}

/**
 * warframestat.us answering 5xx, or not answering at all. The backend carries the status through
 * (`WFStat fissures request failed with status 521`), which is the one fact that separates "their
 * server is down" from "we could not read what they sent" — and only the first is something to wait
 * out rather than report.
 */
export function isWorldStateOutage(raw: string): boolean {
  const lower = raw.toLowerCase();
  return (
    /request failed with status 5\d\d/.test(lower)
    || lower.includes('failed to request wfstat')
    || lower.includes('timed out')
  );
}

export function formatEventsErrorMessage(
  context: EventsErrorContext,
  error: unknown,
  options?: { lastAvailableAt?: string | null },
): string {
  const raw = toRawErrorMessage(error);

  if (raw.startsWith(USER_MSG_MARK)) {
    return raw.slice(USER_MSG_MARK.length);
  }
  const lastAvailableAt = options?.lastAvailableAt ?? null;

  if (!raw) {
    return lastAvailableAt
      ? buildDegradedEventsMessage(context, lastAvailableAt)
      : buildInitialEventsMessage(context);
  }

  if (raw.startsWith('Couldn’t ')) {
    return raw;
  }

  if (isWorldStateOutage(raw)) {
    const formatted = lastAvailableAt ? formatShortLocalDateTime(lastAvailableAt) : null;
    return formatted
      ? tActive('err.ev.downAt', { subject: getEventsSubject(context), time: formatted })
      : tActive('err.ev.down');
  }

  return lastAvailableAt
    ? buildDegradedEventsMessage(context, lastAvailableAt)
    : buildInitialEventsMessage(context);
}
