// Product and care codes of the EF562 tables, as in backend/src/names.ts.

export const CARE_CODE_BASE = 0x80;
export const FLAG_APPROX = 0x08;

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

export function alertLabel(bit: number): string {
  const name = ALERTS[bit] ?? `alert ${bit}`;
  return name.charAt(0).toUpperCase() + name.slice(1).replaceAll("_", " ");
}

/** Board status names that describe the machine; anything else is ignored. */
export const MACHINE_STATUSES = ["booting", "away", "off", "connected", "machine_alert", "descaling", "cleaning", "care"] as const;
export type MachineStatus = (typeof MACHINE_STATUSES)[number];

/** `care` is a running care programme whose kind the board does not know yet. */
export const STATUS_LABEL: Record<MachineStatus, string> = {
  connected: "Connected",
  away: "Out of reach",
  off: "Switched off",
  machine_alert: "Needs attention",
  care: "Care programme",
  descaling: "Descaling",
  cleaning: "Cleaning",
  booting: "Monitor starting",
};
