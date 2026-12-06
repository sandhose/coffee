// Display names for the read endpoints, mirroring jura-protocol's EF562 tables
// (stats::product_name_ef562, stats::MAINTENANCE_KINDS, status::alert_ef562).
// Ingestion never consults these: an unknown code is stored and shown as hex.

export const CARE_CODE_BASE = 0x80;

const PRODUCTS: Record<number, string> = {
  0x01: "Ristretto",
  0x02: "Espresso",
  0x03: "Coffee",
  0x0c: "Pot",
  0x0d: "Hotwater Portion",
  0x11: "2 Ristretti",
  0x12: "2 Espressi",
  0x13: "2 Coffee",
  0x2d: "Hotwater Portion (Green tea)",
  0x2f: "1 coffee special",
  0x30: "Espresso Doppio",
  0x3f: "2 coffee special",
};

// Index = care code - CARE_CODE_BASE.
const CARE = [
  "cleaning",
  "filter_change",
  "descaling",
  "cappuccino_rinse",
  "coffee_rinse",
  "cappuccino_clean",
];

const ALERTS = [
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

function hex(code: number): string {
  return `0x${code.toString(16).padStart(2, "0")}`;
}

export function isCare(code: number): boolean {
  return code >= CARE_CODE_BASE;
}

export function codeName(code: number): string {
  if (isCare(code)) return CARE[code - CARE_CODE_BASE] ?? `care ${hex(code)}`;
  return PRODUCTS[code] ?? `product ${hex(code)}`;
}

export function alertName(bit: number): string {
  return ALERTS[bit] ?? `alert ${bit}`;
}
