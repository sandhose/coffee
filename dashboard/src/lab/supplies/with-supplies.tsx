import { useSuspenseQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";
import type { SuppliesSummary } from "@/lib/supplies";
import type { MachineNow } from "@/lib/types/overview";
import type { SuppliesData } from "@/lib/types/supplies";
import { overviewQuery } from "@/queries/overview";
import { suppliesQuery } from "@/queries/supplies";

/** Mounts `children` with the data once the machine was seen at least once. */
export function WithSupplies({ children }: { children: (summary: SuppliesSummary, data: SuppliesData, machine: MachineNow) => ReactNode }) {
  const { data } = useSuspenseQuery(suppliesQuery());
  const { machine } = useSuspenseQuery(overviewQuery()).data;
  if (!data.summary || !machine) return <p className="text-sm text-muted-foreground">No alert has been recorded yet.</p>;
  return children(data.summary, data, machine);
}
