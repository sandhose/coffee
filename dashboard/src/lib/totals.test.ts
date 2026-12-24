import { expect, it } from "vitest";
import { totalsOf } from "./totals";

it("adds up brews, doubles as two cups and only the volumes that are known", () => {
  const events = [
    { code: 0x12, n: 2, volume_ml: null },
    { code: 0x30, n: 1, volume_ml: 90 },
    { code: 0x0d, n: 1, volume_ml: 200 },
    { code: 0x80, n: 1, volume_ml: null },
  ];
  expect(totalsOf(events)).toEqual({ brews: 4, cups: 6, shots: 6, ml: 290, volumeKnown: 2 });
});
