import { useQuery } from "@tanstack/react-query";
import { useId, useState, type ReactNode } from "react";
import { Bar, CartesianGrid, ComposedChart, Line, ReferenceArea, XAxis, YAxis } from "recharts";
import { FIRST_FULL_DATE, gapText, gapsIn } from "@/lib/incomplete";
import { SERIES, type SeriesKey } from "@/lib/products";
import { addDays, formatDayMonth, formatShortDate, isWorkday, localParts, weekdayOf } from "@/lib/time";
import type { DailyBar, DailyData } from "@/lib/types/daily";
import { cn } from "@/lib/utils";
import { MEASURE_LABEL, formatAmount, formatMeasure, formatTick } from "@/lib/volume";
import { dailyQuery } from "@/queries/daily";
import { CalendarPanel } from "./calendar";
import { LegendItem } from "./columns";
import { QueryFallback, Section, Segmented, Swatch, TipRow, fmt, useDashboardSearch } from "./common";
import { ChartContainer, ChartTooltip, type ChartConfig } from "./ui/chart";
import { isPointerClick, useTimelineJump } from "./use-jump";
import { useNear } from "./use-near";
import { ESTIMATED, EstimatedPattern, MeasureSwitch } from "./volume";

const config = Object.fromEntries(SERIES.map((s) => [s.key, { label: s.label, color: s.color }])) satisfies ChartConfig;

function summary({ range, measure, buckets, workdays }: DailyData): ReactNode {
  const sum = (of: (b: DailyBar) => number) => buckets.reduce((a, b) => a + of(b), 0);
  const brews = `${fmt.format(sum((b) => b.brews))} brews`;
  const cups = `${fmt.format(sum((b) => b.cups))} cups`;
  return (
    <>
      {measure === "ml"
        ? `${formatAmount(sum((b) => b.total), "ml")}, ${formatAmount(sum((b) => b.estimated), "ml")} of it estimated`
        : measure === "cups"
          ? `${cups} from ${brews}`
          : `${brews}, ${cups}`}
      {workdays && (
        <>
          {" · "}
          <span className="font-medium text-foreground">{formatMeasure(workdays.mean, measure)} per workday</span> {range === "all" ? `since ${formatDayMonth(FIRST_FULL_DATE)}` : `in the last ${range} days`}
        </>
      )}
    </>
  );
}

export function DailyChart() {
  const { range = "30", measure } = useDashboardSearch();
  const query = useQuery({ ...dailyQuery({ range, measure }), enabled: useNear() });
  const { data } = query;
  return (
    <Section
      id="daily"
      title={`${MEASURE_LABEL[data?.measure ?? measure ?? "brews"]} per ${data?.unit ?? "day"}`}
      description={data ? summary(data) : null}
      busy={query.isPlaceholderData}
      controls={
        <>
          <MeasureSwitch />
          <Segmented
            label="Range"
            items={[
              { key: "30", label: "30 days", active: range === "30", update: { range: undefined } },
              { key: "90", label: "90 days", active: range === "90", update: { range: "90" } },
              { key: "all", label: "All", active: range === "all", update: { range: "all" } },
            ]}
          />
        </>
      }
      below={<CalendarPanel />}
    >
      {data ? <DailyBars data={data} /> : <QueryFallback query={query} className="h-[395px] sm:h-[375px] lg:h-[355px]" />}
    </Section>
  );
}

function Toggle({ pressed, onChange, children }: { pressed: boolean; onChange: (pressed: boolean) => void; children: ReactNode }) {
  return (
    <button
      type="button"
      aria-pressed={pressed}
      onClick={() => onChange(!pressed)}
      className={cn(
        "rounded-md border px-2.5 py-1 text-xs transition-colors hover:text-foreground",
        pressed ? "bg-secondary font-medium text-foreground" : "text-muted-foreground",
      )}
    >
      {children}
    </button>
  );
}

/** Runs of consecutive weekend days, clipped to the chart. */
function weekends(buckets: DailyBar[]): { first: string; last: string }[] {
  const out: { first: string; last: string }[] = [];
  for (const { date } of buckets) {
    if (isWorkday(date)) continue;
    if (weekdayOf(date) === 6 && out.length) out[out.length - 1]!.last = date;
    else out.push({ first: date, last: date });
  }
  return out;
}

