import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { codeName } from "@/lib/products";
import { cachedUntilChange } from "../db";

export interface ProductTotal {
  code: number;
  name: string;
  brews: number;
}

const fetchTopProducts = createServerFn({ method: "GET" }).handler(() =>
  cachedUntilChange(env.DB, "lab:example:top-products", async (): Promise<ProductTotal[]> => {
    const { results } = await env.DB.prepare(
      `SELECT code, SUM(n) AS brews FROM events WHERE code < 128 GROUP BY code ORDER BY brews DESC LIMIT 5`,
    ).all<{ code: number; brews: number }>();
    return results.map((r) => ({ ...r, name: codeName(r.code) }));
  }),
);

export function topProductsQuery() {
  return queryOptions({
    queryKey: ["lab", "example", "top-products"],
    queryFn: ({ signal }) => fetchTopProducts({ signal }),
  });
}
