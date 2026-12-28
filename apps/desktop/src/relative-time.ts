import { t, type Locale } from './i18n';

const MINUTE_SECS = 60;
const HOUR_SECS = 60 * MINUTE_SECS;
const DAY_SECS = 24 * HOUR_SECS;

/**
 * Coarse "how long ago" for a remembered host; exact enough for a list.
 *
 * Worded as "last seen", not "ended": a row is written at connect time, not
 * only at disconnect (docs/bugs/03-connection-list.md, task 4), so a value
 * from a session still in progress must not claim the session ended.
 */
export function relativeTime(lastSeenAtUnix: number, locale: Locale): string {
  const elapsed = Math.max(0, Date.now() / 1000 - lastSeenAtUnix);
  if (elapsed < MINUTE_SECS) {
    return t(locale, 'status.lastSeenJustNow');
  }
  if (elapsed < HOUR_SECS) {
    return t(locale, 'status.lastSeenMinutesAgo', String(Math.floor(elapsed / MINUTE_SECS)));
  }
  if (elapsed < DAY_SECS) {
    return t(locale, 'status.lastSeenHoursAgo', String(Math.floor(elapsed / HOUR_SECS)));
  }
  return t(locale, 'status.lastSeenDaysAgo', String(Math.floor(elapsed / DAY_SECS)));
}
