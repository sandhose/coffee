import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { dueSince, type CareKind, type CareSession } from "@/lib/care";
import { todayParis } from "@/lib/time";
import { live } from "@/queries/live";
import { careLog, nowS } from "../db";

export interface CareData {
  now: number;
  today: string;
  sessions: CareSession[];
  /** Since the last session; null before the first. */
  current: {
    brews: number;
    /** Set while the machine is asking for care; `brews` are those since it started. */
    due: { since: number; brews: number; kinds: CareKind[] } | null;
  } | null;
  /** When reminders started being recorded. */
  remindersSince: number | null;
}

const fetchCare = createServerFn({ method: "GET" }).handler(async (): Promise<CareData> => {
  const { sessions, due, brewsSince, brewsSinceDue, careTimes, remindersSince } = await careLog(env.DB);
  const now = nowS();
  const since = dueSince(due, careTimes, now);
  return {
    now,
    today: todayParis(),
    sessions,
    current: sessions.length ? { brews: brewsSince, due: since === null ? null : { since, brews: brewsSinceDue, kinds: due.at(-1)!.kinds } } : null,
    remindersSince,
  };
});

export function careQuery() {
  return queryOptions({
    queryKey: ["lab", "care"],
    queryFn: ({ signal }) => fetchCare({ signal }),
    ...live<CareData>(() => true),
  });
}
