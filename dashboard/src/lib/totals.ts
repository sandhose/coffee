import { cupsOf, isCare, shotsOf } from "./products";
import { nothing, pour, volumeOf, type MedianVolumes, type Poured, type VolumeRow } from "./volume";

export interface Totals {
  brews: number;
  cups: number;
  /** Grinds of coffee, estimated from the product. */
  shots: number;
  poured: Poured;
  /** Brews that came with a volume. */
  volumeKnown: number;
}

export const noTotals = (): Totals => ({ brews: 0, cups: 0, shots: 0, poured: nothing(), volumeKnown: 0 });

export function addBrew(t: Totals, brew: VolumeRow, medians: MedianVolumes) {
  t.brews += brew.n;
  t.cups += brew.n * cupsOf(brew.code);
  t.shots += brew.n * shotsOf(brew.code);
  pour(t.poured, volumeOf(brew, medians));
  if (brew.volume_ml !== null) t.volumeKnown += brew.n;
}

/** What `events` add up to, care programmes left out. */
export function totalsOf(events: Iterable<VolumeRow>, medians: MedianVolumes): Totals {
  const t = noTotals();
  for (const e of events) if (!isCare(e.code)) addBrew(t, e, medians);
  return t;
}
