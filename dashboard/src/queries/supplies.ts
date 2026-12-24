import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import type { SuppliesData } from "@/lib/types/supplies";
import { getSupplies } from "@/server/supplies";
import { live } from "./live";

const fetchSupplies = createServerFn({ method: "GET" }).handler(() => getSupplies(env.DB));

export function suppliesQuery() {
  return queryOptions({
    queryKey: ["supplies"],
    queryFn: ({ signal }) => fetchSupplies({ signal }),
    ...live<SuppliesData>(() => true),
  });
}
