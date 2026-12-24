import { useQuery } from "@tanstack/react-query";
import { overviewQuery } from "@/queries/overview";
import { ANCHOR, QueryFallback } from "../common";
import { TileGrid } from "./tiles";

export { Footnotes } from "./footnotes";
export { Freshness } from "./freshness";
export { STATUS_COLOR } from "./machine-state";

export function Tiles() {
  const query = useQuery(overviewQuery());
  return (
    <section id="now" aria-label="Now" className={ANCHOR}>
      {query.data ? <TileGrid overview={query.data} /> : <QueryFallback query={query} section="now" />}
    </section>
  );
}
