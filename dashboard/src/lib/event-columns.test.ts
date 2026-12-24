import { expect, it } from "vitest";
import { packEvents, unpackEvents } from "./event-columns";
import { codeName } from "./products";
import type { EventItem } from "./types/event";

it("restores what it packed", () => {
  const brew: EventItem = {
    ts: 1_798_000_000, exact: true, code: 0x03, name: codeName(0x03), care: false, n: 1, approx: false,
    partial: false, volumeMl: 120, recipeMl: 100, strengthBeans: 2.5, durationS: 38, loaner: false,
  };
  const events = [
    brew,
    { ...brew, exact: false, approx: true, partial: true, volumeMl: null, recipeMl: null, strengthBeans: null, durationS: null, n: 2 },
    { ...brew, code: 0x80, name: codeName(0x80), care: true, loaner: true },
  ];
  expect(unpackEvents(packEvents(events))).toEqual(events);
});
