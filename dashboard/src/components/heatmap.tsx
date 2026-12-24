import type { ReactNode } from "react";
import { cn } from "@/lib/utils";
import { NOT_YET, NotYetSwatch } from "./columns";
import { useTip } from "./common";
import { isPointerClick } from "./use-jump";

const STEPS = 7;

export function stepOf(value: number, max: number): number {
  if (value <= 0 || max <= 0) return 0;
  return Math.max(1, Math.ceil((value / max) * STEPS));
}

export function hourLabel(h: number): string {
  return `${String(h % 24).padStart(2, "0")}h`;
}

export interface HeatRow {
  key: string;
  label: ReactNode;
  cells: number[];
  total?: ReactNode;
}

/** Rows by Paris hour [lo, hi), shaded on one sequential ramp scaled to `max`. */
export function Heatmap({
  rows,
  lo,
  hi,
  max,
  cellHeight = 22,
  describe,
  totalHeader,
  isPending,
  onSelect,
  format = String,
  unit = "brews",
}: {
  rows: HeatRow[];
  lo: number;
  hi: number;
  max: number;
  cellHeight?: number;
  describe: (row: HeatRow, hour: number, value: number) => ReactNode;
  totalHeader?: string;
  /** Writes a cell's value, for the legend and for screen readers. */
  format?: (value: number) => string;
  /** What a cell counts, for the legend. */
  unit?: string;
  /** Marks cells that have not happened yet. */
  isPending?: (row: HeatRow, hour: number) => boolean;
  /** Called when a cell that is not pending is clicked with a mouse or pen. */
  onSelect?: (row: HeatRow, hour: number) => void;
}) {
  const tip = useTip();
  const hours = Array.from({ length: hi - lo }, (_, i) => lo + i);
  const cols = `minmax(3.25rem, auto) repeat(${hours.length}, minmax(0, 1fr))${rows.some((r) => r.total !== undefined) ? " 2.75rem" : ""}`;
  return (
    <div ref={tip.ref} className="relative">
      <div role="table" className="grid gap-[2px] text-xs" style={{ gridTemplateColumns: cols }}>
        {rows.map((row) => (
          <div role="row" key={row.key} className="contents">
            <div role="rowheader" className="flex items-center pr-2 text-muted-foreground whitespace-nowrap">
              {row.label}
            </div>
            {hours.map((h) => {
              const v = row.cells[h] ?? 0;
              const pending = isPending?.(row, h) ?? false;
              return (
                <div
                  role="cell"
                  key={h}
                  data-tip-mark
                  tabIndex={-1}
                  aria-label={`${hourLabel(h)}: ${pending ? "not yet" : format(v)}`}
                  className={cn(
                    "rounded-[3px] outline-offset-1 transition-colors duration-300 motion-reduce:transition-none hover:outline hover:outline-2 hover:outline-foreground/60",
                    onSelect && !pending && "cursor-pointer",
                  )}
                  style={{ height: cellHeight, ...(pending ? NOT_YET : { background: `var(--seq-${stepOf(v, max)})` }) }}
                  onPointerEnter={(e) => tip.show(e.currentTarget, describe(row, h, v))}
                  onPointerLeave={(e) => e.pointerType === "mouse" && tip.hide()}
                  onClick={(e) => {
                    if (onSelect && !pending && isPointerClick(e.nativeEvent)) {
                      tip.hide();
                      onSelect(row, h);
                    } else {
                      tip.show(e.currentTarget, describe(row, h, v));
                    }
                  }}
                />
              );
            })}
            {row.total !== undefined && (
              <div role="cell" className="flex items-center justify-end tabular-nums text-muted-foreground">
                {row.total}
              </div>
            )}
          </div>
        ))}
        <div className="contents" aria-hidden>
          <div />
          {hours.map((h) => (
            <div key={h} className={cn("pt-1 text-center text-[11px] tabular-nums text-muted-foreground", h % 3 !== 0 && "invisible")}>
              {String(h).padStart(2, "0")}
            </div>
          ))}
          {rows.some((r) => r.total !== undefined) && (
            <div className="pt-1 text-right text-[11px] text-muted-foreground">{totalHeader}</div>
          )}
        </div>
      </div>
      <div className="mt-3 flex flex-wrap items-center gap-2 whitespace-nowrap text-xs text-muted-foreground">
        <span>0</span>
        <div className="flex gap-[2px]">
          {Array.from({ length: STEPS + 1 }, (_, i) => (
            <span key={i} className="h-2.5 w-4 rounded-[2px]" style={{ background: `var(--seq-${i})` }} />
          ))}
        </div>
        <span className="tabular-nums">{format(max)}</span>
        <span>{unit} per cell</span>
        {rows.some((row) => hours.some((h) => isPending?.(row, h))) && (
          <span className="flex items-center gap-1.5 sm:ml-3">
            <NotYetSwatch /> not yet
          </span>
        )}
      </div>
      {tip.node}
    </div>
  );
}
