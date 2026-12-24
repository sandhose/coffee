import { useQuery } from "@tanstack/react-query";
import type { StatusSegment } from "@/lib/aggregate";
import { SERIES, STATUS_LABEL, seriesColor, seriesOf, type MachineStatus } from "@/lib/products";
import {
  addDays,
  formatClock,
  formatDate,
  formatPeriod,
  formatShortDate,
  formatWeekdayDay,
  localParts,
  midnightUtc,
  periodOf,
  shiftAnchor,
  type Zoom,
} from "@/lib/time";
import type { EventItem } from "@/lib/types/event";
import type { TimelineData } from "@/lib/types/timeline";
import { resolveAnchor } from "@/lib/search";
import { cn } from "@/lib/utils";
import { overviewQuery } from "@/queries/overview";
import { timelineQuery } from "@/queries/timeline";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "./ui/table";
import {
  DateJump,
  PlainLink,
  QueryFallback,
  Section,
  Segmented,
  StepLink,
  Swatch,
  TipRow,
  fmt,
  fmt1,
  useDashboardSearch,
  useSearchNavigate,
  useTip,
} from "./common";
import { Heatmap, hourLabel } from "./heatmap";
import { STATUS_COLOR } from "./overview";

const DAY_S = 86_400;

/** Hours shown on the time-of-day axis: at least 07h-20h, widened to fit every event. */
function hourRange(items: { ts: number }[]): [number, number] {
  let lo = 7;
  let hi = 20;
  for (const e of items) {
    const h = localParts(e.ts).hour;
    lo = Math.min(lo, h);
    hi = Math.max(hi, h + 1);
  }
  return [lo, hi];
}

function pct(secondOfDay: number, lo: number, hi: number): number {
  return ((secondOfDay - lo * 3600) / ((hi - lo) * 3600)) * 100;
}

export function eventTime(e: EventItem): string {
  return `${e.approx ? "~" : ""}${formatClock(e.ts, e.exact && !e.approx)}`;
}

function EventDetails({ e, withDate }: { e: EventItem; withDate: boolean }) {
  return (
    <div className="space-y-0.5">
      <div className="flex items-center gap-2 font-medium">
        {e.care ? <Swatch color="" shape="diamond" /> : <Swatch color={seriesColor(e.code)} />}
        {e.name}
        {e.n > 1 && <span className="text-muted-foreground">×{e.n}</span>}
      </div>
      <TipRow label="Time" value={`${withDate ? `${formatDate(localParts(e.ts).date)} ` : ""}${eventTime(e)}`} />
      {e.volumeMl !== null && <TipRow label="Volume" value={`${e.volumeMl} ml`} />}
      {e.strengthBeans !== null && <TipRow label="Strength" value={`${fmt1.format(e.strengthBeans)} beans`} />}
      {e.durationS !== null && <TipRow label="Duration" value={`${e.durationS} s`} />}
      {e.approx && <div className="text-muted-foreground">Approximate time (caught up, not seen live)</div>}
      {e.loaner && <div className="text-muted-foreground">Loaner machine</div>}
    </div>
  );
}

/** Events within this many pixels of the pointer are listed together. */
const NEAR_PX = 9;
const MAX_LISTED = 4;

function EventList({ events, withDate }: { events: EventItem[]; withDate: boolean }) {
  return (
    <div className="space-y-2">
      {events.slice(0, MAX_LISTED).map((e, i) => (
        <EventDetails key={i} e={e} withDate={withDate} />
      ))}
      {events.length > MAX_LISTED && (
        <div className="text-muted-foreground">and {events.length - MAX_LISTED} more close by; see the table</div>
      )}
    </div>
  );
}

function MarkDot({ e }: { e: EventItem }) {
  const color = seriesColor(e.code);
  if (e.care) return <span className="size-2.5 rotate-45 bg-foreground ring-2 ring-card" />;
  if (e.approx) return <span className="size-2.5 rounded-full border-2 bg-card" style={{ borderColor: color }} />;
  return <span className="size-2.5 rounded-full ring-2 ring-card" style={{ background: color }} />;
}

/**
 * One time-of-day track. Marks are focusable for keyboard use; pointer hover
 * lists every event near the pointer, since marks minutes apart overlap.
 */
