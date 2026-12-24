import { fmt, fmt1 } from "@/components/common";
import { weekdayOf } from "@/lib/time";
import { byMonth, workdayAverage } from "@/lib/days";
import { DayMark, DayReadout, Legend, binWidth, usePicker } from "@/components/calendar/shared";
import { useDays } from "./use-days";

export const meta = {
  title: "Month by month",
  blurb: "One calendar per month on a shared colour scale, each day with its brew count, beside the month's total and workday average.",
};

const monthFmt = new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", month: "long", year: "numeric" });
const monthName = (key: string) => monthFmt.format(new Date(`${key}T00:00:00Z`));

export function Variant() {
  const days = useDays();
  const last = days.at(-1);
  const picker = usePicker(last?.date ?? "", { x: 1, y: 7 });
  if (!last) return <p className="text-sm text-muted-foreground">No brews recorded yet.</p>;

  const max = Math.max(...days.map((d) => d.brews));
  const width = binWidth(max);
  const selected = days.find((d) => d.date === picker.selected) ?? last;

  return (
    <div ref={picker.root} className="space-y-3">
      <div className="sticky top-0 z-20 bg-card py-1">
        <DayReadout day={selected} />
      </div>
      <div className="grid grid-cols-2 gap-x-3 gap-y-4 sm:gap-x-5">
        {byMonth(days)
          .reverse()
          .map((month) => {
            const average = workdayAverage(month.days);
            const current = month.days.some((d) => d.today);
            return (
              <div key={month.key} className="min-w-0 space-y-1.5">
                <div>
                  <h4 className="text-sm font-medium">{monthName(month.key)}</h4>
                  <p className="text-xs tabular-nums text-muted-foreground">
                    <span className="text-foreground">{fmt.format(month.brews)}</span> brews
                    {current ? " so far" : month.partial ? " (part month)" : ""}
                    {average !== null && (
                      <>
                        {" · "}
                        <span className="text-foreground">{fmt1.format(average.mean)}</span> per workday
                      </>
                    )}
                  </p>
                </div>
                <div className="grid max-w-[17rem] grid-cols-7 gap-[2px]">
                  {["M", "T", "W", "T", "F", "S", "S"].map((d, i) => (
                    <span key={i} aria-hidden className="text-center text-[11px] text-muted-foreground">
                      {d}
                    </span>
                  ))}
                  {month.days.map((day, i) => (
                    <div key={day.date} style={i === 0 ? { gridColumnStart: weekdayOf(day.date) + 1 } : undefined}>
                      <DayMark day={day} width={width} mark={picker.mark} showCount />
                    </div>
                  ))}
                </div>
              </div>
            );
          })}
      </div>
      <Legend width={width} max={max} />
      <p className="text-xs text-muted-foreground">
        Brews per workday: Monday to Friday, public holidays included, without today or incomplete days.
      </p>
    </div>
  );
}
