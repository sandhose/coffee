import { useQuery } from "@tanstack/react-query";
import { Bar, BarChart, CartesianGrid, ComposedChart, Line, XAxis, YAxis } from "recharts";
import { seriesColor } from "@/lib/products";
import { addDays, formatDayMonth, formatShortDate, isoWeekLabel, startOfWeek } from "@/lib/time";
import type { CompareMode, PatternMode, PatternsData } from "@/lib/types/patterns";
import { resolveWeek } from "@/lib/search";
import { overviewQuery } from "@/queries/overview";
import { patternsQuery } from "@/queries/patterns";
import { ChartContainer, ChartLegend, ChartLegendContent, ChartTooltip, ChartTooltipContent, type ChartConfig } from "./ui/chart";
import { DateJump, Panel, PlainLink, QueryFallback, Section, Segmented, StepLink, Swatch, TipRow, fmt, fmt1, useDashboardSearch, useSearchNavigate } from "./common";
import { Heatmap, hourLabel } from "./heatmap";
import { cn } from "@/lib/utils";

const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

function periodText(d: PatternsData): string {
  const last = addDays(d.next, -1);
  const range = `${formatDayMonth(d.first)} – ${formatDayMonth(last)} ${last.slice(0, 4)}`;
  if (d.mode === "week") return `Week ${isoWeekLabel(d.first).slice(6)}, ${range}`;
  return `${d.weeks} complete ${d.weeks === 1 ? "week" : "weeks"}, ${range}`;
}

function CompareChart({
  values,
  reference,
  labels,
  averaged,
  height = 200,
}: {
  values: number[];
  reference: { label: string; values: number[] } | null;
  labels: string[];
  averaged: boolean;
  height?: number;
}) {
  const config = {
    value: { label: averaged ? "Brews per week" : "Brews", color: "var(--chart-1)" },
    avg: { label: reference?.label ?? "", color: "var(--muted-foreground)" },
  } satisfies ChartConfig;
  const rows = values.map((v, i) => ({ label: labels[i], value: v, avg: reference?.values[i] }));
  return (
    <ChartContainer config={config} className="aspect-auto w-full" style={{ height }}>
      <ComposedChart data={rows} margin={{ top: 4, right: 4, left: 0, bottom: 0 }} barCategoryGap="18%">
        <CartesianGrid vertical={false} stroke="var(--grid)" />
        <XAxis dataKey="label" tickLine={false} axisLine={{ stroke: "var(--baseline)" }} tickMargin={6} interval="preserveStartEnd" minTickGap={8} />
        <YAxis tickLine={false} axisLine={false} width={32} allowDecimals={averaged || reference !== null} />
        <ChartTooltip cursor={{ fill: "var(--muted)", opacity: 0.6 }} content={<ChartTooltipContent />} />
        {reference && <ChartLegend content={<ChartLegendContent />} />}
        <Bar dataKey="value" fill="var(--color-value)" radius={[4, 4, 0, 0]} maxBarSize={24} isAnimationActive={false} />
        {reference && (
          <Line
            dataKey="avg"
            type="monotone"
            stroke="var(--color-avg)"
            strokeOpacity={0.7}
            strokeWidth={2}
            dot={false}
            activeDot={{ r: 4, strokeWidth: 2, stroke: "var(--card)" }}
            isAnimationActive={false}
          />
        )}
      </ComposedChart>
    </ChartContainer>
  );
}

function Histogram({ rows, unit }: { rows: { label: string; n: number }[]; unit: string }) {
  const config = { n: { label: unit, color: "var(--chart-1)" } } satisfies ChartConfig;
  return (
    <ChartContainer config={config} className="aspect-auto h-[180px] w-full">
      <BarChart data={rows} margin={{ top: 4, right: 4, left: 0, bottom: 0 }} barCategoryGap="12%">
        <CartesianGrid vertical={false} stroke="var(--grid)" />
        <XAxis dataKey="label" tickLine={false} axisLine={{ stroke: "var(--baseline)" }} tickMargin={6} interval="preserveStartEnd" minTickGap={6} />
        <YAxis tickLine={false} axisLine={false} width={32} allowDecimals={false} />
        <ChartTooltip cursor={{ fill: "var(--muted)", opacity: 0.6 }} content={<ChartTooltipContent />} />
        <Bar dataKey="n" fill="var(--color-n)" radius={[4, 4, 0, 0]} maxBarSize={24} isAnimationActive={false} />
      </BarChart>
    </ChartContainer>
  );
}

