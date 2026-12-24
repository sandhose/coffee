import type { ComponentType } from "react";

/** What every file under src/lab/<topic>/ exports. */
export interface LabVariant {
  meta: { title: string; blurb: string };
  Variant: ComponentType;
}
