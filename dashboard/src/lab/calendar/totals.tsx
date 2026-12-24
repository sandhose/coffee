import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { fmt, fmt1 } from "@/components/common";
import { FIRST_FULL_DATE } from "@/lib/incomplete";
import { daysBetween, formatDayMonth } from "@/lib/time";
import { cn } from "@/lib/utils";
import { calendarQuery } from "@/queries/calendar";
import { mlOf } from "@/lib/volume";
import { byMonth, workdayAverage, type Group } from "@/lib/days";

export const meta = {
  title: "All time",
  blurb: "Everything since records began. The small bars are months; point at one for its value. Faded bars are part months.",
};

const monthFmt = new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", month: "short" });
const monthName = (key: string) => monthFmt.format(new Date(`${key}T00:00:00Z`));

function Tile({
  label,
  value,
  note,
  months,
  valueOf,
  format,
  trend,
}: {
  label: string;
  value: string;
  note: string;
  months: Group[];
  valueOf: (m: Group) => number;
  format: (v: number) => string;
  trend: string;
}) {
  const [picked, setPicked] = useState<string | null>(null);
  const month = months.find((m) => m.key === picked) ?? months.at(-1)!;
  const max = Math.max(...months.map(valueOf), 1);
  return (
    <div className="flex min-w-0 flex-col gap-1 rounded-lg border p-3">
      <div className="text-xs text-muted-foreground">{label}</div>
      <div className="text-2xl font-semibold tabular-nums">{value}</div>
      <div className="grow text-xs text-muted-foreground">{note}</div>
      <div className="mt-1 flex h-10 items-end gap-[2px] border-b" style={{ borderColor: "var(--baseline)" }}>
        {months.map((m) => (
          <button
            key={m.key}
            type="button"
            aria-label={`${monthName(m.key)}: ${format(valueOf(m))}`}
            onPointerEnter={() => setPicked(m.key)}
            onFocus={() => setPicked(m.key)}
            onClick={() => setPicked(m.key)}
            className="flex h-full flex-1 items-end justify-center"
          >
            <span
              className={cn("block w-full max-w-6 rounded-t-[3px]", m.partial && "opacity-45", m === month && "outline outline-1 outline-foreground")}
              style={{ height: `${(valueOf(m) / max) * 100}%`, background: "var(--seq-4)" }}
            />
          </button>
        ))}
      </div>
      <div className="text-xs tabular-nums text-muted-foreground">
        {monthName(month.key)}: <span className="text-foreground">{format(valueOf(month))}</span> {trend}
        {month.partial ? " (part)" : ""}
      </div>
    </div>
  );
}

export function Variant() {
  const { days, allTime: all } = useSuspenseQuery(calendarQuery()).data;
  if (!days.length) return <p className="text-sm text-muted-foreground">No brews recorded yet.</p>;
  const first = days[0]!.date;
  const last = days.at(-1)!.date;
  const months = byMonth(days);
  const covered = daysBetween(first, last) + 1;
  const incomplete = days.filter((d) => d.incomplete).length;
  const average = workdayAverage(days);
  const count = (v: number) => fmt.format(Math.round(v));
  const litres = (v: number) => `${fmt1.format(v / 1000)} L`;

  return (
    <div className="space-y-3">
      <div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
        <Tile label="Brews" value={fmt.format(all.brews)} note="Button presses, hot water included" months={months} valueOf={(m) => m.brews} format={count} trend="brews" />
        <Tile label="Cups" value={fmt.format(all.cups)} note="A double button counts as 2 cups" months={months} valueOf={(m) => m.cups} format={count} trend="cups" />
        <Tile label="Litres poured" value={`≈ ${fmt.format(Math.round(mlOf(all.poured) / 1000))}`} note={`Recorded for ${fmt.format(all.volumeKnown)} of ${fmt.format(all.brews)} brews, estimated for the rest`} months={months} valueOf={(m) => mlOf(m.poured)} format={litres} trend="" />
        <Tile label="Shots (estimate)" value={`≈ ${fmt.format(all.shots)}`} note="Assumes 1 per cup of coffee, 2 per doppio, none for hot water" months={months} valueOf={(m) => m.shots} format={count} trend="shots" />
        <Tile label="Days covered" value={fmt.format(covered)} note={`${formatDayMonth(first)} to ${formatDayMonth(last)}; ${incomplete} incomplete, with brews missing`} months={months} valueOf={(m) => m.days.length} format={count} trend="days" />
        <Tile
          label="Brews per workday"
          value={average === null ? "–" : fmt1.format(average.mean)}
          note={`Average since ${formatDayMonth(FIRST_FULL_DATE)}, over ${average?.days ?? 0} complete days, Monday to Friday`}
          months={months}
          valueOf={(m) => workdayAverage(m.days)?.mean ?? 0}
          format={fmt1.format}
          trend="per workday"
        />
      </div>
      <p className="text-xs text-muted-foreground">
        Totals cover only brews that reached the database, so they run slightly under the machine's own counter.
      </p>
    </div>
  );
}
