import { useSuspenseQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useId, useState } from "react";
import { Bar, CartesianGrid, ComposedChart, ReferenceArea, ReferenceLine, XAxis, YAxis } from "recharts";
import { LegendItem } from "@/components/columns";
import { Swatch, TipRow, fmt } from "@/components/common";
import { ChartContainer, ChartTooltip, type ChartConfig } from "@/components/ui/chart";
import { isPointerClick } from "@/components/use-jump";
import { ESTIMATED, EstimatedPattern, Legend } from "@/components/volume";
import { gapDates, gapText, gapsIn, workdayMean } from "@/lib/incomplete";
import { SERIES } from "@/lib/products";
import { addDays, formatDayMonth, formatShortDate, isWorkday } from "@/lib/time";
import { formatLitres, mlOf, type VolumeBucket } from "@/lib/volume";
import { volumeDaysQuery, type VolumeDays } from "@/server/lab/volume";
import { Choice } from "./shared";

export const meta = {
  title: "Litres per day",
  blurb: "Recorded litres by product, with the part estimated for brews without a volume on top. Select a day to open it in the timeline.",
};

const config = Object.fromEntries(SERIES.map((s) => [s.key, { label: s.label, color: s.color }])) satisfies ChartConfig;

type Range = "30" | "90" | "all";

export function Variant() {
  const { data } = useSuspenseQuery(volumeDaysQuery());
  const [range, setRange] = useState<Range>("30");
  const navigate = useNavigate();
  const id = useId().replace(/[^\w-]/g, "");
  const [hatch, estimatedFill] = [`hatch-${id}`, `estimated-${id}`];
  const days = range === "all" ? data.days : data.days.slice(-Number(range));
  const first = days[0]!.date;
  const byDate = new Map(days.map((d) => [d.date, d]));
  const missing = gapDates(data.gaps);
  const incomplete = days.filter((d) => missing.has(d.date));
  const mean = workdayMean(first, data.today, missing, (date) => mlOf(byDate.get(date)!));
  const loaner = data.loaner && data.loaner.last >= first ? data.loaner : null;
  const total = days.reduce((sum, d) => sum + mlOf(d), 0);
  const estimated = days.reduce((sum, d) => sum + d.estimated, 0);
  const dense = days.length > 60;
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-sm tabular-nums text-muted-foreground">
          <span className="font-medium text-foreground">{formatLitres(total)}</span>, {formatLitres(estimated)} of it estimated
          {mean && (
            <>
              {" · "}
              <span className="font-medium text-foreground">{formatLitres(mean.mean)}</span> per workday
            </>
          )}
        </p>
        <Choice<Range>
          label="Range"
          value={range}
          onChange={setRange}
          options={[
            { key: "30", label: "30 days" },
            { key: "90", label: "90 days" },
            { key: "all", label: "All" },
          ]}
        />
      </div>
      <ChartContainer config={config} className="aspect-auto h-[240px] w-full cursor-pointer">
        <ComposedChart
          data={days}
          margin={{ top: 8, right: 4, left: 0, bottom: 0 }}
          barCategoryGap={dense ? "10%" : "20%"}
          onClick={(state, event) => {
            const date = state.activeLabel;
            if (typeof date === "string" && isPointerClick(event.nativeEvent as MouseEvent)) void navigate({ to: "/", hash: "timeline", search: { zoom: "day", date } });
          }}
        >
          <defs>
            <EstimatedPattern id={estimatedFill} />
            <pattern id={hatch} width="5" height="5" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
              <rect width="1.5" height="5" fill="var(--status-critical)" />
            </pattern>
          </defs>
          {days
            .filter((d) => !isWorkday(d.date))
            .map((d) => (
              <ReferenceArea key={d.date} x1={d.date} x2={d.date} fill="var(--muted)" fillOpacity={0.7} stroke="none" />
            ))}
          {incomplete.map((d) => (
            <ReferenceArea key={d.date} x1={d.date} x2={d.date} fill={`url(#${hatch})`} fillOpacity={0.45} stroke="none" />
          ))}
          {loaner && (
            <ReferenceArea x1={loaner.first < first ? first : loaner.first} x2={loaner.last} fill="none" stroke="var(--muted-foreground)" strokeDasharray="3 3" />
          )}
          <CartesianGrid vertical={false} stroke="var(--grid)" />
          <XAxis dataKey="date" tickLine={false} axisLine={{ stroke: "var(--baseline)" }} tickMargin={6} minTickGap={24} tickFormatter={formatDayMonth} />
          <YAxis tickLine={false} axisLine={false} width={34} tickFormatter={(v: number) => `${fmt.format(v)} L`} />
          <ChartTooltip
            cursor={{ fill: "var(--muted-foreground)", opacity: 0.15 }}
            isAnimationActive={false}
            content={({ active, label }) => {
              const day = active ? byDate.get(String(label)) : undefined;
              return day ? <DayTip day={day} data={data} /> : null;
            }}
          />
          {SERIES.map((s) => (
            <Bar
              key={s.key}
              dataKey={(d: VolumeBucket) => d.series[s.key].recorded / 1000}
              name={s.label}
              stackId="ml"
              fill={`var(--color-${s.key})`}
              stroke="var(--card)"
              strokeWidth={dense ? 0 : 1}
              maxBarSize={24}
              isAnimationActive={false}
            />
          ))}
          <Bar dataKey={(d: VolumeBucket) => d.estimated / 1000} name="Estimated" stackId="ml" fill={`url(#${estimatedFill})`} maxBarSize={24} isAnimationActive={false} />
          {mean && <ReferenceLine y={mean.mean / 1000} stroke="var(--foreground)" strokeWidth={1.5} strokeDasharray="5 3" />}
        </ComposedChart>
      </ChartContainer>
      <Legend>
        {SERIES.map((s) => (
          <LegendItem key={s.key} mark={<Swatch color={s.color} shape="bar" />}>
            {s.label}
          </LegendItem>
        ))}
        <LegendItem mark={<Swatch color={ESTIMATED} shape="bar" />}>Estimated</LegendItem>
        {mean && (
          <LegendItem mark={<span aria-hidden className="inline-block w-4 border-t-2 border-dashed border-foreground" />}>
            Average of {mean.days} complete workdays
          </LegendItem>
        )}
        <LegendItem mark={<span aria-hidden className="inline-block h-2.5 w-3 rounded-[2px] border bg-muted" />}>Weekend</LegendItem>
        {incomplete.length > 0 && (
          <LegendItem
            mark={
              <svg aria-hidden width="12" height="10">
                <rect width="12" height="10" fill={`url(#${hatch})`} fillOpacity={0.7} />
              </svg>
            }
          >
            Incomplete, brews missing
          </LegendItem>
        )}
        {loaner && (
          <LegendItem mark={<span aria-hidden className="inline-block h-2.5 w-3 border border-dashed border-muted-foreground" />}>Loaner machine</LegendItem>
        )}
      </Legend>
    </div>
  );
}

