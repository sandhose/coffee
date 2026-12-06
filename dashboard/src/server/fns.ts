import { createServerFn } from "@tanstack/react-start";
import { setResponseHeader } from "@tanstack/react-start/server";
import { env } from "cloudflare:workers";
import { validateSearch, type DashboardSearch } from "@/lib/search";
import { localParts, mondayOfIsoWeek, startOfWeek } from "@/lib/time";
import { getDaily, getOverview, getPatterns, getTimeline } from "./data";

export const CACHE_CONTROL = "public, max-age=60, stale-while-revalidate=60";

export const getDashboard = createServerFn({ method: "GET" })
  .validator((raw: DashboardSearch) => validateSearch(raw as Record<string, unknown>))
  .handler(async ({ data: search }) => {
    setResponseHeader("Cache-Control", CACHE_CONTROL);
    const db = env.DB;
    const overview = await getOverview(db);
    const today = localParts(overview.now).date;
    const anchor = search.date && search.date < today ? search.date : today;
    const thisMonday = startOfWeek(today);
    const asked = search.week ? mondayOfIsoWeek(search.week) : null;
    const week = asked && asked < thisMonday ? asked : thisMonday;
    const [daily, timeline, patterns] = await Promise.all([
      getDaily(db, search.range ?? "30", overview.firstDate),
      getTimeline(db, search.zoom ?? "day", anchor, search.page ?? 1),
      getPatterns(db, search.pmode ?? "week", week, search.cmp ?? "12w", overview.firstDate),
    ]);
    return { overview, daily, timeline, patterns };
  });

export type Dashboard = Awaited<ReturnType<typeof getDashboard>>;
