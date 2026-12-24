import { dueSince } from "@/lib/care";
import { todayParis } from "@/lib/time";
import type { CareData } from "@/lib/types/care";
import { careLog, nowS } from "./db";

export async function getCare(db: D1Database): Promise<CareData> {
  const { sessions, due, brewsSince, brewsSinceDue, careTimes, remindersSince } = await careLog(db);
  const now = nowS();
  const since = dueSince(due, careTimes, now);
  return {
    now,
    today: todayParis(),
    sessions,
    current: sessions.length ? { brews: brewsSince, due: since === null ? null : { since, brews: brewsSinceDue, kinds: due.at(-1)!.kinds } } : null,
    remindersSince,
  };
}