function Track({
  items,
  lo,
  hi,
  tip,
  withDate,
  className,
}: {
  items: EventItem[];
  lo: number;
  hi: number;
  tip: ReturnType<typeof useTip>;
  withDate: boolean;
  className?: string;
}) {
  const placed = items.map((e) => ({ e, left: pct(localParts(e.ts).secondOfDay, lo, hi) }));
  const near = (el: HTMLElement, clientX: number) => {
    const r = el.getBoundingClientRect();
    const x = ((clientX - r.left) / r.width) * 100;
    const tolerance = (NEAR_PX / r.width) * 100;
    return placed.filter((p) => Math.abs(p.left - x) <= tolerance).map((p) => p.e);
  };
  const onPointer = (ev: React.PointerEvent<HTMLDivElement>) => {
    const found = near(ev.currentTarget, ev.clientX);
    if (found.length) tip.show(ev.currentTarget, <EventList events={found} withDate={withDate} />, ev.clientX);
    else if (ev.pointerType === "mouse") tip.hide();
  };
  return (
    <div
      className={cn("relative", className)}
      data-tip-mark
      onPointerMove={(ev) => ev.pointerType === "mouse" && onPointer(ev)}
      onPointerDown={onPointer}
      onPointerLeave={(ev) => ev.pointerType === "mouse" && tip.hide()}
    >
      <HourGrid lo={lo} hi={hi} />
      {placed.map(({ e, left }, i) => (
        <button
          key={i}
          type="button"
          aria-label={`${e.name} at ${eventTime(e)}`}
          className="absolute top-1/2 grid size-4 -translate-x-1/2 -translate-y-1/2 place-items-center rounded-full focus-visible:outline-2 focus-visible:outline-ring"
          style={{ left: `${left}%` }}
          onFocus={(ev) => tip.show(ev.currentTarget, <EventList events={[e]} withDate={withDate} />)}
          onBlur={tip.hide}
        >
          <MarkDot e={e} />
        </button>
      ))}
    </div>
  );
}

function HourGrid({ lo, hi }: { lo: number; hi: number }) {
  return (
    <>
      {Array.from({ length: hi - lo + 1 }, (_, i) => (
        <span
          key={i}
          aria-hidden
          className="absolute inset-y-0 w-px bg-[var(--grid)]"
          style={{ left: `${(i / (hi - lo)) * 100}%` }}
        />
      ))}
    </>
  );
}

function HourAxis({ lo, hi }: { lo: number; hi: number }) {
  const step = hi - lo > 14 ? 3 : 2;
  return (
    <div className="relative h-4 text-[10px] tabular-nums text-muted-foreground" aria-hidden>
      {Array.from({ length: hi - lo + 1 }, (_, i) => lo + i)
        .filter((h) => h % step === 0)
        .map((h) => (
          <span key={h} className="absolute -translate-x-1/2" style={{ left: `${pct(h * 3600, lo, hi)}%` }}>
            {String(h).padStart(2, "0")}
          </span>
        ))}
    </div>
  );
}

/** Status intervals inside Paris day `date`, as seconds of that day. */
function segmentsOfDay(segments: StatusSegment[], date: string) {
  const start = midnightUtc(date);
  const end = midnightUtc(addDays(date, 1));
  const out: { from: number; to: number; status: MachineStatus }[] = [];
  for (const s of segments) {
    const from = Math.max(s.from, start);
    const to = Math.min(s.to, end);
    if (to <= from) continue;
    out.push({
      from: localParts(from).secondOfDay,
      to: to === end ? DAY_S : localParts(to).secondOfDay,
      status: s.status,
    });
  }
  return out;
}

function StatusStrip({
  segments,
  lo,
  hi,
  className,
}: {
  segments: { from: number; to: number; status: MachineStatus }[];
  lo: number;
  hi: number;
  className?: string;
}) {
  return (
    <div className={cn("relative overflow-hidden rounded-[2px]", className)}>
      {segments.map((s, i) => {
        const a = Math.max(0, pct(s.from, lo, hi));
        const b = Math.min(100, pct(s.to, lo, hi));
        if (b <= a) return null;
        return (
          <span
            key={i}
            title={`${STATUS_LABEL[s.status]} ${hourLabel(Math.floor(s.from / 3600))}`}
            className="absolute inset-y-0"
            style={{ left: `${a}%`, width: `calc(${b - a}% - 2px)`, background: STATUS_COLOR[s.status] }}
          />
        );
      })}
    </div>
  );
}

