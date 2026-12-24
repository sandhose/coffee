import { Link } from "@tanstack/react-router";
import type { PointerEvent, ReactNode } from "react";
import type { useTip } from "@/components/common";
import { cn } from "@/lib/utils";

/** Fill of volumes estimated from the product's median; `EstimatedPattern` is the same in SVG. */
export const ESTIMATED = "repeating-linear-gradient(135deg, var(--muted-foreground) 0 1px, transparent 1px 3.5px)";

export function EstimatedPattern({ id }: { id: string }) {
  return (
    <pattern id={id} width="3.5" height="3.5" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
      <rect width="1" height="3.5" fill="var(--muted-foreground)" />
    </pattern>
  );
}

export const percent = (share: number) => `${Math.round(share * 100)}%`;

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

/** Links to the dashboard's timeline on a day, or on the week that holds it. */
export function TimelineLink({ date, week, children }: { date: string; week?: boolean; children: ReactNode }) {
  return (
    <Link to="/" hash="timeline" search={{ zoom: week ? "week" : "day", date }} className="underline-offset-2 hover:underline">
      {children}
    </Link>
  );
}

export function Legend({ children }: { children: ReactNode }) {
  return <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">{children}</div>;
}
