import { queryOptions } from "@tanstack/react-query";
import { createServerFn } from "@tanstack/react-start";
import { env } from "cloudflare:workers";
import { codeName, isCare } from "@/lib/products";
import { allEvents, cachedUntilChange } from "../db";

export interface ProductTotal {
  code: number;
  name: string;
  brews: number;
}

const fetchTopProducts = createServerFn({ method: "GET" }).handler(() =>
  cachedUntilChange(env.DB, "lab:example:top-products", async (): Promise<ProductTotal[]> => {
    const { dated, undated } = await allEvents(env.DB);
    const brews = new Map<number, number>();
    for (const e of [...dated, ...undated]) if (!isCare(e.code)) brews.set(e.code, (brews.get(e.code) ?? 0) + e.n);
    return [...brews]
      .sort((a, b) => b[1] - a[1])
      .slice(0, 5)
      .map(([code, n]) => ({ code, name: codeName(code), brews: n }));
  }),
);

export function topProductsQuery() {
  return queryOptions({
    queryKey: ["lab", "example", "top-products"],
    queryFn: ({ signal }) => fetchTopProducts({ signal }),
  });
}
