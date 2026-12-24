import type { ComponentType } from "react";
import type { SectionId } from "@/lib/sections";

/** What every file under src/lab/<topic>/ exports. */
export interface LabVariant {
  meta: {
    title: string;
    blurb: string;
    /** The section of the main page that shows this variant. */
    promoted?: SectionId;
  };
  Variant: ComponentType;
}
