import { useSuspenseQuery } from "@tanstack/react-query";
import { formatDayMonth, formatShortDate, isoWeekLabel } from "@/lib/time";
import { recordsQuery } from "@/queries/rush";
import { TimelineLink } from "@/components/timeline-link";

export const meta = {
  title: "Against the records",
  blurb: "Today and this week so far, as a share of the all-time best. Updates on its own.",
};

interface Goal {
  label: string;
  current: number;
  record: number;
  unit: string;
  date: string;
  week?: boolean;
  when: string;
}

export function Variant() {
  const { data } = useSuspenseQuery(recordsQuery());
  const { current, day, hour, week, run, streak } = data;
  const goals: Goal[] = [];
  if (week) {
    const when = `${isoWeekLabel(week.key).slice(5)}, from ${formatDayMonth(week.key)}`;
    goals.push({ label: "This week", current: current.week, record: week.n, unit: "brews", date: week.key, week: true, when });
  }
  if (day) {
    goals.push({ label: "Today", current: current.day, record: day.n, unit: "brews", date: day.key, when: formatShortDate(day.key) });
  }
  if (hour) {
    const date = hour.key.slice(0, 10);
    goals.push({
      label: "Today's busiest hour",
      current: current.hour,
      record: hour.n,
      unit: "brews",
      date,
      when: `${formatShortDate(date)}, ${hour.key.slice(11)}h`,
    });
  }
  if (run) {
    goals.push({
      label: "Most brews in a row today",
      current: current.run,
      record: run.brews,
      unit: "brews in a row",
      date: run.date,
      when: formatShortDate(run.date),
    });
  }
  if (streak.longest) {
    goals.push({
      label: "Days in a row with a brew",
      current: streak.current?.days ?? 0,
      record: streak.longest.days,
      unit: "days",
      date: streak.longest.first,
      when: `from ${formatShortDate(streak.longest.first)}`,
    });
  }
  if (goals.length === 0) return <p className="text-sm text-muted-foreground">No brews recorded yet.</p>;
  return (
    <ul className="space-y-4">
      {goals.map((g) => {
        const reached = g.current >= g.record;
        return (
          <li key={g.label}>
            <div className="flex items-baseline justify-between gap-3 text-sm">
              <span>{g.label}</span>
              <span className="tabular-nums whitespace-nowrap">
                <strong className="font-semibold">{g.current}</strong>
                <span className="text-muted-foreground">
                  {" "}
                  of {g.record} {g.unit}
                </span>
              </span>
            </div>
            <div
              role="meter"
              aria-label={g.label}
              aria-valuemin={0}
              aria-valuemax={g.record}
              aria-valuenow={g.current}
              className="mt-1.5 h-2 overflow-hidden rounded-full bg-[color-mix(in_srgb,var(--chart-1)_18%,transparent)]"
            >
              <div className="h-full rounded-full bg-[var(--chart-1)]" style={{ width: `${(g.current / g.record) * 100}%` }} />
            </div>
            <div className="mt-1 text-xs text-muted-foreground">
              {reached ? (
                "This is the record"
              ) : (
                <>
                  Record:{" "}
                  <TimelineLink date={g.date} week={g.week} className="underline underline-offset-2 hover:text-foreground">
                    {g.when}
                  </TimelineLink>
                </>
              )}
            </div>
          </li>
        );
      })}
    </ul>
  );
}
