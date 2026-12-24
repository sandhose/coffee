import { useQuery } from "@tanstack/react-query";
import { STATUS_LABEL, type MachineStatus } from "@/lib/products";
import { formatClock, formatDate, formatDayMonth, formatRelative, formatShortDate, localParts, startOfMonth, startOfWeek } from "@/lib/time";
import type { Overview } from "@/lib/types/overview";
import { useNow } from "@/lib/use-now";
import { overviewQuery } from "@/queries/overview";
import { QueryFallback, Section, fmt } from "./common";

function Tile({ label, value, detail }: { label: string; value: React.ReactNode; detail?: React.ReactNode }) {
  return (
    <div className="rounded-xl border bg-card p-4">
      <div className="text-sm text-muted-foreground">{label}</div>
      <div className="mt-1 text-2xl font-semibold leading-tight sm:text-3xl">{value}</div>
      {detail && <div className="mt-1 text-xs text-muted-foreground">{detail}</div>}
    </div>
  );
}

export const STATUS_COLOR: Record<MachineStatus, string> = {
  connected: "var(--status-good)",
  away: "var(--chart-other)",
  machine_alert: "var(--status-critical)",
  care: "var(--seq-6)",
  descaling: "var(--seq-6)",
  cleaning: "var(--seq-6)",
  booting: "var(--baseline)",
};

/** "today 14:05", "yesterday 09:12" or "Thu 3 Dec 2026, 09:12" relative to `now`. */
export function formatWhen(ts: number, now: number): string {
  const d = localParts(ts).date;
  const today = localParts(now).date;
  const yesterday = localParts(now - 86_400).date;
  const clock = formatClock(ts);
  if (d === today) return `today ${clock}`;
  if (d === yesterday) return `yesterday ${clock}`;
  return `${formatDate(d)}, ${clock}`;
}

/** When the data was last checked, and whether the page is still following it. */
export function Freshness() {
  const { data, isError, isPaused } = useQuery(overviewQuery());
  if (!data) return null;
  const following = !isError && !isPaused;
  return (
    <span className="whitespace-nowrap">
      Updated {formatClock(data.now)} Paris time.{" "}
      <span
        className="ml-1 inline-flex items-center gap-1.5"
        title={following ? "New brews appear on their own" : "The last update failed; retrying"}
      >
        <span
          aria-hidden
          className="size-1.5 rounded-full"
          style={{ background: following ? "var(--status-good)" : "var(--chart-other)" }}
        />
        {following ? "Live" : "Not updating"}
      </span>
    </span>
  );
}

export function Tiles() {
  const query = useQuery(overviewQuery());
  return query.data ? <TileGrid overview={query.data} /> : <QueryFallback query={query} />;
}

function TileGrid({ overview }: { overview: Overview }) {
  const now = useNow(overview.now);
  const { tiles, lastBrew, machine } = overview;
  return (
    <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-6">
      <Tile label="Today" value={fmt.format(tiles.today)} detail="brews" />
      <Tile label="This week" value={fmt.format(tiles.week)} detail={`since ${formatShortDate(startOfWeek(overview.today))}`} />
      <Tile label="This month" value={fmt.format(tiles.month)} detail={`since ${formatDayMonth(startOfMonth(overview.today))}`} />
      <Tile label="All time" value={fmt.format(tiles.all)} detail={overview.firstDate ? `since ${formatDate(overview.firstDate)}` : undefined} />
      <Tile
        label="Last brew"
        value={lastBrew ? <span className="text-xl lg:text-lg xl:text-xl">{lastBrew.name}</span> : "None"}
        detail={lastBrew ? `${formatRelative(lastBrew.ts, now)} · ${formatWhen(lastBrew.ts, now)}` : undefined}
      />
      <Tile
        label="Machine"
        value={
          machine ? (
            <span className="flex items-center gap-2 text-xl lg:text-lg xl:text-xl">
              <span aria-hidden className="size-2.5 shrink-0 self-center rounded-full" style={{ background: STATUS_COLOR[machine.status] }} />
              {STATUS_LABEL[machine.status]}
            </span>
          ) : (
            <span className="text-xl text-muted-foreground">Unknown</span>
          )
        }
        detail={
          machine ? (
            <>
              since {formatWhen(machine.since, now)}
              {machine.alerts.length > 0 && <span className="block">Alerts: {machine.alerts.join(", ")}</span>}
            </>
          ) : (
            "no status reported yet"
          )
        }
      />
    </div>
  );
}

export function Maintenance() {
  const query = useQuery(overviewQuery());
  return (
    <Section title="Maintenance">
      {query.data ? <MaintenanceCards overview={query.data} /> : <QueryFallback query={query} />}
    </Section>
  );
}

function MaintenanceCards({ overview }: { overview: Overview }) {
  const now = useNow(overview.now);
  return (
    <div className="grid gap-3 sm:grid-cols-3">
      {overview.maintenance.map((m) => (
        <div key={m.code} className="rounded-xl border bg-card p-4">
          <div className="text-sm text-muted-foreground">{m.label}</div>
          {m.last === null ? (
            <div className="mt-1 text-sm">No record</div>
          ) : (
            <>
              <div className="mt-1 text-lg font-semibold">{formatRelative(m.last, now)}</div>
              <div className="text-xs text-muted-foreground">
                {formatWhen(m.last, now)} · {fmt.format(m.brewsSince ?? 0)} brews since · {m.count} recorded
              </div>
            </>
          )}
        </div>
      ))}
    </div>
  );
}

export function Footnotes() {
  const { data: overview } = useQuery(overviewQuery());
  if (!overview) return null;
  const loaners = overview.machines.filter((m) => m.loaner && m.first !== null);
  return (
    <ul className="space-y-1">
      <li>Times are shown in Paris time (Europe/Paris); weeks start on Monday.</li>
      {loaners.map((m, i) => (
        <li key={i}>
          {fmt.format(m.brews)} brews from {formatDate(localParts(m.first!).date)} to {formatDate(localParts(m.last!).date)} were
          made on a loaner machine while the regular one was being repaired; they are counted with the rest.
        </li>
      ))}
      <li>
        Brew times are to the minute and durations are unknown before 7 December 2026; later brews are timed to the second.
        A time marked "~" is approximate: the monitor caught up on brews it did not see live, so it only knows an interval.
      </li>
      {overview.undated > 0 && (
        <li>
          {fmt.format(overview.undated)} {overview.undated === 1 ? "brew has" : "brews have"} no usable time and{" "}
          {overview.undated === 1 ? "is" : "are"} counted only in the all-time total.
        </li>
      )}
    </ul>
  );
}
