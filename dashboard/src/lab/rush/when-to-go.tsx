import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Toggle } from "@/components/machine/shared";
import { WORKING_HOURS, hourWindow } from "@/lib/hours";
import { TipRow, fmt1, useTip } from "@/components/common";
import { hourLabel } from "@/components/heatmap";
import { formatDayMonth, localParts } from "@/lib/time";
import { useNow } from "@/lib/use-now";
import { busyQuery } from "@/server/lab/rush";
import { BUSY_SLOT_S } from "@/lib/rush";
import { tipProps } from "./parts";

export const meta = {
  title: "How often the machine is in use",
  blurb: "Share of each half hour spent brewing on an average workday: the chance of finding someone's coffee running.",
};

const HEIGHT = 170;
const PER_HOUR = 3600 / BUSY_SLOT_S;

function clock(slot: number): string {
  return `${String(Math.floor(slot / PER_HOUR)).padStart(2, "0")}:${slot % PER_HOUR ? "30" : "00"}`;
}

function range(slot: number): string {
  return `${clock(slot)}–${clock(slot + 1)}`;
}

export function Variant() {
  const { data } = useSuspenseQuery(busyQuery());
  const now = localParts(useNow(data.now));
  const tip = useTip();
  const [hours, setHours] = useState<"working" | "all">("working");
  if (data.days === 0) return <p className="text-sm text-muted-foreground">No complete workday recorded yet.</p>;
  const all = data.share.map((share, slot) => ({ slot, share: share * 100, brews: data.brews[slot]! }));
  const used = all.filter((s) => s.brews > 0 || s.share > 0).map((s) => s.slot / PER_HOUR);
  const [from, to] = hours === "all" ? hourWindow(used) : WORKING_HOURS;
  const slots = all.slice(from * PER_HOUR, to * PER_HOUR);
  const [lo, hi] = WORKING_HOURS;
  const total = all.reduce((sum, s) => sum + s.brews, 0);
  const outside = all.filter((s) => s.slot < lo * PER_HOUR || s.slot >= hi * PER_HOUR).reduce((sum, s) => sum + s.brews, 0);
  const tickStep = to - from > 14 ? 4 : 2;
  const peak = all.reduce((a, b) => (b.share > a.share ? b : a));
  const step = peak.share > 20 ? 10 : 5;
  const top = Math.max(step, Math.ceil(peak.share / step) * step);
  const ticks = Array.from({ length: top / step + 1 }, (_, i) => i * step);
  const current = now.weekday < 5 ? Math.floor(now.secondOfDay / BUSY_SLOT_S) : -1;
  const columns = { gridTemplateColumns: `repeat(${slots.length}, minmax(0, 1fr))` };
  const here = current < 0 ? undefined : all[current];
  return (
    <div ref={tip.ref} className="relative text-xs tabular-nums">
      <p className="text-sm">
        Most in use {range(peak.slot)}, <strong className="font-semibold">{Math.round(peak.share)}%</strong> of the time.
        {here && here !== peak && (
          <>
            {" "}
            At this time of day: <strong className="font-semibold">{Math.round(here.share)}%</strong>.
          </>
        )}
      </p>
      {outside > 0 && (
        <div className="mt-3 flex flex-wrap items-center gap-x-3 gap-y-1">
          <Toggle
            label="Hours shown"
            value={hours}
            onChange={setHours}
            options={[
              { value: "working", label: `${hourLabel(lo)}–${hourLabel(hi)}` },
              { value: "all", label: "All hours" },
            ]}
          />
          <span className="text-muted-foreground">
            {outside / total < 0.005 ? "<1" : Math.round((outside / total) * 100)}% of brews are before {hourLabel(lo)} or after {hourLabel(hi)}.
          </span>
        </div>
      )}
      <div className="mt-4 flex gap-2">
        <div className="relative w-7 shrink-0 text-muted-foreground" style={{ height: HEIGHT }} aria-hidden>
          {ticks.map((t) => (
            <span key={t} className="absolute right-0 -translate-y-1/2" style={{ top: `${(1 - t / top) * 100}%` }}>
              {t}%
            </span>
          ))}
        </div>
        <div className="min-w-0 flex-1">
          <div className="relative" style={{ height: HEIGHT }}>
            {ticks.map((t) => (
              <span
                key={t}
                aria-hidden
                className="absolute inset-x-0 h-px"
                style={{ top: `${(1 - t / top) * 100}%`, background: t === 0 ? "var(--baseline)" : "var(--grid)" }}
              />
            ))}
            <div className="absolute inset-0 grid" style={columns}>
              {slots.map((s) => (
                <div
                  key={s.slot}
                  role="img"
                  tabIndex={0}
                  className="flex items-end justify-center px-px hover:bg-muted/60"
                  {...tipProps(
                    tip,
                    <>
                      <div className="mb-1 font-medium">{range(s.slot)}</div>
                      <TipRow label="In use" value={`${s.share.toFixed(1)}%`} />
                      <TipRow label="Brewing" value={`${fmt1.format((s.share / 100) * 30)} of 30 min`} />
                      <TipRow label="Brews" value={fmt1.format(s.brews)} />
                    </>,
                    `${range(s.slot)}: in use ${s.share.toFixed(1)}% of the time`,
                  )}
                >
                  <span
                    className="w-full max-w-6 rounded-t-[4px]"
                    style={{ height: `${(s.share / top) * 100}%`, background: s.slot === current ? "var(--foreground)" : "var(--chart-1)" }}
                  />
                </div>
              ))}
            </div>
          </div>
          <div className="relative mt-1.5 h-4 text-muted-foreground" aria-hidden>
            {Array.from({ length: Math.floor((to - from) / tickStep) + 1 }, (_, i) => from + i * tickStep).map((h) => (
              <span
                key={h}
                className="absolute -translate-x-1/2"
                style={{ left: `${((h - from) / (to - from)) * 100}%` }}
              >
                {String(h).padStart(2, "0")}h
              </span>
            ))}
          </div>
        </div>
      </div>
      <p className="mt-3 text-muted-foreground">
        {here && slots.includes(here) && (
          <>
            <span aria-hidden className="mr-1 inline-block h-2.5 w-3 rounded-[2px] bg-foreground align-baseline" /> The current half
            hour.{" "}
          </>
        )}
        Averages {data.days} workdays since {formatDayMonth(data.first)}. Brews before 7 December have no recorded duration and count as the
        median one of their product.
      </p>
      {tip.node}
    </div>
  );
}
