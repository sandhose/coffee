/** The hours a time-of-day axis shows by default, so that the busy part stays readable. */
export const WORKING_HOURS: [from: number, to: number] = [8, 20];

/** Whole hours [from, to) of an axis: `base`, widened to fit every hour of the day given. */
export function hourWindow(hours: number[], [from, to]: [number, number] = WORKING_HOURS): [number, number] {
  for (const hour of hours) {
    from = Math.min(from, Math.floor(hour));
    to = Math.max(to, Math.floor(hour) + 1);
  }
  return [from, to];
}
