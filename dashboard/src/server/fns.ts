import { createServerFn } from "@tanstack/react-start";
import { setResponseHeader } from "@tanstack/react-start/server";
import { env } from "cloudflare:workers";
import { validateSearch, type DashboardSearch } from "@/lib/search";
import { localParts, mondayOfIsoWeek, startOfWeek } from "@/lib/time";
import { CACHE_CONTROL } from "@/lib/freshness";
import { getDaily } from "./daily";
import { getOverview } from "./overview";
import { getPatterns } from "./patterns";
import { getTimeline } from "./timeline";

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
      getDaily(db, search.range ?? "30"),
      getTimeline(db, search.zoom ?? "day", anchor, search.page ?? 1),
      getPatterns(db, search.pmode ?? "week", week, search.cmp ?? "12w"),
    ]);
    return { overview, daily, timeline, patterns };
  });

export type Dashboard = Awaited<ReturnType<typeof getDashboard>>;
