import { totalSeconds } from "@/lib/machine/spans";
import { formatShortDate } from "@/lib/time";
import { cn } from "@/lib/utils";
import { useTip } from "../../common";
import { HourAxis, LABEL_COL, NowLine } from "../axis";
import { formatSpan } from "../format-span";
import type { ViewProps } from "./contract";
import { MachineBar, machineDay, type MachineDay } from "./machine-bar";
import { machineSummary } from "./summary";
import { SwarmTrack } from "./swarm-track";
import { WEEK_DOTS } from "./swarm";
import { DayLabel, weekDays } from "./week-days";

/** Diameters of the dots of a day, by `STEP_WIDTHS`. */
const DAY_DOTS = [8, 9, 10, 11, 12, 13];

const secondsOn = (day: MachineDay) => totalSeconds(day.spans.filter((s) => s.state === "on" || s.state === "care"));

const Summary = ({ data, on }: { data: ViewProps["data"]; on: number }) => (
  <p className="pt-2 text-xs text-muted-foreground">{machineSummary(data, on)}</p>
);

export function MachineDayView({ data, entries, hours, now, link }: ViewProps) {
  const tip = useTip();
  const machine = machineDay(data, data.first);
  const known = machine.spans.length > 0;
  const brews = entries.reduce((a, e) => a + (e.care ? 0 : e.n), 0);
  return (
    <div ref={tip.ref} className="relative">
      <div className="flex items-stretch">
        <div className={cn(LABEL_COL, "flex items-end justify-between pb-1 text-muted-foreground")}>
          <span>Brews</span>
          <span className="tabular-nums">{brews || ""}</span>
        </div>
        <div className="min-w-0 flex-1">
          <SwarmTrack
            {...hours}
            entries={entries}
            dots={DAY_DOTS}
            minHeight={96}
            now={now}
            tip={tip}
            link={link}
            withDate={false}
            label="Brews"
            className="border-b border-[var(--baseline)]"
          />
        </div>
      </div>
      {known && (
        <div className="flex items-center">
          <div className={cn(LABEL_COL, "pt-1.5 text-muted-foreground")}>Machine</div>
          <div className="relative flex-1 pt-1.5">
            <MachineBar {...hours} day={machine} date={data.first} now={data.now} tip={tip} label="Machine" className="h-5" />
            {now !== null && <NowLine {...hours} second={now} />}
          </div>
        </div>
      )}
      <HourAxis {...hours} now={now} />
      <Summary data={data} on={secondsOn(machine)} />
      {tip.node}
    </div>
  );
}

export function MachineWeekView({ data, entries, hours, now, link }: ViewProps) {
  const tip = useTip();
  const days = weekDays(data, entries).map((day) => ({ day, machine: machineDay(data, day.date) }));
  return (
    <div ref={tip.ref} className="relative">
      {days.map(({ day, machine }) => {
        const on = secondsOn(machine);
        return (
          <div key={day.date} className="flex items-stretch">
            <div className={cn(LABEL_COL, "flex flex-col justify-end pb-1")}>
              <DayLabel day={day} />
              <div className="h-4 text-right text-[11px] tabular-nums text-muted-foreground">{on > 0 && `on ${formatSpan(on)}`}</div>
            </div>
            <div className="min-w-0 flex-1 pb-2">
              <SwarmTrack
                {...hours}
                entries={day.entries}
                dots={WEEK_DOTS}
                minHeight={34}
                now={day.isToday ? now : null}
                tip={tip}
                link={link}
                withDate
                label={formatShortDate(day.date)}
                className="border-b border-[var(--baseline)]"
              />
              <MachineBar
                {...hours}
                day={machine}
                date={day.date}
                now={data.now}
                tip={tip}
                label={`Machine on ${formatShortDate(day.date)}`}
                className="mt-0.5 h-3"
              />
            </div>
          </div>
        );
      })}
      <HourAxis {...hours} />
      <Summary data={data} on={days.reduce((a, d) => a + secondsOn(d.machine), 0)} />
      {tip.node}
    </div>
  );
}
