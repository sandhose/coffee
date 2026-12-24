import { useSuspenseQuery } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";
import { TipRow, fmt, useTip } from "@/components/common";
import { median } from "@/lib/stats";
import { daysBetween, formatClock, formatDate, formatDayMonth, localParts } from "@/lib/time";
import { cn } from "@/lib/utils";
import { careQuery } from "@/server/lab/care";
import { Key, SessionTip, days } from "./shared";

export const meta = {
  title: "Between sessions",
  blurb: "One bar per interval from one descale and clean to the next, against the median. The last bar is still running.",
};

const METRICS = [
  { key: "brews", label: "Brews" },
  { key: "days", label: "Days" },
] as const;

type Metric = (typeof METRICS)[number]["key"];

interface Bar {
  key: string;
  date: string;
  value: number;
  /** Part of `value` that passed with the machine asking. */
  due: number;
  running: boolean;
  tip: ReactNode;
  label: string;
}

/** A month is named under its first bar, unless it has only one and the next label would run into it. */
function startsMonth(bars: Bar[], i: number): boolean {
  const month = (j: number) => bars[j]?.date.slice(0, 7);
  return !bars[i]!.running && month(i) !== month(i - 1) && (i > 0 || month(1) === month(0));
}

/** Round step giving at most four gridlines. */
function stepFor(max: number): number {
  return [2, 5, 10, 20, 50, 100, 200, 500, 1000].find((s) => max / s <= 4) ?? 2000;
}

