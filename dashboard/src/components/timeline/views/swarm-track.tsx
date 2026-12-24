import type { CSSProperties } from "react";
import { cn } from "@/lib/utils";
import { Dot } from "../dot";
import { pct, type Entry } from "../model";
import { Track, type Mark, type MarkGroupProps } from "../track";
import type { Hours } from "../axis";
import { stackSteps } from "./layout";

// The widths are those of `STEP_WIDTHS`; Tailwind needs the class names whole.
const STEP = {
  track: cn(
    "[--dot:var(--dot-0)] [--rows:var(--rows-0)]",
    "@min-[320px]:[--dot:var(--dot-1)] @min-[320px]:[--rows:var(--rows-1)]",
    "@min-[440px]:[--dot:var(--dot-2)] @min-[440px]:[--rows:var(--rows-2)]",
    "@min-[540px]:[--dot:var(--dot-3)] @min-[540px]:[--rows:var(--rows-3)]",
    "@min-[720px]:[--dot:var(--dot-4)] @min-[720px]:[--rows:var(--rows-4)]",
    "@min-[900px]:[--dot:var(--dot-5)] @min-[900px]:[--rows:var(--rows-5)]",
  ),
  mark: cn(
    "[--level:var(--level-0)] @min-[320px]:[--level:var(--level-1)] @min-[440px]:[--level:var(--level-2)]",
    "@min-[540px]:[--level:var(--level-3)] @min-[720px]:[--level:var(--level-4)] @min-[900px]:[--level:var(--level-5)]",
  ),
};

const vars = (name: string, values: number[], unit = "") => Object.fromEntries(values.map((v, i) => [`--${name}-${i}`, `${v}${unit}`]));

/**
 * One dot per event at its time. Dots that would overlap stack up, so a rush is
 * as tall as it is busy. `dots` are the diameters for each of `STEP_WIDTHS`.
 */
export function SwarmTrack({
  entries,
  dots,
  minHeight,
  className,
  ...track
}: Hours & Omit<MarkGroupProps, "marks" | "pick" | "style"> & { entries: Entry[]; now: number | null; dots: readonly number[]; minHeight: number }) {
  const { lo, hi, link } = track;
  const steps = stackSteps(entries.map((e) => e.second), (hi - lo) * 3600, dots);
  const marks = entries.map((e, i): Mark => ({
    key: e.id,
    entries: [e],
    className: cn("grid size-[var(--dot)] -translate-x-1/2 place-items-stretch rounded-full p-[0.5px]", STEP.mark, link.active.has(e.id) && "z-10"),
    style: {
      ...vars("level", steps.map((s) => s.levels[i]!)),
      left: `${pct(e.second, lo, hi)}%`,
      bottom: "calc(var(--level) * var(--dot) + 3px)",
    } as CSSProperties,
    node: <Dot e={e} link={link} className="size-full" />,
  }));
  return (
    <div className="@container">
      <Track
        {...track}
        marks={marks}
        pick="dot"
        className={cn(STEP.track, className)}
        style={
          {
            ...vars("dot", steps.map((s) => s.dot), "px"),
            ...vars("rows", steps.map((s) => s.rows)),
            height: `max(${minHeight}px, calc(var(--rows) * var(--dot) + 8px))`,
          } as CSSProperties
        }
      />
    </div>
  );
}
