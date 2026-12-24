// Product and care codes of the EF562 tables, as in backend/src/names.ts.

export const CARE_CODE_BASE = 0x80;
export const FLAG_APPROX = 0x08;
/** The brew was already pouring when the board first saw it. */
export const FLAG_PARTIAL = 0x20;

const PRODUCTS: Record<number, string> = {
  0x01: "Ristretto",
  0x02: "Espresso",
  0x03: "Coffee",
  0x0c: "Pot",
  0x0d: "Hot water",
  0x11: "2 Ristretti",
  0x12: "2 Espressi",
  0x13: "2 Coffees",
  0x2d: "Hot water (green tea)",
  0x2f: "Coffee special",
  0x30: "Espresso doppio",
  0x3f: "2 Coffee specials",
};

/** Products that fill two cups in one brew: 2 Ristretti, 2 Espressi, 2 Coffees and 2 Coffee specials. */
export const TWO_CUP_CODES = [0x11, 0x12, 0x13, 0x3f];
const DOPPIO = 0x30;
const POT = 0x0c;

export function isHotWater(code: number): boolean {
  return code === 0x0d || code === 0x2d;
}

/** Cups that one press of a product button fills. */
export function cupsOf(code: number): number {
  return TWO_CUP_CODES.includes(code) ? 2 : 1;
}

/** Grinds of coffee per press, estimated: one per cup, two for a doppio, none for hot water. */
export function shotsOf(code: number): number {
  return isHotWater(code) ? 0 : code === DOPPIO ? 2 : cupsOf(code);
}

/** Whether a brew's volume divided by its cups is the size of a cup of coffee. */
export function isCupOfCoffee(code: number): boolean {
  return !isHotWater(code) && code !== POT;
}

/** Volume of the whole product, from the machine's target for one cup of a pair or one shot of a doppio. */
export function recipeMl(code: number, targetMl: number): number {
  return targetMl * (code === DOPPIO ? 2 : cupsOf(code));
}

/** Half-beans of one shot; the machine reports the doppio's two shots added up. */
export function strengthPerShot(code: number, strength: number): number {
  return code === DOPPIO ? strength / 2 : strength;
}

/** Under this many seconds the board joined a coffee already running; records from before the partial flag say so no other way. */
const MIN_COFFEE_S = 15;

/** The measured duration, or null when it is unknown, estimated (`approx`) or only covers the end of the brew. */
export function fullDuration(brew: { code: number; durationS: number | null; partial?: boolean; approx?: boolean }): number | null {
  const { code, durationS } = brew;
  if (brew.partial || brew.approx) return null;
  return durationS !== null && durationS < MIN_COFFEE_S && !isHotWater(code) ? null : durationS;
}

const CARE = ["Cleaning", "Filter change", "Descaling", "Cappuccino rinse", "Coffee rinse", "Cappuccino clean"];

export const CARE_CLEANING = 0x80;
export const CARE_FILTER = 0x81;
export const CARE_DESCALING = 0x82;

export function isCare(code: number): boolean {
  return code >= CARE_CODE_BASE;
}

export function codeName(code: number): string {
  const hex = `0x${code.toString(16).padStart(2, "0")}`;
  if (isCare(code)) return CARE[code - CARE_CODE_BASE] ?? `Care ${hex}`;
  return PRODUCTS[code] ?? `Product ${hex}`;
}

// Series are fixed per product code so a product keeps its colour whatever
// period is shown; the five are the most brewed products, the rest is Other.
export const SERIES = [
  { key: "coffee", label: "Coffee", codes: [0x03], color: "var(--chart-1)" },
  { key: "special", label: "Coffee special", codes: [0x2f], color: "var(--chart-2)" },
  { key: "espressi2", label: "2 Espressi", codes: [0x12], color: "var(--chart-3)" },
  { key: "coffee2", label: "2 Coffees", codes: [0x13], color: "var(--chart-4)" },
  { key: "espresso", label: "Espresso", codes: [0x02], color: "var(--chart-5)" },
  { key: "other", label: "Other", codes: [] as number[], color: "var(--chart-other)" },
] as const;

export type SeriesKey = (typeof SERIES)[number]["key"];

const seriesByCode = new Map<number, SeriesKey>();
for (const s of SERIES) for (const c of s.codes) seriesByCode.set(c, s.key);

export function seriesOf(code: number): SeriesKey {
  return seriesByCode.get(code) ?? "other";
}

export function seriesColor(code: number): string {
  const key = seriesOf(code);
  return SERIES.find((s) => s.key === key)!.color;
}

export const ALERTS = [
  "insert_tray", "fill_water", "empty_grounds", "empty_tray", "insert_coffee_bin",
  "outlet_missing", "rear_cover_missing", "milk_alert", "fill_system", "system_filling",
  "no_beans", "welcome", "heating_up", "coffee_ready", "no_milk_sensor",
  "error_milk_sensor", "no_signal_milk_sensor", "please_wait", "coffee_rinsing",
  "ventilation_closed", "close_powder_cover", "fill_powder", "system_emptying",
  "not_enough_powder", "remove_water_tank", "press_rinse", "goodbye", "periphery_alert",
  "powder_product", "program_mode", "error_status", "enjoy_product", "filter_alert",
  "decalc_alert", "cleaning_alert", "cappu_rinse_alert", "energy_save", "active_rf_filter",
  "remote_screen", "locked_keys", "close_tap", "cappu_clean_alert", "info_cappu_clean",
  "info_coffee_clean", "info_decalc", "info_filter_used_up", "steam_ready",
  "switchoff_delay_active",
];

/** Bits of the alerts that the dashboard gives a meaning to. */
export const ALERT_BIT = {
  insertTray: 0,
  fillWater: 1,
  emptyGrounds: 2,
  insertCoffeeBin: 4,
  noBeans: 10,
  coffeeReady: 13,
  /** Raised while the machine shuts down, and at other busy moments. */
  pleaseWait: 17,
  decalc: 33,
  cleaning: 34,
} as const;

export function alertLabel(bit: number): string {
  const name = ALERTS[bit] ?? `alert ${bit}`;
  return name.charAt(0).toUpperCase() + name.slice(1).replaceAll("_", " ");
}

/** Status names that describe the machine; the board sends all but `off` and `offline`, which are derived. */
export const MACHINE_STATUSES = ["booting", "away", "machine_off", "off", "offline", "connected", "machine_alert", "descaling", "cleaning", "care"] as const;
/** What the pages show: the board's `machine_off` and an `away` read as a switch-off are both `off`. */
export type MachineStatus = Exclude<(typeof MACHINE_STATUSES)[number], "machine_off">;

/** `care` is a running care programme whose kind the board does not know yet. */
export const STATUS_LABEL: Record<MachineStatus, string> = {
  connected: "On",
  away: "Out of reach",
  off: "Off",
  machine_alert: "Needs attention",
  care: "Care programme",
  descaling: "Descaling",
  cleaning: "Cleaning",
  booting: "Monitor starting",
  offline: "Monitor offline",
};