const LABEL_COL = "w-24 shrink-0 pr-2 text-xs sm:w-32";

/** Events plus status changes and, for a period containing now, the current time. */
function axisItems(data: TimelineData): { ts: number }[] {
  const items: { ts: number }[] = [...data.events, ...data.status.map((s) => ({ ts: s.from }))];
  if (data.now >= data.start && data.now < data.end) items.push({ ts: data.now });
  return items;
}

function DayView({ data }: { data: TimelineData }) {
  const tip = useTip();
  const [lo, hi] = hourRange(axisItems(data));
  const brews = data.events.filter((e) => !e.care);
  const lanes = [
    ...SERIES.map((s) => ({
      key: s.key,
      label: s.label,
      items: brews.filter((e) => seriesOf(e.code) === s.key),
    })),
    { key: "care", label: "Care", items: data.events.filter((e) => e.care) },
  ];
  const status = segmentsOfDay(data.status, data.first);
  return (
    <div ref={tip.ref} className="relative">
      {lanes.map((lane) => (
        <div key={lane.key} className="flex items-center">
          <div className={cn(LABEL_COL, "flex justify-between gap-1 text-muted-foreground")}>
            <span className="truncate">{lane.label}</span>
            <span className="tabular-nums">{lane.items.length ? lane.items.reduce((a, e) => a + e.n, 0) : ""}</span>
          </div>
          <Track items={lane.items} lo={lo} hi={hi} tip={tip} withDate={false} className="h-7 flex-1 border-b border-[var(--grid)]" />
        </div>
      ))}
      <div className="flex items-center pt-2">
        <div className={cn(LABEL_COL, "text-muted-foreground")}>Machine</div>
        <div className="relative flex-1">
          {status.length ? (
            <StatusStrip segments={status} lo={lo} hi={hi} className="h-2.5" />
          ) : (
            <div className="text-xs text-muted-foreground">No status reported for this day</div>
          )}
        </div>
      </div>
      <div className="flex pt-1">
        <div className={LABEL_COL} />
        <div className="flex-1">
          <HourAxis lo={lo} hi={hi} />
        </div>
      </div>
      {tip.node}
    </div>
  );
}

function WeekView({ data }: { data: TimelineData }) {
  const tip = useTip();
  const [lo, hi] = hourRange(axisItems(data));
  const days = Array.from({ length: 7 }, (_, i) => addDays(data.first, i));
  const byDay = new Map<string, EventItem[]>(days.map((d) => [d, []]));
  for (const e of data.events) byDay.get(localParts(e.ts).date)?.push(e);
  const today = localParts(data.now).date;
  return (
    <div ref={tip.ref} className="relative">
      {days.map((d) => {
        const items = byDay.get(d) ?? [];
        const total = items.filter((e) => !e.care).reduce((a, e) => a + e.n, 0);
        const status = segmentsOfDay(data.status, d);
        return (
          <div key={d} className="flex items-stretch">
            <div className={cn(LABEL_COL, "flex items-center justify-between gap-1")}>
              <PlainLink
                update={{ zoom: undefined, date: d, page: undefined }}
                className={cn("truncate text-muted-foreground underline-offset-2 hover:text-foreground hover:underline", d === today && "font-medium text-foreground")}
              >
                {formatShortDate(d)}
              </PlainLink>
              <span className="tabular-nums text-muted-foreground">{d > today ? "" : total}</span>
            </div>
            <div className="flex flex-1 flex-col border-b border-[var(--grid)]">
              <Track items={items} lo={lo} hi={hi} tip={tip} withDate className="h-8" />
              <StatusStrip segments={status} lo={lo} hi={hi} className="mb-1 h-1" />
            </div>
          </div>
        );
      })}
      <div className="flex pt-1">
        <div className={LABEL_COL} />
        <div className="flex-1">
          <HourAxis lo={lo} hi={hi} />
        </div>
      </div>
      {tip.node}
    </div>
  );
}

