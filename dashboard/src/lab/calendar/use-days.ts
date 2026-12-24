import { useSuspenseQuery } from "@tanstack/react-query";
import type { Day } from "@/lib/days";
import { calendarQuery } from "@/queries/calendar";

export function useDays(): Day[] {
  return useSuspenseQuery(calendarQuery()).data.days;
}