function ProductMix({ mix }: { mix: PatternsData["mix"] }) {
  const total = mix.reduce((a, m) => a + m.n, 0);
  if (!total) return <p className="text-sm text-muted-foreground">No brews.</p>;
  const max = mix[0]?.n ?? 1;
  return (
    <ul className="space-y-1.5 text-sm">
      {mix.map((m) => (
        <li key={m.code} className="grid grid-cols-[minmax(6rem,9rem)_1fr_auto] items-center gap-2">
          <span className="flex items-center gap-2 truncate">
            <Swatch color={seriesColor(m.code)} />
            <span className="truncate">{m.name}</span>
          </span>
          <span className="h-2.5 rounded-r-[4px]" style={{ width: `${Math.max(1, (m.n / max) * 100)}%`, background: seriesColor(m.code) }} />
          <span className="w-20 text-right text-xs tabular-nums text-muted-foreground">
            {fmt.format(m.n)} · {m.n / total < 0.005 ? "<1" : Math.round((m.n / total) * 100)}%
          </span>
        </li>
      ))}
    </ul>
  );
}

const MODES: { key: PatternMode; label: string }[] = [
  { key: "week", label: "One week" },
  { key: "4w", label: "4 weeks" },
  { key: "12w", label: "12 weeks" },
  { key: "all", label: "All time" },
];

const COMPARISONS: { key: CompareMode; label: string }[] = [
  { key: "12w", label: "12-week avg" },
  { key: "all", label: "All-time avg" },
  { key: "none", label: "None" },
];

export function Patterns() {
  const { pmode = "week", week, cmp = "12w" } = useDashboardSearch();
  const query = useQuery(patternsQuery({ pmode, week, cmp }));
  const { data } = query;
  return (
    <Section
      id="patterns"
      title="When people drink coffee"
      busy={query.isPlaceholderData}
      description={data && <span className="font-medium text-foreground">{periodText(data)}</span>}
      controls={
        <>
          <Segmented
            label="Period"
            items={MODES.map((m) => ({
              ...m,
              active: pmode === m.key,
              update: { pmode: m.key === "week" ? undefined : m.key },
            }))}
          />
          {pmode === "week" && <WeekControls week={week} />}
        </>
      }
      toolbar={
        pmode === "week" && (
          <div className="flex flex-wrap items-center gap-2 text-sm text-muted-foreground">
            <span>Compare with</span>
            <Segmented
              label="Compare with"
              items={COMPARISONS.map((c) => ({
                ...c,
                active: cmp === c.key,
                update: { cmp: c.key === "12w" ? undefined : c.key },
              }))}
            />
          </div>
        )
      }
    >
      {data ? <PatternPanels data={data} /> : <QueryFallback query={query} />}
    </Section>
  );
}

function WeekControls({ week }: { week: string | undefined }) {
  const navigate = useSearchNavigate();
  const { data: overview } = useQuery(overviewQuery());
  if (!overview) return null;
  const { today, firstDate } = overview;
  const thisMonday = startOfWeek(today);
  const firstMonday = firstDate ? startOfWeek(firstDate) : thisMonday;
  const monday = resolveWeek(week, today);
  const weekLabel = (d: string) => (d === thisMonday ? undefined : isoWeekLabel(d));
  return (
    <>
      <StepLink
        direction="prev"
        label="Previous week"
        disabled={monday <= firstMonday}
        update={{ week: isoWeekLabel(addDays(monday, -7)) }}
      />
      <PlainLink
        update={{ week: undefined }}
        className={cn(
          "inline-flex h-8 items-center rounded-md border bg-card px-2.5 text-sm hover:bg-secondary",
          monday === thisMonday && "pointer-events-none opacity-40",
        )}
      >
        This week
      </PlainLink>
      <StepLink
        direction="next"
        label="Next week"
        disabled={monday >= thisMonday}
        update={{ week: weekLabel(addDays(monday, 7)) }}
      />
      <DateJump
        label="Jump to the week containing a date"
        value={monday}
        min={firstDate ?? undefined}
        max={today}
        onPick={(d) => navigate({ week: weekLabel(startOfWeek(d)) })}
      />
    </>
  );
}

