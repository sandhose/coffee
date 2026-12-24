import { useQuery } from "@tanstack/react-query";
import { gapText } from "@/lib/incomplete";
import { formatDate, localParts } from "@/lib/time";
import { overviewQuery } from "@/queries/overview";
import { fmt } from "../common";

export function Footnotes() {
  const { data: overview } = useQuery(overviewQuery());
  if (!overview) return null;
  const loaners = overview.machines.filter((m) => m.loaner && m.first !== null);
  const { lastFilterChange } = overview.maintenance;
  return (
    <ul className="space-y-1">
      <li>Times are shown in Paris time (Europe/Paris); weeks start on Monday.</li>
      <li>
        A brew is one press of a product button, hot water included. Cups count the double products (2 Ristretti, 2 Espressi,
        2 Coffees, 2 Coffee specials) as two and everything else as one, an Espresso doppio too.
      </li>
      {overview.gaps.length > 0 && (
        <li>
          About 1% of brews are missing, going by the machine's own counter. Most fall in {overview.gaps.length}{" "}
          {overview.gaps.length === 1 ? "break" : "breaks"} in the recording: {overview.gaps.map(gapText).join("; ")}.
        </li>
      )}
      {loaners.map((m, i) => (
        <li key={i}>
          {fmt.format(m.brews)} brews from {formatDate(localParts(m.first!).date)} to {formatDate(localParts(m.last!).date)} were
          made on a loaner machine while the regular one was being repaired; they are counted with the rest.
        </li>
      ))}
      <li>
        Brew times are to the minute and durations are unknown before 7 December 2026; later brews are timed to the second.
        A time marked "~" is approximate: the monitor caught up on brews it did not see live, so it only knows an interval.
      </li>
      {overview.undated > 0 && (
        <li>
          {fmt.format(overview.undated)} {overview.undated === 1 ? "brew has" : "brews have"} no usable time and{" "}
          {overview.undated === 1 ? "is" : "are"} counted only in the all-time total.
        </li>
      )}
      <li>
        {lastFilterChange === null
          ? "The machine has no water filter fitted, so there are no filter changes to show."
          : `The water filter was last changed on ${formatDate(localParts(lastFilterChange).date)}.`}
      </li>
    </ul>
  );
}
