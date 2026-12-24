import { expect, it } from "vitest";
import { validateSearch } from "./search";

it("keeps a measure other than brews and drops what it does not know", () => {
  expect(validateSearch({ measure: "ml" })).toEqual({ measure: "ml" });
  expect(validateSearch({ measure: "cups", range: "all" })).toEqual({ measure: "cups", range: "all" });
  expect(validateSearch({ measure: "brews" })).toEqual({});
  expect(validateSearch({ measure: "pints" })).toEqual({});
});

it("keeps the timeline's view whatever the zoom, and drops an unknown one", () => {
  expect(validateSearch({ zoom: "week", view: "hours" })).toEqual({ zoom: "week", view: "hours" });
  expect(validateSearch({ view: "machine" })).toEqual({ view: "machine" });
  expect(validateSearch({ view: "pie" })).toEqual({});
});