function DayTip({ day, data }: { day: VolumeBucket; data: VolumeDays }) {
  const notes = gapsIn(data.gaps, day.date, addDays(day.date, 1)).map((g) => `Missing: ${gapText(g)}`);
  if (data.loaner && data.loaner.first <= day.date && data.loaner.last >= day.date) notes.push("Loaner machine, which reported no volume");
  return (
    <div className="w-52 rounded-lg border bg-popover px-3 py-2 text-xs text-popover-foreground shadow-lg">
      <div className="font-medium">
        {formatShortDate(day.date)}
        {day.date === data.today && ", so far"}
      </div>
      <TipRow label="Poured" value={formatLitres(mlOf(day), 2)} />
      {day.estimated > 0 && <TipRow label="of which estimated" value={formatLitres(day.estimated, 2)} />}
      {mlOf(day.hotWater) > 0 && <TipRow label="of which hot water" value={formatLitres(mlOf(day.hotWater), 2)} />}
      <TipRow label="Brews" value={fmt.format(day.brews)} />
      {day.brews > 0 && (
        <div className="mt-1 border-t pt-1">
          {SERIES.filter((s) => mlOf(day.series[s.key]) > 0).map((s) => (
            <TipRow
              key={s.key}
              label={
                <span className="flex items-center gap-1.5">
                  <Swatch color={s.color} /> {s.label}
                </span>
              }
              value={formatLitres(mlOf(day.series[s.key]), 2)}
            />
          ))}
        </div>
      )}
      {notes.map((n) => (
        <p key={n} className="mt-1 text-muted-foreground">
          {n}
        </p>
      ))}
    </div>
  );
}
