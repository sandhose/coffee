import { useSuspenseQuery } from "@tanstack/react-query";
import { useDeferredValue, useState } from "react";
import { Columns, LegendItem } from "@/components/columns";
import { Swatch, TipRow, useTip } from "@/components/common";
import { hourLabel, stepOf } from "@/components/heatmap";
import { Legend, tipProps } from "@/components/volume";
import { SERIES } from "@/lib/products";
import { formatDayMonth, formatShortDate, isWorkday, weekdayOf } from "@/lib/time";
import { cn } from "@/lib/utils";
import { formatMeasure, type Measure } from "@/lib/volume";
import { measuredQuery, type Measured } from "@/server/lab/volume";
import { Choice } from "./shared";

export const meta = {
  title: "Brews, cups or litres",
  blurb: "The same days and the same weekday hours under three measures. The switch on the main page does the same to the daily chart, the calendar and the patterns.",
  promoted: "daily" as const,
};

const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const WEEKDAY_NAMES = ["Mondays", "Tuesdays", "Wednesdays", "Thursdays", "Fridays", "Saturdays", "Sundays"];

export function Variant() {
  const [measure, setMeasure] = useState<Measure>("ml");
  const { data } = useSuspenseQuery(measuredQuery(useDeferredValue(measure)));
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-sm text-muted-foreground">
          {data.workdays && (
            <>
              <span className="font-medium tabular-nums text-foreground">{formatMeasure(data.workdays.mean, data.measure)}</span> per workday in the last {data.days.length} days
            </>
          )}
        </p>
        <Choice<Measure>
          label="Measure"
          value={measure}
          onChange={setMeasure}
          options={[
            { key: "brews", label: "Brews" },
            { key: "cups", label: "Cups" },
            { key: "ml", label: "Litres" },
          ]}
        />
      </div>
      <div className={cn("space-y-4", data.measure !== measure && "opacity-50 transition-opacity delay-100")}>
        <Days data={data} />
        <Hours data={data} />
      </div>
      {data.measure === "ml" && <p className="text-xs text-muted-foreground">Brews without a recorded volume count with the median of their product.</p>}
    </div>
  );
}

function Days({ data }: { data: Measured }) {
  const { measure, days, today } = data;
  const scale = measure === "ml" ? 1000 : 1;
  const incomplete = new Set(data.incomplete);
  return (
    <div className="space-y-2">
      <h4 className="text-xs font-medium">{measure === "ml" ? "Litres" : measure === "cups" ? "Cups" : "Brews"} per day</h4>
      <Columns
        label={`${measure === "ml" ? "Litres" : measure} per day`}
        integers={measure !== "ml"}
        valueLabel={measure === "ml" ? "Litres" : measure}
        gap="20%"
        columns={days.map((d) => ({
          key: d.date,
          label: weekdayOf(d.date) === 0 ? formatDayMonth(d.date) : undefined,
          name: `${formatShortDate(d.date)}${d.date === today ? ", so far" : ""}`,
          segments: SERIES.map((s) => ({ key: s.key, color: s.color, value: d[s.key] / scale })),
          tip: (
            <>
              <TipRow label="Total" value={formatMeasure(d.total, measure)} />
              {SERIES.filter((s) => d[s.key] > 0).map((s) => (
                <TipRow
                  key={s.key}
                  label={
                    <span className="flex items-center gap-1.5">
                      <Swatch color={s.color} /> {s.label}
                    </span>
                  }
                  value={formatMeasure(d[s.key], measure)}
                />
              ))}
              {!isWorkday(d.date) && <p className="mt-1 text-muted-foreground">Weekend</p>}
              {incomplete.has(d.date) && <p className="mt-1 text-muted-foreground">Incomplete, brews missing</p>}
            </>
          ),
        }))}
      />
      <Legend>
        {SERIES.map((s) => (
          <LegendItem key={s.key} mark={<Swatch color={s.color} shape="bar" />}>
            {s.label}
          </LegendItem>
        ))}
      </Legend>
    </div>
  );
}

function Hours({ data: { grid, measure, weeks, gridFirst } }: { data: Measured }) {
  const tip = useTip();
  const max = Math.max(...grid.flat());
  const used = Array.from({ length: 24 }, (_, h) => h).filter((h) => grid.some((row) => row[h]! > 0));
  const lo = Math.min(7, ...used);
  const hours = Array.from({ length: Math.max(20, ...used.map((h) => h + 1)) - lo }, (_, i) => lo + i);
  return (
    <div className="space-y-2">
      <h4 className="text-xs font-medium">
        By weekday and hour <span className="font-normal text-muted-foreground">sum of {weeks} weeks from {formatDayMonth(gridFirst)}</span>
      </h4>
      <div ref={tip.ref} className="relative">
        <div className="grid gap-[2px] text-xs" style={{ gridTemplateColumns: `2rem repeat(${hours.length}, minmax(0, 1fr))` }}>
          {grid.map((row, day) => (
            <div key={day} className="contents">
              <span className="flex items-center text-muted-foreground">{WEEKDAYS[day]}</span>
              {hours.map((h) => (
                <span
                  key={h}
                  role="img"
                  tabIndex={-1}
                  className="h-5 rounded-[3px] hover:outline hover:outline-2 hover:outline-foreground/60"
                  style={{ background: `var(--seq-${stepOf(row[h]!, max)})` }}
                  {...tipProps(
                    tip,
                    <>
                      <div className="font-medium">
                        {WEEKDAY_NAMES[day]}, {hourLabel(h)}–{hourLabel(h + 1)}
                      </div>
                      <TipRow label={`In ${weeks} weeks`} value={formatMeasure(row[h]!, measure)} />
                    </>,
                    `${WEEKDAY_NAMES[day]} ${hourLabel(h)}: ${formatMeasure(row[h]!, measure)}`,
                  )}
                />
              ))}
            </div>
          ))}
          <span />
          {hours.map((h) => (
            <span key={h} aria-hidden className={cn("text-center text-[11px] tabular-nums text-muted-foreground", h % 3 !== 0 && "invisible")}>
              {String(h).padStart(2, "0")}
            </span>
          ))}
        </div>
        {tip.node}
      </div>
      <div className="flex items-center gap-2 text-xs tabular-nums text-muted-foreground">
        <span>0</span>
        <span className="flex gap-[2px]">
          {Array.from({ length: 8 }, (_, i) => (
            <span key={i} className="h-2.5 w-4 rounded-[2px]" style={{ background: `var(--seq-${i})` }} />
          ))}
        </span>
        <span>{formatMeasure(max, measure)}</span>
      </div>
    </div>
  );
}
