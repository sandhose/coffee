// How long a new brew takes to appear: at most REVISION_TTL_MS + POLL_MS after
// it reaches the database, plus HTTP_MAX_AGE_S when another tab filled the browser cache.

/** Interval between refetches of live sections in a visible tab. */
export const POLL_MS = 15_000;

/** How long an isolate trusts its last look at the database revision. */
export const REVISION_TTL_MS = 10_000;

/** Must stay under POLL_MS, or polls are answered by the browser cache. */
export const HTTP_MAX_AGE_S = 10;

export const CACHE_CONTROL = `public, max-age=${HTTP_MAX_AGE_S}`;
