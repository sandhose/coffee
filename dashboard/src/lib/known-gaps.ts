export interface KnownGap {
  /** Paris dates, both included. */
  first: string;
  last: string;
  note: string;
}

// The machine's own counter advanced over these periods without matching
// events in the database, so their totals are too low.
export const KNOWN_GAPS: KnownGap[] = [
  { first: "2026-09-10", last: "2026-09-11", note: "About 17 brews missing between 10 Sept 16:59 and 11 Sept 10:47" },
  { first: "2026-11-13", last: "2026-11-13", note: "About 16 brews missing between 09:23 and 14:18" },
];

export function gapsIn(first: string, next: string): KnownGap[] {
  return KNOWN_GAPS.filter((g) => g.first < next && g.last >= first);
}
