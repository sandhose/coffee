import { useState } from "react";
import { Swatch, TipRow, fmt1, useTip } from "@/components/common";
import { hourLabel } from "@/components/heatmap";
import { formatDayMonth, localParts } from "@/lib/time";
import type { SupplyKind } from "@/lib/machine/signals";
import { DAY_FROM, KIND, KIND_ORDER, Legend, MARK, Toggle, tipMark } from "@/components/machine/shared";
import { WithSupplies } from "./with-supplies";
import type { SuppliesSummary } from "@/lib/supplies";

export const meta = {
  title: "When it runs dry",
  blurb: "Incidents by the hour or weekday they began, as a count or per 100 brews made in the same slot.",
};

const DAY_TO = 18;
/** Below this, one incident more or less changes the rate too much to show it. */
const MIN_BREWS = 25;
const PLOT_PX = 160;
const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

const WEEKDAY_NAMES = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

type By = "hour" | "weekday";
type Unit = "count" | "rate";

interface Slot {
  label: string;
  title: string;
  brews: number;
  counts: Record<SupplyKind, number>;
}

export function Variant() {
  return <WithSupplies>{(summary) => <When summary={summary} />}</WithSupplies>;
}

function slotsOf(summary: SuppliesSummary, by: By): Slot[] {
  const empty = () => ({ water: 0, grounds: 0, tray: 0, beans: 0 });
  // The quiet hours at both ends share a slot each.
  const slots: Slot[] =
    by === "weekday"
      ? WEEKDAYS.map((label, d) => ({ label, title: `${WEEKDAY_NAMES[d]}s`, brews: summary.brewsByWeekday[d]!, counts: empty() }))
      : Array.from({ length: DAY_TO - DAY_FROM + 2 }, (_, i) => {
          const h = DAY_FROM - 1 + i;
          const early = h < DAY_FROM;
          const late = h === DAY_TO;
          const hours = summary.brewsByHour.slice(early ? 0 : h, late ? 24 : h + 1);
          return {
            label: early ? `<${DAY_FROM}` : late ? `${h}+` : String(h),
            title: early ? `Before ${hourLabel(DAY_FROM)}` : late ? `After ${hourLabel(h)}` : `${hourLabel(h)} to ${hourLabel(h + 1)}`,
            brews: hours.reduce((a, b) => a + b, 0),
            counts: empty(),
          };
        });
  for (const i of summary.incidents) {
    if (i.continues) continue;
    const l = localParts(i.start);
    const index = by === "weekday" ? l.weekday : Math.min(DAY_TO, Math.max(DAY_FROM - 1, l.hour)) - DAY_FROM + 1;
    slots[index]!.counts[i.kind]++;
  }
  return slots;
}

function When({ summary }: { summary: SuppliesSummary }) {
  const [by, setBy] = useState<By>("hour");
  const [unit, setUnit] = useState<Unit>("count");
  const tip = useTip();
  const slots = slotsOf(summary, by);
  const valueOf = (s: Slot, kind: SupplyKind) => (unit === "count" ? s.counts[kind] : s.brews < MIN_BREWS ? 0 : (s.counts[kind] / s.brews) * 100);
  const totalOf = (s: Slot) => KIND_ORDER.reduce((sum, k) => sum + valueOf(s, k), 0);
  const step = [1, 2, 5, 10, 20, 50, 100, 200, 500].find((s) => Math.max(...slots.map(totalOf)) / s <= 4) ?? 1000;
  const top = Math.max(step, Math.ceil(Math.max(...slots.map(totalOf)) / step) * step);
  const ticks = Array.from({ length: top / step + 1 }, (_, i) => i * step);
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap gap-2">
        <Toggle label="Slots" value={by} onChange={setBy} options={[{ value: "hour", label: "By hour" }, { value: "weekday", label: "By weekday" }]} />
        <Toggle label="Unit" value={unit} onChange={setUnit} options={[{ value: "count", label: "Incidents" }, { value: "rate", label: "Per 100 brews" }]} />
      </div>
      <Legend />
      <div ref={tip.ref} className="relative pl-7">
        <div className="relative" style={{ height: PLOT_PX }}>
          {ticks.map((t) => (
            <span key={t} aria-hidden className="absolute inset-x-0 border-t" style={{ bottom: `${(t / top) * 100}%`, borderColor: t ? "var(--grid)" : "var(--baseline)" }}>
              <span className="absolute -left-7 w-5 -translate-y-1/2 text-right text-[11px] tabular-nums text-muted-foreground">{t}</span>
            </span>
          ))}
          <div className="absolute inset-0 flex gap-1">
            {slots.map((s) => (
              <div
                key={s.label}
                className={`flex min-w-0 flex-1 flex-col-reverse items-center gap-[2px] rounded-[3px] ${MARK}`}
                {...tipMark(
                  tip,
                  <div>
                    <div className="mb-1 font-medium">{s.title}</div>
                    {KIND_ORDER.map((k) => (
                      <div key={k} className="flex items-center gap-1.5">
                        <Swatch color={KIND[k].color} />
                        <div className="flex-1">
                          <TipRow label={KIND[k].label} value={unit === "count" || s.brews < MIN_BREWS ? s.counts[k] : `${s.counts[k]} (${fmt1.format(valueOf(s, k))})`} />
                        </div>
                      </div>
                    ))}
                    <TipRow label="Brews made" value={s.brews} />
                  </div>,
                )}
              >
                {unit === "rate" && s.brews < MIN_BREWS && <span className="text-[11px] text-muted-foreground">–</span>}
                {KIND_ORDER.filter((k) => valueOf(s, k) > 0).map((k) => (
                  <span key={k} className="w-full max-w-6 shrink-0 rounded-[2px]" style={{ height: Math.max(1, (valueOf(s, k) / top) * PLOT_PX - 2), background: KIND[k].color }} />
                ))}
              </div>
            ))}
          </div>
        </div>
        <div aria-hidden className="mt-1 flex gap-1 text-[11px] tabular-nums text-muted-foreground">
          {slots.map((s) => (
            <span key={s.label} className="min-w-0 flex-1 text-center">
              {s.label}
            </span>
          ))}
        </div>
        {tip.node}
      </div>
      <p className="text-xs text-muted-foreground">
        Since {formatDayMonth(localParts(summary.observedSince).date)}. More brews mean more incidents, so the count mostly follows how busy
        the machine is.{unit === "rate" && ` A dash marks slots with fewer than ${MIN_BREWS} brews.`}
      </p>
    </div>
  );
}
