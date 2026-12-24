import type { TankUse } from "../machine/tank";
import type { DayUse, SuppliesSummary } from "../supplies";

export interface SuppliesData {
  now: number;
  /** Null while no signal shows the machine switched on. */
  summary: SuppliesSummary | null;
  days: DayUse[];
  /** Litres between water alerts. */
  tank: TankUse;
}
