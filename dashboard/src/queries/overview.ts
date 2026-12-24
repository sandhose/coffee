import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import type { Overview } from "@/lib/types/overview";
import { getOverview } from "@/server/overview";
import { live } from "./live";

const fetchOverview = createServerFn({ method: "GET" }).handler(() => getOverview(env.DB));

export function overviewQuery() {
  return queryOptions({
    queryKey: ["overview"],
    queryFn: ({ signal }) => fetchOverview({ signal }),
    ...live<Overview>(() => true),
  });
}
