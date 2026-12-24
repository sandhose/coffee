import type { ReactNode } from "react";
import { REASON_LABEL, clip, spansOf, type MachineSpan, type MachineState, type Stop } from "@/lib/machine/spans";
import { addDays, formatClock, localParts, midnightUtc } from "@/lib/time";
import type { TimelineData } from "@/lib/types/timeline";
import { cn } from "@/lib/utils";
import { TipRow } from "../../common";
import { STATUS_COLOR } from "../../overview";
import type { Hours, Tip } from "../axis";
import { formatSpan } from "../format-span";
import { onRovingKey } from "../link";
import { pct } from "../model";

const STATE_LABEL: Record<MachineState, string> = { on: "On", off: "Off", care: "Care programme", away: "Out of reach", offline: "Monitor offline" };
const STATE_CLASS: Record<MachineState, string> = {
  on: "inset-0 rounded-[2px]",
  care: "inset-0 rounded-[2px]",
  off: "inset-x-0 top-1/2 h-0.5 -translate-y-1/2",
  away: "inset-x-0 top-1/2 h-0 border-t border-dashed border-muted-foreground",
  offline: "inset-x-0 top-1/2 h-0 border-t-2 border-dotted border-muted-foreground",
};
const STATE_COLOR: Record<MachineState, string | undefined> = {
  on: `color-mix(in srgb, ${STATUS_COLOR.connected} 50%, var(--card))`,
  care: STATUS_COLOR.care,
  off: "var(--baseline)",
  away: undefined,
  offline: undefined,
};
const STOP_STYLE = { background: STATUS_COLOR.machine_alert };
const NOT_FIXED_STYLE = {
  background: `repeating-linear-gradient(135deg, ${STATUS_COLOR.machine_alert} 0 2px, var(--card) 2px 4px)`,
  boxShadow: `inset 0 0 0 1px ${STATUS_COLOR.machine_alert}`,
};

const reasonsOf = (stop: Stop) => stop.reasons.map((r) => REASON_LABEL[r]).join(", ");

export interface MachineDay {
  spans: MachineSpan[];
  stops: Stop[];
}

/** What the machine did on Paris day `date`. */
export function machineDay(data: TimelineData, date: string): MachineDay {
  const [start, end] = [midnightUtc(date), midnightUtc(addDays(date, 1))];
  return { spans: clip(spansOf(data.status), start, end), stops: clip(data.stops, start, end) };
}

const DAY_S = 86_400;

function SpanTip({ title, span, now, note }: { title: string; span: { from: number; to: number }; now: number; note?: ReactNode }) {
  return (
    <div className="space-y-0.5">
      <div className="font-medium">{title}</div>
      <TipRow label="Time" value={`${formatClock(span.from, true)} – ${span.to === now ? "now" : formatClock(span.to, true)}`} />
      <TipRow label="For" value={formatSpan(span.to - span.from)} />
      {note && <div className="text-muted-foreground">{note}</div>}
    </div>
  );
}

/** One bar for the machine's day: on, off, and the stops when it waited for someone. */
export function MachineBar({
  day: { spans, stops },
  date,
  now,
  lo,
  hi,
  tip,
  label,
  className,
}: Hours & { day: MachineDay; date: string; now: number; tip: Tip; label: string; className: string }) {
  const end = midnightUtc(addDays(date, 1));
  const place = (s: { from: number; to: number }) => {
    const a = Math.max(0, pct(localParts(s.from).secondOfDay, lo, hi));
    const b = Math.min(100, pct(s.to === end ? DAY_S : localParts(s.to).secondOfDay, lo, hi));
    return { a, b };
  };
  const items = [
    ...spans.map((s) => ({ s, stop: null, title: STATE_LABEL[s.state], ...place(s) })),
    ...stops.map((s) => ({ s, stop: s, title: reasonsOf(s), ...place(s) })),
  ]
    .filter((i) => i.b > i.a)
    .sort((x, y) => x.s.from - y.s.from || Number(x.stop !== null) - Number(y.stop !== null));
  return (
    <div role="group" aria-label={label} data-tip-mark className={cn("relative", className)} onKeyDown={(ev) => onRovingKey(ev, "ArrowLeft", "ArrowRight")}>
      {items.map(({ s, stop, title, a, b }, i) => {
        const show = (el: Element, x?: number) =>
          tip.show(el, <SpanTip title={title} span={s} now={now} note={stop?.abandoned && "Not fixed before the machine went off"} />, x);
        return (
          <button
            key={`${stop ? "stop" : "span"}-${s.from}`}
            type="button"
            data-roving
            tabIndex={i === 0 ? 0 : -1}
            aria-label={`${title}, ${formatClock(s.from, true)} to ${s.to === now ? "now" : formatClock(s.to, true)}`}
            className={cn(
              "absolute inset-y-0 focus-visible:z-20 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-ring",
              stop && "z-10 after:absolute after:-inset-x-1 after:-inset-y-1",
            )}
            style={{ left: `${a}%`, width: `calc(${b - a}% - ${stop ? 0 : 1}px)`, minWidth: stop ? 3 : 1 }}
            onPointerMove={(ev) => ev.pointerType === "mouse" && show(ev.currentTarget, ev.clientX)}
            onPointerDown={(ev) => show(ev.currentTarget, ev.clientX)}
            onPointerLeave={(ev) => ev.pointerType === "mouse" && tip.hide()}
            onFocus={(ev) => ev.currentTarget.matches(":focus-visible") && show(ev.currentTarget)}
            onBlur={tip.hide}
          >
            <span
              className={cn("absolute", stop ? "inset-0 rounded-[2px]" : STATE_CLASS[(s as MachineSpan).state])}
              style={stop ? (stop.abandoned ? NOT_FIXED_STYLE : STOP_STYLE) : { background: STATE_COLOR[(s as MachineSpan).state] }}
            />
          </button>
        );
      })}
    </div>
  );
}

function Key({ className, style, children }: { className: string; style?: React.CSSProperties; children: ReactNode }) {
  return (
    <span className="flex items-center gap-1.5">
      <span aria-hidden className={cn("w-3 shrink-0", className)} style={style} />
      {children}
    </span>
  );
}

const STATES: MachineState[] = ["on", "off", "care", "away", "offline"];

/** Only what the period shows. */
export function MachineLegend({ data }: { data: TimelineData }) {
  const present = new Set(spansOf(data.status).map((s) => s.state));
  return (
    <>
      {STATES.filter((s) => present.has(s)).map((s) => (
        <Key key={s} className={s === "off" ? "h-0.5" : s === "away" ? "border-t border-dashed border-muted-foreground" : s === "offline" ? "border-t-2 border-dotted border-muted-foreground" : "h-2.5 rounded-[2px]"} style={{ background: STATE_COLOR[s] }}>
          {STATE_LABEL[s]}
        </Key>
      ))}
      {data.stops.some((s) => !s.abandoned) && (
        <Key className="h-2.5 rounded-[2px]" style={STOP_STYLE}>
          Stopped until fixed
        </Key>
      )}
      {data.stops.some((s) => s.abandoned) && (
        <Key className="h-2.5 rounded-[2px]" style={NOT_FIXED_STYLE}>
          Stopped, not fixed before it went off
        </Key>
      )}
    </>
  );
}
