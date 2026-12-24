import { useRef, type ReactNode } from "react";
import { cn } from "@/lib/utils";
import { HourGrid, NowLine, type Hours, type Tip } from "./axis";
import { EventList, eventTime } from "./details";
import { onRovingKey, type ChartLink } from "./link";
import type { Entry } from "./model";

export interface Mark {
  key: string;
  entries: Entry[];
  className?: string;
  style?: React.CSSProperties;
  node: ReactNode;
}

/** How far from a mark, in pixels, the pointer still picks it. */
const NEAR_PX = 9;

/** `Tip` opens downwards from marks this close to the top of the chart. */
const TIP_FLIP_PX = 140;

export interface MarkGroupProps {
  marks: Mark[];
  tip: Tip;
  link: ChartLink;
  /**
   * What the pointer picks when it is near marks but not on one: the closest
   * along the time axis (`column`), all those in reach along it (`lane`), or
   * the closest in any direction (`dot`). A finger that hits several dots gets them all.
   */
  pick: "column" | "lane" | "dot";
  withDate: boolean;
  label: string;
  className?: string;
  style?: React.CSSProperties;
}

/**
 * Marks of events, linked to the table: pointing or focusing one shows its
 * tooltip and its row, a click brings the row into view. The marks are a single
 * tab stop, with arrow keys between them. `children` are drawn under the marks.
 */
export function MarkGroup({ marks, tip, link, pick, withDate, label, className, style, children }: MarkGroupProps & { children?: ReactNode }) {
  const near = (el: HTMLElement, x: number, y: number, one: boolean): Mark[] => {
    const found: { mark: Mark; px: number }[] = [];
    el.querySelectorAll("[data-first]").forEach((node, i) => {
      const r = node.getBoundingClientRect();
      const px =
        pick === "dot"
          ? Math.hypot(Math.max(r.left - x, x - r.right, 0), Math.max(r.top - y, y - r.bottom, 0))
          : Math.abs((r.left + r.right) / 2 - x);
      if (px <= NEAR_PX) found.push({ mark: marks[i]!, px });
    });
    found.sort((a, b) => a.px - b.px);
    return (one ? found.slice(0, 1) : found).map((f) => f.mark);
  };
  const below = useRef<HTMLSpanElement>(null);
  const anchor = (group: HTMLElement, mark: Mark): Element => {
    if (pick === "dot") {
      const button = group.querySelector(`[data-first="${mark.entries[0]!.id}"]`);
      if (button) return button;
    }
    const box = tip.ref.current;
    if (!box || !below.current) return group;
    return group.getBoundingClientRect().top - box.getBoundingClientRect().top < TIP_FLIP_PX ? below.current : group;
  };
  const point = (group: HTMLElement, found: Mark[], clientX: number) => {
    const entries = found.flatMap((m) => m.entries).sort((a, b) => a.ts - b.ts);
    tip.show(anchor(group, found[0]!), <EventList entries={entries} withDate={withDate} />, clientX);
    link.activate(entries.map((e) => e.id));
  };
  const leave = () => {
    tip.hide();
    link.activate([]);
  };
  const onPointer = (ev: React.PointerEvent<HTMLDivElement>) => {
    const mouse = ev.pointerType === "mouse";
    // A mouse can hit one mark of a crowd; a finger cannot, and gets them all.
    const id = mouse ? (ev.target as Element).closest<HTMLElement>("[data-first]")?.dataset.first : undefined;
    const hit = marks.find((m) => m.entries[0]!.id === id);
    const one = pick === "column" || (pick === "dot" && mouse);
    const found = hit ? [hit] : near(ev.currentTarget, ev.clientX, ev.clientY, one);
    if (found.length) point(ev.currentTarget, found, ev.clientX);
    else if (mouse) leave();
  };
  const onClick = (ev: React.MouseEvent<HTMLDivElement>) => {
    // A tap opens the tooltip; scrolling to the table would take it away.
    if ((ev.nativeEvent as PointerEvent).pointerType === "touch") return;
    const target = ev.target as Element;
    const id =
      target.closest<HTMLElement>("[data-entry]")?.dataset.entry ??
      target.closest<HTMLElement>("[data-first]")?.dataset.first ??
      near(ev.currentTarget, ev.clientX, ev.clientY, true)[0]?.entries[0]?.id;
    if (id) link.reveal(id);
  };
  return (
    <div
      role="group"
      aria-label={label}
      className={cn("relative", className)}
      style={style}
      data-tip-mark
      onPointerMove={(ev) => ev.pointerType === "mouse" && onPointer(ev)}
      onPointerDown={onPointer}
      onPointerLeave={(ev) => ev.pointerType === "mouse" && leave()}
      onClick={onClick}
      onKeyDown={(ev) => onRovingKey(ev, "ArrowLeft", "ArrowRight")}
    >
      <span ref={below} aria-hidden className="pointer-events-none absolute bottom-5 left-0" />
      {children}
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
          onFocus={(ev) => {
            const el = ev.currentTarget;
            if (!el.matches(":focus-visible")) return;
            const r = el.getBoundingClientRect();
            point(el.parentElement!, [m], r.left + r.width / 2);
          }}
          onBlur={leave}
        >
          {m.node}
        </button>
      ))}
    </div>
  );
}

/** One time-of-day track: marks over the lines of the hours and of the current time. */
export function Track({ lo, hi, now, ...group }: Hours & MarkGroupProps & { now: number | null }) {
  return (
    <MarkGroup {...group}>
      <HourGrid lo={lo} hi={hi} />
      {now !== null && <NowLine lo={lo} hi={hi} second={now} />}
    </MarkGroup>
  );
}
