import { useSuspenseQuery } from "@tanstack/react-query";
import { useLocation, useNavigate } from "@tanstack/react-router";
import { useCallback, useDeferredValue, useRef, useState, type ReactNode } from "react";
import { DateJump, Swatch, TipRow, fmt, fmt1, useTip } from "@/components/common";
import { collapseCare } from "@/lib/care";
import { SERIES, seriesColor } from "@/lib/products";
import { formatClock, formatPeriod, formatShortDate, formatWeekdayDay, isDate, localParts, periodOf } from "@/lib/time";
import type { EventItem } from "@/lib/types/event";
import { cn } from "@/lib/utils";
import { densityQuery, type DensityData, type DensityPeriod, type DensityZoom } from "@/server/lab/density";
import { DAY_S, daySecond, hourRange, nearestMark, splitDays, type DayEvents } from "./layout";

const ZOOMS: DensityZoom[] = ["day", "week"];
/** Width drawn before the browser has measured the panel. */
const FALLBACK_WIDTH = 480;
const LABEL_W = 72;
const PAD_X = 8;

function parsePeriod(raw: unknown): DensityPeriod {
  const [zoom, date] = typeof raw === "string" ? raw.split(".") : [];
  return { zoom: zoom === "day" ? "day" : "week", date: date && isDate(date) ? date : undefined };
}

/** The period every panel of this topic shows, kept in the URL as `?density=week.2026-12-14`. */
function usePeriod() {
  const raw = useLocation({ select: (l) => (l.search as Record<string, unknown>).density });
  const navigate = useNavigate();
  const set = ({ zoom, date }: DensityPeriod) =>
    navigate({
      to: ".",
      search: ((prev: Record<string, unknown>) => ({ ...prev, density: date ? `${zoom}.${date}` : zoom })) as never,
      resetScroll: false,
    });
  return { raw: typeof raw === "string" ? raw : "week", set };
}

export interface Plot {
  data: DensityData;
  days: DayEvents[];
  /** Panel width in pixels. */
  width: number;
  /** Width of one day's plot: the panel less the row labels of the week view. */
  plotWidth: number;
  lo: number;
  hi: number;
  /** Pixel position of a second of the day. */
  x: (second: number) => number;
  pxPerSecond: number;
  scrub: Scrubber;
  openDay: (date: string) => void;
}

