import { useEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode } from "react";
import { niceTicks } from "@/lib/ticks";
import { cn } from "@/lib/utils";
import { fmt1 } from "./common";

/** Fill of a period that has not happened yet. */
export const NOT_YET: CSSProperties = {
  backgroundImage: "repeating-linear-gradient(135deg, var(--baseline) 0 1px, transparent 1px 5px)",
  opacity: 0.6,
};

export interface Column {
  key: string;
  /** Name in the tooltip and the text table. */
  name: string;
  /** Axis label; omitted columns stay unlabelled. */
  label?: string;
  segments: { key: string; color: string; value: number }[];
  /** A reference value, drawn as a tick across the column. */
  marker?: number;
  /** Not happened yet: hatched, and the marker is dashed. */
  pending?: boolean;
  tip: ReactNode;
}

const TIP_WIDTH = "11.5rem";

/** Stacked columns over discrete categories, with an optional reference tick per column. */
export function Columns({
  label,
  columns,
  valueLabel,
  markerLabel,
  integers = true,
  format = fmt1.format,
  gap = "18%",
  className,
}: {
  label: string;
  columns: Column[];
  valueLabel: string;
  markerLabel?: string;
  integers?: boolean;
  /** Writes a value on the axis and in the text table. */
  format?: (value: number) => string;
  /** Space between columns, as a share of the column pitch. */
  gap?: string;
  className?: string;
}) {
  const plot = useRef<HTMLDivElement>(null);
  const [active, setActive] = useState<number | null>(null);
  const isOpen = active !== null;
  useEffect(() => {
    if (!isOpen) return;
    const onDown = (e: PointerEvent) => {
      if (!(e.target instanceof Node) || !plot.current?.contains(e.target)) setActive(null);
    };
    window.addEventListener("pointerdown", onDown);
    return () => window.removeEventListener("pointerdown", onDown);
  }, [isOpen]);

  const totals = columns.map((c) => c.segments.reduce((a, s) => a + s.value, 0));
  const ticks = niceTicks(Math.max(0, ...totals, ...columns.map((c) => c.marker ?? 0)), 4, integers);
  const top = ticks[ticks.length - 1]!;
  const pct = (v: number) => `${(v / top) * 100}%`;

  const onKeyDown = (e: KeyboardEvent) => {
    const last = columns.length - 1;
    if (e.key === "Escape") setActive(null);
    else if (e.key === "ArrowRight") setActive((i) => (i === null ? 0 : Math.min(last, i + 1)));
    else if (e.key === "ArrowLeft") setActive((i) => (i === null ? last : Math.max(0, i - 1)));
    else return;
    e.preventDefault();
  };

  const current = active === null ? undefined : columns[active];
  return (
    <div className={cn("flex min-h-[200px] flex-col text-xs tabular-nums text-muted-foreground", className)}>
      <div className="flex flex-1 pt-2">
        <div aria-hidden className="relative mr-2 w-max text-right">
          {/* The widest label sizes the axis. */}
          <span className="invisible">{format(top)}</span>
          {ticks.map((t) => (
            <span key={t} className="absolute right-0 translate-y-1/2 leading-none" style={{ bottom: pct(t) }}>
              {format(t)}
            </span>
          ))}
        </div>
        <div
          ref={plot}
          role="group"
          aria-label={`${label}. Use the left and right arrow keys to read values.`}
          tabIndex={0}
          onKeyDown={onKeyDown}
          onBlur={() => setActive(null)}
          className="relative min-w-0 flex-1 rounded-sm focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
        >
          {ticks.map((t) => (
            <span
              key={t}
              aria-hidden
              className="absolute inset-x-0 h-px"
              style={{ bottom: pct(t), background: t === 0 ? "var(--baseline)" : "var(--grid)" }}
            />
          ))}
          <div className="absolute inset-0 flex">
            {columns.map((c, i) => {
              const segments = c.segments.filter((s) => s.value > 0);
              return (
                <div
                  key={c.key}
                  aria-hidden
                  className="relative h-full min-w-0 flex-1"
                  onPointerEnter={() => setActive(i)}
                  onPointerDown={() => setActive(i)}
                  onPointerLeave={(e) => e.pointerType === "mouse" && setActive(null)}
                >
                  {active === i && <span className="absolute inset-0 bg-muted-foreground/15" />}
                  <div className="absolute inset-y-0 left-1/2 max-w-9 -translate-x-1/2" style={{ width: `calc(100% - ${gap})` }}>
                    {c.pending && <span className="absolute inset-0" style={NOT_YET} />}
                    {segments.length > 0 && (
                      <div
                        className="absolute inset-x-0 bottom-0 flex min-h-[2px] flex-col-reverse overflow-hidden rounded-t-[3px] transition-[height] duration-300 motion-reduce:transition-none"
                        style={{ height: pct(totals[i]!) }}
                      >
                        {segments.map((s, j) => (
                          <span
                            key={s.key}
                            className={cn("min-h-0 border-[var(--card)]", j < segments.length - 1 && "border-t")}
                            style={{ flex: `${s.value} 1 0`, background: s.color }}
                          />
                        ))}
                      </div>
                    )}
                    {c.marker !== undefined && c.marker > 0 && <Marker pending={c.pending} style={{ bottom: `calc(${pct(c.marker)} - 1px)` }} />}
                  </div>
                </div>
              );
            })}
          </div>
          {current && active !== null && (
            <div
              role="status"
              className="pointer-events-none absolute top-0 z-20 rounded-lg border bg-popover px-3 py-2 text-popover-foreground shadow-lg"
              style={{
                width: TIP_WIDTH,
                ...(active < columns.length / 2
                  ? { left: `min(calc(${((active + 1) / columns.length) * 100}% + 6px), calc(100% - ${TIP_WIDTH}))` }
                  : { right: `min(calc(${(1 - active / columns.length) * 100}% + 6px), calc(100% - ${TIP_WIDTH}))` }),
              }}
            >
              <div className="font-medium">{current.name}</div>
              {current.tip}
            </div>
          )}
        </div>
      </div>
      <div aria-hidden className="flex pt-1.5">
        <span className="invisible mr-2 h-0">{format(top)}</span>
        <div className="flex h-4 min-w-0 flex-1">
          {columns.map((c) => (
            <span key={c.key} className="flex min-w-0 flex-1 justify-center whitespace-nowrap">
              {c.label}
            </span>
          ))}
        </div>
      </div>
      <div className="sr-only">
        <table>
          <caption>{label}</caption>
          <thead>
            <tr>
              <th />
              <th>{valueLabel}</th>
              {markerLabel && <th>{markerLabel}</th>}
            </tr>
          </thead>
          <tbody>
            {columns.map((c, i) => (
              <tr key={c.key}>
                <th>{c.name}</th>
                <td>{c.pending ? "not yet" : format(totals[i]!)}</td>
                {markerLabel && <td>{c.marker === undefined ? "" : format(c.marker)}</td>}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

function Marker({ pending, style }: { pending?: boolean; style?: CSSProperties }) {
  return (
    <span
      className={cn("absolute -inset-x-[12%] h-0 border-t-2 transition-[bottom] duration-300 motion-reduce:transition-none", pending ? "border-dashed border-muted-foreground" : "border-foreground")}
      style={{ ...style, boxShadow: pending ? undefined : "0 0 0 1px var(--card)" }}
    />
  );
}

export function LegendItem({ children, mark }: { children: ReactNode; mark: ReactNode }) {
  return (
    <span className="flex items-center gap-1.5">
      {mark} {children}
    </span>
  );
}

export function MarkerSwatch({ pending }: { pending?: boolean }) {
  return <span aria-hidden className={cn("inline-block w-4 border-t-2", pending ? "border-dashed border-muted-foreground" : "border-foreground")} />;
}

export function NotYetSwatch() {
  return <span aria-hidden className="inline-block h-2.5 w-4 rounded-[2px]" style={NOT_YET} />;
}
