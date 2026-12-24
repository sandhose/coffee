import { useQuery } from "@tanstack/react-query";
import { formatClock } from "@/lib/time";
import { overviewQuery } from "@/queries/overview";

/** When the data was last checked, and whether the page is still following it. */
export function Freshness() {
  const { data, isError, isPaused } = useQuery(overviewQuery());
  if (!data) return null;
  const following = !isError && !isPaused;
  return (
    <span className="whitespace-nowrap">
      Updated <span className="tabular-nums">{formatClock(data.now)}</span> Paris time.{" "}
      <span className="ml-1" title={following ? "New brews appear on their own" : "The last update failed; retrying"}>
        <span
          aria-hidden
          className="mr-1.5 inline-block size-1.5 rounded-full align-middle"
          style={{ background: following ? "var(--status-good)" : "var(--chart-other)" }}
        />
        {following ? "Live" : "Not updating"}
      </span>
    </span>
  );
}
