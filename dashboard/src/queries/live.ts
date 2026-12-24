import { HTTP_MAX_AGE_S, POLL_MS } from "@/lib/freshness";

/** Past periods still change when the board replays events it could not deliver. */
const SETTLED_STALE_MS = 300_000;

interface QueryLike<TData> {
  state: { data: TData | undefined };
}

/**
 * Query options that poll while `isLive` holds. TanStack Query suspends the
 * interval in a hidden tab, and refetches stale data when the tab is shown again.
 */
export function live<TData>(isLive: (data: TData | undefined) => boolean) {
  return {
    staleTime: (query: QueryLike<TData>) => (isLive(query.state.data) ? HTTP_MAX_AGE_S * 1000 : SETTLED_STALE_MS),
    refetchInterval: (query: QueryLike<TData>) => (isLive(query.state.data) ? POLL_MS : false),
  };
}
