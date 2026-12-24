import { cupsOf, isCare, shotsOf } from "./products";

export interface Totals {
  brews: number;
  cups: number;
  /** Grinds of coffee, estimated from the product. */
  shots: number;
  /** Sum of the reported volumes, over `volumeKnown` brews. */
  ml: number;
  volumeKnown: number;
}

/** What `events` add up to, care programmes left out. */
export function totalsOf(events: { code: number; n: number; volume_ml: number | null }[]): Totals {
  const t: Totals = { brews: 0, cups: 0, shots: 0, ml: 0, volumeKnown: 0 };
  for (const e of events) {
    if (isCare(e.code)) continue;
    t.brews += e.n;
    t.cups += e.n * cupsOf(e.code);
    t.shots += e.n * shotsOf(e.code);
    if (e.volume_ml === null) continue;
    t.ml += e.volume_ml * e.n;
    t.volumeKnown += e.n;
  }
  return t;
}
