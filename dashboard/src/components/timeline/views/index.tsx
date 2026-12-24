import type { StatusSegment } from "@/lib/aggregate";
import { STATUS_LABEL } from "@/lib/products";
import type { Zoom } from "@/lib/time";
import type { TimelineData, ViewKey } from "@/lib/types/timeline";
import { Swatch } from "../../common";
import { STATUS_COLOR } from "../../overview";
import { statusesIn } from "../axis";
import type { TimelineView } from "./contract";
import { HoursView } from "./hours";
import { MachineLegend } from "./machine-bar";
import { MachineDayView, MachineWeekView } from "./machine";
import { ProductsView } from "./products";
import { StackedView, WEEK_BIN_MIN } from "./stacked";
import { SwarmView } from "./swarm";

function StatusLegend({ segments }: { segments: StatusSegment[] }) {
  return statusesIn(segments).map((s) => (
    <span key={s} className="flex items-center gap-1.5">
      <Swatch color={STATUS_COLOR[s]} shape="bar" /> {STATUS_LABEL[s]}
    </span>
  ));
}

/** The legend of a drawing with a status strip, opening with what its marks are. */
const withStatus = (marks: string) =>
  function Legend({ data }: { data: TimelineData }) {
    return (
      <>
        <span>{marks}</span>
        <StatusLegend segments={data.status} />
      </>
    );
  };

const withMachine = (marks: string) =>
  function Legend({ data }: { data: TimelineData }) {
    return (
      <>
        <span>{marks}</span>
        <MachineLegend data={data} />
      </>
    );
  };

const DOTS = "One dot per brew. Hollow: approximate time.";
const STACKED_DOTS = "One dot per brew, stacked where they would overlap. Hollow: approximate time.";

/** The drawings of each zoom, in the order of the view switch. The month has only its heatmap. */
export const VIEWS: Record<Exclude<Zoom, "month">, TimelineView[]> = {
  day: [
    { key: "machine", label: "Machine's day", View: MachineDayView, Legend: withMachine(STACKED_DOTS) },
    { key: "products", label: "By product", View: ProductsView, Legend: withStatus(DOTS) },
    {
      key: "hours",
      label: "Hour by hour",
      View: HoursView,
      Legend: () => (
        <span>
          One tick per brew, as wide as it lasted; the narrowest where that is not known. Half height: approximate time. On the right, brews per hour.
        </span>
      ),
    },
  ],
  week: [
    { key: "swarm", label: "Beeswarm", View: SwarmView, Legend: withStatus(STACKED_DOTS) },
    {
      key: "stacked",
      label: "Stacked",
      View: StackedView,
      Legend: withStatus(`One block per brew, stacked by ${WEEK_BIN_MIN} minutes. Hollow: approximate time.`),
    },
    { key: "machine", label: "Machine's week", View: MachineWeekView, Legend: withMachine(STACKED_DOTS) },
  ],
};

export const DEFAULT_VIEW: Record<Exclude<Zoom, "month">, ViewKey> = { day: "machine", week: "swarm" };

/** The drawing that the URL asks for, or the default where the zoom does not have it. */
export function viewOf(zoom: Exclude<Zoom, "month">, key: ViewKey | undefined): TimelineView {
  const views = VIEWS[zoom];
  return views.find((v) => v.key === key) ?? views.find((v) => v.key === DEFAULT_VIEW[zoom])!;
}
