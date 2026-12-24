/** Round axis ticks from 0 to at least `max`, in at most `intervals` steps. */
export function niceTicks(max: number, intervals = 4, integers = true): number[] {
  if (!(max > 0)) return [0, 1];
  const raw = max / intervals;
  const power = 10 ** Math.floor(Math.log10(raw));
  let step = [1, 2, 2.5, 5, 10].map((m) => m * power).find((s) => s >= raw * (1 - 1e-9) && (!integers || Number.isInteger(s)));
  step ??= Math.ceil(raw);
  const count = Math.ceil(max / step - 1e-9);
  return Array.from({ length: count + 1 }, (_, i) => Number((i * step!).toPrecision(12)));
}
