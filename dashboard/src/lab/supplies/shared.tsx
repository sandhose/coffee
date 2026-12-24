import { useSuspenseQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { Swatch, TipRow, type useTip } from "@/components/common";
import { formatClock, formatShortDate, localParts } from "@/lib/time";
import { cn } from "@/lib/utils";
import { suppliesQuery, type SuppliesData } from "@/server/lab/supplies";
import type { SupplyKind } from "@/lib/machine/signals";
import type { SupplyIncident } from "@/lib/machine/incidents";
import type { SuppliesSummary } from "./summary";

interface KindInfo {
  label: string;
  /** What someone has to do. */
  action: string;
  color: string;
}

// The four are distinguishable from each other under colour vision deficiencies, on both themes' cards.
export const KIND: Record<SupplyKind, KindInfo> = {
  water: { label: "Water tank", action: "Fill the water tank", color: "var(--chart-1)" },
  grounds: { label: "Grounds drawer", action: "Empty the grounds drawer", color: "var(--chart-2)" },
  tray: { label: "Drip tray out", action: "Put the drip tray back", color: "#b03a78" },
  beans: { label: "Beans", action: "Refill the beans", color: "var(--chart-3)" },
};

/** Reading order of rows and legends. */
export const KIND_ORDER: SupplyKind[] = ["water", "grounds", "tray", "beans"];

/** Mounts `children` with the data once the machine was seen at least once. */
export function WithSupplies({ children }: { children: (summary: SuppliesSummary, data: SuppliesData) => ReactNode }) {
  const { data } = useSuspenseQuery(suppliesQuery());
  if (!data.summary) return <p className="text-sm text-muted-foreground">No alert has been recorded yet.</p>;
  return children(data.summary, data);
}

export function secondsOf(incident: SupplyIncident, now: number): number {
  return Math.max(0, (incident.end ?? now) - incident.start);
}

/** "45 s", "1 min 32 s", "12 min", "2 h 05 min". */
export function formatDuration(seconds: number): string {
  const s = Math.round(seconds);
  if (s < 60) return `${s} s`;
  if (s < 600) return `${Math.floor(s / 60)} min${s % 60 ? ` ${s % 60} s` : ""}`;
  const m = Math.round(s / 60);
  if (m < 60) return `${m} min`;
  return `${Math.floor(m / 60)} h${m % 60 ? ` ${String(m % 60).padStart(2, "0")} min` : ""}`;
}

/** Hours of this clock hour and earlier are not told apart: few people are there, and they would be recognisable. */
export const DAY_FROM = 8;

export function formatMoment(ts: number): string {
  const l = localParts(ts);
  return `${formatShortDate(l.date)}, ${l.hour < DAY_FROM ? `before 0${DAY_FROM}:00` : formatClock(ts)}`;
}

export function endingText(incident: SupplyIncident): string {
  if (incident.endedBy === "fixed") return "Fixed";
  if (incident.endedBy === "ongoing") return "Still waiting";
  if (incident.endedBy === "lost") return "End not seen";
  return "Machine off";
}

export function IncidentTip({ incident, now }: { incident: SupplyIncident; now: number }) {
  return (
    <div>
      <div className="flex items-center gap-1.5 font-medium">
        <Swatch color={KIND[incident.kind].color} />
        {KIND[incident.kind].label}
      </div>
      <div className="mb-1 text-muted-foreground">{formatMoment(incident.start)}</div>
      <TipRow label="Lasted" value={formatDuration(secondsOf(incident, now))} />
      <TipRow label="Outcome" value={endingText(incident)} />
      {incident.brewsSincePrevious !== null && <TipRow label="Brews since previous" value={incident.brewsSincePrevious} />}
    </div>
  );
}

/** Props that make an element show `content` on hover, tap and keyboard focus. */
export function tipMark(tip: ReturnType<typeof useTip>, content: ReactNode) {
  return {
    "data-tip-mark": true,
    tabIndex: 0,
    onPointerEnter: (e: React.PointerEvent) => tip.show(e.currentTarget, content),
    onPointerLeave: (e: React.PointerEvent) => {
      if (e.pointerType === "mouse") tip.hide();
    },
    onClick: (e: React.MouseEvent) => tip.show(e.currentTarget, content),
    onFocus: (e: React.FocusEvent) => tip.show(e.currentTarget, content),
    onBlur: () => tip.hide(),
  };
}

export const MARK = "outline-offset-1 hover:outline hover:outline-2 hover:outline-foreground/60 focus-visible:outline focus-visible:outline-2 focus-visible:outline-foreground/60";

export function Legend({ kinds = KIND_ORDER, children }: { kinds?: SupplyKind[]; children?: ReactNode }) {
  return (
    <ul className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
      {kinds.map((kind) => (
        <li key={kind} className="flex items-center gap-1.5">
          <Swatch color={KIND[kind].color} />
          {KIND[kind].label}
        </li>
      ))}
      {children}
    </ul>
  );
}

export function Toggle<T extends string>({
  label,
  options,
  value,
  onChange,
}: {
  label: string;
  options: { value: T; label: string }[];
  value: T;
  onChange: (value: T) => void;
}) {
  return (
    <div role="group" aria-label={label} className="inline-flex flex-wrap rounded-md border bg-card p-0.5 text-xs">
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          aria-pressed={o.value === value}
          onClick={() => onChange(o.value)}
          className={cn(
            "rounded-[5px] px-2 py-1 text-muted-foreground transition-colors hover:text-foreground",
            o.value === value && "bg-secondary font-medium text-foreground",
          )}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

/** Fill of a bar whose incident nobody fixed before the machine switched off. */
export function hatch(color: string): string {
  return `repeating-linear-gradient(135deg, ${color} 0 2px, transparent 2px 5px)`;
}

export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}
