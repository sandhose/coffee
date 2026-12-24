import { useSuspenseQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { Swatch, fmt, fmt1 } from "@/components/common";
import { SERIES, codeName } from "@/lib/products";
import { addDays, formatDate } from "@/lib/time";
import { cn } from "@/lib/utils";
import { calendarDaysQuery } from "@/server/lab/calendar";
import type { Day } from "./days";

export function useDays(): Day[] {
  return useSuspenseQuery(calendarDaysQuery()).data.days;
}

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

export function binWidth(max: number): number {
  return Math.max(1, Math.ceil(max / STEPS));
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
}: {
  day: Day;
  width: number;
  mark: ReturnType<typeof usePicker>["mark"];
  showCount?: boolean;
}) {
  const step = stepOf(day.brews, width);
  return (
    <Link
      to="/"
      search={{ zoom: "day", date: day.date }}
      hash="timeline"
      aria-label={`${formatDate(day.date)}: ${day.brews} brews${day.incomplete ? ", incomplete" : ""}${day.care.length ? ", care programme" : ""}`}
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
    </Link>
  );
}

export function Legend({ width, max }: { width: number; max: number }) {
  const bins = Array.from({ length: STEPS }, (_, i) => ({ step: i + 1, lo: i * width + 1, hi: (i + 1) * width })).filter(
    (b) => b.lo <= max,
  );
  return (
    <div className="space-y-2 text-xs text-muted-foreground">
      <div className="flex flex-wrap items-end gap-[2px]">
        {[{ step: 0, lo: 0, hi: 0 }, ...bins].map((b) => (
          <span key={b.step} className="flex min-w-[2.1rem] flex-col items-center gap-0.5 tabular-nums">
            <span className="h-2.5 w-full rounded-[2px]" style={{ background: `var(--seq-${b.step})` }} />
            {b.step === 0 ? "0" : `${b.lo}–${b.hi}`}
          </span>
        ))}
        <span className="ml-2">brews a day</span>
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
    <div className="min-h-[5.5rem] space-y-1 rounded-lg bg-secondary px-3 py-2">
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
        `${fmt1.format(day.ml / 1000)} L`,
        ...notes,
      ].join(" · ")}
      open={
        <Link to="/" search={{ zoom: "day", date: day.date }} hash="timeline" className="underline underline-offset-2">
          Open day
        </Link>
      }
    >
      <MixList series={day.series} total={day.brews} />
    </Readout>
  );
}
