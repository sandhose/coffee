import { formatDuration } from "@/components/machine/shared";
import { fmt1 } from "@/components/common";

const DAY_S = 86_400;

/** "12 min", "2 h 05 min", "3 days 4 h". */
export function formatLong(seconds: number): string {
  if (seconds < DAY_S) return formatDuration(seconds);
  const days = Math.floor(seconds / DAY_S);
  const hours = Math.floor((seconds % DAY_S) / 3600);
  return `${days} day${days === 1 ? "" : "s"}${hours ? ` ${hours} h` : ""}`;
}

export const formatHeap = (bytes: number) => `${fmt1.format(bytes / 1024)} KiB`;

export const formatRssi = (dbm: number) => `${String(dbm).replace("-", "−")} dBm`;
