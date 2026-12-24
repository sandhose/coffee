// The wire form of a list of events. As objects, a busy month is mostly
// repeated keys and names that the code already implies.

import { codeName, isCare } from "./products";
import type { EventItem } from "./types/event";

export interface EventColumns {
  ts: number[];
  code: number[];
  n: number[];
  /** EXACT, APPROX, LOANER and PARTIAL, added up. */
  marks: number[];
  volumeMl: (number | null)[];
  recipeMl: (number | null)[];
  strengthBeans: (number | null)[];
  durationS: (number | null)[];
}

const EXACT = 1;
const APPROX = 2;
const LOANER = 4;
const PARTIAL = 8;

export function packEvents(events: EventItem[]): EventColumns {
  return {
    ts: events.map((e) => e.ts),
    code: events.map((e) => e.code),
    n: events.map((e) => e.n),
    marks: events.map((e) => (e.exact ? EXACT : 0) + (e.approx ? APPROX : 0) + (e.loaner ? LOANER : 0) + (e.partial ? PARTIAL : 0)),
    volumeMl: events.map((e) => e.volumeMl),
    recipeMl: events.map((e) => e.recipeMl),
    strengthBeans: events.map((e) => e.strengthBeans),
    durationS: events.map((e) => e.durationS),
  };
}

export function unpackEvents(c: EventColumns): EventItem[] {
  return c.ts.map((ts, i) => {
    const code = c.code[i]!;
    const marks = c.marks[i]!;
    return {
      ts,
      exact: (marks & EXACT) !== 0,
      code,
      name: codeName(code),
      care: isCare(code),
      n: c.n[i]!,
      approx: (marks & APPROX) !== 0,
      partial: (marks & PARTIAL) !== 0,
      volumeMl: c.volumeMl[i]!,
      recipeMl: c.recipeMl[i]!,
      strengthBeans: c.strengthBeans[i]!,
      durationS: c.durationS[i]!,
      loaner: (marks & LOANER) !== 0,
    };
  });
}

/** A query result whose events travel as columns. */
export type Packed<T extends { events: EventItem[] }> = Omit<T, "events"> & { events: EventColumns };

/** For a query's `select`. */
export function unpackResult<T extends { events: EventItem[] }>(data: Packed<T>): T {
  return { ...data, events: unpackEvents(data.events) } as unknown as T;
}
