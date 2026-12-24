import type { StatusSegment } from "@/lib/aggregate";
import { STATUS_LABEL, type MachineStatus } from "@/lib/products";
import { addDays, formatClock, localParts, midnightUtc } from "@/lib/time";
import { cn } from "@/lib/utils";
import { TipRow, type useTip } from "../common";
import { STATUS_COLOR } from "../overview";
import { pct } from "./model";

export type Tip = ReturnType<typeof useTip>;

export const LABEL_COL = "w-24 shrink-0 pr-2 text-xs sm:w-32";

export interface Hours {
  lo: number;
  hi: number;
}

export function HourGrid({ lo, hi }: Hours) {
  return Array.from({ length: hi - lo + 1 }, (_, i) => (
    <span
      key={i}
      aria-hidden
      className="absolute inset-y-0 w-px bg-[var(--grid)]"
      style={{ left: `${(i / (hi - lo)) * 100}%` }}
    />
  ));
}

export function NowLine({ lo, hi, second }: Hours & { second: number }) {
  const left = pct(second, lo, hi);
  if (left < 0 || left > 100) return null;
  return <span aria-hidden className="absolute inset-y-0 w-px bg-foreground/70" style={{ left: `${left}%` }} />;
}

/** Hour labels closer than this to the "now" label would run into it. */
const NOW_CLEARANCE_PCT = 11;

export function HourAxis({ lo, hi, now }: Hours & { now?: number | null }) {
  const step = hi - lo > 14 ? 3 : 2;
  const nowAt = now == null ? null : pct(now, lo, hi);
  return (
    <div className="flex pt-1">
      <div className={LABEL_COL} />
      <div className="relative h-4 flex-1 text-[11px] tabular-nums text-muted-foreground" aria-hidden>
        {Array.from({ length: hi - lo + 1 }, (_, i) => lo + i)
          .filter((h) => h % step === 0)
          .map((h) => ({ h, left: pct(h * 3600, lo, hi) }))
          .filter(({ left }) => nowAt === null || Math.abs(left - nowAt) > NOW_CLEARANCE_PCT)
          .map(({ h, left }) => (
            <span key={h} className="absolute -translate-x-1/2" style={{ left: `${left}%` }}>
              {String(h).padStart(2, "0")}
            </span>
          ))}
        {nowAt !== null && nowAt >= 0 && nowAt <= 100 && (
          <span className="absolute -translate-x-1/2 font-medium text-foreground" style={{ left: `${nowAt}%` }}>
            now
          </span>
        )}
      </div>
    </div>
  );
}

function formatSpan(seconds: number): string {
  if (seconds < 60) return `${seconds} s`;
  const m = Math.round(seconds / 60);
  return m < 60 ? `${m} min` : `${Math.floor(m / 60)} h ${m % 60} min`;
}

function SegmentDetails({ s, open }: { s: StatusSegment; open: boolean }) {
  return (
    <div className="space-y-0.5">
      <div className="font-medium">{STATUS_LABEL[s.status]}</div>
      <TipRow label="Time" value={`${formatClock(s.from)} – ${open ? "now" : formatClock(s.to)}`} />
      <TipRow label="For" value={formatSpan(s.to - s.from)} />
    </div>
  );
}

const DAY_S = 86_400;

/** The machine's statuses during Paris day `date`. Short dropouts keep a visible width. */
export function StatusStrip({
  segments,
  date,
  now,
  lo,
  hi,
  tip,
  className,
}: Hours & { segments: StatusSegment[]; date: string; now: number; tip: Tip; className?: string }) {
  const start = midnightUtc(date);
  const end = midnightUtc(addDays(date, 1));
  const bands = segments.flatMap((s) => {
    const from = Math.max(s.from, start);
    const to = Math.min(s.to, end);
    if (to <= from) return [];
    const a = Math.max(0, pct(localParts(from).secondOfDay, lo, hi));
    const b = Math.min(100, pct(to === end ? DAY_S : localParts(to).secondOfDay, lo, hi));
    return b <= a ? [] : [{ s, a, b, clipped: { status: s.status, from, to } }];
  });
  // Last painted wins where the minimum width makes neighbours overlap.
  bands.sort((x, y) => Number(x.s.status === "away") - Number(y.s.status === "away"));
  return (
    <div className={cn("relative", className)} data-tip-mark>
      {bands.map(({ s, a, b, clipped }) => {
        const show = (ev: React.PointerEvent) => tip.show(ev.currentTarget, <SegmentDetails s={clipped} open={clipped.to === now} />, ev.clientX);
        return (
          <span
            key={`${s.from}-${s.status}`}
            className="absolute inset-y-0 rounded-[2px]"
            style={{
              left: `${a}%`,
              width: `calc(${b - a}% - 1px)`,
              minWidth: s.status === "away" ? 3 : 1,
              background: STATUS_COLOR[s.status],
            }}
            onPointerMove={(ev) => ev.pointerType === "mouse" && show(ev)}
            onPointerDown={show}
            onPointerLeave={(ev) => ev.pointerType === "mouse" && tip.hide()}
          />
        );
      })}
    </div>
  );
}

/** The statuses present in `segments`, without the care programme's own steps. */
export function statusesIn(segments: StatusSegment[]): MachineStatus[] {
  const present = new Set(segments.map((s): MachineStatus => (s.status === "descaling" || s.status === "cleaning" ? "care" : s.status)));
  return (Object.keys(STATUS_LABEL) as MachineStatus[]).filter((s) => present.has(s));
}
