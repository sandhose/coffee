import { useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { Swatch, fmt } from "../common";
import { SERIES, codeName } from "@/lib/products";
import { addDays, formatDate } from "@/lib/time";
import { cn } from "@/lib/utils";
import type { Day } from "@/lib/days";
import { MEASURE_NOUN, formatAmount, formatMeasure, formatTick, mlOf, type Measure } from "@/lib/volume";
import { TimelineLink } from "../timeline-link";

/**
 * The day or week a chart reads out. Hover and focus select a mark; a mouse or
 * keyboard click follows its link, a first tap only selects it. Arrow keys move
 * between marks and only the selected one is in the tab order.
 */
export function usePicker(fallback: string, steps: { x: number; y: number }) {
  const [picked, setPicked] = useState<string | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const tapped = useRef<boolean | null>(null);
  const selected = picked ?? fallback;
  const mark = (key: string) => ({
    "data-key": key,
    tabIndex: key === selected ? 0 : -1,
    onPointerEnter: (e: React.PointerEvent) => e.pointerType === "mouse" && setPicked(key),
    onFocus: () => setPicked(key),
    onPointerDown: (e: React.PointerEvent) => {
      tapped.current = e.pointerType === "mouse" ? null : key === selected;
    },
    onClick: (e: React.MouseEvent) => {
      if (tapped.current === false) e.preventDefault();
      tapped.current = null;
      setPicked(key);
    },
    onKeyDown: (e: KeyboardEvent) => {
      const days =
        e.key === "ArrowRight" ? steps.x
        : e.key === "ArrowLeft" ? -steps.x
        : e.key === "ArrowDown" ? steps.y
        : e.key === "ArrowUp" ? -steps.y
        : 0;
      if (!days) return;
      const next = root.current?.querySelector<HTMLElement>(`[data-key="${addDays(key, days)}"]`);
      if (!next) return;
      e.preventDefault();
      next.focus();
    },
  });
  return { root, selected, mark };
}

const STEPS = 7;

const HALF_LITRE = 500;

export function binWidth(max: number, measure: Measure = "brews"): number {
  const unit = measure === "ml" ? HALF_LITRE : 1;
  return Math.max(1, Math.ceil(max / STEPS / unit)) * unit;
}

export function amountOf(day: Day, measure: Measure): number {
  return measure === "ml" ? mlOf(day.poured) : day[measure];
}

export function stepOf(value: number, width: number): number {
  return value <= 0 ? 0 : Math.min(STEPS, Math.ceil(value / width));
}

// Ink per ramp step: the ramp runs light to dark in the light theme and the reverse in dark.
const INK = [
  "text-muted-foreground",
  "text-[#191919] dark:text-white",
  "text-[#191919] dark:text-white",
  "text-[#191919] dark:text-white",
  "text-[#0b0b0b] dark:text-white",
  "text-white",
  "text-white dark:text-[#0b0b0b]",
  "text-white dark:text-[#0b0b0b]",
];

export const HATCH =
  "repeating-linear-gradient(135deg, transparent 0 3px, var(--card) 3px 5px, var(--foreground) 5px 6px, transparent 6px 8px)";

export function CareMark({ className }: { className?: string }) {
  return <span aria-hidden className={cn("size-[5px] rounded-full bg-foreground ring-1 ring-card", className)} />;
}

export function DayMark({
  day,
  width,
  mark,
  showCount,
  measure = "brews",
}: {
  day: Day;
  width: number;
  mark: ReturnType<typeof usePicker>["mark"];
  showCount?: boolean;
  measure?: Measure;
}) {
  const step = stepOf(amountOf(day, measure), width);
  return (
    <TimelineLink
      date={day.date}
      aria-label={`${formatDate(day.date)}: ${formatMeasure(amountOf(day, measure), measure)}${day.incomplete ? ", incomplete" : ""}${day.care.length ? ", care programme" : ""}`}
      {...mark(day.date)}
      className={cn(
        "relative flex aspect-square w-full items-center justify-center rounded-[3px] text-[11px] leading-none tabular-nums",
        "hover:outline hover:outline-2 hover:outline-foreground/60 focus-visible:z-10 focus-visible:outline-2 focus-visible:outline-foreground",
        day.today && "outline outline-2 outline-foreground",
        INK[step],
      )}
      style={{ background: `var(--seq-${step})` }}
    >
      {day.incomplete && <span aria-hidden className="absolute inset-0 rounded-[3px]" style={{ background: HATCH }} />}
      {showCount && (
        <span className={cn("relative", day.incomplete && "rounded-[2px] bg-card px-px text-foreground")}>{day.brews}</span>
      )}
      {day.care.length > 0 && <CareMark className="absolute top-[1px] right-[1px]" />}
    </TimelineLink>
  );
}

export function Legend({ width, max, measure = "brews" }: { width: number; max: number; measure?: Measure }) {
  // Litres are continuous: a bin starts where the one before it ends.
  const from = measure === "ml" ? 0 : 1;
  const bins = Array.from({ length: STEPS }, (_, i) => ({ step: i + 1, lo: i * width + from, hi: (i + 1) * width })).filter((b) => b.lo <= max);
  const number = (v: number) => formatTick(v, measure).replace(" L", "");
  return (
    <div className="space-y-2 text-xs text-muted-foreground">
      <div className="flex flex-wrap items-end gap-[2px]">
        {[{ step: 0, lo: 0, hi: 0 }, ...bins].map((b) => (
          <span key={b.step} className="flex min-w-[2.4rem] flex-col items-center gap-0.5 text-[11px] tabular-nums">
            <span className="h-2.5 w-full rounded-[2px]" style={{ background: `var(--seq-${b.step})` }} />
            {b.step === 0 ? "0" : `${number(b.lo)}–${number(b.hi)}`}
          </span>
        ))}
        <span className="ml-2">{MEASURE_NOUN[measure]} a day</span>
      </div>
      <div className="flex flex-wrap gap-x-4 gap-y-1">
        <span className="flex items-center gap-1.5">
          <span className="relative size-3 rounded-[2px]" style={{ background: "var(--seq-4)" }}>
            <span className="absolute inset-0" style={{ background: HATCH }} />
          </span>
          Incomplete day, brews missing
        </span>
        <span className="flex items-center gap-1.5">
          <CareMark /> Care programme that day
        </span>
        <span className="flex items-center gap-1.5">
          <span className="size-3 rounded-[2px] outline outline-2 -outline-offset-1 outline-foreground" /> Today, so far
        </span>
      </div>
    </div>
  );
}

export function MixList({ series, total }: { series: Day["series"]; total: number }) {
  return (
    <div className="flex flex-wrap gap-x-3 gap-y-0.5 text-xs text-muted-foreground">
      {SERIES.filter((s) => series[s.key] > 0).map((s) => (
        <span key={s.key} className="flex items-center gap-1.5">
          <Swatch color={s.color} shape="bar" /> {s.label}
          <span className="tabular-nums text-foreground">{series[s.key]}</span>
          <span className="tabular-nums">({Math.round((series[s.key] / total) * 100)}%)</span>
        </span>
      ))}
    </div>
  );
}

export function Readout({ title, facts, children, open }: { title: string; facts: string; children?: ReactNode; open: ReactNode }) {
  return (
    <div className="min-h-[6.5rem] space-y-1 rounded-lg bg-secondary px-3 py-2">
      <div className="flex flex-wrap items-baseline justify-between gap-x-3">
        <span className="text-sm font-medium">{title}</span>
        <span className="text-xs">{open}</span>
      </div>
      <p className="text-xs tabular-nums">{facts}</p>
      {children}
    </div>
  );
}

export function DayReadout({ day }: { day: Day }) {
  const notes = [
    day.today && "today, so far",
    day.weekend && "weekend",
    day.incomplete && "incomplete",
    day.loaner && "loaner machine",
    day.care.length > 0 && `care: ${day.care.map((c) => codeName(c).toLowerCase()).join(" and ")}`,
  ].filter(Boolean);
  return (
    <Readout
      title={formatDate(day.date)}
      facts={[
        `${fmt.format(day.brews)} ${day.brews === 1 ? "brew" : "brews"}`,
        `${fmt.format(day.cups)} cups`,
        `${formatAmount(mlOf(day.poured), "ml")}${day.poured.estimated > 0 ? `, ${formatAmount(day.poured.estimated, "ml")} of it estimated` : ""}`,
        ...notes,
      ].join(" · ")}
      open={
        <TimelineLink date={day.date} className="underline underline-offset-2">
          Open day
        </TimelineLink>
      }
    >
      <MixList series={day.series} total={day.brews} />
    </Readout>
  );
}