/** Controls, data and measured width shared by the variants; `children` draws the plot. */
export function DensityPanel({ children, legend }: { children: (plot: Plot) => ReactNode; legend?: ReactNode }) {
  const { raw, set } = usePeriod();
  const shownRaw = useDeferredValue(raw);
  const period = parsePeriod(raw);
  const { data } = useSuspenseQuery(densityQuery(parsePeriod(shownRaw)));
  const scrub = useScrubber();
  const [width, setWidth] = useState(FALLBACK_WIDTH);
  const measure = useCallback((el: HTMLDivElement) => {
    // A panel hidden by a suspense boundary measures 0.
    const update = () => el.clientWidth > 0 && setWidth(el.clientWidth);
    update();
    const observer = new ResizeObserver(update);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const days = splitDays(collapseCare(data.events), data.first, data.next);
  const total = days.reduce((sum, d) => sum + d.total, 0);
  const stamps = data.events.map((e) => e.ts);
  if (data.now >= data.start && data.now < data.end) stamps.push(data.now);
  const [lo, hi] = hourRange(stamps);
  const plotWidth = Math.max(120, data.zoom === "week" ? width - LABEL_W : width);
  const pxPerSecond = (plotWidth - 2 * PAD_X) / ((hi - lo) * 3600);
  const today = localParts(data.now).date;
  const anchor = period.date ?? today;
  return (
    <div ref={measure} className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-sm">
          <span className="font-medium">{formatPeriod(periodOf(data.zoom, data.first))}</span>
          <span className="text-muted-foreground">
            {" "}
            · {fmt.format(total)} {total === 1 ? "brew" : "brews"}
          </span>
        </p>
        <div className="flex items-center gap-2">
          <div role="group" aria-label="Period" className="inline-flex rounded-md border bg-card p-0.5 text-sm">
            {ZOOMS.map((zoom) => (
              <button
                key={zoom}
                type="button"
                aria-pressed={period.zoom === zoom}
                onClick={() => set({ ...period, zoom })}
                className={cn(
                  "rounded-[5px] px-2 py-1 text-muted-foreground hover:text-foreground",
                  period.zoom === zoom && "bg-secondary font-medium text-foreground",
                )}
              >
                {zoom === "day" ? "Day" : "Week"}
              </button>
            ))}
          </div>
          <DateJump
            label="Date"
            value={anchor}
            max={today}
            onPick={(date) => set({ zoom: period.zoom, date: date === today ? undefined : date })}
          />
        </div>
      </div>
      <div ref={scrub.tip.ref} aria-busy={raw !== shownRaw} className={cn("relative", raw !== shownRaw && "opacity-50")}>
        {children({
          data,
          days,
          width,
          plotWidth,
          lo,
          hi,
          x: (second) => PAD_X + (second - lo * 3600) * pxPerSecond,
          pxPerSecond,
          scrub,
          openDay: (date) => set({ zoom: "day", date: date === today ? undefined : date }),
        })}
        {scrub.tip.node}
      </div>
      {legend}
    </div>
  );
}

export interface Mark {
  /** Centre, in pixels of the row. */
  x: number;
  y: number;
  /** Size of the highlight, and the width within which the pointer counts as on the mark. */
  w?: number;
  h?: number;
  /** Spoken value for screen readers. */
  text: string;
  content: () => ReactNode;
}

function useScrubber() {
  const tip = useTip();
  const [active, setActive] = useState<{ row: string; index: number } | null>(null);
  return { tip, active: tip.node ? active : null, setActive };
}

type Scrubber = ReturnType<typeof useScrubber>;

const REACH_PX = 24;

/**
 * An SVG row whose marks are read by pointing near them, tapping, or focusing
 * the row and pressing the arrow keys. `marks` are in reading order.
 */
export function ScrubRow({
  id,
  label,
  marks,
  width,
  height,
  scrub,
  axis = "xy",
  children,
}: {
  id: string;
  label: string;
  marks: Mark[];
  width: number;
  height: number;
  scrub: Scrubber;
  axis?: "x" | "xy";
  children: ReactNode;
}) {
  const anchor = useRef<HTMLSpanElement>(null);
  const index = scrub.active?.row === id ? Math.min(scrub.active.index, marks.length - 1) : -1;
  const active = marks[index];
  const select = (i: number) => {
    const mark = marks[i];
    const el = anchor.current;
    if (!mark || !el) return;
    // The tooltip measures the anchor before React would have moved it.
    el.style.left = `${mark.x}px`;
    el.style.top = `${mark.y - (mark.h ?? 8) / 2}px`;
    scrub.setActive({ row: id, index: i });
    scrub.tip.show(el, mark.content());
  };
  const point = (ev: React.PointerEvent<HTMLDivElement>) => {
    const r = ev.currentTarget.getBoundingClientRect();
    const i = nearestMark(marks, ev.clientX - r.left, ev.clientY - r.top, REACH_PX, axis);
    if (i >= 0) select(i);
    else scrub.tip.hide();
  };
  const onKeyDown = (ev: React.KeyboardEvent) => {
    const last = marks.length - 1;
    const target = {
      ArrowRight: Math.min(last, index + 1),
      ArrowUp: Math.min(last, index + 1),
      ArrowLeft: Math.max(0, index - 1),
      ArrowDown: Math.max(0, index - 1),
      Home: 0,
      End: last,
    }[ev.key];
    if (target === undefined) return;
    ev.preventDefault();
    select(target);
  };
  const interactive = marks.length > 0 && {
    role: "slider",
    tabIndex: 0,
    "aria-valuemin": 1,
    "aria-valuemax": marks.length,
    "aria-valuenow": Math.max(index, 0) + 1,
    "aria-valuetext": (active ?? marks[0]!).text,
    "data-tip-mark": true,
    onPointerMove: (ev: React.PointerEvent<HTMLDivElement>) => ev.pointerType === "mouse" && point(ev),
    onPointerDown: point,
    onPointerLeave: (ev: React.PointerEvent) => ev.pointerType === "mouse" && scrub.tip.hide(),
    onKeyDown,
    onFocus: (ev: React.FocusEvent) => ev.currentTarget.matches(":focus-visible") && select(Math.max(index, 0)),
    onBlur: scrub.tip.hide,
  };
  return (
    <div
      aria-label={marks.length ? label : `${label}: none`}
      className="relative rounded-sm focus-visible:outline-2 focus-visible:outline-ring"
      style={{ width, height }}
      {...interactive}
    >
      <svg aria-hidden width={width} height={height} className="block overflow-visible">
        {children}
        {active && (
          <rect
            x={active.x - (active.w ?? 8) / 2 - 2}
            y={active.y - (active.h ?? 8) / 2 - 2}
            width={(active.w ?? 8) + 4}
            height={(active.h ?? 8) + 4}
            rx={3}
            fill="none"
            stroke="var(--foreground)"
            strokeWidth={1.5}
          />
        )}
      </svg>
      <span ref={anchor} className="pointer-events-none absolute" />
    </div>
  );
}

/** One line per day in the week view, with its date and total; the bare plot in the day view. */
export function DayRow({ plot, day, value, children }: { plot: Plot; day: DayEvents; value?: ReactNode; children: ReactNode }) {
  if (plot.data.zoom === "day") return <div>{children}</div>;
  const today = localParts(plot.data.now).date;
  return (
    <div className="flex">
      <div className="flex shrink-0 items-end justify-between gap-1 pb-1 pr-2 text-xs text-muted-foreground" style={{ width: LABEL_W }}>
        <button
          type="button"
          disabled={day.date > today}
          title={`Show ${formatShortDate(day.date)}`}
          onClick={() => plot.openDay(day.date)}
          className={cn("whitespace-nowrap underline-offset-2 enabled:hover:underline", day.date === today && "font-medium text-foreground")}
        >
          {formatWeekdayDay(day.date)}
        </button>
        <span className="tabular-nums">{day.date > today ? "" : (value ?? day.total)}</span>
      </div>
      {children}
    </div>
  );
}

export function HourGrid({ plot, height }: { plot: Plot; height: number }) {
  const { lo, hi, x } = plot;
  return (
    <g>
      {Array.from({ length: hi - lo + 1 }, (_, i) => (
        <line key={i} x1={x((lo + i) * 3600)} x2={x((lo + i) * 3600)} y1={0} y2={height} stroke="var(--grid)" />
      ))}
      <line x1={x(lo * 3600)} x2={x(hi * 3600)} y1={height - 0.5} y2={height - 0.5} stroke="var(--baseline)" />
    </g>
  );
}

/** The current time, on today's row only. */
export function NowLine({ plot, day, height }: { plot: Plot; day: DayEvents; height: number }) {
  const { now } = plot.data;
  if (now < day.start || now >= day.end) return null;
  const x = plot.x(daySecond(now, day));
  return <line x1={x} x2={x} y1={0} y2={height} stroke="var(--foreground)" strokeWidth={1} opacity={0.6} />;
}

export function HourAxis({ plot }: { plot: Plot }) {
  const { lo, hi, x, plotWidth, width } = plot;
  const step = [1, 2, 3, 6].find((s) => (s * plotWidth) / (hi - lo) >= 30)!;
  return (
    <div aria-hidden className="relative h-5 text-[11px] tabular-nums text-muted-foreground" style={{ marginLeft: Math.max(0, width - plotWidth) }}>
      {Array.from({ length: hi - lo + 1 }, (_, i) => lo + i)
        .filter((h) => h % step === 0)
        .map((h) => (
          <span key={h} className="absolute top-1 -translate-x-1/2" style={{ left: x(h * 3600) }}>
            {String(h).padStart(2, "0")}
          </span>
        ))}
    </div>
  );
}

export function eventClock(e: EventItem): string {
  return `${e.approx ? "~" : ""}${formatClock(e.ts, e.exact && !e.approx)}`;
}

export function eventText(e: EventItem): string {
  return `${e.name} at ${eventClock(e)}`;
}

export function secondClock(second: number): string {
  const h = Math.floor(second / 3600);
  const m = Math.floor((second % 3600) / 60);
  return `${String(second >= DAY_S ? 24 : h).padStart(2, "0")}:${String(m).padStart(2, "0")}`;
}

export function BrewTip({ e, children }: { e: EventItem; children?: ReactNode }) {
  return (
    <div className="space-y-0.5">
      <div className="flex items-center gap-2 font-medium">
        {e.care ? <Swatch color="" shape="diamond" /> : <Swatch color={seriesColor(e.code)} />}
        {e.name}
        {e.n > 1 && <span className="text-muted-foreground">×{e.n}</span>}
      </div>
      <TipRow label={formatShortDate(localParts(e.ts).date)} value={eventClock(e)} />
      {e.volumeMl !== null && <TipRow label="Volume" value={`${e.volumeMl} ml`} />}
      {e.strengthBeans !== null && <TipRow label="Strength" value={`${fmt1.format(e.strengthBeans)} beans`} />}
      {e.durationS !== null && <TipRow label="Duration" value={`${e.durationS} s`} />}
      {children}
      {e.approx && <div className="text-muted-foreground">Approximate time (caught up, not seen live)</div>}
      {e.loaner && <div className="text-muted-foreground">Loaner machine</div>}
    </div>
  );
}

/** Filled when the time was seen live, hollow when it is approximate. */
export function BrewDot({ e, cx, cy, size }: { e: EventItem; cx: number; cy: number; size: number }) {
  const r = size / 2;
  if (e.care) {
    return <rect x={cx - r} y={cy - r} width={size} height={size} transform={`rotate(45 ${cx} ${cy})`} fill="var(--foreground)" />;
  }
  const color = seriesColor(e.code);
  if (e.approx) {
    const stroke = Math.max(1.25, size / 5);
    return <circle cx={cx} cy={cy} r={r - 0.5 - stroke / 2} fill="var(--card)" stroke={color} strokeWidth={stroke} />;
  }
  return <circle cx={cx} cy={cy} r={r - 0.5} fill={color} />;
}

export function LegendItem({ children, label }: { children: ReactNode; label: string }) {
  return (
    <span className="flex items-center gap-1.5">
      {children} {label}
    </span>
  );
}

export function Legend({ series = false, approx = false, care = false, children }: { series?: boolean; approx?: boolean; care?: boolean; children?: ReactNode }) {
  return (
    <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
      {series &&
        SERIES.map((s) => (
          <LegendItem key={s.key} label={s.label}>
            <Swatch color={s.color} />
          </LegendItem>
        ))}
      {approx && (
        <LegendItem label="Approximate time">
          <span className="size-2.5 rounded-full border-2 border-muted-foreground" />
        </LegendItem>
      )}
      {care && (
        <LegendItem label="Care">
          <Swatch color="" shape="diamond" />
        </LegendItem>
      )}
      {children}
    </div>
  );
}
