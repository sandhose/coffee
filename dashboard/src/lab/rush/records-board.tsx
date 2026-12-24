import { useSuspenseQuery } from "@tanstack/react-query";
import { RecordsBoard } from "@/components/records";
import { recordsQuery } from "@/queries/rush";

export const meta = {
  title: "Records",
  blurb: "All-time bests and totals. A tile with a date opens it on the dashboard.",
  promoted: "records" as const,
};

export function Variant() {
  return <RecordsBoard data={useSuspenseQuery(recordsQuery()).data} />;
}
