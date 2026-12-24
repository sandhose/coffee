import { useState, type CSSProperties, type KeyboardEvent, type PointerEvent, type ReactNode } from "react";
import { useTip } from "../common";
import { minuteLabel, type Pace } from "@/lib/pace";

const STEP = 15;

/** Half the tooltip's width and a gap, to put it beside the crosshair. */
const TIP_OFFSET = 122;

/** Coordinates inside the plot's stretched 100 by 100 viewBox. */
export type Span = Pick<Pace, "from" | "to">;

export interface Scale {
  x: (minute: number) => number;
  y: (value: number) => number;
}

const plotX = (minute: number, { from, to }: Span) => ((minute - from) / (to - from)) * 100;

export function scaleOf(lo: number, hi: number, span: Span): Scale {
  return { x: (m) => plotX(m, span), y: (v) => 100 - ((v - lo) / (hi - lo)) * 100 };
}

export type Point = [minute: number, value: number];

export function linePath(points: Point[], { x, y }: Scale): string {
  return points.map(([m, v], i) => `${i ? "L" : "M"}${x(m).toFixed(2)} ${y(v).toFixed(2)}`).join("");
}

export function areaPath(upper: Point[], lower: Point[], scale: Scale): string {
  return `${linePath([...upper, ...[...lower].reverse()], scale)}Z`;
}

/** Holds `value(i)` from each minute until the next, from `from` to `until`. */
export function stepPoints(minutes: number[], from: number, until: number, value: (count: number, minute: number) => number): Point[] {
  const points: Point[] = [[from, value(0, from)]];
  minutes.forEach((m, i) => points.push([m, value(i, m)], [m, value(i + 1, m)]));
  const end = Math.max(from, until);
  points.push([end, value(minutes.length, end)]);
  return points;
}

/** Minutes from `from` to `to`, both included, close enough together to draw a band. */
export function samples(from: number, to: number, step = 10): number[] {
  const out: number[] = [];
  for (let m = from; m < to; m += step) out.push(m);
  return [...out, to];
}

