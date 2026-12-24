import { isCare } from "./products";

export const CARE_REPEAT_S = 86_400;

/**
 * Drops a care event that repeats one of the same code within a day: the
 * monitor records some programmes twice. `rows` must be in time order; brews
 * pass through.
 */
export function collapseCare<T extends { ts: number; code: number }>(rows: T[]): T[] {
  const kept = new Map<number, number>();
  return rows.filter((r) => {
    if (!isCare(r.code)) return true;
    const previous = kept.get(r.code);
    if (previous !== undefined && r.ts - previous < CARE_REPEAT_S) return false;
    kept.set(r.code, r.ts);
    return true;
  });
}
