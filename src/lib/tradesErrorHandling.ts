import { tActive, USER_MSG_MARK } from '../i18n/active.ts';
export type TradesErrorContext =
  | 'trade-overview-load'
  | 'trade-overview-refresh'
  | 'trade-action'
  | 'trade-autocomplete-load'
  | 'listing-analysis-load';

function toRawErrorMessage(error: unknown): string {
  if (error instanceof Error) {
    return error.message;
  }
  // Avoid "[object Object]" from String(error) on a non-Error throw.
  if (typeof error === 'string') {
    return error.trim();
  }
  return '';
}

function tradesErrorFallback(context: TradesErrorContext): string {
  switch (context) {
    case 'trade-overview-load':
      return tActive('err.trd.loadOrders');
    case 'trade-overview-refresh':
      return tActive('err.trd.refreshOrders');
    case 'trade-action':
      return tActive('err.trd.completeOrder');
    case 'trade-autocomplete-load':
      return tActive('err.trd.loadItems');
    case 'listing-analysis-load':
      return tActive('err.trd.analysisStillPost');
    default:
      return tActive('err.generic');
  }
}

/**
 * Maps a Trades-tab failure to a user-facing message. Backend order/sign-in errors are already
 * friendly (see `friendly_order_error` / `friendly_sign_in_error` in trades.rs) and pass through
 * unchanged; raw/technical errors and non-Error throws fall back to clear context copy (never
 * "[object Object]").
 */
export function formatTradesErrorMessage(context: TradesErrorContext, error: unknown): string {
  const raw = toRawErrorMessage(error);

  if (raw.startsWith(USER_MSG_MARK)) {
    return raw.slice(USER_MSG_MARK.length);
  }
  if (!raw) {
    return tradesErrorFallback(context);
  }
  // Pass through messages that are already user-facing.
  if (
    raw.startsWith('Couldn’t ')
    || raw.startsWith('Your Warframe.Market session')
    || raw.startsWith('Warframe.Market ')
    || raw.startsWith('Per-trade ')
    || raw.includes('rate-limit')
    || raw.includes('session expired')
  ) {
    return raw;
  }
  return tradesErrorFallback(context);
}

/**
 * Why a sign-in failed, read off the backend's message.
 *
 * The backend passes Warframe.Market's own response through (`request WFM sign-in failed with
 * status 400: {"error":{"password":["app.account.password_invalid"]}}`), which is a status line and
 * a translation key, not something to show a person. This is the one place that reads it.
 */
export type SignInFailure =
  | { kind: 'credentials' }
  | { kind: 'wait'; seconds: number }
  | { kind: 'rateLimited' }
  | { kind: 'paused' }
  | { kind: 'network' }
  | { kind: 'unknown' };

export function classifySignInError(error: unknown): SignInFailure {
  const raw = toRawErrorMessage(error);
  const lower = raw.toLowerCase();

  // Our own local cooldown: it names the seconds left, which the UI counts down.
  const wait = /wait about (\d+)\s*s/i.exec(raw);
  if (wait) {
    return { kind: 'wait', seconds: Math.max(1, Number.parseInt(wait[1], 10)) };
  }
  if (lower.includes('rate-limit') || lower.includes('1015') || lower.includes('status 429')) {
    return { kind: 'rateLimited' };
  }
  if (lower.includes('sign-in is paused') || lower.includes('retry is paused')) {
    return { kind: 'paused' };
  }
  if (
    lower.includes('password_invalid')
    || lower.includes('email_invalid')
    || /sign-in failed with status (400|401)\b/.test(lower)
  ) {
    return { kind: 'credentials' };
  }
  if (lower.includes('failed to request wfm sign-in') || lower.includes('timed out')) {
    return { kind: 'network' };
  }
  return { kind: 'unknown' };
}

export interface SignInErrorDescription {
  message: string;
  /** Seconds until another attempt is allowed, when the failure is a local cooldown. */
  retryAfterSeconds: number | null;
}

/** The message to show for a failed sign-in, and how long the caller should hold off retrying. */
export function describeSignInError(error: unknown): SignInErrorDescription {
  const failure = classifySignInError(error);
  switch (failure.kind) {
    case 'credentials':
      return { message: tActive('err.trd.signInCredentials'), retryAfterSeconds: null };
    case 'wait':
      return {
        message: tActive('err.trd.signInWait', { n: failure.seconds }),
        retryAfterSeconds: failure.seconds,
      };
    case 'rateLimited':
      return { message: tActive('err.trd.signInRateLimited'), retryAfterSeconds: null };
    case 'paused':
      return { message: tActive('err.trd.signInPaused'), retryAfterSeconds: null };
    case 'network':
      return { message: tActive('err.trd.signInNetwork'), retryAfterSeconds: null };
    default:
      return { message: tActive('err.trd.signIn'), retryAfterSeconds: null };
  }
}