function MonthView({ data }: { data: TimelineData }) {
  const density = data.density!;
  let lo = 7;
  let hi = 20;
  let max = 0;
  for (const row of density.cells) {
    row.forEach((v, h) => {
      if (v > 0) {
        lo = Math.min(lo, h);
        hi = Math.max(hi, h + 1);
        max = Math.max(max, v);
      }
    });
  }
  const careByDate = new Map<string, string[]>();
  for (const c of density.care) careByDate.set(c.date, [...(careByDate.get(c.date) ?? []), c.name]);
  const rows = density.dates.map((d, i) => {
    const cells = density.cells[i]!;
    const care = careByDate.get(d);
    return {
      key: d,
      label: (
        <PlainLink
          update={{ zoom: undefined, date: d, page: undefined }}
          className="flex items-center gap-1.5 underline-offset-2 hover:text-foreground hover:underline"
        >
          {formatWeekdayDay(d)}
          {care && (
            <span title={care.join(", ")} aria-label={care.join(", ")} className="inline-block size-1.5 rotate-45 bg-foreground" />
          )}
        </PlainLink>
      ),
      cells,
      total: cells.reduce((a, b) => a + b, 0),
    };
  });
  return (
    <Heatmap
      rows={rows}
      lo={lo}
      hi={hi}
      max={max}
      cellHeight={16}
      totalHeader="day"
      describe={(row, h, v) => (
        <div>
          <div className="font-medium">{formatDate(row.key)}</div>
          <TipRow label={`${hourLabel(h)}–${hourLabel(h + 1)}`} value={`${v} brews`} />
        </div>
      )}
    />
  );
}

function Legend({ zoom }: { zoom: Zoom }) {
  if (zoom === "month") {
    return (
      <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
        <span className="inline-block size-1.5 rotate-45 bg-foreground" /> a care event that day. Select a day to see its brews.
      </p>
    );
  }
  return (
    <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
      {SERIES.map((s) => (
        <span key={s.key} className="flex items-center gap-1.5">
          <Swatch color={s.color} /> {s.label}
        </span>
      ))}
      <span className="flex items-center gap-1.5">
        <span className="size-2.5 rounded-full border-2 border-muted-foreground" /> approximate time
      </span>
      <span className="flex items-center gap-1.5">
        <Swatch color="" shape="diamond" /> care
      </span>
      {/* The care programme statuses share one colour, listed once as `care`. */}
      {(Object.keys(STATUS_LABEL) as MachineStatus[]).filter((s) => s !== "descaling" && s !== "cleaning").map((s) => (
        <span key={s} className="flex items-center gap-1.5">
          <Swatch color={STATUS_COLOR[s]} shape="bar" /> {STATUS_LABEL[s]}
        </span>
      ))}
    </div>
  );
}

