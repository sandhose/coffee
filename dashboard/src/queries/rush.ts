import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import type { Records, RushNow } from "@/lib/types/rush";
import { getRecords, getRushNow } from "@/server/rush";
import { live } from "./live";

const fetchNow = createServerFn({ method: "GET" }).handler(() => getRushNow(env.DB));

export function rushNowQuery() {
  return queryOptions({
    queryKey: ["rush-now"],
    queryFn: ({ signal }) => fetchNow({ signal }),
    ...live<RushNow>(() => true),
  });
}

const fetchRecords = createServerFn({ method: "GET" }).handler(() => getRecords(env.DB));

export function recordsQuery() {
  return queryOptions({
    queryKey: ["records"],
    queryFn: ({ signal }) => fetchRecords({ signal }),
    ...live<Records>(() => true),
  });
}
