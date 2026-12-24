import { seriesColor } from "@/lib/products";
import { cn } from "@/lib/utils";
import { FreshPulse } from "./details";
import type { ChartLink } from "./link";
import type { Entry } from "./model";

/** One event: filled, hollow when its time is approximate, a diamond for care. `className` sets the size. */
export function Dot({ e, link, className, inactive }: { e: Entry; link: ChartLink; className: string; inactive?: string }) {
  const color = seriesColor(e.code);
  const active = link.active.has(e.id);
  return (
    <span className={cn("relative", className)}>
      {link.fresh.has(e.id) && <FreshPulse />}
      <span
        className={cn(
          "absolute inset-0 transition-transform",
          e.care ? "scale-[0.8] rotate-45 bg-foreground" : "rounded-full",
          e.approx && !e.care && "border-2 bg-card",
          active ? "z-10 scale-125 ring-2 ring-foreground" : inactive,
        )}
        style={e.care ? undefined : e.approx ? { borderColor: color } : { background: color }}
      />
    </span>
  );
}