/** A time-of-day plot with a crosshair that follows the pointer or the arrow keys. */
export function TimePlot({
  span,
  ticks,
  tickLabel = String,
  scale,
  marker,
  markerLabel,
  endLabels = [],
  label,
  describe,
  children,
}: {
  span: Span;
  ticks: number[];
  tickLabel?: (tick: number) => string;
  scale: Scale;
  marker: number | null;
  markerLabel: string;
  /** Names of the lines at the right edge. */
  endLabels?: { value: number; text: string }[];
  label: string;
  describe: (minute: number) => ReactNode;
  /** SVG marks; strokes keep their width whatever the plot's size. */
  children: ReactNode;
}) {
  const tip = useTip();
  const [cursor, setCursor] = useState<number | null>(null);

  const { from: first, to: last } = span;
  const clamp = (minute: number) => Math.min(Math.max(minute, first), last);
  const mark = marker === null ? null : clamp(marker);
  const hours = (last - first) / 60;
  const step = hours > 18 ? 4 : 3;
  const xTicks = Array.from({ length: Math.floor(hours / step) + 1 }, (_, i) => first / 60 + i * step);

  const point = (el: Element, minute: number) => {
    const m = clamp(minute);
    const r = el.getBoundingClientRect();
    setCursor(m);
    const x = plotX(m, span);
    const side = x > 50 ? -TIP_OFFSET : TIP_OFFSET;
    tip.show(el, describe(m), r.left + (x / 100) * r.width + side);
  };
  const onPointer = (e: PointerEvent) => {
    const r = e.currentTarget.getBoundingClientRect();
    point(e.currentTarget, Math.round(first + ((e.clientX - r.left) / r.width) * (last - first)));
  };
  const clear = () => {
    setCursor(null);
    tip.hide();
  };
  const onKey = (e: KeyboardEvent) => {
    const from = cursor ?? mark ?? last;
    const to = { ArrowLeft: from - STEP, ArrowRight: from + STEP, Home: first, End: last }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    point(e.currentTarget, to);
  };

  const labels = spread(endLabels.map((l) => ({ text: l.text, y: scale.y(l.value) })));
  return (
    <div ref={tip.ref} className="relative text-xs tabular-nums text-muted-foreground">
      <div className="flex">
        <div className="relative w-7 shrink-0" aria-hidden>
          {ticks.map((t) => (
            <span key={t} className="absolute right-2 -translate-y-1/2" style={{ top: `${scale.y(t)}%` }}>
              {tickLabel(t)}
            </span>
          ))}
        </div>
        <div
          data-tip-mark
          role="slider"
          tabIndex={0}
          aria-label={label}
          aria-valuemin={first}
          aria-valuemax={last}
          aria-valuenow={cursor ?? mark ?? last}
          aria-valuetext={minuteLabel(cursor ?? mark ?? last)}
          className="relative h-56 min-w-0 flex-1 touch-pan-y rounded-sm outline-offset-2 focus-visible:outline-2 focus-visible:outline-ring"
          onPointerMove={onPointer}
          onPointerDown={onPointer}
          onPointerLeave={(e) => e.pointerType === "mouse" && clear()}
          onFocus={(e) => e.currentTarget.matches(":focus-visible") && point(e.currentTarget, mark ?? last)}
          onBlur={clear}
          onKeyDown={onKey}
        >
          <svg viewBox="0 0 100 100" preserveAspectRatio="none" className="absolute inset-0 size-full overflow-visible" aria-hidden>
            <g className="[&_*]:[vector-effect:non-scaling-stroke]">
              {ticks.map((t) => (
                <line key={t} x1={0} x2={100} y1={scale.y(t)} y2={scale.y(t)} stroke={t === 0 ? "var(--baseline)" : "var(--grid)"} />
              ))}
              {children}
              {mark !== null && <line x1={plotX(mark, span)} x2={plotX(mark, span)} y1={0} y2={100} stroke="var(--muted-foreground)" />}
              {cursor !== null && <line x1={plotX(cursor, span)} x2={plotX(cursor, span)} y1={0} y2={100} stroke="var(--foreground)" />}
            </g>
          </svg>
          {mark !== null && (
            <span
              aria-hidden
              className="absolute -top-5 whitespace-nowrap text-foreground"
              style={markerStyle(plotX(mark, span))}
            >
              {markerLabel}
            </span>
          )}
        </div>
        {labels.length > 0 && (
          <div className="relative w-[5.75rem] shrink-0" aria-hidden>
            {labels.map((l) => (
              <span key={l.text} className="absolute left-2 -translate-y-1/2 whitespace-nowrap" style={{ top: `${l.y}%` }}>
                {l.text}
              </span>
            ))}
          </div>
        )}
      </div>
      <div className={`relative ml-7 mt-1.5 h-4 ${labels.length > 0 ? "mr-[5.75rem]" : ""}`} aria-hidden>
        {xTicks.map((h) => (
          <span key={h} className="absolute -translate-x-1/2" style={{ left: `${plotX(h * 60, span)}%` }}>
            {String(h).padStart(2, "0")}h
          </span>
        ))}
      </div>
      {tip.node}
    </div>
  );
}

/** Centres the marker's label on its line, except near the edges. */
function markerStyle(x: number): CSSProperties {
  if (x < 12) return { left: `${x}%` };
  if (x > 88) return { right: `${100 - x}%` };
  return { left: `${x}%`, transform: "translateX(-50%)" };
}

/** Moves labels at least a line apart, in percent of the plot height. */
function spread(labels: { text: string; y: number }[]): { text: string; y: number }[] {
  const GAP = 8;
  const sorted = [...labels].sort((a, b) => a.y - b.y);
  for (let i = 1; i < sorted.length; i++) sorted[i]!.y = Math.max(sorted[i]!.y, sorted[i - 1]!.y + GAP);
  const over = (sorted.at(-1)?.y ?? 0) - 100;
  if (over > 0) for (const [i, l] of sorted.entries()) l.y = Math.min(l.y, 100 - (sorted.length - 1 - i) * GAP);
  return sorted;
}
