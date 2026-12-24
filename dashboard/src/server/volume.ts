// What the sections that show litres share.

import { tankUse, type TankUse } from "@/lib/machine/tank";
import { hideEarlyRefills } from "@/lib/early";
import { gapDates } from "@/lib/incomplete";
import { isCare } from "@/lib/products";
import { addDays } from "@/lib/time";
import { bucketVolume, type MedianVolumes, type VolumeBucket } from "@/lib/volume";
import { volumeRecords, type VolumeRecords } from "@/lib/volume-records";
import { allEvents, cachedUntilChange, careLog, firstBrewDate, machineLog, missingBrews, productMedians, type EventRow } from "./db";

export interface Brews {
  dated: EventRow[];
  undated: Omit<EventRow, "ts">[];
  /** Over every brew there is. */
  medians: MedianVolumes;
}

/** The brews without the care programmes, and what their unknown volumes are estimated from. */
export function allBrews(db: D1Database): Promise<Brews> {
  return cachedUntilChange(db, "volume:brews", async () => {
    const events = await allEvents(db);
    const dated = events.dated.filter((e) => !isCare(e.code));
    const undated = events.undated.filter((e) => !isCare(e.code));
    return { dated, undated, medians: await productMedians(db) };
  });
}

/** Litres of each day since the first brew. */
export function volumeDays(db: D1Database): Promise<VolumeBucket[]> {
  return cachedUntilChange(db, "volume:buckets", async (today) => {
    const [{ dated, medians }, first] = await Promise.all([allBrews(db), firstBrewDate(db)]);
    return bucketVolume(dated, medians, first ?? today, addDays(today, 1), "day");
  });
}

/** Litres between water alerts. */
export function waterTank(db: D1Database): Promise<TankUse> {
  return cachedUntilChange(db, "volume:tank", async () => {
    const [{ dated, medians }, log, care] = await Promise.all([allBrews(db), machineLog(db), careLog(db)]);
    return hideEarlyRefills(tankUse(log.incidents, care.careTimes, dated, medians));
  });
}

/** The days, weeks and hours with the most litres. */
export function litreRecords(db: D1Database): Promise<VolumeRecords> {
  return cachedUntilChange(db, "volume:records", async (today) => {
    const [{ dated, medians }, days, gaps] = await Promise.all([allBrews(db), volumeDays(db), missingBrews(db)]);
    return volumeRecords(dated, days, medians, today, gapDates(gaps));
  });
}
