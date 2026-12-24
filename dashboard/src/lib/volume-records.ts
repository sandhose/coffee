import { isCompleteDay } from "@/lib/incomplete";
import { cupsOf, isCupOfCoffee, isHotWater } from "@/lib/products";
import { addDays, localParts, startOfWeek } from "@/lib/time";
import { mlOf, nothing, volumeOf, type MedianVolumes, type Poured, type VolumeBucket, type VolumeRow } from "@/lib/volume";

export interface VolumeRecord extends Poured {
  /** The Paris day, or the Monday of the week. */
  date: string;
  /** Paris hour, for the hours. */
  hour?: number;
  brews: number;
}

export interface Pour {
  date: string;
  code: number;
  ml: number;
}

export interface VolumeRecords {
  days: VolumeRecord[];
  weeks: VolumeRecord[];
  hours: VolumeRecord[];
  /** The largest recorded brew of coffee for one cup, and of hot water. */
  coffee: Pour | null;
  water: Pour | null;
}

const TOP = 5;

const top = <T extends Poured>(records: T[]): T[] => records.sort((a, b) => mlOf(b) - mlOf(a)).slice(0, TOP);

function add(into: Map<string, VolumeRecord>, key: string, start: Omit<VolumeRecord, "brews" | keyof Poured>, part: Poured, brews: number) {
  const sum = into.get(key) ?? { ...start, ...nothing(), brews: 0 };
  sum.recorded += part.recorded;
  sum.estimated += part.estimated;
  sum.brews += brews;
  into.set(key, sum);
}

/** The top five of each, over complete days and over weeks made only of those. `days` are the volumes per day. */
export function volumeRecords(
  brews: (VolumeRow & { ts: number })[],
  days: VolumeBucket[],
  medians: MedianVolumes,
  today: string,
  incomplete: ReadonlySet<string>,
): VolumeRecords {
  const complete = (date: string) => isCompleteDay(date, today, incomplete);
  const weeks = new Map<string, VolumeRecord>();
  for (const day of days) {
    const date = startOfWeek(day.date);
    if (Array.from({ length: 7 }, (_, i) => addDays(date, i)).every(complete)) add(weeks, date, { date }, day, day.brews);
  }
  const hours = new Map<string, VolumeRecord>();
  const pours: Pour[] = [];
  for (const brew of brews) {
    const { date, hour } = localParts(brew.ts);
    if (brew.volume_ml !== null) pours.push({ date, code: brew.code, ml: brew.volume_ml });
    if (!complete(date)) continue;
    const { ml, estimated } = volumeOf(brew, medians);
    add(hours, `${date} ${hour}`, { date, hour }, { recorded: estimated ? 0 : ml, estimated: estimated ? ml : 0 }, brew.n);
  }
  pours.sort((a, b) => b.ml - a.ml);
  return {
    days: top(days.filter((d) => complete(d.date)).map(({ date, recorded, estimated, brews }) => ({ date, recorded, estimated, brews }))),
    weeks: top([...weeks.values()]),
    hours: top([...hours.values()]),
    coffee: pours.find((p) => isCupOfCoffee(p.code) && cupsOf(p.code) === 1) ?? null,
    water: pours.find((p) => isHotWater(p.code)) ?? null,
  };
}
