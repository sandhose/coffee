import { addDays, formatShortDate, localParts } from "@/lib/time";
import type { TimelineData } from "@/lib/types/timeline";
import { cn } from "@/lib/utils";
import { PlainLink } from "../../common";
import type { Entry } from "../model";

export interface WeekDay {
  date: string;
  entries: Entry[];
  brews: number;
  isToday: boolean;
  isFuture: boolean;
}

export function weekDays(data: TimelineData, entries: Entry[]): WeekDay[] {
  const today = localParts(data.now).date;
  return Array.from({ length: 7 }, (_, i) => {
    const date = addDays(data.first, i);
    const items = entries.filter((e) => e.date === date);
    return {
      date,
      entries: items,
      brews: items.reduce((a, e) => a + (e.care ? 0 : e.n), 0),
      isToday: date === today,
      isFuture: date > today,
    };
  });
}

/** The day's name, which opens it, and its number of brews. */
export function DayLabel({ day: { date, brews, isToday, isFuture } }: { day: WeekDay }) {
  return (
    <div className="flex justify-between gap-1">
      <PlainLink
        update={{ zoom: undefined, date: isToday ? undefined : date, page: undefined }}
        className={cn(
          "truncate text-muted-foreground underline-offset-2 hover:text-foreground hover:underline",
          isToday && "font-medium text-foreground",
        )}
      >
        {formatShortDate(date)}
      </PlainLink>
      <span className="tabular-nums text-muted-foreground">{isFuture ? "" : brews}</span>
    </div>
  );
}