function DailyBars({ data }: { data: DailyData }) {
  const { buckets, unit, measure, today, gaps } = data;
  const jump = useTimelineJump();
  const id = useId().replace(/[^\w-]/g, "");
  const [hatch, estimated] = [`hatch-${id}`, `estimated-${id}`];
  const [split, setSplit] = useState(true);
  const [trend, setTrend] = useState(true);
  const [hovered, setHovered] = useState<SeriesKey | null>(null);
  const [pinned, setPinned] = useState<SeriesKey | null>(null);
  const hot = split ? (hovered ?? pinned) : null;

  const lastDay = (b: { date: string }) => (unit === "week" ? addDays(b.date, 6) : b.date);
  const firstDate = buckets[0]?.date ?? today;
  const loaner = data.loaner && data.loaner.last >= firstDate ? data.loaner : null;
  /** Buckets holding the dates [first, last], as the category range of an area. */
  const span = (first: string, last: string) => {
    const hit = buckets.filter((b) => b.date <= last && lastDay(b) >= first);
    return hit.length ? { x1: hit[0]!.date, x2: hit[hit.length - 1]!.date } : null;
  };
  // Outlines would cover bars that are only a few pixels wide.
  const dense = buckets.length > 60;
  const showTrend = trend && unit === "day";

  return (
    <div className="rounded-xl border bg-card p-4">
      <div className="mb-3 flex flex-wrap items-center gap-2">
        <Toggle pressed={split} onChange={setSplit}>
          By product
        </Toggle>
        {unit === "day" && (
          <Toggle pressed={trend} onChange={setTrend}>
            5-workday average
          </Toggle>
        )}
      </div>
      <ChartContainer config={config} className="aspect-auto h-[260px] w-full cursor-pointer">
        <ComposedChart
          data={buckets}
          margin={{ top: 8, right: 4, left: 0, bottom: 0 }}
          barCategoryGap={dense ? "10%" : "20%"}
          onClick={(state, event) => {
            const date = state.activeLabel;
            if (typeof date === "string" && isPointerClick(event.nativeEvent as MouseEvent)) jump(unit, date);
          }}
        >
          <defs>
            <pattern id={hatch} width="5" height="5" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
              <rect width="1.5" height="5" fill="var(--status-critical)" />
            </pattern>
            <EstimatedPattern id={estimated} />
          </defs>
          {unit === "day" &&
            weekends(buckets).map((w) => (
              <ReferenceArea key={w.first} x1={w.first} x2={w.last} fill="var(--muted)" fillOpacity={0.7} stroke="none" />
            ))}
          {gaps.map((g) => {
            const area = span(localParts(g.from).date, localParts(g.to).date);
            return area && <ReferenceArea key={g.from} {...area} fill={`url(#${hatch})`} fillOpacity={0.45} stroke="none" />;
          })}
          {loaner && <ReferenceArea {...span(loaner.first, loaner.last)} fill="none" stroke="var(--muted-foreground)" strokeDasharray="3 3" />}
          <CartesianGrid vertical={false} stroke="var(--grid)" />
          <XAxis
            dataKey="date"
            tickLine={false}
            axisLine={{ stroke: "var(--baseline)" }}
            tickMargin={6}
            minTickGap={24}
            tickFormatter={(d: string) => formatDayMonth(d)}
          />
          <YAxis
            tickLine={false}
            axisLine={false}
            allowDecimals={false}
            width={40}
            tickFormatter={(v: number) => formatTick(v, measure)}
          />
          <ChartTooltip
            cursor={{ fill: "var(--muted-foreground)", opacity: 0.15 }}
            isAnimationActive={false}
            content={({ active, label }) => {
              const bucket = active ? buckets.find((b) => b.date === label) : undefined;
              return bucket ? <BarTip data={data} bucket={bucket} lastDay={lastDay(bucket)} /> : null;
            }}
          />
          {split ? (
            SERIES.map((s) => (
              <Bar
                key={s.key}
                dataKey={s.key}
                stackId="total"
                fill={`var(--color-${s.key})`}
                fillOpacity={hot && hot !== s.key ? 0.2 : 1}
                stroke="var(--card)"
                strokeWidth={dense ? 0 : 1}
                maxBarSize={24}
                isAnimationActive={false}
              />
            ))
          ) : (
            <Bar dataKey={(b: DailyBar) => b.total - b.estimated} stackId="total" fill="var(--chart-1)" radius={measure === "ml" ? 0 : [3, 3, 0, 0]} maxBarSize={24} isAnimationActive={false} />
          )}
          {measure === "ml" && (
            <Bar dataKey="estimated" stackId="total" fill={`url(#${estimated})`} fillOpacity={hot ? 0.2 : 1} maxBarSize={24} isAnimationActive={false} />
          )}
          {showTrend && (
            <Line
              dataKey="trend"
              type="linear"
              connectNulls
              stroke="var(--foreground)"
              strokeWidth={2}
              dot={false}
              activeDot={{ r: 4, strokeWidth: 2, stroke: "var(--card)" }}
              isAnimationActive={false}
            />
          )}
        </ComposedChart>
      </ChartContainer>
      <div className="mt-2 flex flex-wrap justify-center gap-x-4 gap-y-1 text-xs text-muted-foreground">
        {split &&
          SERIES.map((s) => (
            <button
              key={s.key}
              type="button"
              aria-pressed={pinned === s.key}
              title={`Highlight ${s.label}`}
              onPointerEnter={(e) => e.pointerType === "mouse" && setHovered(s.key)}
              onPointerLeave={() => setHovered(null)}
              onClick={() => setPinned((p) => (p === s.key ? null : s.key))}
              className={cn("flex cursor-pointer items-center gap-1.5 hover:text-foreground", hot === s.key && "text-foreground", hot && hot !== s.key && "opacity-50")}
            >
              <Swatch color={s.color} shape="bar" /> <span className={cn(pinned === s.key && "underline underline-offset-2")}>{s.label}</span>
            </button>
          ))}
        {measure === "ml" && <LegendItem mark={<Swatch color={ESTIMATED} shape="bar" />}>Estimated</LegendItem>}
        {showTrend && (
          <LegendItem mark={<span aria-hidden className="inline-block w-4 border-t-2 border-foreground" />}>Average of the last 5 workdays</LegendItem>
        )}
        {unit === "day" && <LegendItem mark={<span aria-hidden className="inline-block h-2.5 w-3 rounded-[2px] border bg-muted" />}>Weekend</LegendItem>}
        {gaps.length > 0 && (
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
      </div>
    </div>
  );
}

function BarTip({ data, bucket, lastDay }: { data: DailyData; bucket: DailyBar; lastDay: string }) {
  const { today, unit, measure, loaner } = data;
  const notes = gapsIn(data.gaps, bucket.date, addDays(lastDay, 1)).map((g) => `Missing: ${gapText(g)}`);
  if (loaner && loaner.first <= lastDay && loaner.last >= bucket.date) notes.push("Loaner machine");
  const running = bucket.date <= today && today <= lastDay;
  return (
    <div className="w-48 rounded-lg border bg-popover px-3 py-2 text-xs text-popover-foreground shadow-lg">
      <div className="font-medium">
        {formatShortDate(bucket.date)}
        {unit === "week" && ` – ${formatShortDate(lastDay)}`}
        {running && ", so far"}
      </div>
      {measure === "ml" && <TipRow label="Litres" value={formatAmount(bucket.total, measure)} />}
      <TipRow label="Brews" value={fmt.format(bucket.brews)} />
      <TipRow label="Cups" value={fmt.format(bucket.cups)} />
      {bucket.rinses !== null && <TipRow label="Rinses" value={fmt.format(bucket.rinses)} />}
      {bucket.trend !== null && <TipRow label="Last 5 workdays" value={formatAmount(bucket.trend, measure)} />}
      {bucket.total > 0 && (
        <div className="mt-1 border-t pt-1">
          {SERIES.filter((s) => bucket[s.key] > 0).map((s) => (
            <TipRow
              key={s.key}
              label={
                <span className="flex items-center gap-1.5">
                  <Swatch color={s.color} /> {s.label}
                </span>
              }
              value={formatAmount(bucket[s.key], measure)}
            />
          ))}
          {bucket.estimated > 0 && (
            <TipRow
              label={
                <span className="flex items-center gap-1.5">
                  <Swatch color={ESTIMATED} shape="bar" /> Estimated
                </span>
              }
              value={formatAmount(bucket.estimated, measure)}
            />
          )}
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
