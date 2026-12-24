import { useQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";
import type { SeriesCounts } from "@/lib/aggregate";
import { MINUTES_PER_DAY, PROFILE_FROM_HOUR, PROFILE_MIN_WEEKS, PROFILE_TO_HOUR, type QuarterProfile } from "@/lib/averages";
import { SERIES, seriesColor } from "@/lib/products";
import { VOLUME_BINS, VOLUME_FROM_ML, VOLUME_STEP_ML } from "@/lib/recipes";
import { resolveWeek } from "@/lib/search";
import { addDays, formatDayMonth, formatShortDate, isoWeekLabel, startOfWeek } from "@/lib/time";
import type { CompareMode, PatternMode, PatternsData } from "@/lib/types/patterns";
import { cn } from "@/lib/utils";
import { MEASURE_LABEL, MEASURE_NOUN, formatAmount, formatMeasure, formatTick, type Measure } from "@/lib/volume";
import { overviewQuery } from "@/queries/overview";
import { patternsQuery } from "@/queries/patterns";
import { Columns, LegendItem, MarkerSwatch } from "./columns";
import { DateJump, Panel, PlainLink, QueryFallback, Section, Segmented, StepLink, Swatch, TipRow, fmt, fmt1, useDashboardSearch, useSearchNavigate } from "./common";
import { Heatmap, hourLabel, type HeatRow } from "./heatmap";
import { useTimelineJump } from "./use-jump";
import { VolumeByProduct } from "./patterns/volume-by-product";
import { useNear } from "./use-near";
import { ESTIMATE_NOTE, MeasureSwitch } from "./volume";

const WEEKDAY_NAMES = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/** How a single week compares with the reference. */
function comparisonText({ total, elapsed, reference, measure }: PatternsData): string {
  if (!reference) return "";
  if (elapsed === null) return `${formatMeasure(total, measure)} that week, ${formatAmount(reference.total, measure)} on average`;
  const until = `${WEEKDAY_NAMES[Math.floor(elapsed / MINUTES_PER_DAY)]} ${clock(elapsed % MINUTES_PER_DAY)}`;
  return `${formatMeasure(total, measure)} so far, ${formatAmount(reference.total, measure)} on average by ${until}`;
}

function periodText(d: PatternsData): string {
  const last = addDays(d.next, -1);
  const range = `${formatDayMonth(d.first)} – ${formatDayMonth(last)} ${last.slice(0, 4)}`;
  if (d.mode === "week") return `Week ${isoWeekLabel(d.first).slice(6)}, ${range}`;
  return `${d.weeks} complete ${d.weeks === 1 ? "week" : "weeks"}, ${range}`;
}

const HOURS = Array.from({ length: 24 }, (_, h) => h);
const pad2 = (n: number) => String(n).padStart(2, "0");
const clock = (minute: number) => `${pad2(Math.floor(minute / 60))}:${pad2(minute % 60)}`;

/** Lets a panel's chart take the height its neighbours give the row. */
const FILL = "flex flex-col [&>div:last-child]:flex [&>div:last-child]:flex-1 [&>div:last-child]:flex-col";

function Legend({ children }: { children: ReactNode }) {
  return <div className="mt-3 flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">{children}</div>;
}

function ReferenceLegend({ data, pending }: { data: PatternsData; pending?: boolean }) {
  if (!data.reference) return null;
  return (
    <Legend>
      <LegendItem mark={<Swatch color="var(--chart-1)" shape="bar" />}>{data.elapsed === null ? "That week" : "This week"}</LegendItem>
      <LegendItem mark={<MarkerSwatch />}>
        {data.reference.label}
        {data.elapsed !== null && ", to the same time"}
      </LegendItem>
      {pending && <LegendItem mark={<MarkerSwatch pending />}>Whole-day average of the days to come</LegendItem>}
    </Legend>
  );
}

const oneSeries = (value: number) => [{ key: "value", color: "var(--chart-1)", value }];

function WeekdayChart({ data }: { data: PatternsData }) {
  const { elapsed, reference, measure } = data;
  const amount = (v: number) => formatAmount(v, measure);
  const label = MEASURE_LABEL[measure];
  const average = `Average ${MEASURE_NOUN[measure]}`;
  const today = elapsed === null ? 7 : Math.floor(elapsed / MINUTES_PER_DAY);
  return (
    <>
      <Columns
        label={`${label} by weekday`}
        className="flex-1"
        integers={data.mode === "week" && !reference}
        format={(v) => formatTick(v, measure)}
        valueLabel={data.mode === "week" ? label : average}
        markerLabel={reference?.label}
        gap="40%"
        columns={WEEKDAYS.map((label, i) => ({
          key: label,
          label,
          name: data.mode === "week" ? formatShortDate(addDays(data.first, i)) : `${WEEKDAY_NAMES[i]}s`,
          segments: oneSeries(data.weekday[i]!),
          marker: i > today ? reference?.weekdayFull[i] : reference?.weekday[i],
          pending: i > today,
          tip: (
            <>
              <TipRow
                label={data.mode === "week" ? label : average}
                value={i > today ? "not yet" : amount(data.weekday[i]!)}
              />
              {reference && i <= today && (
                <TipRow
                  label={i === today ? `Average by ${clock(elapsed! % MINUTES_PER_DAY)}` : "Average"}
                  value={amount(reference.weekday[i]!)}
                />
              )}
              {reference && i >= today && today < 7 && <TipRow label="Average, whole day" value={amount(reference.weekdayFull[i]!)} />}
            </>
          ),
        }))}
      />
      <ReferenceLegend data={data} pending={today < 6} />
    </>
  );
}

function HourChart({ data }: { data: PatternsData }) {
  const { elapsed, reference, measure } = data;
  const amount = (v: number) => formatAmount(v, measure);
  const label = MEASURE_LABEL[measure];
  const average = `Average ${MEASURE_NOUN[measure]}`;
  const isPending = (h: number) => elapsed !== null && elapsed < h * 60;
  return (
    <>
      <Columns
        label={`${label} by hour`}
        className="flex-1"
        integers={data.mode === "week" && !reference}
        format={(v) => formatTick(v, measure)}
        valueLabel={data.mode === "week" ? label : `${average} per week`}
        markerLabel={reference?.label}
        columns={HOURS.map((h) => ({
          key: String(h),
          label: h % 3 === 0 ? pad2(h) : undefined,
          name: `${hourLabel(h)}–${hourLabel(h + 1)}`,
          segments: oneSeries(data.hour[h]!),
          marker: isPending(h) ? undefined : reference?.hour[h],
          pending: isPending(h),
          tip: (
            <>
              <TipRow label={data.mode === "week" ? label : "Average per week"} value={isPending(h) ? "not yet" : amount(data.hour[h]!)} />
              {reference && !isPending(h) && <TipRow label="Average" value={amount(reference.hour[h]!)} />}
            </>
          ),
        }))}
      />
      <ReferenceLegend data={data} />
    </>
  );
}

const fmt2 = new Intl.NumberFormat("en-GB", { maximumFractionDigits: 2 });

function QuarterChart({ profile, measure }: { profile: QuarterProfile; measure: Measure }) {
  const at = (slot: number) => clock(PROFILE_FROM_HOUR * 60 + slot * 15);
  return (
    <Columns
      label={`Average ${MEASURE_NOUN[measure]} per quarter hour of a workday`}
      className="flex-1"
      integers={false}
      format={(v) => formatTick(v, measure)}
      valueLabel={`Average ${MEASURE_NOUN[measure]}`}
      gap="2px"
      columns={profile.slots.map((v, i) => ({
        key: String(i),
        label: i % 8 === 0 ? pad2(PROFILE_FROM_HOUR + i / 4) : undefined,
        name: `${at(i)}–${at(i + 1)}`,
        segments: oneSeries(v),
        tip: <TipRow label="Average per workday" value={measure === "ml" ? formatAmount(v, measure) : fmt2.format(v)} />,
      }))}
    />
  );
}

/** The busiest quarter hours before and after noon. */
function peaks({ slots }: QuarterProfile): string {
  const noon = (12 - PROFILE_FROM_HOUR) * 4;
  const start = (xs: number[], offset: number) => clock(PROFILE_FROM_HOUR * 60 + (offset + xs.indexOf(Math.max(...xs))) * 15);
  return `Busiest quarter hours start at ${start(slots.slice(0, noon), 0)} and ${start(slots.slice(noon), noon)}.`;
}

function TimeOfDay({ data }: { data: PatternsData }) {
  const { slot } = useDashboardSearch();
  const profile = slot === "15" ? data.quarters : null;
  const why = `Needs a period of at least ${PROFILE_MIN_WEEKS} weeks, so that it shows the office and not single people`;
  const noun = MEASURE_NOUN[data.measure];
  let note = `Average ${noun} per week in each hour, over complete days.`;
  if (profile) {
    note = `Average ${noun} per 15 minutes, Monday to Friday, over the complete days of ${data.weeks} weeks. ${peaks(profile)} The ${percent(profile.outside)} of ${noun} before ${clock(PROFILE_FROM_HOUR * 60)} or after ${clock(PROFILE_TO_HOUR * 60)} are left out.`;
  } else if (slot === "15") note = `Shown by hour. 15 minutes: ${why.charAt(0).toLowerCase()}${why.slice(1)}.`;
  else if (data.mode === "week") note = data.elapsed === null ? `${MEASURE_LABEL[data.measure]} that week in each hour.` : `${MEASURE_LABEL[data.measure]} this week so far in each hour.`;
  return (
    <Panel
      title="By time of day"
      note={note}
      className={cn(FILL, "relative")}
    >
      <div className="mb-3 self-start">
        {data.quarters ? (
          <Segmented
            label="Column width"
            items={[
              { key: "60", label: "1 hour", active: !profile, update: { slot: undefined } },
              { key: "15", label: "15 minutes", active: profile !== null, update: { slot: "15" } },
            ]}
          />
        ) : (
          <div role="group" aria-label="Column width" className="inline-flex rounded-md border bg-card p-0.5 text-sm">
            <span className="rounded-[5px] bg-secondary px-2.5 py-1 font-medium text-foreground">1 hour</span>
            <span aria-disabled="true" title={why} className="px-2.5 py-1 text-muted-foreground opacity-50">
              15 minutes
            </span>
          </div>
        )}
      </div>
      {profile ? <QuarterChart profile={profile} measure={data.measure} /> : <HourChart data={data} />}
    </Panel>
  );
}

function percent(share: number): string {
  if (share > 0 && share < 0.005) return "<1%";
  return `${Math.round(share * 100)}%`;
}

const MIX_COLUMNS = "grid grid-cols-[7rem_minmax(0,1fr)_2.5rem_2.5rem_2.25rem] items-center gap-x-2 sm:grid-cols-[10rem_minmax(0,1fr)_2.75rem_2.75rem_2.5rem]";

function ProductMix({ data }: { data: PatternsData }) {
  if (!data.brews) return <p className="text-sm text-muted-foreground">No brews.</p>;
  const max = Math.max(...data.mix.map((m) => m.cups));
  return (
    <div role="table" aria-label="Product mix" className="text-sm">
      <div role="row" className={cn(MIX_COLUMNS, "pb-1.5 text-xs text-muted-foreground")}>
        <span role="columnheader">Product</span>
        <span role="columnheader" className="col-start-3 text-right">Brews</span>
        <span role="columnheader" className="text-right">Cups</span>
        <span role="columnheader" className="text-right">Share</span>
      </div>
      <div className="space-y-1.5">
        {data.mix.map((m) => (
          <div role="row" key={m.code} className={MIX_COLUMNS}>
            <span role="cell" className="flex min-w-0 items-center gap-2">
              <Swatch color={seriesColor(m.code)} />
              <span className="min-w-0 leading-tight">{m.name}</span>
            </span>
            <span aria-hidden className="flex h-2.5 overflow-hidden rounded-r-[4px]" style={{ width: `${(m.cups / max) * 100}%`, minWidth: 2 }}>
              <span className="h-full" style={{ flex: m.n, background: seriesColor(m.code) }} />
              {m.cups > m.n && <span className="h-full opacity-40" style={{ flex: m.cups - m.n, background: seriesColor(m.code) }} />}
            </span>
            <span role="cell" className="text-right text-xs tabular-nums">{fmt.format(m.n)}</span>
            <span role="cell" className="text-right text-xs tabular-nums">{fmt.format(m.cups)}</span>
            <span role="cell" className="text-right text-xs tabular-nums text-muted-foreground">{percent(m.n / data.brews)}</span>
          </div>
        ))}
      </div>
    </div>
  );
}

function seriesSegments(counts: SeriesCounts) {
  return SERIES.map((s) => ({ key: s.key, color: s.color, value: counts[s.key] }));
}

function SeriesRows({ counts, unit }: { counts: SeriesCounts; unit: string }) {
  const present = SERIES.filter((s) => counts[s.key] > 0);
  return (
    <>
      <TipRow label={unit} value={fmt.format(present.reduce((a, s) => a + counts[s.key], 0))} />
      {present.map((s) => (
        <TipRow
          key={s.key}
          label={
            <span className="flex items-center gap-1.5">
              <Swatch color={s.color} /> {s.label}
            </span>
          }
          value={fmt.format(counts[s.key])}
        />
      ))}
    </>
  );
}

function VolumeChart({ volume }: { volume: PatternsData["volume"] }) {
  const used = SERIES.filter((s) => volume.bins.some((b) => b[s.key] > 0));
  return (
    <>
      <Columns
        label="Volume per cup"
        className="flex-1"
        valueLabel="Cups"
        gap="2px"
        columns={volume.bins.map((counts, i) => {
          const from = VOLUME_FROM_ML + i * VOLUME_STEP_ML;
          const last = i === VOLUME_BINS - 1;
          return {
            key: String(from),
            label: (from - VOLUME_FROM_ML) % 40 === 0 ? String(from) : undefined,
            name: last ? `${from} ml or more` : `${from}–${from + VOLUME_STEP_ML - 1} ml`,
            segments: seriesSegments(counts),
            tip: <SeriesRows counts={counts} unit="Cups" />,
          };
        })}
      />
      <Legend>
        {used.map((s) => (
          <LegendItem key={s.key} mark={<Swatch color={s.color} shape="bar" />}>
            {s.label}
            {volume.usual[s.key] !== undefined && (
              <span className="tabular-nums text-foreground">{fmt1.format(volume.usual[s.key]!)} ml</span>
            )}
          </LegendItem>
        ))}
      </Legend>
    </>
  );
}

function StrengthChart({ strength }: { strength: PatternsData["strength"] }) {
  return (
    <Columns
      label="Strength per shot"
      className="flex-1"
      valueLabel="Brews"
      columns={strength.bins.map((counts, i) => {
        const beans = (i + 1) / 2;
        return {
          key: String(beans),
          label: Number.isInteger(beans) ? String(beans) : undefined,
          name: `${fmt1.format(beans)} ${beans <= 1 ? "bean" : "beans"}`,
          segments: seriesSegments(counts),
          tip: <SeriesRows counts={counts} unit="Brews" />,
        };
      })}
    />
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
  const { pmode = "week", week, cmp = "12w", measure } = useDashboardSearch();
  const query = useQuery({ ...patternsQuery({ pmode, week, cmp, measure }), enabled: useNear() });
  const { data } = query;
  return (
    <Section
      id="patterns"
      title="When people drink coffee"
      busy={query.isPlaceholderData}
      description={data ? <span className="font-medium text-foreground">{periodText(data)}</span> : null}
      controls={
        <>
          <MeasureSwitch />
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
            {data && <span className={cn("tabular-nums transition-opacity", query.isPlaceholderData && "opacity-50 delay-100")}>{comparisonText(data)}</span>}
          </div>
        )
      }
    >
      {data ? <PatternPanels data={data} /> : <QueryFallback query={query} section="patterns" />}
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

function DayLabel({ date, pending }: { date: string; pending: boolean }) {
  const jump = useTimelineJump();
  if (pending) return formatShortDate(date);
  return (
    <button type="button" onClick={() => jump("day", date)} className="cursor-pointer underline-offset-2 hover:text-foreground hover:underline">
      {formatShortDate(date)}
    </button>
  );
}

function PatternPanels({ data }: { data: PatternsData }) {
  const isWeek = data.mode === "week";
  const averaged = !isWeek;
  const { measure } = data;
  const max = Math.max(0, ...data.grid.flat());
  const activeHours = HOURS.filter((h) => data.grid.some((row) => row[h]! > 0));
  const lo = Math.min(7, ...activeHours);
  const hi = Math.max(20, ...activeHours.map((h) => h + 1));
  const jump = useTimelineJump();
  const dateOf = (row: HeatRow) => addDays(data.first, Number(row.key));
  const isPending = (row: HeatRow, hour: number) =>
    data.elapsed !== null && data.elapsed < Number(row.key) * MINUTES_PER_DAY + hour * 60;
  return (
    <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
      <Panel
        title="Hour by weekday"
        note={
          <>
            {averaged
              ? `${formatMeasure(data.total, measure)} in ${data.weeks} weeks. Colours show the sum over the period.`
              : "Select a day or a cell to open that day in the timeline."}
            <span className="block">{ESTIMATE_NOTE}</span>
          </>
        }
        className="lg:col-span-2"
      >
        <div className="overflow-x-auto">
          <div className="min-w-[18rem]">
            <Heatmap
              rows={data.grid.map((cells, i) => ({
                key: String(i),
                label: isWeek ? <DayLabel date={addDays(data.first, i)} pending={isPending({ key: String(i), label: "", cells }, 0)} /> : WEEKDAYS[i],
                cells,
                total: isPending({ key: String(i), label: "", cells }, 0) ? "–" : formatAmount(cells.reduce((a, b) => a + b, 0), measure),
              }))}
              lo={lo}
              hi={hi}
              max={max}
              format={(v) => formatAmount(v, measure)}
              unit={MEASURE_NOUN[measure]}
              totalHeader="total"
              isPending={isPending}
              onSelect={isWeek ? (row) => jump("day", dateOf(row)) : undefined}
              describe={(row, h, v) => (
                <div>
                  <div className="font-medium">
                    {isWeek ? formatShortDate(dateOf(row)) : `${WEEKDAY_NAMES[Number(row.key)]}s`}, {hourLabel(h)}–{hourLabel(h + 1)}
                  </div>
                  <TipRow label={averaged ? `${MEASURE_LABEL[measure]} in ${data.weeks} weeks` : MEASURE_LABEL[measure]} value={isPending(row, h) ? "not yet" : formatAmount(v, measure)} />
                </div>
              )}
            />
          </div>
        </div>
      </Panel>
      <TimeOfDay data={data} />
      <Panel
        title="By weekday"
        note={averaged ? `Average ${MEASURE_NOUN[measure]} per day, over the complete days of ${data.weeks} weeks.` : `${MEASURE_LABEL[measure]} on each day of ${data.elapsed === null ? "that" : "this"} week.`}
        className={FILL}
      >
        <WeekdayChart data={data} />
      </Panel>
      <Panel title="Product mix" note="Share is of brews. The paler part of a bar is the second cup of a double.">
        <ProductMix data={data} />
      </Panel>
      <Panel
        title="Volume by product"
        note="Each product's share of the brews next to its share of the litres. A bar that passes its ring means a bigger pour than average."
      >
        {data.brews > 0 ? <VolumeByProduct products={data.products} /> : <p className="text-sm text-muted-foreground">No brews.</p>}
      </Panel>
      <div className="grid gap-3 md:grid-cols-2 lg:col-span-2">
        <Panel
          title="Volume per cup"
          className={FILL}
          note={
            data.volume.cups
              ? `${fmt.format(data.volume.cups)} cups with a known volume, in ${VOLUME_STEP_ML} ml steps, without pots and hot water. The legend gives each product's most common size.`
              : "No volume recorded in this period."
          }
        >
          {data.volume.cups > 0 && <VolumeChart volume={data.volume} />}
        </Panel>
        <Panel
          title="Strength per shot"
          className={FILL}
          note={
            data.strength.brews
              ? `${fmt.format(data.strength.brews)} brews, in beans on the machine's scale. Among the doubles only 2 Coffee specials report one, so ${percent(data.strength.doublesWithout / data.brews)} of all brews are missing here.`
              : "No strength recorded in this period."
          }
        >
          {data.strength.brews > 0 && <StrengthChart strength={data.strength} />}
        </Panel>
      </div>
    </div>
  );
}
