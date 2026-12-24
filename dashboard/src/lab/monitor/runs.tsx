import { useSuspenseQuery } from "@tanstack/react-query";
import { formatMoment } from "@/components/machine/shared";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { offlineSince } from "@/lib/machine/contact";
import type { RunSpan } from "@/lib/machine/monitor";
import { useNow } from "@/lib/use-now";
import { monitorQuery } from "@/server/lab/monitor";
import { formatLong } from "./format";

export const meta = {
  title: "Runs and outages",
  blurb: "Every start of the board with the firmware it ran, and the times it was not heard for over 25 minutes. Newest first.",
};

const CELLS = "tabular-nums [&_td]:px-1 [&_th]:px-1";
const END: Record<RunSpan["endedBy"], string> = { until: "went silent", restart: "restarted", running: "still running" };

export function Variant() {
  const { data } = useSuspenseQuery(monitorQuery());
  const now = useNow(data.now);
  const offline = offlineSince(data, now);
  const runs = data.runs.toReversed();
  const outages = data.outages.toReversed();
  const length = (r: RunSpan) => {
    const end = r.endedBy === "running" && offline === null ? now : r.end;
    return r.started === null || end === null ? "–" : formatLong(Math.max(0, end - r.started));
  };
  return (
    <div className="space-y-5">
      {runs.length === 0 ? (
        <p className="text-sm text-muted-foreground">No run has reported its firmware yet.</p>
      ) : (
        <div className="max-h-72 overflow-y-auto">
          <Table className={CELLS}>
            <TableHeader>
              <TableRow>
                <TableHead>Started</TableHead>
                <TableHead>Firmware</TableHead>
                <TableHead>Ran for</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {runs.map((r) => (
                <TableRow key={r.run}>
                  <TableCell>{r.started === null ? "Not known" : formatMoment(r.started)}</TableCell>
                  <TableCell className="max-w-28 truncate sm:max-w-40" title={r.fw ?? undefined}>
                    {r.fw ?? "Not known"}
                  </TableCell>
                  <TableCell>
                    {length(r)}{" "}
                    <span className="block text-xs text-muted-foreground sm:inline">
                      {r.endedBy === "running" && offline !== null ? END.until : END[r.endedBy]}
                    </span>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
      {outages.length === 0 ? (
        <p className="text-sm text-muted-foreground">No outage has been recorded.</p>
      ) : (
        <div className="max-h-72 overflow-y-auto">
          <Table className={CELLS}>
            <TableHeader>
              <TableRow>
                <TableHead>Offline from</TableHead>
                <TableHead>For</TableHead>
                <TableHead>What happened</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {outages.map((o) => (
                <TableRow key={o.from}>
                  <TableCell>{formatMoment(o.from)}</TableCell>
                  <TableCell>{formatLong(o.to - o.from)}</TableCell>
                  <TableCell className="whitespace-normal">{o.restarted ? "Down, or restarted" : "Kept running, no network"}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
      <p className="text-xs text-muted-foreground">
        Runs of firmware without heartbeats, all those before 24 December 2026, are not listed: they did not report their build, and
        their outages went unnoticed.
      </p>
    </div>
  );
}
