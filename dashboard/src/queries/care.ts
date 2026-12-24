import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import type { CareData } from "@/lib/types/care";
import { getCare } from "@/server/care";
import { live } from "./live";

const fetchCare = createServerFn({ method: "GET" }).handler(() => getCare(env.DB));

export function careQuery() {
  return queryOptions({
    queryKey: ["care"],
    queryFn: ({ signal }) => fetchCare({ signal }),
    ...live<CareData>(() => true),
  });
}
