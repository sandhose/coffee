import { useQuery } from "@tanstack/react-query";
import { Bar, BarChart, CartesianGrid, XAxis, YAxis } from "recharts";
import { SERIES } from "@/lib/products";
import { addDays, formatDayMonth, formatShortDate } from "@/lib/time";
import type { DailyData } from "@/lib/types/daily";
import { dailyQuery } from "@/queries/daily";
import { ChartContainer, ChartTooltip, ChartTooltipContent, type ChartConfig } from "./ui/chart";
import { QueryFallback, Section, Segmented, Swatch, fmt, useDashboardSearch } from "./common";

const config = Object.fromEntries(SERIES.map((s) => [s.key, { label: s.label, color: s.color }])) satisfies ChartConfig;

function averageText(data: DailyData): string {
  const total = data.buckets.reduce((a, b) => a + b.total, 0);
  const days = data.buckets.length * (data.unit === "week" ? 7 : 1);
  return `${fmt.format(total)} brews, ${fmt.format(Math.round((total / Math.max(1, days)) * 10) / 10)} a day on average`;
}

export function DailyChart() {
  const { range = "30" } = useDashboardSearch();
  const query = useQuery(dailyQuery({ range }));
  const { data } = query;
  return (
    <Section
      title={data?.unit === "week" ? "Brews per week" : "Brews per day"}
      description={data && averageText(data)}
      busy={query.isPlaceholderData}
      controls={
        <Segmented
          label="Range"
          items={[
            { key: "30", label: "30 days", active: range === "30", update: { range: undefined } },
            { key: "90", label: "90 days", active: range === "90", update: { range: "90" } },
            { key: "all", label: "All", active: range === "all", update: { range: "all" } },
          ]}
        />
      }
    >
      {data ? <DailyBars data={data} /> : <QueryFallback query={query} />}
    </Section>
  );
}

function DailyBars({ data }: { data: DailyData }) {
  const label = (date: string) =>
    data.unit === "week" ? `Week of ${formatShortDate(date)}` : formatShortDate(date);
  return (
    <div className="rounded-xl border bg-card p-4">
      <ChartContainer config={config} className="aspect-auto h-[260px] w-full">
        <BarChart data={data.buckets} margin={{ top: 4, right: 4, left: 0, bottom: 0 }} barCategoryGap="20%">
          <CartesianGrid vertical={false} stroke="var(--grid)" />
          <XAxis
            dataKey="date"
            tickLine={false}
            axisLine={{ stroke: "var(--baseline)" }}
            tickMargin={6}
            minTickGap={24}
            tickFormatter={(d: string) => formatDayMonth(d)}
          />
          <YAxis tickLine={false} axisLine={false} allowDecimals={false} width={32} />
          <ChartTooltip
            cursor={{ fill: "var(--muted)", opacity: 0.6 }}
            content={
              <ChartTooltipContent
                labelFormatter={(_, payload) => {
                  const d = payload?.[0]?.payload?.date as string | undefined;
                  if (!d) return "";
                  const b = data.buckets.find((x) => x.date === d);
                  return `${label(d)}${data.unit === "week" ? ` – ${formatShortDate(addDays(d, 6))}` : ""} · ${b?.total ?? 0} brews`;
                }}
              />
            }
          />
          {SERIES.map((s) => (
            <Bar
              key={s.key}
              dataKey={s.key}
              stackId="brews"
              fill={`var(--color-${s.key})`}
              stroke="var(--card)"
              strokeWidth={1}
              maxBarSize={24}
              isAnimationActive={false}
            />
          ))}
        </BarChart>
      </ChartContainer>
      <div className="mt-2 flex flex-wrap justify-center gap-x-4 gap-y-1 text-xs text-muted-foreground">
        {SERIES.map((s) => (
          <span key={s.key} className="flex items-center gap-1.5">
            <Swatch color={s.color} shape="bar" /> {s.label}
          </span>
        ))}
      </div>
    </div>
  );
}
