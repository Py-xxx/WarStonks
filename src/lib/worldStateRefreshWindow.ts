/**
 * How long the app is willing to go between worldstate polls.
 *
 * Its own module, not part of `worldState.ts`, for the same reason `worldStateExpiry.ts` is:
 * `worldState.ts` imports the `i18n` directory, which Node's native ESM resolver cannot load, so
 * nothing in it can be reached from `node --test`. This is the piece worth pinning, so it lives
 * where a test can import it.
 */

/** No expiry to go on — how often worldstate is worth re-reading anyway. */
export const NO_EXPIRY_WORLDSTATE_REFRESH_MS = 5 * 60_000;

/**
 * The longest we will ever wait between polls.
 *
 * Every `selectWorldState*RefreshAt` derives the next poll from *what is on screen now* — an
 * entity's own expiry, or the earliest expiry in an array. That answers "when does this thing
 * end", and on its own it is the wrong question: it says nothing about when the **next** thing
 * arrives. Unclamped it meant the archon hunt was re-fetched weekly, Baro when he left (~2 days),
 * a world event when the event ended, and fissures only once the earliest current one lapsed — so
 * a new fissure, a new alert or a completed invasion stayed invisible until then. That is the
 * "worldstate never updates" report.
 *
 * The expiry still wins when it is *sooner*, so a panel refreshes the moment its content lapses.
 * This is only the ceiling.
 */
export const MAX_WORLDSTATE_REFRESH_MS = NO_EXPIRY_WORLDSTATE_REFRESH_MS;

/** Never let a derived refresh time sit further out than the ceiling. */
export function clampRefreshAt(refreshAt: string, nowMs: number): string {
  const ceiling = nowMs + MAX_WORLDSTATE_REFRESH_MS;
  const parsed = Date.parse(refreshAt);
  if (!Number.isFinite(parsed) || parsed > ceiling) {
    return new Date(ceiling).toISOString();
  }
  return refreshAt;
}

/**
 * How long a source can keep failing before its cached data stops counting as usable.
 *
 * "Usable" used to mean "the cache is not empty". With a 13-day-old cache that is true forever, so
 * an outage that began after launch never raised the WFStat-unavailable alert — the user was left
 * with a per-panel error line and no signal that *everything* was stale. Poll cadence is at most
 * five minutes, so half an hour of failure is an outage, not a blip.
 */
export const WORLDSTATE_STALE_AFTER_MS = 30 * 60_000;

/** True once the last successful read is old enough that showing it is not the same as being current. */
export function isWorldStateDataStale(lastUpdatedAt: string | null, nowMs: number): boolean {
  if (!lastUpdatedAt) {
    return false;
  }
  const updatedMs = Date.parse(lastUpdatedAt);
  return Number.isFinite(updatedMs) && nowMs - updatedMs > WORLDSTATE_STALE_AFTER_MS;
}

/**
 * How long after something runs out to re-read it. warframestat.us lags the game by a few
 * seconds, so a read at the exact expiry answers with the same fissure or the same cycle.
 */
export const WORLDSTATE_EXPIRY_GRACE_MS = 5_000;

/** How soon to try again while a read still holds something that has just run out. */
export const WORLDSTATE_TURNOVER_RETRY_MS = 15_000;

/**
 * How long after an expiry a read still holding it counts as "not turned over yet". Past this the
 * source is not lagging but keeping expired entries, and re-reading every 15s would not help.
 */
export const WORLDSTATE_TURNOVER_WINDOW_MS = 2 * 60_000;

function parseTimes(expiries: ReadonlyArray<string | null | undefined>): number[] {
  return expiries
    .map((value) => (value ? Date.parse(value) : Number.NaN))
    .filter((value) => Number.isFinite(value));
}

/** True while any of `expiries` ran out recently: the data on hand predates its own turnover. */
export function hasPendingTurnover(
  expiries: ReadonlyArray<string | null | undefined>,
  nowMs: number,
): boolean {
  return parseTimes(expiries).some(
    (time) => time <= nowMs && nowMs - time < WORLDSTATE_TURNOVER_WINDOW_MS,
  );
}

/**
 * When to re-read a source whose content ends at `expiries`: a few seconds after the soonest one,
 * or shortly while a read still holds one that has just run out. `null` when nothing in it ends.
 *
 * `clamp` applies the five-minute ceiling. Leave it off for a source that is expensive to read and
 * has nothing to gain from it (the cycles come out of the whole `/pc` payload).
 */
export function turnoverRefreshAt(
  expiries: ReadonlyArray<string | null | undefined>,
  nowMs: number,
  clamp = true,
): string | null {
  if (hasPendingTurnover(expiries, nowMs)) {
    return new Date(nowMs + WORLDSTATE_TURNOVER_RETRY_MS).toISOString();
  }
  const upcoming = parseTimes(expiries).filter((time) => time > nowMs);
  if (upcoming.length === 0) {
    return null;
  }
  const refreshAt = new Date(Math.min(...upcoming) + WORLDSTATE_EXPIRY_GRACE_MS).toISOString();
  return clamp ? clampRefreshAt(refreshAt, nowMs) : refreshAt;
}
