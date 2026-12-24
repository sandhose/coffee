import { useSuspenseQuery } from "@tanstack/react-query";
import { useId } from "react";
import { Area, CartesianGrid, ComposedChart, Line, ReferenceArea, ReferenceLine, XAxis, YAxis } from "recharts";
import { LegendItem } from "@/components/columns";
import { Swatch, TipRow, useTip } from "@/components/common";
import { ChartContainer, ChartTooltip } from "@/components/ui/chart";
import { ESTIMATED, EstimatedPattern, Legend, tipProps } from "@/components/volume";
import { formatDate } from "@/lib/time";
import { formatLitres, mlOf } from "@/lib/volume";
import { volumeDaysQuery, type VolumeDays } from "@/server/lab/volume";

export const meta = {
  title: "Litres since August",
  blurb: "Every litre poured so far. The steeper the line, the more coffee; the bars below give the pace of each month.",
};

const monthFmt = new Intl.DateTimeFormat("en-GB", { timeZone: "UTC", month: "short" });
const monthName = (date: string) => monthFmt.format(new Date(`${date}T00:00:00Z`));

interface Point {
  date: string;
  day: number;
  recorded: number;
  estimated: number;
  total: number;
}

function runningTotals(days: VolumeDays["days"]): Point[] {
  let recorded = 0;
  let estimated = 0;
  return days.map((d) => {
    recorded += d.recorded;
    estimated += d.estimated;
    return { date: d.date, day: mlOf(d), recorded, estimated, total: recorded + estimated };
  });
}

export function Variant() {
  const { data } = useSuspenseQuery(volumeDaysQuery());
  const estimatedFill = `estimated-${useId().replace(/[^\w-]/g, "")}`;
  const points = runningTotals(data.days);
  const last = points.at(-1)!;
  const { loaner } = data;
  const monthStarts = data.months.map((m) => m.date).filter((d) => d > points[0]!.date);
  return (
    <div className="space-y-3">
      <p className="text-sm tabular-nums text-muted-foreground">
        <span className="font-medium text-foreground">{formatLitres(last.total)}</span> so far, {formatLitres(last.estimated)} of it estimated
      </p>
      <ChartContainer config={{}} className="aspect-auto h-[240px] w-full">
        <ComposedChart data={points} margin={{ top: 8, right: 8, left: 0, bottom: 0 }}>
          <defs>
            <EstimatedPattern id={estimatedFill} />
          </defs>
          {loaner && <ReferenceArea x1={loaner.first} x2={loaner.last} fill="var(--muted)" stroke="var(--muted-foreground)" strokeDasharray="3 3" />}
          <CartesianGrid vertical={false} stroke="var(--grid)" />
          {monthStarts.map((d) => (
            <ReferenceLine key={d} x={d} stroke="var(--baseline)" />
          ))}
          <XAxis dataKey="date" ticks={monthStarts} interval={0} tickLine={false} axisLine={{ stroke: "var(--baseline)" }} tickMargin={6} tickFormatter={(d: string) => `1 ${monthName(d)}`} />
          <YAxis tickLine={false} axisLine={false} width={44} tickFormatter={(v: number) => formatLitres(v, 0)} />
          <ChartTooltip
            cursor={{ stroke: "var(--muted-foreground)" }}
            isAnimationActive={false}
            content={({ active, label }) => {
              const p = active ? points.find((q) => q.date === label) : undefined;
              return p ? (
                <div className="w-48 rounded-lg border bg-popover px-3 py-2 text-xs text-popover-foreground shadow-lg">
                  <div className="font-medium">{formatDate(p.date)}</div>
                  <TipRow label="Since the start" value={formatLitres(p.total)} />
                  <TipRow label="of which estimated" value={formatLitres(p.estimated)} />
                  <TipRow label={p.date === data.today ? "Today so far" : "That day"} value={formatLitres(p.day, 2)} />
                </div>
              ) : null;
            }}
          />
          <Area dataKey="recorded" stackId="ml" type="linear" stroke="none" fill="var(--chart-1)" fillOpacity={0.25} activeDot={false} isAnimationActive={false} />
          <Area dataKey="estimated" stackId="ml" type="linear" stroke="none" fill={`url(#${estimatedFill})`} fillOpacity={1} activeDot={false} isAnimationActive={false} />
          <Line dataKey="total" type="linear" stroke="var(--chart-1)" strokeWidth={2} dot={false} activeDot={{ r: 4, strokeWidth: 2, stroke: "var(--card)" }} isAnimationActive={false} />
        </ComposedChart>
      </ChartContainer>
      <Legend>
        <LegendItem mark={<Swatch color="color-mix(in srgb, var(--chart-1) 25%, transparent)" shape="bar" />}>Recorded</LegendItem>
        <LegendItem mark={<Swatch color={ESTIMATED} shape="bar" />}>Estimated</LegendItem>
        {loaner && (
          <LegendItem mark={<span aria-hidden className="inline-block h-2.5 w-3 border border-dashed border-muted-foreground bg-muted" />}>
            Loaner machine, estimated only
          </LegendItem>
        )}
      </Legend>
      <Months data={data} />
    </div>
  );
}

function Months({ data: { months, today } }: { data: VolumeDays }) {
  const tip = useTip();
  const max = Math.max(1, ...months.map((m) => m.workdays?.mean ?? 0));
  return (
    <div ref={tip.ref} className="relative">
      <div className="mb-1 text-xs text-muted-foreground">Litres per workday, by month</div>
      <div className="space-y-1 text-xs tabular-nums">
        {months.map((m) => {
          const name = monthName(m.date);
          const mean = m.workdays?.mean ?? 0;
          const running = m.date.slice(0, 7) === today.slice(0, 7);
          return (
            <div
              key={m.date}
              tabIndex={0}
              className="grid grid-cols-[2rem_minmax(0,1fr)_3.5rem] items-center gap-2 rounded-[3px]"
              {...tipProps(
                tip,
                <>
                  <div className="font-medium">
                    {name}
                    {running && ", so far"}
                  </div>
                  <TipRow label="Per workday" value={formatLitres(mean, 2)} />
                  <TipRow label="Complete workdays" value={m.workdays?.days ?? 0} />
                  <TipRow label="Whole month" value={formatLitres(mlOf(m))} />
                  <TipRow label="of which estimated" value={formatLitres(m.estimated)} />
                </>,
                `${name}: ${formatLitres(mean, 2)} per workday, ${formatLitres(mlOf(m))} in all`,
              )}
            >
              <span className="text-muted-foreground">{name}</span>
              <span className="h-3 rounded-r-[3px]" style={{ width: `${(mean / max) * 100}%`, background: "var(--chart-1)" }} />
              <span className="text-right">{formatLitres(mean)}</span>
            </div>
          );
        })}
      </div>
      {tip.node}
    </div>
  );
}