function EventTable({ data }: { data: TimelineData }) {
  const { rows, total, page, pageSize, pages } = data.table;
  const withDate = data.zoom !== "day";
  if (total === 0) return <p className="text-sm text-muted-foreground">No brews in this period.</p>;
  const from = (page - 1) * pageSize + 1;
  return (
    <div className="space-y-2">
      <div className="overflow-x-auto rounded-xl border bg-card">
        <Table className="tabular-nums">
          <TableHeader>
            <TableRow>
              <TableHead>Time</TableHead>
              <TableHead>Product</TableHead>
              <TableHead className="text-right">Volume</TableHead>
              <TableHead className="text-right">Strength</TableHead>
              <TableHead className="text-right">Duration</TableHead>
              <TableHead>Notes</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map((e, i) => (
              <TableRow key={`${e.ts}-${e.code}-${i}`}>
                <TableCell className="whitespace-nowrap">
                  {withDate && <span className="text-muted-foreground">{formatShortDate(localParts(e.ts).date)} </span>}
                  {eventTime(e)}
                </TableCell>
                <TableCell>
                  <span className="flex items-center gap-2 whitespace-nowrap">
                    {e.care ? <Swatch color="" shape="diamond" /> : <Swatch color={seriesColor(e.code)} />}
                    {e.name}
                    {e.n > 1 && <span className="text-muted-foreground">×{e.n}</span>}
                  </span>
                </TableCell>
                <TableCell className="text-right">{e.volumeMl === null ? "–" : `${e.volumeMl} ml`}</TableCell>
                <TableCell className="text-right">{e.strengthBeans === null ? "–" : fmt1.format(e.strengthBeans)}</TableCell>
                <TableCell className="text-right">{e.durationS === null ? "–" : `${e.durationS} s`}</TableCell>
                <TableCell className="text-xs text-muted-foreground">
                  {[e.approx && "Approx", e.loaner && "Loaner"].filter(Boolean).join(", ")}
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
      <div className="flex items-center justify-between gap-2 text-xs text-muted-foreground">
        <span>
          {fmt.format(from)}–{fmt.format(from + rows.length - 1)} of {fmt.format(total)} events, newest first. Strength in beans.
        </span>
        {pages > 1 && (
          <span className="flex items-center gap-2">
            <StepLink direction="prev" label="Newer events" disabled={page <= 1} update={{ page: page > 2 ? page - 1 : undefined }} />
            <span className="tabular-nums">
              Page {page} of {pages}
            </span>
            <StepLink direction="next" label="Older events" disabled={page >= pages} update={{ page: page + 1 }} />
          </span>
        )}
      </div>
    </div>
  );
}

export function Timeline() {
  const { zoom = "day", date, page } = useDashboardSearch();
  const query = useQuery(timelineQuery({ zoom, date, page }));
  const { data } = query;
  return (
    <Section
      id="timeline"
      title="Timeline"
      busy={query.isPlaceholderData}
      description={
        data && (
          <>
            <span className="font-medium text-foreground">{formatPeriod(data)}</span> · {fmt.format(data.brews)}{" "}
            {data.brews === 1 ? "brew" : "brews"}
          </>
        )
      }
      controls={<TimelineControls zoom={zoom} date={date} />}
    >
      {data ? (
        <>
          <div className="space-y-4 rounded-xl border bg-card p-4">
            {data.zoom === "day" && <DayView data={data} />}
            {data.zoom === "week" && <WeekView data={data} />}
            {data.zoom === "month" && <MonthView data={data} />}
            <Legend zoom={data.zoom} />
          </div>
          <EventTable data={data} />
        </>
      ) : (
        <QueryFallback query={query} />
      )}
    </Section>
  );
}

function TimelineControls({ zoom, date }: { zoom: Zoom; date: string | undefined }) {
  const navigate = useSearchNavigate();
  const { data: overview } = useQuery(overviewQuery());
  if (!overview) return null;
  const { today, firstDate } = overview;
  const anchor = resolveAnchor(date, today);
  const period = periodOf(zoom, anchor);
  const isCurrent = period.first <= today && today < period.next;
  return (
    <>
      <Segmented
        label="Zoom"
        items={(["day", "week", "month"] as const).map((z) => ({
          key: z,
          label: z[0]!.toUpperCase() + z.slice(1),
          active: zoom === z,
          update: { zoom: z === "day" ? undefined : z, page: undefined },
        }))}
      />
      <StepLink
        direction="prev"
        label={`Previous ${zoom}`}
        disabled={firstDate !== null && period.first <= firstDate}
        update={{ date: shiftAnchor(zoom, anchor, -1), page: undefined }}
      />
      <PlainLink
        update={{ date: undefined, page: undefined }}
        className={cn(
          "inline-flex h-8 items-center rounded-md border bg-card px-2.5 text-sm hover:bg-secondary",
          isCurrent && "pointer-events-none opacity-40",
        )}
      >
        Today
      </PlainLink>
      <StepLink
        direction="next"
        label={`Next ${zoom}`}
        disabled={period.next > today}
        update={{ date: shiftAnchor(zoom, anchor, 1), page: undefined }}
      />
      <DateJump
        label="Jump to date"
        value={anchor}
        min={firstDate ?? undefined}
        max={today}
        onPick={(d) => navigate({ date: d === today ? undefined : d, page: undefined })}
      />
    </>
  );
}
