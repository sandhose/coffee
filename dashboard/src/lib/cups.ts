/** Products that fill two cups in one brew; the doppio is two shots in one cup. */
const DOUBLES = new Set([0x11, 0x12, 0x13, 0x3f]);

const HOT_WATER = new Set([0x0d, 0x2d]);
const POT = 0x0c;
const DOPPIO = 0x30;

export function isDouble(code: number): boolean {
  return DOUBLES.has(code);
}

export function cupsPerBrew(code: number): number {
  return isDouble(code) ? 2 : 1;
}

/** Whether a brew's volume divided by its cups is the size of a cup of coffee. */
export function isCupOfCoffee(code: number): boolean {
  return !HOT_WATER.has(code) && code !== POT;
}

/** Half-beans of one shot; the machine reports the doppio's two shots added up. */
export function strengthPerShot(code: number, strength: number): number {
  return code === DOPPIO ? strength / 2 : strength;
}