function PatternPanels({ data }: { data: PatternsData }) {
  const isWeek = data.mode === "week";
  const averaged = !isWeek;
  const max = Math.max(0, ...data.grid.flat());
  const unitNote = averaged ? "Average brews per week." : "Brews that week.";
  return (
    <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
      <Panel
        title="Hour by weekday"
        note={`${fmt.format(data.total)} brews in the period${averaged ? ` (${fmt1.format(data.total / data.weeks)} a week)` : ""}.`}
        className="lg:col-span-2"
      >
        <div className="overflow-x-auto">
          <div className="min-w-[26rem]">
            <Heatmap
              rows={data.grid.map((cells, i) => ({
                key: String(i),
                label: isWeek ? formatShortDate(addDays(data.first, i)) : WEEKDAYS[i],
                cells,
                total: fmt.format(cells.reduce((a, b) => a + b, 0)),
              }))}
              lo={0}
              hi={24}
              max={max}
              totalHeader="total"
              describe={(row, h, v) => (
                <div>
                  <div className="font-medium">
                    {isWeek ? formatShortDate(addDays(data.first, Number(row.key))) : `${WEEKDAYS[Number(row.key)]}s`}, {hourLabel(h)}–{hourLabel(h + 1)}
                  </div>
                  <TipRow label="Brews" value={v} />
                  {averaged && <TipRow label="Per week" value={fmt1.format(v / data.weeks)} />}
                </div>
              )}
            />
          </div>
        </div>
      </Panel>
      <Panel title="By hour" note={unitNote}>
        <CompareChart
          values={data.hour}
          labels={Array.from({ length: 24 }, (_, h) => String(h).padStart(2, "0"))}
          reference={data.reference && { label: data.reference.label, values: data.reference.hour }}
          averaged={averaged}
        />
      </Panel>
      <Panel title="By weekday" note={unitNote}>
        <CompareChart
          values={data.weekday}
          labels={WEEKDAYS}
          reference={data.reference && { label: data.reference.label, values: data.reference.weekday }}
          averaged={averaged}
        />
      </Panel>
      <Panel title="Product mix" note="Share of brews in the period.">
        <ProductMix mix={data.mix} />
      </Panel>
      <div className="grid gap-3">
        <Panel
          title="Volume"
          note={data.volumeKnown ? `${fmt.format(data.volumeKnown)} brews with a known volume, in 20 ml steps.` : "No volume recorded in this period."}
        >
          {data.volumeKnown > 0 && (
            <Histogram
              unit="Brews"
              rows={Array.from({ length: 16 }, (_, b) => ({
                label: b === 15 ? "300+" : String(b * 20),
                n: data.volume.find((v) => v.bin === b)?.n ?? 0,
              }))}
            />
          )}
        </Panel>
        <Panel
          title="Strength"
          note={
            data.strengthKnown
              ? `${fmt.format(data.strengthKnown)} brews with a known strength, in beans summed over shots.`
              : "No strength recorded in this period."
          }
        >
          {data.strengthKnown > 0 && (
            <Histogram
              unit="Brews"
              rows={(() => {
                const top = Math.max(5, ...data.strength.map((s) => s.beans));
                const out = [];
                for (let b = 0.5; b <= top; b += 0.5) {
                  out.push({ label: fmt1.format(b), n: data.strength.find((s) => s.beans === b)?.n ?? 0 });
                }
                return out;
              })()}
            />
          )}
        </Panel>
      </div>
    </div>
  );
}
