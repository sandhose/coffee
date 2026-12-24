/** One brew or care event as the page shows it. */
export interface EventItem {
  ts: number;
  /** The dating is to the second (live push with a wall-clock record). */
  exact: boolean;
  code: number;
  name: string;
  care: boolean;
  n: number;
  approx: boolean;
  /** The brew was already pouring when first seen, so `durationS` only covers its end. */
  partial: boolean;
  volumeMl: number | null;
  /** The size the machine set out to make, before anyone turned the volume knob. */
  recipeMl: number | null;
  strengthBeans: number | null;
  durationS: number | null;
  /** Brewed on a machine other than the regular one (a loaner during a repair). */
  loaner: boolean;
}
