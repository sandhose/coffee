import { Link } from "@tanstack/react-router";
import type { CSSProperties, PointerEvent, ReactNode } from "react";
import { Swatch, TipRow, type useTip } from "@/components/common";
import { codeName, seriesColor } from "@/lib/products";
import type { DashboardSearch } from "@/lib/search";
import { formatClock } from "@/lib/time";
import { cn } from "@/lib/utils";
import type { Brew } from "./core";

/** Links to the dashboard's timeline on a day, or on the week that holds it. */
export function TimelineLink({
  date,
  week = false,
  className,
  children,
  ...rest
}: {
  date: string;
  week?: boolean;
  className?: string;
  style?: CSSProperties;
  children?: ReactNode;
} & Partial<ReturnType<typeof tipProps>>) {
  const search: DashboardSearch = { zoom: week ? "week" : "day", date };
  return (
    <Link to="/" hash="timeline" search={search} className={className} {...rest}>
      {children}
    </Link>
  );
}

/** Opens `content` on hover, tap and keyboard focus. */
export function tipProps(tip: ReturnType<typeof useTip>, content: ReactNode, label: string) {
  return {
    "data-tip-mark": true,
    "aria-label": label,
    onPointerEnter: (e: PointerEvent<Element>) => tip.show(e.currentTarget, content),
    onPointerLeave: (e: PointerEvent<Element>) => {
      if (e.pointerType === "mouse") tip.hide();
    },
    onFocus: (e: { currentTarget: Element }) => tip.show(e.currentTarget, content),
    onBlur: () => tip.hide(),
  };
}

/** A segmented control for state that stays inside a variant. */
export function Choice<K extends string>({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: K;
  options: { key: K; label: string }[];
  onChange: (key: K) => void;
}) {
  return (
    <div role="group" aria-label={label} className="inline-flex rounded-md border bg-card p-0.5 text-sm">
      {options.map((o) => (
        <button
          key={o.key}
          type="button"
          aria-pressed={o.key === value}
          onClick={() => onChange(o.key)}
          className={cn(
            "rounded-[5px] px-2.5 py-1 text-muted-foreground transition-colors hover:text-foreground",
            o.key === value && "bg-secondary font-medium text-foreground",
          )}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

export function clockRange(run: { start: number; end: number }): string {
  return `${formatClock(run.start)}–${formatClock(run.end)}`;
}

export function minutesLong(run: { start: number; end: number }): number {
  return Math.round((run.end - run.start) / 60);
}

export function BrewTip({ brew }: { brew: Brew }) {
  return (
    <>
      <div className="mb-1 flex items-center gap-1.5 font-medium">
        <Swatch color={seriesColor(brew.code)} /> {codeName(brew.code)}
      </div>
      <TipRow label="Finished" value={`${brew.approx ? "~" : ""}${formatClock(brew.ts, brew.exact)}`} />
      <TipRow label="Brewing time" value={brew.durationS === null ? "unknown" : `${brew.durationS} s`} />
    </>
  );
}
