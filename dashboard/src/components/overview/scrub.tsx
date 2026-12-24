import { useState, type KeyboardEvent, type PointerEvent, type ReactNode } from "react";
import { cn } from "@/lib/utils";
import type { useTip } from "../common";

/**
 * A row of marks read one at a time: the pointer picks the nearest, the arrow
 * keys step through them. `positions` are the marks' centres as fractions of
 * the width, in increasing order.
 */
export function Scrub({
  positions,
  label,
  describe,
  tip,
  className,
  children,
}: {
  positions: number[];
  label: string;
  describe: (index: number) => ReactNode;
  tip: ReturnType<typeof useTip>;
  className?: string;
  children: (active: number | null) => ReactNode;
}) {
  const [active, setActive] = useState<number | null>(null);
  const last = positions.length - 1;

  const pick = (el: Element, index: number) => {
    const r = el.getBoundingClientRect();
    setActive(index);
    tip.show(el, describe(index), r.left + positions[index]! * r.width);
  };
  const clear = () => {
    setActive(null);
    tip.hide();
  };
  const onPointer = (e: PointerEvent<HTMLDivElement>) => {
    if (last < 0) return;
    const r = e.currentTarget.getBoundingClientRect();
    const x = (e.clientX - r.left) / r.width;
    let nearest = 0;
    positions.forEach((p, i) => {
      if (Math.abs(p - x) < Math.abs(positions[nearest]! - x)) nearest = i;
    });
    pick(e.currentTarget, nearest);
  };
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Escape") return clear();
    const step = e.key === "ArrowLeft" ? -1 : e.key === "ArrowRight" ? 1 : 0;
    if (step === 0 || last < 0) return;
    e.preventDefault();
    pick(e.currentTarget, Math.min(last, Math.max(0, (active ?? last + 1) + step)));
  };

  return (
    <div
      role="img"
      aria-label={label}
      data-tip-mark
      tabIndex={0}
      className={cn("relative rounded-[3px] outline-offset-4", className)}
      onPointerMove={(e) => e.pointerType === "mouse" && onPointer(e)}
      onPointerDown={onPointer}
      onPointerLeave={(e) => e.pointerType === "mouse" && clear()}
      onKeyDown={onKeyDown}
      onBlur={clear}
    >
      {children(active)}
    </div>
  );
}
