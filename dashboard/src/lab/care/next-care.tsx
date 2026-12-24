import { useSuspenseQuery } from "@tanstack/react-query";
import { fmt, useTip } from "@/components/common";
import { kindsLabel, type CareSession } from "@/lib/care";
import { median } from "@/lib/stats";
import { daysBetween, formatClock, formatDate, formatShortDate, localParts, weekdayOf } from "@/lib/time";
import { careQuery } from "@/queries/care";
import { SessionTip, days } from "@/components/maintenance/shared";

export const meta = {
  title: "Next care",
  blurb: "Where the running interval stands against the earlier ones, and whether care is due.",
};

const WEEKDAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/** Stacks dots that would overlap into rows. */
function stack(values: number[], width: number): number[] {
  const rows: number[] = [];
  const placed: { v: number; row: number }[] = [];
  for (const v of values) {
    let row = 0;
    while (placed.some((p) => p.row === row && Math.abs(p.v - v) < width)) row++;
    placed.push({ v, row });
    rows.push(row);
  }
  return rows;
}

function Gauge({
  title,
  value,
  past,
}: {
  title: string;
  value: number;
  past: { session: CareSession; v: number }[];
}) {
  const tip = useTip();
  const med = median(past.map((p) => p.v))!;
  const max = Math.max(value, ...past.map((p) => p.v)) * 1.05;
  const x = (v: number) => `${(v / max) * 100}%`;
  const rows = stack(past.map((p) => p.v), max * 0.028);
  const height = (Math.max(...rows) + 1) * 8;
  return (
    <div ref={tip.ref} className="relative flex min-w-0 flex-col">
      <div className="flex flex-wrap items-baseline justify-between gap-x-2">
        <span>
          <span className="text-3xl font-semibold leading-tight">{fmt.format(value)}</span>{" "}
          <span className="text-sm text-muted-foreground">{title}</span>
        </span>
        <span className="text-xs text-muted-foreground">
          median <span className="tabular-nums text-foreground">{fmt.format(med)}</span>
        </span>
      </div>
      <div className="mx-1 mt-2 flex flex-1 flex-col justify-end">
        <div className="relative" style={{ height }}>
          {past.map((p, i) => (
            <button
              type="button"
              key={p.session.ts}
              data-tip-mark
              aria-label={`${fmt.format(p.v)} ${title}, interval ending ${formatDate(p.session.date)}`}
              className="absolute size-2 -translate-x-1/2 rounded-full"
              style={{ left: x(p.v), bottom: rows[i]! * 8, background: "var(--chart-other)" }}
              onPointerEnter={(e) => tip.show(e.currentTarget, <SessionTip session={p.session} />)}
              onFocus={(e) => tip.show(e.currentTarget, <SessionTip session={p.session} />)}
              onPointerLeave={tip.hide}
              onBlur={tip.hide}
            />
          ))}
        </div>
        <div className="relative mt-1 h-2 rounded-full bg-secondary">
          <div className="h-full rounded-full" style={{ width: x(value), background: "var(--chart-1)" }} />
          <div aria-hidden className="absolute -top-1 h-4 w-0.5 -translate-x-1/2 bg-foreground" style={{ left: x(med) }} />
        </div>
        <div className="mt-1 flex justify-between text-xs tabular-nums text-muted-foreground">
          <span>0</span>
          <span>{fmt.format(Math.max(...past.map((p) => p.v)))} longest</span>
        </div>
      </div>
      {tip.node}
    </div>
  );
}

export function Variant() {
  const { data } = useSuspenseQuery(careQuery());
  const { sessions, current, today } = data;
  const last = sessions.at(-1);
  if (!last || !current) return <p className="text-sm text-muted-foreground">No care session recorded yet.</p>;
  const closed = sessions.slice(1);
  const elapsed = daysBetween(last.date, today);

  const perWeekday = WEEKDAYS.map((_, d) => sessions.filter((s) => weekdayOf(s.date) === d).length);
  const usual = perWeekday.indexOf(Math.max(...perWeekday));
  const medianSecond = median(sessions.map((s) => localParts(s.ts).secondOfDay))!;
  const usualClock = `${String(Math.floor(medianSecond / 3600)).padStart(2, "0")}:${String(Math.floor((medianSecond % 3600) / 60)).padStart(2, "0")}`;

  const { due } = current;
  return (
    <div className="space-y-3">
      {due ? (
        <div className="flex gap-2 rounded-lg border p-3 text-sm" style={{ borderColor: "var(--status-warning)" }} role="status">
          <span aria-hidden className="mt-1.5 size-2.5 shrink-0 rounded-full" style={{ background: "var(--status-warning)" }} />
          <div>
            <div className="font-medium">{kindsLabel(due.kinds)} due</div>
            <div className="text-muted-foreground">
              The machine has shown the reminder since {formatShortDate(localParts(due.since).date)}, {formatClock(due.since)}:{" "}
              {days(daysBetween(localParts(due.since).date, today))} and {fmt.format(due.brews)} brews ago.
            </div>
          </div>
        </div>
      ) : (
        <div className="flex gap-2 rounded-lg border p-3 text-sm" role="status">
          <span aria-hidden className="mt-1.5 size-2.5 shrink-0 rounded-full" style={{ background: "var(--status-good)" }} />
          <div>
            <div className="font-medium">Not due</div>
            <div className="text-muted-foreground">The machine shows no reminder for descaling or cleaning.</div>
          </div>
        </div>
      )}
      <p className="text-sm">
        Last session {formatDate(last.date)}, {formatClock(last.ts)}.
      </p>
      {closed.length === 0 ? (
        <p className="text-sm text-muted-foreground">Needs two recorded sessions to compare.</p>
      ) : (
        <div className="grid gap-4 sm:grid-cols-2">
          <Gauge title="brews since it" value={current.brews} past={closed.map((s) => ({ session: s, v: s.brewsSincePrevious! }))} />
          <Gauge title={elapsed === 1 ? "day since it" : "days since it"} value={elapsed} past={closed.map((s) => ({ session: s, v: s.daysSincePrevious! }))} />
        </div>
      )}
      <p className="text-xs text-muted-foreground">
        Dots are the {closed.length} earlier intervals, the upright line their median. {perWeekday[usual]} of {sessions.length} sessions were on a {WEEKDAYS[usual]}; the median time of day is{" "}
        {usualClock}.
      </p>
    </div>
  );
}
