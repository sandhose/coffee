import { gapText, gapsIn } from "@/lib/incomplete";
import { addDays, daysBetween, formatDate, formatWeekdayDay, localParts } from "@/lib/time";
import type { TimelineData } from "@/lib/types/timeline";
import { cn } from "@/lib/utils";
import { PlainLink, TipRow, useSearchNavigate, useTip } from "../common";
import { hourLabel, stepOf } from "../heatmap";
import type { Hours } from "./axis";
import type { ChartLink } from "./link";
import type { Entry } from "./model";

const STEPS = [0, 1, 2, 3, 4, 5, 6, 7];

export function IncompleteMark({ title }: { title?: string }) {
  return (
    <span
      title={title}
      role={title ? "img" : undefined}
      aria-label={title}
      aria-hidden={title ? undefined : true}
      className="inline-block size-2.5 shrink-0 rounded-[2px] border border-muted-foreground"
      style={{ background: "repeating-linear-gradient(135deg, var(--muted-foreground) 0 1px, transparent 1px 3px)" }}
    />
  );
}

export function CareMark({ title }: { title?: string }) {
  return (
    <span
      title={title}
      role={title ? "img" : undefined}
      aria-label={title}
      aria-hidden={title ? undefined : true}
      className="inline-block size-1.5 shrink-0 rotate-45 bg-foreground"
    />
  );
}

const brewsOf = (entries: Entry[]) => entries.reduce((a, e) => a + e.n, 0);

export function MonthView({
  data,
  entries,
  hours: { lo, hi },
  link,
}: {
  data: TimelineData;
  entries: Entry[];
  hours: Hours;
  link: ChartLink;
}) {
  const tip = useTip();
  const navigate = useSearchNavigate();
  const today = localParts(data.now).date;
  const hours = Array.from({ length: hi - lo }, (_, i) => lo + i);

  const cells = new Map<string, Entry[]>();
  const care = new Map<string, string[]>();
  for (const e of entries) {
    if (e.care) {
      care.set(e.date, [...(care.get(e.date) ?? []), e.name]);
      continue;
    }
    const key = `${e.date} ${e.hour}`;
    const cell = cells.get(key);
    if (cell) cell.push(e);
    else cells.set(key, [e]);
  }
  const max = Math.max(0, ...[...cells.values()].map(brewsOf));

  return (
    <div ref={tip.ref} className="relative">
      <div
        role="table"
        aria-label="Brews by day and hour"
        className="grid gap-[2px] text-xs"
        style={{ gridTemplateColumns: `minmax(3.25rem, auto) repeat(${hours.length}, minmax(0, 1fr)) 2.25rem` }}
      >
        {Array.from({ length: daysBetween(data.first, data.next) }, (_, i) => addDays(data.first, i)).map((date) => {
          const update = { zoom: undefined, date: date === today ? undefined : date, page: undefined };
          const future = date > today;
          const names = care.get(date);
          const missed = gapsIn(data.gaps, date, addDays(date, 1));
          const gap = missed.length > 0 && `Not recorded: ${missed.map(gapText).join("; ")}`;
          const total = hours.reduce((a, h) => a + brewsOf(cells.get(`${date} ${h}`) ?? []), 0);
          return (
            <div role="row" key={date} className="contents">
              <div role="rowheader" className="flex items-center gap-1.5 whitespace-nowrap pr-2 text-muted-foreground">
                {future ? (
                  formatWeekdayDay(date)
                ) : (
                  <PlainLink
                    update={update}
                    className={cn("underline-offset-2 hover:text-foreground hover:underline", date === today && "font-medium text-foreground")}
                  >
                    {formatWeekdayDay(date)}
                  </PlainLink>
                )}
                {names && <CareMark title={names.join(", ")} />}
                {gap && <IncompleteMark title={gap} />}
              </div>
              {hours.map((h) => {
                const cell = cells.get(`${date} ${h}`) ?? [];
                const v = brewsOf(cell);
                const describe = (el: Element) => {
                  tip.show(
                    el,
                    <div>
                      <div className="font-medium">{formatDate(date)}</div>
                      <TipRow label={`${hourLabel(h)}–${hourLabel(h + 1)}`} value={`${v} ${v === 1 ? "brew" : "brews"}`} />
                      {gap && <div className="text-muted-foreground">{gap}</div>}
                    </div>,
                  );
                  link.activate(cell.map((e) => e.id));
                };
                return (
                  <div
                    role="cell"
                    key={h}
                    data-tip-mark
                    aria-label={`${hourLabel(h)}: ${v}`}
                    className={cn(
                      "h-4 rounded-[3px] outline-offset-1",
                      future
                        ? "opacity-40"
                        : "cursor-pointer hover:outline hover:outline-2 hover:outline-foreground/60",
                      cell.some((e) => link.active.has(e.id)) && "outline outline-2 outline-foreground",
                    )}
                    style={{ background: `var(--seq-${stepOf(v, max)})` }}
                    onPointerEnter={(ev) => !future && describe(ev.currentTarget)}
                    onPointerLeave={(ev) => {
                      if (ev.pointerType !== "mouse") return;
                      tip.hide();
                      link.activate([]);
                    }}
                    onClick={(ev) => {
                      // A tap reads the value; the day's label is the link on touch screens.
                      if (future || (ev.nativeEvent as PointerEvent).pointerType === "touch") return;
                      navigate(update);
                    }}
                  />
                );
              })}
              <div role="cell" className="flex items-center justify-end tabular-nums text-muted-foreground">
                {future ? "" : total}
              </div>
            </div>
          );
        })}
        <div className="contents text-[11px] text-muted-foreground" aria-hidden>
          <div />
          {hours.map((h) => (
            <div key={h} className="flex justify-center pt-1 tabular-nums">
              {h % 3 === 0 && String(h).padStart(2, "0")}
            </div>
          ))}
          <div className="pt-1 text-right">day</div>
        </div>
      </div>
      <div className="mt-3 flex items-center gap-2 text-xs text-muted-foreground">
        <span>0</span>
        <div className="flex gap-[2px]" aria-hidden>
          {STEPS.map((i) => (
            <span key={i} className="h-2.5 w-4 rounded-[2px]" style={{ background: `var(--seq-${i})` }} />
          ))}
        </div>
        <span className="tabular-nums">{max}</span>
        <span>brews per hour</span>
      </div>
      {tip.node}
    </div>
  );
}
