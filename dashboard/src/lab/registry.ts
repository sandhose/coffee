import * as topProducts from "./example/top-products";
import type { LabVariant } from "./variant";

/** Variants by topic, in display order. */
export const registry: Record<string, LabVariant[]> = {
  Example: [topProducts],
};