export function Variant() {
  const { data } = useSuspenseQuery(careQuery());
  const [metric, setMetric] = useState<Metric>("brews");
  const tip = useTip();
  const { sessions, current, today } = data;
  const closed = sessions.slice(1);
  if (closed.length === 0) return <p className="text-sm text-muted-foreground">Needs two recorded sessions.</p>;

  const bars: Bar[] = closed.map((s) => ({
    key: String(s.ts),
    date: s.date,
    value: metric === "brews" ? s.brewsSincePrevious! : s.daysSincePrevious!,
    due: (metric === "brews" ? s.brewsWhileDue : s.daysWhileDue) ?? 0,
    running: false,
    tip: <SessionTip session={s} />,
    label: `Interval ending ${formatDate(s.date)} ${formatClock(s.ts)}: ${s.brewsSincePrevious} brews, ${s.daysSincePrevious} days`,
  }));
  const last = sessions.at(-1)!;
  if (current) {
    const elapsed = daysBetween(last.date, today);
    bars.push({
      key: "running",
      date: today,
      value: metric === "brews" ? current.brews : elapsed,
      due: current.due ? (metric === "brews" ? current.due.brews : daysBetween(localParts(current.due.since).date, today)) : 0,
      running: true,
      label: `Running interval: ${current.brews} brews, ${elapsed} days`,
      tip: (
        <>
          <div className="mb-1 font-medium">Since {formatDate(last.date)}</div>
          <TipRow label="Days so far" value={elapsed} />
          <TipRow label="Brews so far" value={fmt.format(current.brews)} />
        </>
      ),
    });
  }

  const med = median(bars.filter((b) => !b.running).map((b) => b.value))!;
  const max = Math.max(...bars.map((b) => b.value));
  const step = stepFor(max);
  const top = Math.ceil((max * 1.08) / step) * step;
  const ticks = Array.from({ length: top / step + 1 }, (_, i) => i * step);
  const h = (v: number) => `${(v / top) * 100}%`;
  const longest = Math.max(...bars.filter((b) => !b.running).map((b) => b.value));

  return (
    <div ref={tip.ref} className="relative space-y-2 text-xs">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-muted-foreground">
          Median of {closed.length}: <span className="tabular-nums text-foreground">{fmt.format(med)}</span> {metric}
        </span>
        <div role="group" aria-label="Measure" className="inline-flex rounded-md border bg-card p-0.5">
          {METRICS.map((m) => (
            <button
              type="button"
              key={m.key}
              aria-pressed={metric === m.key}
              onClick={() => setMetric(m.key)}
              className={cn("rounded-[5px] px-2.5 py-1 text-muted-foreground", metric === m.key && "bg-secondary font-medium text-foreground")}
            >
              {m.label}
            </button>
          ))}
        </div>
      </div>
      <div className="flex gap-1.5 pt-4">
        <div aria-hidden className="relative h-44 w-7 shrink-0 text-right tabular-nums text-muted-foreground">
          {ticks.map((t) => (
            <span key={t} className="absolute right-0 translate-y-1/2" style={{ bottom: h(t) }}>
              {t}
            </span>
          ))}
        </div>
        <div className="relative h-44 min-w-0 flex-1">
          {ticks.map((t) => (
            <div key={t} aria-hidden className="absolute inset-x-0 h-px" style={{ bottom: h(t), background: t === 0 ? "var(--baseline)" : "var(--grid)" }} />
          ))}
          <div className="absolute inset-0 flex items-end gap-[2px]">
            {bars.map((b) => (
              <button
                type="button"
                key={b.key}
                data-tip-mark
                aria-label={b.label}
                className="group relative flex h-full min-w-0 flex-1 items-end justify-center"
                onPointerEnter={(e) => tip.show(e.currentTarget.lastElementChild!, b.tip)}
                onFocus={(e) => tip.show(e.currentTarget.lastElementChild!, b.tip)}
                onPointerLeave={tip.hide}
                onBlur={tip.hide}
              >
                {(b.running || b.value === longest) && (
                  <span className="absolute left-1/2 -translate-x-1/2 tabular-nums" style={{ bottom: `calc(${h(b.value)} + 2px)` }}>
                    {fmt.format(b.value)}
                  </span>
                )}
                <span
                  className={cn(
                    "flex w-full max-w-6 flex-col gap-[2px] overflow-hidden rounded-t-[4px] group-hover:opacity-80",
                    b.running && "border border-b-0 border-dashed border-foreground/60",
                  )}
                  style={{ height: h(b.value) }}
                >
                  {b.due > 0 && <span className="shrink-0" style={{ height: `${(b.due / Math.max(b.value, 1)) * 100}%`, background: "var(--status-warning)" }} />}
                  <span className={cn("min-h-0 flex-1", b.running && "opacity-35")} style={{ background: "var(--chart-1)" }} />
                </span>
              </button>
            ))}
          </div>
          <div aria-hidden className="pointer-events-none absolute inset-x-0 border-t border-dashed border-foreground/60" style={{ bottom: h(med) }} />
        </div>
      </div>
      <div aria-hidden className="flex gap-[2px] pl-[2.125rem] text-muted-foreground">
        {bars.map((b, i) => (
          <span key={b.key} className="min-w-0 flex-1 whitespace-nowrap">
            {startsMonth(bars, i) ? formatDayMonth(b.date).split(" ")[1] : ""}
          </span>
        ))}
      </div>
      <div className="flex flex-wrap gap-x-4 gap-y-1 text-muted-foreground">
        <Key swatch={<span className="h-2.5 w-3 rounded-[2px]" style={{ background: "var(--chart-1)" }} />}>{metric === "brews" ? "Brews" : "Days"}</Key>
        <Key swatch={<span className="h-2.5 w-3 rounded-[2px]" style={{ background: "var(--status-warning)" }} />}>With the machine asking</Key>
        <Key swatch={<span className="w-4 border-t border-dashed border-foreground/60" />}>Median</Key>
        <Key swatch={<span className="h-2.5 w-3 rounded-[2px] border border-dashed border-foreground/60" />}>Running, {days(daysBetween(last.date, today))} in</Key>
      </div>
      <p className="text-muted-foreground">
        Months mark when each interval ended.
        {data.remindersSince !== null && ` Reminders are recorded since ${formatDayMonth(localParts(data.remindersSince).date)}, so earlier bars show none.`}
      </p>
      {tip.node}
    </div>
  );
}
