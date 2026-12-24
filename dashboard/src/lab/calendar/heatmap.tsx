import { useEffect, useRef } from "react";
import { formatDayMonth, startOfWeek, weekdayOf } from "@/lib/time";
import { byWeek } from "./days";
import { DayMark, DayReadout, Legend, binWidth, useDays, usePicker } from "./shared";

export const meta = {
  title: "Calendar heatmap",
  blurb: "Every day since records began, weeks as columns. Darker (brighter in dark mode) means more brews; a day opens its timeline.",
};

const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const monthName = new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", month: "short" });

export function Variant() {
  const days = useDays();
  const last = days.at(-1);
  const picker = usePicker(last?.date ?? "", { x: 7, y: 1 });
  const scroller = useRef<HTMLDivElement>(null);
  const weeks = byWeek(days);

  useEffect(() => {
    const el = scroller.current;
    if (el) el.scrollLeft = el.scrollWidth;
  }, [weeks.length]);

  if (!last) return <p className="text-sm text-muted-foreground">No brews recorded yet.</p>;

  const max = Math.max(...days.map((d) => d.brews));
  const width = binWidth(max);
  // A month is labelled on the column holding its first day; the leading month
  // only when it is far enough from the next label.
  const labels = weeks.flatMap((w, col) => {
    const first = w.days.find((d) => d.date.endsWith("-01"));
    return first ? [{ col, date: first.date }] : [];
  });
  if (!labels.length || labels[0]!.col >= 3) labels.unshift({ col: 0, date: days[0]!.date });
  const selected = days.find((d) => d.date === picker.selected) ?? last;

  return (
    <div ref={picker.root} className="space-y-3">
      <div ref={scroller} className="overflow-x-auto p-0.5">
        <div
          className="grid gap-[2px]"
          style={{
            gridTemplateColumns: `2rem repeat(${weeks.length}, minmax(0, 1fr))`,
            minWidth: 32 + weeks.length * 13,
            maxWidth: 32 + weeks.length * 28,
          }}
        >
          <span className="sticky left-0 z-10 bg-card" style={{ gridColumn: 1, gridRow: 1 }} />
          {labels.map((l) => (
            <span
              key={l.date}
              className="w-0 whitespace-nowrap text-[11px] text-muted-foreground"
              style={{ gridColumn: l.col + 2, gridRow: 1 }}
            >
              {monthName.format(new Date(`${l.date}T00:00:00Z`))}
            </span>
          ))}
          {WEEKDAYS.map((name, i) => (
            <span
              key={name}
              className="sticky left-0 z-10 flex items-center bg-card text-[11px] text-muted-foreground"
              style={{ gridColumn: 1, gridRow: i + 2 }}
            >
              {name}
            </span>
          ))}
          {days.map((day) => {
            const col = weeks.findIndex((w) => w.key === startOfWeek(day.date));
            return (
              <div key={day.date} style={{ gridColumn: col + 2, gridRow: weekdayOf(day.date) + 2 }}>
                <DayMark day={day} width={width} mark={picker.mark} />
              </div>
            );
          })}
        </div>
      </div>
      <DayReadout day={selected} />
      <Legend width={width} max={max} />
      <p className="text-xs text-muted-foreground">
        Records run from {formatDayMonth(days[0]!.date)} to {formatDayMonth(last.date)}. The busiest day had {max} brews.
      </p>
    </div>
  );
}
