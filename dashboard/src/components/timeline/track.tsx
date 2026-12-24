import { useRef, type ReactNode } from "react";
import { cn } from "@/lib/utils";
import { HourGrid, NowLine, type Hours, type Tip } from "./axis";
import { EventList, eventTime } from "./details";
import { onRovingKey, type ChartLink } from "./link";
import type { Entry } from "./model";

export interface Mark {
  key: string;
  /** Centre on the axis, in percent. */
  at: number;
  entries: Entry[];
  className?: string;
  style?: React.CSSProperties;
  node: ReactNode;
}

/** How far from a mark, in pixels, the pointer still picks it. */
const NEAR_PX = 9;

/** `Tip` opens downwards from marks this close to the top of the chart. */
const TIP_FLIP_PX = 140;

/**
 * One time-of-day track. Marks can be minutes apart, so off a mark the pointer
 * picks by distance along the track: the nearest one, or with `gather` every
 * one in reach. The marks are a single tab stop, with arrow keys between them.
 */
export function Track({
  marks,
  lo,
  hi,
  now,
  tip,
  link,
  gather = false,
  withDate,
  label,
  className,
}: Hours & {
  marks: Mark[];
  now: number | null;
  tip: Tip;
  link: ChartLink;
  gather?: boolean;
  withDate: boolean;
  label: string;
  className?: string;
}) {
  const near = (el: HTMLElement, clientX: number): Mark[] => {
    const r = el.getBoundingClientRect();
    const px = (m: Mark) => Math.abs((m.at / 100) * r.width - (clientX - r.left));
    const found = marks.filter((m) => px(m) <= NEAR_PX).sort((a, b) => px(a) - px(b));
    return gather ? found : found.slice(0, 1);
  };
  const below = useRef<HTMLSpanElement>(null);
  const anchor = (el: Element): Element => {
    const box = tip.ref.current;
    if (!box || !below.current) return el;
    return el.getBoundingClientRect().top - box.getBoundingClientRect().top < TIP_FLIP_PX ? below.current : el;
  };
  const point = (el: Element, found: Mark[], clientX?: number) => {
    const entries = found.flatMap((m) => m.entries).sort((a, b) => a.ts - b.ts);
    const r = el.getBoundingClientRect();
    tip.show(anchor(el), <EventList entries={entries} withDate={withDate} />, clientX ?? r.left + r.width / 2);
    link.activate(entries.map((e) => e.id));
  };
  const leave = () => {
    tip.hide();
    link.activate([]);
  };
  const onPointer = (ev: React.PointerEvent<HTMLDivElement>) => {
    // A mouse can hit one mark of a crowd; a finger cannot, and gets them all.
    const id = ev.pointerType === "mouse" ? (ev.target as Element).closest<HTMLElement>("[data-first]")?.dataset.first : undefined;
    const hit = marks.find((m) => m.entries[0]!.id === id);
    const found = hit ? [hit] : near(ev.currentTarget, ev.clientX);
    if (found.length) point(ev.currentTarget, found, ev.clientX);
    else if (ev.pointerType === "mouse") leave();
  };
  const onClick = (ev: React.MouseEvent<HTMLDivElement>) => {
    // A tap opens the tooltip; scrolling to the table would take it away.
    if ((ev.nativeEvent as PointerEvent).pointerType === "touch") return;
    const target = ev.target as Element;
    const id =
      target.closest<HTMLElement>("[data-entry]")?.dataset.entry ??
      target.closest<HTMLElement>("[data-first]")?.dataset.first ??
      near(ev.currentTarget, ev.clientX)[0]?.entries[0]?.id;
    if (id) link.reveal(id);
  };
  return (
    <div
      role="group"
      aria-label={label}
      className={cn("relative", className)}
      data-tip-mark
      onPointerMove={(ev) => ev.pointerType === "mouse" && onPointer(ev)}
      onPointerDown={onPointer}
      onPointerLeave={(ev) => ev.pointerType === "mouse" && leave()}
      onClick={onClick}
      onKeyDown={(ev) => onRovingKey(ev, "ArrowLeft", "ArrowRight")}
    >
      <span ref={below} aria-hidden className="pointer-events-none absolute bottom-5 left-0" />
      <HourGrid lo={lo} hi={hi} />
      {now !== null && <NowLine lo={lo} hi={hi} second={now} />}
      {marks.map((m, i) => (
        <button
          key={m.key}
          type="button"
          data-roving
          data-first={m.entries[0]!.id}
          tabIndex={i === 0 ? 0 : -1}
          aria-label={m.entries.map((e) => `${e.name} at ${eventTime(e)}`).join(", ")}
          className={cn("absolute cursor-pointer focus-visible:outline-2 focus-visible:outline-ring", m.className)}
          style={m.style}
          onFocus={(ev) => ev.currentTarget.matches(":focus-visible") && point(ev.currentTarget, [m])}
          onBlur={leave}
        >
          {m.node}
        </button>
      ))}
    </div>
  );
}
