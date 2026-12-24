import type { MachineStatus } from "../products";
import type { EventItem } from "./event";

export interface MaintenanceItem {
  code: number;
  label: string;
  last: number | null;
  count: number;
  brewsSince: number | null;
}

export interface MachineSummary {
  loaner: boolean;
  brews: number;
  first: number | null;
  last: number | null;
}

export interface Overview {
  now: number;
  today: string;
  tiles: { today: number; week: number; month: number; all: number };
  undated: number;
  lastBrew: EventItem | null;
  machine: { status: MachineStatus; since: number; alerts: string[] } | null;
  maintenance: MaintenanceItem[];
  machines: MachineSummary[];
  firstDate: string | null;
}
