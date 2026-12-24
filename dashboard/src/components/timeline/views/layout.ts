// Positions of the timeline's drawings, as pure functions of the time of day.

export interface HourSlice {
  hour: number;
  /** In seconds of that hour. */
  from: number;
  to: number;
}

/**
 * Narrowest plot, in pixels, that each step of the stacked dots is laid out
 * for. The server cannot know the plot's width, so every step is in the page
 * and container queries (`STEP` in swarm-track.tsx) pick one.
 */
export const STEP_WIDTHS = [215, 320, 440, 540, 720, 900] as const;

/**
 * Stacking level, 0 at the bottom, of marks at `seconds` (ascending): each
 * takes the lowest level whose last mark is at least `gap` seconds away.
 */
export function stack(seconds: number[], gap: number): number[] {
  const last: number[] = [];
  return seconds.map((s) => {
    let level = last.findIndex((l) => s - l >= gap);
    if (level < 0) level = last.length;
    last[level] = s;
    return level;
  });
}

export interface StackStep {
  /** Diameter of a dot in pixels. */
  dot: number;
  levels: number[];
  /** Levels in use. */
  rows: number;
}

/** `stack` for each of `STEP_WIDTHS`, on an axis of `span` seconds with dots of the diameters `dots`. */
export function stackSteps(seconds: number[], span: number, dots: readonly number[]): StackStep[] {
  return STEP_WIDTHS.map((width, i) => {
    const dot = dots[i]!;
    const levels = stack(seconds, (dot / width) * span);
    return { dot, levels, rows: Math.max(0, ...levels.map((l) => l + 1)) };
  });
}

/** The part of a brew that falls in the clock hour it ended in. */
export function hourSlice(secondOfDay: number, durationS: number | null): HourSlice {
  const hour = Math.floor(secondOfDay / 3600);
  const to = secondOfDay - hour * 3600;
  return { hour, from: Math.max(0, to - (durationS ?? 0)), to };
}
