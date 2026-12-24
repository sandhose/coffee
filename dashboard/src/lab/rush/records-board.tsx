import { useSuspenseQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { fmt } from "@/components/common";
import { formatDate, formatDayMonth, formatShortDate, isoWeekLabel } from "@/lib/time";
import { recordsQuery } from "@/server/lab/rush";
import { TimelineLink, clockRange } from "./parts";

export const meta = {
  title: "Records",
  blurb: "All-time bests and totals. A tile with a date opens it on the dashboard.",
};

const GRAMS_PER_SHOT = [7, 10] as const;

/** "Thu 17 Dec, 09:00–10:00" for a "YYYY-MM-DD HH" key. */
export function hourText(key: string): string {
  const h = Number(key.slice(11));
  const clock = (x: number) => `${String(x).padStart(2, "0")}:00`;
  return `${formatShortDate(key.slice(0, 10))}, ${clock(h)}–${clock(h + 1)}`;
}

function Tile({
  label,
  value,
  unit,
  date,
  week,
  children,
}: {
  label: string;
  value: ReactNode;
  unit: string;
  date?: string;
  week?: boolean;
  children: ReactNode;
}) {
  const body = (
    <>
      <span className="block text-xs text-muted-foreground">{label}</span>
      <span className="mt-0.5 block whitespace-nowrap">
        <span className="text-2xl font-semibold">{value}</span> <span className="text-xs text-muted-foreground">{unit}</span>
      </span>
      <span className="mt-0.5 block text-xs text-muted-foreground">{children}</span>
    </>
  );
  const cls = "block min-w-0 bg-card p-3";
  return date ? (
    <TimelineLink date={date} week={week} className={`${cls} transition-colors hover:bg-secondary focus-visible:bg-secondary`}>
      {body}
    </TimelineLink>
  ) : (
    <div className={cls}>{body}</div>
  );
}

export function Variant() {
  const { data } = useSuspenseQuery(recordsQuery());
  const { day, hour, week, run, streak, totals } = data;
  if (!day || !hour || !week) return <p className="text-sm text-muted-foreground">No brews recorded yet.</p>;
  const [lowKg, highKg] = GRAMS_PER_SHOT.map((g) => Math.round((totals.shots * g) / 1000));
  return (
    <div className="@container">
      <div className="grid grid-cols-2 gap-px overflow-hidden rounded-lg border bg-border @xl:grid-cols-4">
        <Tile label="Busiest day" value={fmt.format(day.n)} unit="brews" date={day.key}>
          <strong className="font-medium text-foreground">{formatShortDate(day.key)}</strong>
          {day.runnerUp && <span className="block">next: {day.runnerUp.n} on {formatDayMonth(day.runnerUp.key)}</span>}
        </Tile>
        <Tile label="Busiest hour" value={fmt.format(hour.n)} unit="brews" date={hour.key.slice(0, 10)}>
          <strong className="font-medium text-foreground">{hourText(hour.key)}</strong>
          {hour.runnerUp && <span className="block">next: {hour.runnerUp.n} on {formatDayMonth(hour.runnerUp.key.slice(0, 10))}</span>}
        </Tile>
        <Tile label="Busiest week" value={fmt.format(week.n)} unit="brews" date={week.key} week>
          <strong className="font-medium text-foreground">
            {isoWeekLabel(week.key).slice(5)}, from {formatDayMonth(week.key)}
          </strong>
          {week.runnerUp && <span className="block">next: {week.runnerUp.n} in {isoWeekLabel(week.runnerUp.key).slice(5)}</span>}
        </Tile>
        {run ? (
          <Tile label="Longest rush" value={fmt.format(run.brews)} unit="brews in a row" date={run.date}>
            <strong className="font-medium text-foreground">
              {formatShortDate(run.date)}, {clockRange(run)}
            </strong>
            <span className="block">at most 2 min apart</span>
          </Tile>
        ) : (
          <Tile label="Longest rush" value="None" unit="">
            no 5 brews within 2 min of each other yet
          </Tile>
        )}
        <Tile label="Days in a row" value={fmt.format(streak.current?.days ?? 0)} unit="days">
          {streak.current ? `with a brew, since ${formatDayMonth(streak.current.first)}` : "no brew yesterday or today"}
          <span className="block">
            {streak.longest && streak.longest.days > (streak.current?.days ?? 0)
              ? `longest: ${streak.longest.days} from ${formatDayMonth(streak.longest.first)}`
              : "the longest so far"}
          </span>
        </Tile>
        <Tile label="Cups" value={fmt.format(totals.cups)} unit="cups">
          from {fmt.format(totals.total)} brews; a double fills two
        </Tile>
        <Tile label="Poured" value={fmt.format(Math.round(totals.volumeMl / 1000))} unit="litres">
          recorded on {fmt.format(totals.volumeKnown)} of {fmt.format(totals.total)} brews
        </Tile>
        <Tile label="Beans, estimated" value={`${lowKg}–${highKg}`} unit="kg">
          if a shot takes {GRAMS_PER_SHOT[0]}–{GRAMS_PER_SHOT[1]} g; {fmt.format(totals.shots)} shots
        </Tile>
      </div>
      <p className="mt-2 text-xs text-muted-foreground">
        Since {formatDate("2026-08-10")}, {streak.zeroDays} {streak.zeroDays === 1 ? "day has" : "days have"} gone by without a brew.
      </p>
    </div>
  );
}
