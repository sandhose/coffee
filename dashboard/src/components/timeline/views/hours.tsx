import { seriesColor } from "@/lib/products";
import { cn } from "@/lib/utils";
import { useTip } from "../../common";
import { FreshPulse } from "../details";
import { MarkGroup, type Mark } from "../track";
import type { ViewProps } from "./contract";
import { hourSlice } from "./layout";

const LINE_PX = 22;
const MIN_TICK_PX = 3;
const HOUR_S = 3600;

const at = (seconds: number) => `${(seconds / HOUR_S) * 100}%`;

/** A line per clock hour, minutes running left to right, and a tick per event that is as wide as it lasted. */
export function HoursView({ entries, hours: { lo, hi }, now, link }: ViewProps) {
  const tip = useTip();
  const lines = Array.from({ length: hi - lo }, (_, i) => lo + i);
  const marks = entries.map((e): Mark => {
    const { hour, from, to } = hourSlice(e.second, e.care ? null : e.fullDurationS);
    const active = link.active.has(e.id);
    return {
      key: e.id,
      entries: [e],
      className: cn("rounded-[2px]", active && "z-10 outline-2 outline-foreground"),
      style: {
        right: `min(calc(100% - ${at(to)}), calc(100% - ${MIN_TICK_PX}px))`,
        width: `max(${MIN_TICK_PX}px, ${at(to - from)})`,
        top: (hour - lo) * LINE_PX + (e.approx ? LINE_PX / 2 : 1),
        height: e.approx ? LINE_PX / 2 - 1 : LINE_PX - 2,
        background: e.care ? "var(--foreground)" : seriesColor(e.code),
      },
      node: link.fresh.has(e.id) && <FreshPulse className="rounded-[2px]" />,
    };
  });
  const totals = new Map<number, number>();
  for (const e of entries) if (!e.care) totals.set(e.hour, (totals.get(e.hour) ?? 0) + e.n);
  const side = "shrink-0 text-xs tabular-nums text-muted-foreground";
  const line = { height: LINE_PX, lineHeight: `${LINE_PX}px` };
  return (
    <div ref={tip.ref} className="relative">
      <div className="flex">
        <div className={cn(side, "w-10")}>
          {lines.map((h) => (
            <div key={h} style={line}>
              {String(h).padStart(2, "0")}:00
            </div>
          ))}
        </div>
        <MarkGroup marks={marks} pick="dot" tip={tip} link={link} withDate={false} label="Brews by hour" className="min-w-0 flex-1" style={{ height: lines.length * LINE_PX }}>
          {lines.map((h, i) => (
            <span key={h} aria-hidden className="absolute inset-x-0 rounded-[2px] bg-secondary" style={{ top: i * LINE_PX + 1, height: LINE_PX - 2 }} />
          ))}
          {[15, 30, 45].map((m) => (
            <span key={m} aria-hidden className="absolute inset-y-0 w-px bg-card" style={{ left: at(m * 60) }} />
          ))}
          {now !== null && (
            <span
              aria-hidden
              className="absolute w-px bg-foreground/70"
              style={{ left: at(now % HOUR_S), top: (Math.floor(now / HOUR_S) - lo) * LINE_PX - 1, height: LINE_PX + 2 }}
            />
          )}
        </MarkGroup>
        <div className={cn(side, "w-8 text-right")}>
          {lines.map((h) => (
            <div key={h} style={line}>
              {totals.get(h) ?? ""}
            </div>
          ))}
        </div>
      </div>
      <div aria-hidden className="relative ml-10 mr-8 mt-1 h-4 text-[11px] tabular-nums text-muted-foreground">
        {[0, 15, 30, 45].map((m) => (
          <span key={m} className={cn("absolute", m > 0 && "-translate-x-1/2")} style={{ left: at(m * 60) }}>
            :{String(m).padStart(2, "0")}
          </span>
        ))}
      </div>
      {tip.node}
    </div>
  );
}
