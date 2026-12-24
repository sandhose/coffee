import type { PointerEvent, ReactNode } from "react";
import { MEASURES, MEASURE_LABEL } from "@/lib/volume";
import { Segmented, useDashboardSearch, type useTip } from "./common";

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

export function Legend({ children }: { children: ReactNode }) {
  return <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">{children}</div>;
}

/** Shown whatever the measure is, so that switching it moves nothing. */
export const ESTIMATE_NOTE = "In litres, brews without a volume count with the median of their product.";

/** What the per-day and pattern charts add up; every copy of it follows the URL. */
export function MeasureSwitch() {
  const { measure = "brews" } = useDashboardSearch();
  return (
    <Segmented
      label="Brews, cups or litres"
      items={MEASURES.map((m) => ({
        key: m,
        label: MEASURE_LABEL[m],
        active: measure === m,
        update: { measure: m === "brews" ? undefined : m },
      }))}
    />
  );
}
